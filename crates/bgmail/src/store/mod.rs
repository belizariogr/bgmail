//! The mail data layer of the UI: where the windows get their mail from, and the
//! only code of this crate that talks to the database.
//!
//! Three parts, each with one job:
//!
//! - **`storage::Database`** stores the mail (SQLite). Nothing outside this
//!   module holds one: background work opens its own connection on
//!   [`MailStore::path`].
//! - **[`adapter`]** turns rows into what the windows show (folders in sidebar
//!   order, counts, the unsent panel…). Plain functions, no state.
//! - **[`MailStore`]**, the controller, owns the connection and the
//!   [`MailState`] snapshot. It reads the database only when told something
//!   happened: a user action (a command method), or the sync engine changing
//!   mail (a `refresh_*` method). Drawing a frame reads [`MailStore::state`] and
//!   never the database; `root::tests::drawing_reads_no_database` keeps it so.
//!
//! The methods come in three groups, in this order below:
//!
//! 1. **Refreshes** (`refresh_*`): re-read one part of the snapshot after an event.
//!    The busiest event, the sync engine changing mail, re-reads everything off
//!    the UI thread instead: [`SnapshotReader`] reads a [`Snapshot`] on a
//!    connection of its own, and [`MailStore::apply`] takes it in.
//! 2. **Queries**: what an event handler needs once (a message's body, the list of
//!    a mailbox, a draft's raw bytes…). Never called while drawing.
//! 3. **Commands**: changes the user makes. Those that change the snapshot update
//!    it themselves; the rest leave it to the caller's next refresh.

pub(crate) mod adapter;
pub(crate) mod state;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mail_core::AccountConfig;
use mail_sync::ActionOutcome;
use storage::{
    Contact, MailFilter, MailListQuery, MessageDetail, MessageListItem, NewOutgoing, OutgoingRow,
    SenderRule,
};
use ui::RichDocument;

use crate::db_seed;
use crate::signatures::{self, SignatureEntry};

pub(crate) use state::MailState;
use state::{MailCounts, UnsentItem};

/// The controller of the mail data: see the module docs.
pub(crate) struct MailStore {
    db: storage::Database,
    path: PathBuf,
    /// The database was damaged and started over when it opened.
    replaced: bool,
    /// Read once, as it never changes: a later read that fails can't lose a secret.
    keychain_profile: OnceCell<String>,
    /// Accounts being removed in the background: left out of every refresh until
    /// their deletion finishes.
    hidden_accounts: HashSet<i64>,
    state: MailState,
    /// The saved signatures, read when first needed (a message opening, the
    /// settings page) and kept: reading means parsing JSON and decoding images.
    signatures: RefCell<Option<Vec<SignatureEntry>>>,
    /// The background reader's connection, opened on its first read.
    reader: Arc<Mutex<Option<storage::Database>>>,
    /// Bumped by every refresh that changes the snapshot: a background snapshot read
    /// before one is older than what shows (see [`Self::is_current`]).
    changes: Cell<u64>,
    /// Work changing mail off the UI thread that hasn't finished (bulk actions): no
    /// background snapshot is current meanwhile, as it may have read the mail between
    /// two of its writes.
    local_work: Cell<usize>,
    /// Database reads and writes so far, for tests that check when they happen.
    #[cfg(test)]
    accesses: std::cell::Cell<usize>,
}

impl MailStore {
    /// Opens (or creates) the database at `path` and reads the snapshot and the
    /// rows of `first_list`, what the first frame needs. A database too damaged for
    /// that starts over: with no accounts or folders the app can't start, every time.
    /// `seed` fills an empty database with the sample mail (demos, previews).
    pub(crate) fn open(path: &Path, seed: bool, first_list: &ListRequest) -> (Self, ListRows) {
        let (mut db, mut replaced) =
            storage::Database::open_or_replace_corrupt(path).expect("failed to open mail database");
        let load = |db: &storage::Database| -> rusqlite::Result<_> {
            if seed {
                let mut seed_messages = db_seed::seed_messages();
                if let Some(dir) = std::env::var_os("BGMAIL_SAMPLE_DIR") {
                    seed_messages.extend(db_seed::sample_dir_messages(Path::new(&dir)));
                }
                storage::seed_if_empty(db.conn(), &db_seed::seed_accounts(), &seed_messages)?;
            }
            let accounts = db.list_accounts()?;
            let folders = adapter::folders(db, &accounts)?;
            Ok((accounts, folders, first_list.read(db)?))
        };
        let (accounts, folders, rows) = match load(&db) {
            Err(error) if storage::is_corrupt(&error) => {
                drop(db);
                db =
                    storage::Database::replace_corrupt(path).expect("failed to open mail database");
                replaced = true;
                load(&db).expect("failed to load the new mail database")
            }
            loaded => loaded.expect("failed to load mail"),
        };
        // Junk mutes last as long as the spam they came from.
        if let Err(error) = mail_sync::expire_junk_mutes(&db) {
            eprintln!("BGMail: could not expire Junk mutes: {error}");
        }
        let mut store = Self {
            db,
            path: path.to_path_buf(),
            replaced,
            keychain_profile: OnceCell::new(),
            hidden_accounts: HashSet::new(),
            state: MailState {
                inbox_synced: HashSet::new(),
                accounts,
                folders,
                ..MailState::default()
            },
            signatures: RefCell::new(None),
            reader: Arc::default(),
            changes: Cell::new(0),
            local_work: Cell::new(0),
            #[cfg(test)]
            accesses: std::cell::Cell::new(0),
        };
        store.state.inbox_synced = adapter::inbox_synced(store.db(), &store.state.folders);
        store.state.unsynced_folders = adapter::unsynced_folders(store.db());
        store.refresh_counts();
        store.refresh_unsent();
        store.refresh_senders();
        store.refresh_filters();
        (store, rows)
    }

    /// The connection, counted in tests.
    fn db(&self) -> &storage::Database {
        #[cfg(test)]
        self.accesses.set(self.accesses.get() + 1);
        &self.db
    }

    /// The database file, for work on its own connection off the UI thread (the
    /// sync engine, bulk actions, removing an account).
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the database was damaged and started over when it opened.
    pub(crate) fn was_replaced(&self) -> bool {
        self.replaced
    }

    /// What the windows draw from.
    pub(crate) fn state(&self) -> &MailState {
        &self.state
    }

    // ----- Hidden accounts ------------------------------------------------------

    /// Leaves `account_id` out of the snapshot from the next refresh on (it is being
    /// removed).
    pub(crate) fn hide_account(&mut self, account_id: i64) {
        self.hidden_accounts.insert(account_id);
        self.note_change();
    }

    /// Takes `account_id` back, from the next refresh on, after its removal ended
    /// (gone, or failed and kept).
    pub(crate) fn unhide_account(&mut self, account_id: i64) {
        self.hidden_accounts.remove(&account_id);
        self.note_change();
    }

    /// The accounts being removed.
    pub(crate) fn hidden_accounts(&self) -> &HashSet<i64> {
        &self.hidden_accounts
    }

    /// Marks the mail as changed: a background snapshot whose read started before
    /// now is older than what shows. Refreshes call it themselves.
    fn note_change(&self) {
        self.changes.set(self.changes.get() + 1);
    }

    /// Work that changes mail off the UI thread is starting (a bulk action, whose rows
    /// already left the list): until [`Self::end_local_work`], no background snapshot
    /// is current, as its read may land before, between or after the work's writes.
    pub(crate) fn begin_local_work(&self) {
        self.local_work.set(self.local_work.get() + 1);
        self.note_change();
    }

    /// The work [`Self::begin_local_work`] announced is done (its writes committed).
    pub(crate) fn end_local_work(&self) {
        self.local_work.set(self.local_work.get().saturating_sub(1));
        self.note_change();
    }

    /// Whether work announced by [`Self::begin_local_work`] hasn't ended: nothing read
    /// meanwhile is current, so a background read waits for it.
    pub(crate) fn has_local_work(&self) -> bool {
        self.local_work.get() > 0
    }

    // ----- Refreshes ------------------------------------------------------------

    /// Re-reads the accounts, their folders and which Inboxes and folders are synced:
    /// after the sync engine changes folders, or the user an account.
    pub(crate) fn refresh_accounts(&mut self) {
        let db = self.db();
        // Accounts that can't be read stay as they show (minus those being removed):
        // an empty list would read as every account removed, and a token rotated
        // meanwhile would be dropped instead of kept.
        let accounts = match adapter::accounts(db, &self.hidden_accounts) {
            Ok(accounts) => accounts,
            Err(error) => {
                eprintln!("BGMail: could not read the accounts: {error}");
                let hidden = &self.hidden_accounts;
                self.state
                    .accounts
                    .retain(|account| !hidden.contains(&account.id));
                self.state
                    .folders
                    .retain(|account_id, _| !hidden.contains(account_id));
                self.note_change();
                return;
            }
        };
        // An account whose folders can't be read shows none rather than hiding the rest.
        let folders = accounts
            .iter()
            .map(|account| {
                let folders = db.list_folders(account.id).unwrap_or_default();
                (account.id, adapter::sidebar_ordered(folders))
            })
            .collect();
        let unsynced_folders = adapter::unsynced_folders(db);
        self.state.inbox_synced = adapter::inbox_synced(db, &folders);
        self.state.unsynced_folders = unsynced_folders;
        self.state.accounts = accounts;
        self.state.folders = folders;
        // The filters change with them: renaming a folder rewrites those moving mail
        // to it, and removing an account deletes its own.
        self.refresh_filters();
        self.note_change();
    }

    /// Re-reads the unread badges and the message total: after anything that changes
    /// mail (a sync, an action, marking read on open). Counts that can't be read stay
    /// as they show, rather than every badge reading 0 until the next change.
    pub(crate) fn refresh_counts(&mut self) {
        match adapter::counts(self.db(), &self.state.folders) {
            Ok(counts) => self.take_counts(counts),
            Err(error) => eprintln!("BGMail: could not count the unread mail: {error}"),
        }
        // The list is read with the counts: what changed them may have changed it.
        self.note_change();
    }

    /// Shows `counts`, keeping the message total that shows when theirs couldn't be
    /// read: the status bar would fall back to the list's length.
    fn take_counts(&mut self, mut counts: MailCounts) {
        if counts.messages.is_none() {
            counts.messages = self.state.counts.messages;
        }
        self.state.counts = counts;
    }

    /// Re-reads whether the Inbox of `account_id` was synced to its end: on its
    /// worker's status changes, until it was.
    pub(crate) fn refresh_inbox_synced(&mut self, account_id: i64) {
        if self.state.inbox_synced.contains(&account_id) {
            return;
        }
        let Some(folders) = self.state.folders.get(&account_id) else {
            return;
        };
        let one = std::collections::HashMap::from([(account_id, folders.clone())]);
        let synced = adapter::inbox_synced(self.db(), &one);
        if !synced.is_empty() {
            self.state.inbox_synced.extend(synced);
            self.note_change();
        }
    }

    /// Re-reads the unsent panel; whether it changed.
    pub(crate) fn refresh_unsent(&mut self) -> bool {
        let previous = std::mem::take(&mut self.state.unsent);
        let before = previous.clone();
        self.state.unsent = adapter::unsent(self.db(), &self.hidden_accounts, previous);
        let changed = self.state.unsent != before;
        if changed {
            self.note_change();
        }
        changed
    }

    /// Re-reads the muted / always-notified senders (the sync engine adds Junk mutes)
    /// and those whose images load; whether either changed. A list that can't be read
    /// stays as it was.
    pub(crate) fn refresh_senders(&mut self) -> bool {
        let mut changed = false;
        if let Ok(senders) = self.db().notify_senders() {
            changed |= senders != self.state.notify_senders;
            self.state.notify_senders = senders;
        }
        if let Ok(senders) = self.db().image_senders() {
            let senders: HashSet<String> = senders.into_iter().collect();
            changed |= senders != self.state.image_senders;
            self.state.image_senders = senders;
        }
        changed
    }

    /// Re-reads the filters; ones that can't be read stay as they show (an empty list
    /// would read as every filter deleted).
    fn refresh_filters(&mut self) {
        match self.db().filters() {
            Ok(filters) => self.state.filters = filters,
            Err(error) => eprintln!("BGMail: could not read the filters: {error}"),
        }
    }

    /// What reads a [`Snapshot`] off the UI thread: the accounts being removed, the
    /// unsent list as it is (its subjects are reused) and the connection to read on.
    pub(crate) fn snapshot_reader(&self) -> SnapshotReader {
        SnapshotReader {
            path: self.path.clone(),
            connection: self.reader.clone(),
            hidden: self.hidden_accounts.clone(),
            unsent: self.state.unsent.clone(),
            changes: self.changes.get(),
        }
    }

    /// Whether nothing was refreshed since `snapshot` started being read, and no work
    /// changing mail off the UI thread is unfinished. One that
    /// was is older than what shows (a message the user read or moved meanwhile would
    /// come back unread, or back in the list): it is read again rather than applied.
    pub(crate) fn is_current(&self, snapshot: &Snapshot) -> bool {
        self.unchanged_since(snapshot.changes)
    }

    /// Whether nothing changed since `changes` was taken and no off-thread work is
    /// unfinished.
    fn unchanged_since(&self, changes: u64) -> bool {
        changes == self.changes.get() && self.local_work.get() == 0
    }

    /// Whether a list is better read off the UI thread: with this much mail, finding a
    /// window's rows (one pass over the folder index) takes milliseconds. Smaller
    /// stores read in place, at once.
    pub(crate) fn lists_read_in_background(&self) -> bool {
        self.state
            .counts
            .messages
            .is_some_and(|messages| messages >= BACKGROUND_LIST_MESSAGES)
    }

    /// What reads the rows `request` asks for off the UI thread, on the background
    /// reader's connection.
    pub(crate) fn list_reader(&self, request: ListRequest) -> ListReader {
        ListReader {
            path: self.path.clone(),
            connection: self.reader.clone(),
            request,
            changes: self.changes.get(),
        }
    }

    /// Whether `list` still shows the mail as it is: nothing changed since it started
    /// being read (see [`Self::is_current`]).
    pub(crate) fn list_is_current(&self, list: &ListRead) -> bool {
        self.unchanged_since(list.changes)
    }

    /// Takes in a snapshot read in the background; the list rows it read, if any.
    /// Only for a snapshot still [`Self::is_current`]: hiding an account makes older
    /// ones stale, and its counts would still hold the account's mail. Accounts,
    /// folders and unsent rows are filtered by the hidden set all the same.
    pub(crate) fn apply(&mut self, snapshot: Snapshot) -> Option<ListRows> {
        let Snapshot {
            mut accounts,
            mut folders,
            inbox_synced,
            unsynced_folders,
            counts,
            mut unsent,
            list,
            changes: _,
        } = snapshot;
        let hidden = &self.hidden_accounts;
        accounts.retain(|account| !hidden.contains(&account.id));
        folders.retain(|account_id, _| !hidden.contains(account_id));
        unsent.retain(|item| !hidden.contains(&item.account_id));
        self.state.accounts = accounts;
        self.state.folders = folders;
        self.state.inbox_synced = inbox_synced;
        self.state.unsynced_folders = unsynced_folders;
        self.take_counts(counts);
        self.state.unsent = unsent;
        // What shows is newer now: a list read before it may miss what it brought.
        self.note_change();
        list
    }

    // ----- Queries --------------------------------------------------------------

    /// The rows of a search.
    pub(crate) fn list_messages(
        &self,
        query: &MailListQuery,
    ) -> rusqlite::Result<Vec<MessageListItem>> {
        self.db().list_messages(query)
    }

    /// The messages of conversation `thread_id` of `account_id` that `query` lists
    /// (with `only`); read on the thread index, a few rows.
    pub(crate) fn conversation_ids(
        &self,
        query: &MailListQuery,
        only: Option<storage::ListFlag>,
        account_id: i64,
        thread_id: &str,
    ) -> Vec<i64> {
        self.db()
            .conversation_ids(query, only, account_id, thread_id)
            .unwrap_or_default()
    }

    /// The first unread message of `query` (with `only`) not among `listed` and, with
    /// `after`, below that message in the list's order.
    pub(crate) fn first_unread_besides(
        &self,
        query: &MailListQuery,
        only: Option<storage::ListFlag>,
        listed: &[i64],
        after: Option<i64>,
    ) -> Option<i64> {
        self.db()
            .first_unread_besides(query, only, listed, after)
            .ok()
            .flatten()
    }

    /// How many messages `query` lists, counted on the folder index.
    pub(crate) fn message_count(&self, query: &MailListQuery) -> usize {
        self.db().message_count_for_query(query).unwrap_or(0)
    }

    /// Whether `query` lists any message (with `only` when given).
    pub(crate) fn has_messages(
        &self,
        query: &MailListQuery,
        only: Option<storage::ListFlag>,
    ) -> bool {
        self.db().has_messages(query, only).unwrap_or(false)
    }

    /// The rows of a mailbox that `request` asks for.
    pub(crate) fn list_rows(&self, request: &ListRequest) -> rusqlite::Result<ListRows> {
        request.read_alone(self.db())
    }

    /// The rows of messages `ids` (the servers' search results).
    pub(crate) fn messages_by_id(&self, ids: &[i64]) -> rusqlite::Result<Vec<MessageListItem>> {
        self.db().messages_by_id(ids)
    }

    /// One message, for the reader; `None` when it is gone or can't be read.
    pub(crate) fn message(&self, id: i64) -> Option<MessageDetail> {
        self.db().get_message(id).ok().flatten()
    }

    /// The attachment chips of `detail` (see [`adapter::visible_attachments`]).
    pub(crate) fn attachments(
        &self,
        detail: Option<&MessageDetail>,
    ) -> Vec<storage::AttachmentRow> {
        adapter::visible_attachments(self.db(), detail)
    }

    /// A message's headers, raw; `None` when not here.
    pub(crate) fn message_head(&self, id: i64) -> Option<Vec<u8>> {
        self.db().message_head(id).ok().flatten()
    }

    /// A message's whole source; `None` until its body is downloaded.
    pub(crate) fn message_raw(&self, id: i64) -> Option<Vec<u8>> {
        self.db().message_raw(id).ok().flatten()
    }

    /// The conversation of message `id`, oldest first, from every folder.
    pub(crate) fn conversation(&self, id: i64) -> Vec<MessageListItem> {
        self.db().conversation(id).unwrap_or_default()
    }

    /// The account and the folders of message `id`, to undo a move.
    pub(crate) fn message_place(&self, id: i64) -> Option<(i64, Vec<String>)> {
        self.db().message_place(id).ok().flatten()
    }

    /// Whether message `id` is in a Trash (`Err` when it can't be told).
    pub(crate) fn message_is_in_trash(&self, id: i64) -> rusqlite::Result<bool> {
        self.db().message_is_in_trash(id)
    }

    /// One account as stored (hidden or not).
    pub(crate) fn account(&self, id: i64) -> Option<storage::Account> {
        self.db().get_account(id).ok().flatten()
    }

    /// The people the user wrote to or heard from, for the recipient fields.
    pub(crate) fn contacts(&self) -> Vec<Contact> {
        self.db().list_contacts().unwrap_or_default()
    }

    /// The hierarchy delimiters an account's server uses.
    pub(crate) fn account_delimiters(&self, account_id: i64) -> Vec<String> {
        self.db().account_delimiters(account_id).unwrap_or_default()
    }

    /// Whether no folder change of the account waits in the queue (and the queue
    /// could be read): a folder missing now isn't on its way.
    pub(crate) fn folders_settled(&self, account_id: i64) -> bool {
        self.db().pending_ops(account_id).is_ok_and(|ops| {
            !ops.iter()
                .any(|op| op.kind == mail_sync::plan::FOLDER_OP_KIND)
        })
    }

    /// The account's key in the keychain. `None` when the profile can't be read: the
    /// key without it may be another profile's.
    pub(crate) fn secret_key(&self, config: &AccountConfig) -> Option<String> {
        if let Some(profile) = self.keychain_profile.get() {
            return Some(config.secret_key(profile));
        }
        match self.db().keychain_profile() {
            Ok(profile) => Some(config.secret_key(self.keychain_profile.get_or_init(|| profile))),
            Err(error) => {
                eprintln!("BGMail: could not read the keychain profile: {error}");
                None
            }
        }
    }

    /// Whether an account still in the database (hidden ones too) uses the secret of
    /// `config`. When that can't be told, it does: a secret is never deleted on a guess.
    pub(crate) fn secret_in_use(&self, config: &AccountConfig) -> bool {
        self.db().list_accounts().map_or(true, |accounts| {
            accounts.iter().any(|account| {
                AccountConfig::from_json(&account.config_json)
                    .is_some_and(|other| other.secret_key("") == config.secret_key(""))
            })
        })
    }

    /// One outgoing message; `None` once it is gone.
    pub(crate) fn outgoing(&self, id: i64) -> Option<OutgoingRow> {
        self.db().outgoing(id).ok().flatten()
    }

    /// [`Self::outgoing`], telling a failed read apart.
    pub(crate) fn try_outgoing(&self, id: i64) -> rusqlite::Result<Option<OutgoingRow>> {
        self.db().outgoing(id)
    }

    /// An account's outgoing mail due by `until`.
    pub(crate) fn due_outgoing(&self, account_id: i64, until: i64) -> Vec<OutgoingRow> {
        self.db()
            .due_outgoing(account_id, until)
            .unwrap_or_default()
    }

    /// The signatures, with the edits `pending` still has to write in place of their
    /// rows. Read once (see the field), then kept current by the commands.
    pub(crate) fn signatures(
        &self,
        pending: impl Fn(i64) -> Option<SignatureEntry>,
    ) -> Vec<SignatureEntry> {
        if let Some(cached) = self.signatures.borrow().as_ref() {
            return cached.clone();
        }
        match self.db().list_signatures() {
            Ok(rows) => {
                let entries: Vec<SignatureEntry> = rows
                    .iter()
                    .map(|row| pending(row.id).unwrap_or_else(|| SignatureEntry::from_row(row)))
                    .collect();
                *self.signatures.borrow_mut() = Some(entries.clone());
                entries
            }
            // Not kept: the next call reads again, so one failed read doesn't hide
            // them for the session.
            Err(error) => {
                eprintln!("BGMail: could not read the signatures: {error}");
                Vec::new()
            }
        }
    }

    // ----- Commands -------------------------------------------------------------

    /// The connection, for a change: what shows may now differ from what a
    /// background snapshot read before it holds, so the change is marked
    /// ([`Self::is_current`]). Every command writes through this, never through
    /// [`Self::db`].
    fn write(&self) -> &storage::Database {
        self.note_change();
        self.db()
    }

    /// Runs a change to message `id`; the caller hands its server work to the worker
    /// and refreshes what it shows.
    pub(crate) fn apply_to_message<C>(&self, id: i64, command: C) -> rusqlite::Result<ActionOutcome>
    where
        C: FnOnce(&storage::Database, i64) -> rusqlite::Result<ActionOutcome>,
    {
        command(self.write(), id)
    }

    /// Saves a draft (`existing` replaced); its id and what the server needs.
    pub(crate) fn save_draft(
        &self,
        account_id: i64,
        existing: Option<i64>,
        raw: &[u8],
    ) -> rusqlite::Result<(i64, ActionOutcome)> {
        mail_sync::drafts::save_draft(self.write(), account_id, existing, raw)
    }

    /// Deletes a draft.
    pub(crate) fn discard_draft(&self, id: i64) -> rusqlite::Result<ActionOutcome> {
        mail_sync::drafts::discard_draft(self.write(), id)
    }

    /// Queues a message to send; `replaces` an unsent one in the same step, which
    /// gives `Ok(None)` when that one is already going out.
    pub(crate) fn enqueue_outgoing(
        &self,
        message: &NewOutgoing<'_>,
        replaces: Option<i64>,
    ) -> rusqlite::Result<Option<i64>> {
        match replaces {
            Some(id) => self.write().replace_outgoing(id, message),
            None => self.write().enqueue_outgoing_at(message).map(Some),
        }
    }

    /// Stops the retries of an outgoing message; whether it was still waiting.
    pub(crate) fn stop_outgoing(&self, id: i64) -> rusqlite::Result<bool> {
        self.write().stop_outgoing(id)
    }

    /// Sends a held or scheduled message at `now`; whether it was still waiting.
    pub(crate) fn release_outgoing(&self, id: i64, now: i64) -> rusqlite::Result<bool> {
        self.write().release_outgoing(id, now)
    }

    /// Puts a stopped message back in the queue; whether it was stopped.
    pub(crate) fn retry_outgoing(&self, id: i64) -> rusqlite::Result<bool> {
        self.write().retry_outgoing(id)
    }

    /// Deletes an outgoing message; `false` while it is being sent.
    pub(crate) fn delete_outgoing(&self, id: i64) -> rusqlite::Result<bool> {
        self.write().delete_outgoing(id)
    }

    /// Records whom the user wrote to (contacts, and Junk no longer mutes them), and
    /// re-reads the senders.
    pub(crate) fn record_written_to(&mut self, recipients: &[String]) -> rusqlite::Result<()> {
        let recorded = self.write().record_written_to(recipients);
        self.refresh_senders();
        recorded
    }

    /// Renames an account and its sender, sets its aliases, and refreshes the accounts.
    pub(crate) fn set_account_names(
        &mut self,
        account_id: i64,
        name: &str,
        sender_name: &str,
        aliases: &str,
    ) -> rusqlite::Result<()> {
        let db = self.write();
        db.set_account_names(account_id, name, sender_name)
            .and_then(|()| db.set_account_aliases(account_id, aliases))?;
        self.refresh_accounts();
        Ok(())
    }

    /// Adds an account (with local folders when its mail is downloaded by POP3) and
    /// refreshes the accounts; its id.
    pub(crate) fn create_account(
        &mut self,
        name: &str,
        sender_name: &str,
        provider: &str,
        config: &AccountConfig,
    ) -> rusqlite::Result<i64> {
        let db = self.write();
        let account_id = db.create_account(name, &config.email, provider, &config.to_json())?;
        db.set_account_names(account_id, name, sender_name)?;
        if config.uses_pop3() {
            db.create_local_folders(account_id)?;
        }
        self.refresh_accounts();
        Ok(account_id)
    }

    /// Sets the signatures an account's new mail and replies start with, and
    /// refreshes the accounts.
    pub(crate) fn set_account_signatures(
        &mut self,
        account_id: i64,
        new_mail: Option<i64>,
        replies: Option<i64>,
    ) -> rusqlite::Result<()> {
        let set = self
            .write()
            .set_account_signatures(account_id, new_mail, replies);
        self.refresh_accounts();
        set
    }

    /// Mutes, always notifies or (`None`) forgets a sender, and re-reads the senders.
    pub(crate) fn set_sender_rule(
        &mut self,
        email: &str,
        rule: Option<SenderRule>,
    ) -> rusqlite::Result<()> {
        let saved = self.write().set_sender_rule(email, rule);
        self.refresh_senders();
        saved
    }

    /// Always loads, or stops loading, the remote images of `email`.
    pub(crate) fn set_image_sender(&mut self, email: &str, allowed: bool) -> rusqlite::Result<()> {
        self.write().set_image_sender(email, allowed)?;
        match self.db().image_senders() {
            Ok(senders) => self.state.image_senders = senders.into_iter().collect(),
            // Saved all the same: what shows follows the change, as the database does.
            Err(_) => {
                let email = email.trim().to_lowercase();
                if allowed {
                    self.state.image_senders.insert(email);
                } else {
                    self.state.image_senders.remove(&email);
                }
            }
        }
        Ok(())
    }

    /// Adds or replaces a filter.
    pub(crate) fn save_filter(&mut self, filter: &MailFilter) -> rusqlite::Result<()> {
        let saved = self.write().save_filter(filter).map(|_| ());
        self.refresh_filters();
        saved
    }

    /// Deletes a filter.
    pub(crate) fn delete_filter(&mut self, id: i64) -> rusqlite::Result<()> {
        let deleted = self.write().delete_filter(id);
        self.refresh_filters();
        deleted
    }

    /// Adds a signature named `name` holding `document`.
    pub(crate) fn create_signature(
        &mut self,
        name: &str,
        document: &RichDocument,
    ) -> rusqlite::Result<i64> {
        let id = self
            .write()
            .create_signature(name, &signatures::document_json(document))?;
        if let Some(cached) = self.signatures.get_mut() {
            cached.push(SignatureEntry {
                id,
                name: name.to_string(),
                document: document.clone(),
            });
        }
        Ok(id)
    }

    /// Takes an edit of a signature into the kept list, before it is written.
    pub(crate) fn signature_edited(&mut self, entry: SignatureEntry) {
        if let Some(cached) = self.signatures.get_mut() {
            match cached.iter_mut().find(|known| known.id == entry.id) {
                Some(known) => *known = entry,
                None => cached.push(entry),
            }
        }
    }

    /// Writes a signature (`json` from [`signatures::document_json`]).
    pub(crate) fn write_signature(&self, id: i64, name: &str, json: &str) -> rusqlite::Result<()> {
        self.write().update_signature(id, name, json)
    }

    /// Deletes a signature.
    pub(crate) fn delete_signature(&mut self, id: i64) -> rusqlite::Result<()> {
        let deleted = self.write().delete_signature(id);
        if let Some(cached) = self.signatures.get_mut() {
            cached.retain(|entry| entry.id != id);
        }
        deleted
    }

    /// Whether a folder (or one under it) is a system folder, which can't be renamed
    /// or deleted.
    pub(crate) fn holds_system_folder(&self, account_id: i64, path: &str) -> bool {
        mail_sync::actions::holds_system_folder(self.db(), account_id, path).unwrap_or(false)
    }

    /// Creates folder `name` under `parent` (top level when `None`).
    pub(crate) fn create_folder(
        &self,
        account_id: i64,
        parent: Option<&str>,
        name: &str,
    ) -> rusqlite::Result<ActionOutcome> {
        mail_sync::actions::create_folder(self.write(), account_id, parent, name)
    }

    /// Renames folder `path` to `name`.
    pub(crate) fn rename_folder(
        &self,
        account_id: i64,
        path: &str,
        name: &str,
    ) -> rusqlite::Result<ActionOutcome> {
        mail_sync::actions::rename_folder(self.write(), account_id, path, name)
    }

    /// Deletes folder `path` (its mail goes to the Trash).
    pub(crate) fn delete_folder(
        &self,
        account_id: i64,
        path: &str,
    ) -> rusqlite::Result<ActionOutcome> {
        mail_sync::actions::delete_folder(self.write(), account_id, path)
    }

    /// The connection itself, for tests that set up or check rows.
    #[cfg(test)]
    pub(crate) fn database(&self) -> &storage::Database {
        &self.db
    }

    /// Drops the kept signatures, as a failed read leaves them.
    #[cfg(test)]
    pub(crate) fn forget_signatures(&mut self) {
        self.signatures.get_mut().take();
    }

    /// The snapshot, for tests that set it up.
    #[cfg(test)]
    pub(crate) fn state_mut(&mut self) -> &mut MailState {
        &mut self.state
    }

    /// How many times the database was used so far.
    #[cfg(test)]
    pub(crate) fn accesses(&self) -> usize {
        self.accesses.get()
    }
}

/// Everything a sync reload shows, read at once off the UI thread.
pub(crate) struct Snapshot {
    accounts: Vec<storage::Account>,
    folders: HashMap<i64, Vec<storage::Folder>>,
    inbox_synced: HashSet<i64>,
    unsynced_folders: HashSet<i64>,
    counts: MailCounts,
    unsent: Vec<UnsentItem>,
    /// The rows of the list asked for.
    list: Option<ListRows>,
    /// [`MailStore::changes`] when the read started.
    changes: u64,
}

/// Reads a [`Snapshot`] on a thread of its own: the counts and a large store's list
/// take milliseconds, which the UI thread can't spare while the user scrolls and the
/// sync engine keeps changing mail.
pub(crate) struct SnapshotReader {
    path: PathBuf,
    /// Kept between reads: opening one runs the migration check, which writes.
    connection: Arc<Mutex<Option<storage::Database>>>,
    hidden: HashSet<i64>,
    unsent: Vec<UnsentItem>,
    changes: u64,
}

/// With this many messages in the store, lists are read off the UI thread
/// ([`MailStore::lists_read_in_background`]): measured on 112 000 messages, a window
/// of any folder takes about 6 ms (the pass over the folder index); below this, well
/// under one.
pub(crate) const BACKGROUND_LIST_MESSAGES: usize = 10_000;

/// Runs `read` on the background reader's connection, opening it the first time.
fn with_reader<T>(
    path: &Path,
    connection: &Mutex<Option<storage::Database>>,
    read: impl FnOnce(&storage::Database) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    // A read that panicked left nothing half-done: the connection is still good.
    let mut connection = connection
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db = match connection.as_mut() {
        Some(db) => db,
        None => connection.insert(storage::Database::open(path)?),
    };
    read(db)
}

/// What the list holds of a mailbox: never the whole of it (a folder can hold tens of
/// thousands of messages), but its newest `limit` rows, which grow as the user
/// scrolls toward their end (user decision).
#[derive(Debug, Clone)]
pub(crate) struct ListRequest {
    pub query: MailListQuery,
    pub limit: usize,
    /// The list's filter, read in SQL so that a narrowed window still fills.
    pub only: Option<storage::ListFlag>,
    /// Messages listed whatever the filter and the limit: what is selected stays.
    pub keep: Vec<i64>,
}

impl ListRequest {
    /// Whether `other` asks for the same rows. What is kept doesn't count: it only
    /// follows the selection, and the list drops what it no longer needs to keep.
    pub(crate) fn same_rows(&self, other: &ListRequest) -> bool {
        self.query == other.query && self.limit == other.limit && self.only == other.only
    }

    /// Reads its rows; a window they fill also counts what the mailbox holds, which
    /// tells whether more rows follow.
    fn read(&self, db: &storage::Database) -> rusqlite::Result<ListRows> {
        // Read before the rows: mail stored between the two shows but isn't taken,
        // rather than taken without showing.
        let newest = db.newest_message_id().ok();
        let window = storage::ListWindow {
            limit: self.limit,
            only: self.only,
            keep: self.keep.clone(),
        };
        let rows = db.list_window(&self.query, &window)?;
        let total = if rows.len() >= self.limit {
            // Rows kept whatever the filter are listed but not in its count: counted
            // too, or they would stand in for filtered rows still to read.
            let kept_outside = self.only.map_or(0, |flag| {
                rows.iter().filter(|row| !has_flag(row, flag)).count()
            });
            Some(db.count_messages(&self.query, self.only)? + kept_outside)
        } else {
            None
        };
        Ok(ListRows {
            rows,
            total,
            newest,
        })
    }

    /// [`Self::read`] in a read transaction of its own: the sync engine writes on other
    /// connections, and a total counted after it deleted mail the rows hold would say
    /// nothing follows them. A snapshot reads within its own transaction instead.
    fn read_alone(&self, db: &storage::Database) -> rusqlite::Result<ListRows> {
        let read = db.conn().unchecked_transaction()?;
        let rows = self.read(db)?;
        read.commit()?;
        Ok(rows)
    }
}

/// Whether `row` has the flag a list can be narrowed to.
fn has_flag(row: &MessageListItem, flag: storage::ListFlag) -> bool {
    match flag {
        storage::ListFlag::Unread => row.unread,
        storage::ListFlag::Starred => row.starred,
        storage::ListFlag::Attachment => row.has_attachment,
    }
}

/// The rows a [`ListRequest`] read.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ListRows {
    pub rows: Vec<MessageListItem>,
    /// What the mailbox holds (as filtered), counted when the rows fill the window;
    /// `None` when they are all it holds.
    pub total: Option<usize>,
    /// The newest message stored when they were read (`None` when it couldn't be
    /// read, or for a search): Select All takes no mail stored after, which the list
    /// never showed.
    pub newest: Option<i64>,
}

impl ListRows {
    /// Whether the mailbox holds rows past these.
    pub(crate) fn has_more(&self) -> bool {
        self.total.is_some_and(|total| total > self.rows.len())
    }
}

/// Reads the rows of one mailbox off the UI thread.
pub(crate) struct ListReader {
    path: PathBuf,
    connection: Arc<Mutex<Option<storage::Database>>>,
    request: ListRequest,
    changes: u64,
}

impl ListReader {
    /// Reads the rows. Blocking.
    pub(crate) fn read(self) -> rusqlite::Result<ListRead> {
        let rows = with_reader(&self.path, &self.connection, |db| {
            self.request.read_alone(db)
        })?;
        Ok(ListRead {
            request: self.request,
            rows,
            changes: self.changes,
        })
    }
}

/// The rows a [`ListReader`] read.
pub(crate) struct ListRead {
    /// What they were read for.
    pub request: ListRequest,
    pub rows: ListRows,
    /// [`MailStore::changes`] when the read started.
    changes: u64,
}

impl SnapshotReader {
    /// Reads the snapshot, with the rows of `list` when given. Blocking.
    pub(crate) fn read(self, list: Option<&ListRequest>) -> rusqlite::Result<Snapshot> {
        with_reader(&self.path, &self.connection, |db| {
            Self::read_on(db, self.hidden, self.unsent, self.changes, list)
        })
    }

    fn read_on(
        db: &storage::Database,
        hidden: HashSet<i64>,
        unsent: Vec<UnsentItem>,
        changes: u64,
        list: Option<&ListRequest>,
    ) -> rusqlite::Result<Snapshot> {
        // One read transaction: the sync engine writes between these reads, and the
        // badges, the folders and the rows must show the same moment of the mail.
        let read = db.conn().unchecked_transaction()?;
        let accounts = adapter::accounts(db, &hidden)?;
        let folders = adapter::folders(db, &accounts)?;
        let snapshot = Snapshot {
            inbox_synced: adapter::inbox_synced(db, &folders),
            unsynced_folders: adapter::unsynced_folders(db),
            counts: adapter::counts(db, &folders)?,
            unsent: adapter::unsent(db, &hidden, unsent),
            list: list.map(|request| request.read(db)).transpose()?,
            accounts,
            folders,
            changes,
        };
        read.commit()?;
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::GlobalMailbox;
    use storage::system;

    fn inbox() -> MailListQuery {
        MailListQuery::GlobalSystemFolder(system::INBOX.into())
    }

    /// The unified Inbox, as many of its rows as `limit`.
    fn inbox_list(limit: usize) -> ListRequest {
        ListRequest {
            query: inbox(),
            limit,
            only: None,
            keep: Vec::new(),
        }
    }

    /// A store on the sample mail, in a directory of its own.
    fn sample_store() -> (tempfile::TempDir, MailStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (store, rows) = MailStore::open(&dir.path().join("mail.db"), true, &inbox_list(100));
        assert!(!rows.rows.is_empty(), "the first list comes with it");
        (dir, store)
    }

    #[test]
    fn opening_reads_what_the_first_frame_needs() {
        let (_dir, store) = sample_store();
        let state = store.state();
        assert!(!state.accounts.is_empty());
        for account in &state.accounts {
            assert!(state.folders.contains_key(&account.id));
        }
        assert!(state.counts.messages.is_some_and(|total| total > 0));
        assert!(!store.was_replaced());
    }

    #[test]
    fn reading_the_state_uses_no_database_and_queries_do() {
        let (_dir, store) = sample_store();
        let before = store.accesses();
        let _ = store.state().counts.global_unread(GlobalMailbox::Inbox);
        let _ = store.state().accounts.len();
        assert_eq!(store.accesses(), before);
        let _ = store.message(1);
        assert_eq!(store.accesses(), before + 1);
    }

    #[test]
    fn a_background_snapshot_reads_what_the_refreshes_do() {
        let (_dir, mut store) = sample_store();
        let rows = store
            .snapshot_reader()
            .read(Some(&inbox_list(100)))
            .map(|snapshot| store.apply(snapshot))
            .unwrap()
            .expect("the rows asked for");
        assert_eq!(rows.rows, store.list_messages(&inbox()).unwrap());
        let counts = std::mem::take(&mut store.state_mut().counts);
        let accounts = store.state().accounts.clone();
        store.refresh_counts();
        store.refresh_accounts();
        assert_eq!(store.state().counts, counts);
        assert_eq!(store.state().accounts, accounts);
        let without_list = store.snapshot_reader().read(None).unwrap();
        assert!(store.apply(without_list).is_none());
    }

    #[test]
    fn a_snapshot_read_before_a_refresh_is_not_current() {
        let (_dir, mut store) = sample_store();
        let snapshot = store.snapshot_reader().read(None).unwrap();
        assert!(store.is_current(&snapshot));
        // Reading what is already known changes nothing.
        assert!(!store.refresh_unsent());
        assert!(store.is_current(&snapshot));
        // The user marked something read: the counts and the list were read again.
        store.refresh_counts();
        assert!(!store.is_current(&snapshot));
        let snapshot = store.snapshot_reader().read(None).unwrap();
        store.hide_account(store.state().accounts[0].id);
        assert!(!store.is_current(&snapshot));
        // Mail changed off the UI thread (a bulk action): nothing read before it ends
        // is current, even a read that started while it ran.
        let before = store.snapshot_reader().read(None).unwrap();
        assert!(!store.has_local_work());
        store.begin_local_work();
        assert!(store.has_local_work());
        assert!(!store.is_current(&before));
        let during = store.snapshot_reader().read(None).unwrap();
        assert!(
            !store.is_current(&during),
            "the work may write after this read"
        );
        store.end_local_work();
        assert!(!store.has_local_work());
        assert!(!store.is_current(&during));
        let after = store.snapshot_reader().read(None).unwrap();
        assert!(store.is_current(&after));
    }

    /// Saving or discarding a draft changes what Drafts lists: a snapshot read before
    /// would show the list as it was.
    #[test]
    fn a_snapshot_read_before_a_command_is_not_current() {
        let (_dir, store) = sample_store();
        let account = store.state().accounts[0].id;
        let raw = b"From: me@x.test\r\nSubject: Draft\r\n\r\nBody\r\n";
        let before = store.snapshot_reader().read(None).unwrap();
        let (id, _) = store.save_draft(account, None, raw).unwrap();
        assert!(
            !store.is_current(&before),
            "the new draft is missing from it"
        );
        let before = store.snapshot_reader().read(None).unwrap();
        store.discard_draft(id).unwrap();
        assert!(
            !store.is_current(&before),
            "the discarded draft is still in it"
        );
        // The unsent panel is in snapshots too: every command marks its change, not
        // only those that refresh something.
        let recipients = vec!["you@x.test".to_string()];
        let message = NewOutgoing {
            account_id: account,
            sender: "me@x.test",
            recipients: &recipients,
            raw,
            message_id_hdr: None,
            send_at: 0,
        };
        let before = store.snapshot_reader().read(None).unwrap();
        let queued = store.enqueue_outgoing(&message, None).unwrap().unwrap();
        assert!(!store.is_current(&before), "the queued message is missing");
        let before = store.snapshot_reader().read(None).unwrap();
        store.stop_outgoing(queued).unwrap();
        assert!(
            !store.is_current(&before),
            "the stopped message shows queued"
        );
        // Reading changes nothing.
        let before = store.snapshot_reader().read(None).unwrap();
        store.outgoing(queued);
        store.holds_system_folder(account, "INBOX");
        assert!(store.is_current(&before));
    }

    #[test]
    fn a_list_read_off_the_ui_thread_is_current_until_the_mail_changes() {
        let (_dir, mut store) = sample_store();
        assert!(!store.lists_read_in_background(), "the sample is small");
        store.state_mut().counts.messages = Some(BACKGROUND_LIST_MESSAGES);
        assert!(store.lists_read_in_background());

        let read = store.list_reader(inbox_list(100)).read().unwrap();
        assert_eq!(read.rows.rows, store.list_messages(&inbox()).unwrap());
        assert!(read.request.same_rows(&inbox_list(100)));
        assert!(store.list_is_current(&read));
        // The user marked something read meanwhile: it shows as it was.
        store.refresh_counts();
        assert!(!store.list_is_current(&read));
        // So does a sync reload that came in meanwhile.
        let read = store.list_reader(inbox_list(100)).read().unwrap();
        let snapshot = store.snapshot_reader().read(None).unwrap();
        store.apply(snapshot);
        assert!(!store.list_is_current(&read));
    }

    /// A list holds the newest rows of a mailbox, as many as it asks for; one that
    /// fills them may not hold all there is.
    #[test]
    fn a_list_holds_as_many_rows_as_it_asks_for() {
        let (_dir, store) = sample_store();
        let all = store.list_messages(&inbox()).unwrap();
        assert!(all.len() > 2, "the sample's Inbox");
        let two = inbox_list(2);
        let rows = store.list_rows(&two).unwrap();
        assert_eq!(rows.rows, all[..2]);
        assert_eq!(rows.total, Some(all.len()), "a full window counts the rest");
        assert!(rows.has_more());
        let exact = store.list_rows(&inbox_list(all.len())).unwrap();
        assert_eq!(exact.total, Some(all.len()));
        assert!(!exact.has_more(), "full, but nothing past it");
        let whole = store.list_rows(&inbox_list(all.len() + 1)).unwrap();
        assert_eq!(whole.total, None);
        assert!(!whole.has_more());
        let unread = ListRequest {
            only: Some(storage::ListFlag::Unread),
            ..inbox_list(100)
        };
        let unread_rows = store.list_rows(&unread).unwrap().rows;
        assert!(unread_rows.iter().all(|row| row.unread));
        assert_eq!(
            unread_rows.len(),
            all.iter().filter(|row| row.unread).count()
        );
    }

    /// Rows come with the newest message stored when they were read: what Select All
    /// stops at.
    #[test]
    fn rows_know_the_newest_mail_when_they_were_read() {
        let (_dir, store) = sample_store();
        let newest = store.database().newest_message_id().unwrap();
        assert_eq!(
            store.list_rows(&inbox_list(2)).unwrap().newest,
            Some(newest)
        );
        let read = store.list_reader(inbox_list(2)).read().unwrap();
        assert_eq!(read.rows.newest, Some(newest));
    }

    /// A row kept outside the filter (the open message, read since) doesn't stand in
    /// for a filtered row the window hasn't read yet.
    #[test]
    fn a_row_kept_outside_the_filter_leaves_more_to_read() {
        let (_dir, store) = sample_store();
        let all = store.list_messages(&inbox()).unwrap();
        let unread = all.iter().filter(|row| row.unread).count();
        assert!(unread >= 2, "the sample's unread Inbox");
        let read = all
            .iter()
            .find(|row| !row.unread)
            .expect("a read message")
            .id;
        let request = ListRequest {
            only: Some(storage::ListFlag::Unread),
            keep: vec![read],
            ..inbox_list(unread - 1)
        };
        let rows = store.list_rows(&request).unwrap();
        assert_eq!(rows.rows.len(), unread, "the window, and the kept row");
        assert!(rows.has_more(), "one unread row is still to read");
        let whole = store
            .list_rows(&ListRequest {
                limit: unread,
                ..request
            })
            .unwrap();
        assert!(!whole.has_more());
    }

    /// A sender saved but not read back still shows as saved: the database has it.
    #[test]
    fn an_image_sender_saved_shows_though_it_cant_be_read_back() {
        let (_dir, mut store) = sample_store();
        // Writes still reach the table; reading it back fails (an email that isn't text).
        store
            .database()
            .conn()
            .execute("INSERT INTO image_senders (email) VALUES (x'00')", [])
            .unwrap();
        assert!(store.database().image_senders().is_err());
        store.set_image_sender(" News@Shop.test ", true).unwrap();
        assert!(store.state().image_senders.contains("news@shop.test"));
        store.set_image_sender("news@shop.test", false).unwrap();
        assert!(!store.state().image_senders.contains("news@shop.test"));
    }

    /// What a folder's menu asks of it: how many messages it lists, whether any.
    #[test]
    fn a_folder_counts_and_holds_what_it_lists() {
        let (_dir, store) = sample_store();
        let all = store.list_messages(&inbox()).unwrap();
        assert_eq!(store.message_count(&inbox()), all.len());
        assert!(store.has_messages(&inbox(), None));
        assert_eq!(
            store.has_messages(&inbox(), Some(storage::ListFlag::Unread)),
            all.iter().any(|row| row.unread)
        );
        let none = MailListQuery::GlobalSystemFolder("sys:nowhere".into());
        assert_eq!(store.message_count(&none), 0);
        assert!(!store.has_messages(&none, None));
    }

    /// Requests for the same rows are the same whatever they keep: that follows the
    /// selection.
    #[test]
    fn what_a_list_keeps_doesnt_make_it_another() {
        let keeping = ListRequest {
            keep: vec![1, 2],
            ..inbox_list(100)
        };
        assert!(keeping.same_rows(&inbox_list(100)));
        assert!(!inbox_list(200).same_rows(&inbox_list(100)));
        let unread = ListRequest {
            only: Some(storage::ListFlag::Unread),
            ..inbox_list(100)
        };
        assert!(!unread.same_rows(&inbox_list(100)));
        let sent = ListRequest {
            query: MailListQuery::GlobalSystemFolder(system::SENT.into()),
            ..inbox_list(100)
        };
        assert!(!sent.same_rows(&inbox_list(100)));
    }

    #[test]
    fn hidden_accounts_stay_out_of_refreshes_and_snapshots() {
        let (_dir, mut store) = sample_store();
        let account = store.state().accounts[0].id;
        let shown = |store: &MailStore| {
            store.state().accounts.iter().any(|a| a.id == account)
                || store.state().folders.contains_key(&account)
        };
        // Read before the account was hidden, applied after.
        let snapshot = store.snapshot_reader().read(None).unwrap();
        store.hide_account(account);
        store.apply(snapshot);
        assert!(!shown(&store));
        store.refresh_accounts();
        assert!(!shown(&store));
        assert!(store.hidden_accounts().contains(&account));
        store.unhide_account(account);
        store.refresh_accounts();
        assert!(shown(&store));
    }

    #[test]
    fn accounts_that_cant_be_read_stay_as_they_show() {
        let (_dir, mut store) = sample_store();
        let accounts = store.state().accounts.clone();
        assert!(accounts.len() > 1, "the sample has several accounts");
        store
            .database()
            .conn()
            .execute_batch("ALTER TABLE accounts RENAME TO accounts_gone;")
            .unwrap();
        store.refresh_accounts();
        assert_eq!(store.state().accounts, accounts);
        // One being removed still leaves.
        let hidden = accounts[0].id;
        store.hide_account(hidden);
        store.refresh_accounts();
        assert!(store.state().accounts.iter().all(|a| a.id != hidden));
        assert!(!store.state().folders.contains_key(&hidden));
        assert_eq!(store.state().accounts.len(), accounts.len() - 1);
    }

    #[test]
    fn an_account_being_removed_leaves_the_unified_badges() {
        let (_dir, mut store) = sample_store();
        let inbox_of = |store: &MailStore, account: i64| {
            store.state().counts.folder_unread(account, system::INBOX)
        };
        let account = store
            .state()
            .accounts
            .iter()
            .map(|account| account.id)
            .find(|account| inbox_of(&store, *account) > 0)
            .expect("an account with unread mail");
        let unread = inbox_of(&store, account);
        let total = store.state().counts.global_unread(GlobalMailbox::Inbox);
        store.hide_account(account);
        store.refresh_accounts();
        store.refresh_counts();
        assert_eq!(
            store.state().counts.global_unread(GlobalMailbox::Inbox),
            total - unread
        );
    }

    #[test]
    fn commands_keep_the_snapshot_current() {
        let (_dir, mut store) = sample_store();
        let filter = MailFilter {
            from: "news@x.test".into(),
            mark_read: true,
            ..Default::default()
        };
        store.save_filter(&filter).unwrap();
        assert_eq!(store.state().filters.len(), 1);
        let id = store.state().filters[0].id;
        store.delete_filter(id).unwrap();
        assert!(store.state().filters.is_empty());

        store
            .set_sender_rule("loud@x.test", Some(SenderRule::Muted))
            .unwrap();
        assert!(store
            .state()
            .notify_senders
            .iter()
            .any(|sender| sender.email == "loud@x.test"));
        store.set_image_sender("Pics@X.test", true).unwrap();
        assert!(store.state().image_senders.contains("pics@x.test"));
        assert!(!store.refresh_senders(), "already current");
    }

    /// Renaming a folder rewrites the filters that move mail to it, and removing an
    /// account deletes its filters, both in the database: refreshing the accounts
    /// reads them again. A read that fails keeps them.
    #[test]
    fn filters_follow_folder_and_account_changes() {
        let (_dir, mut store) = sample_store();
        let account = store.state().accounts[0].id;
        let old = storage::user_folder_path("Old");
        let folder = store
            .database()
            .upsert_remote_folder(account, &old, "Old", "Old", None)
            .unwrap();
        store
            .save_filter(&MailFilter {
                account_id: Some(account),
                from: "news@x.test".into(),
                move_to: Some(old),
                ..Default::default()
            })
            .unwrap();
        store
            .database()
            .rename_folders(account, &[(folder, "New".into(), Some("New".into()))])
            .unwrap();
        store.refresh_accounts();
        assert_eq!(
            store.state().filters[0].move_to,
            Some(storage::user_folder_path("New"))
        );

        store
            .database()
            .conn()
            .execute_batch("ALTER TABLE filters RENAME TO filters_gone;")
            .unwrap();
        store.refresh_accounts();
        assert_eq!(store.state().filters.len(), 1, "kept on a failed read");
        store
            .database()
            .conn()
            .execute_batch("ALTER TABLE filters_gone RENAME TO filters;")
            .unwrap();

        store.database().delete_account(account).unwrap();
        store.refresh_accounts();
        assert!(store.state().filters.is_empty(), "gone with the account");
    }

    /// Counts that can't be read stay as they show, rather than every badge reading 0.
    #[test]
    fn counts_that_cant_be_read_stay_as_they_show() {
        let (_dir, mut store) = sample_store();
        let unread = store.state().counts.global_unread(GlobalMailbox::Inbox);
        assert!(unread > 0, "the sample has unread mail");
        store
            .database()
            .conn()
            .execute_batch("ALTER TABLE messages RENAME TO messages_gone;")
            .unwrap();
        store.refresh_counts();
        assert_eq!(
            store.state().counts.global_unread(GlobalMailbox::Inbox),
            unread
        );
    }

    #[test]
    fn a_total_that_cant_be_read_keeps_the_one_that_shows() {
        let (_dir, mut store) = sample_store();
        let total = store.state().counts.messages;
        assert!(total.is_some());
        let mut counts = MailCounts::default();
        counts.global[0] = 3;
        store.take_counts(counts);
        assert_eq!(store.state().counts.messages, total, "the total stays");
        assert_eq!(store.state().counts.global[0], 3, "the badges move on");
    }

    #[test]
    fn signatures_are_read_once_and_kept_current() {
        let (_dir, mut store) = sample_store();
        assert!(store.signatures(|_| None).is_empty());
        let id = store
            .create_signature("Work", &RichDocument::default())
            .unwrap();
        let before = store.accesses();
        assert_eq!(store.signatures(|_| None).len(), 1);
        assert_eq!(store.accesses(), before, "kept, not read again");
        store.signature_edited(SignatureEntry {
            id,
            name: "Office".into(),
            document: RichDocument::default(),
        });
        assert_eq!(store.signatures(|_| None)[0].name, "Office");
        store.delete_signature(id).unwrap();
        assert!(store.signatures(|_| None).is_empty());
        // Edits not written yet win over the rows when the list is read.
        let id = store
            .create_signature("A", &RichDocument::default())
            .unwrap();
        store.forget_signatures();
        let pending = SignatureEntry {
            id,
            name: "B".into(),
            document: RichDocument::default(),
        };
        let read = store.signatures(|candidate| (candidate == id).then(|| pending.clone()));
        assert_eq!(read, [pending]);
    }

    #[test]
    fn a_server_folder_waits_for_its_mail_until_its_first_sync() {
        let (_dir, mut store) = sample_store();
        let account = store.state().accounts[0].id;
        assert!(
            store.state().unsynced_folders.is_empty(),
            "local folders have nothing to wait for"
        );
        let big = store
            .database()
            .upsert_remote_folder(account, "user:Big", "Big", "Big", None)
            .unwrap();
        store.refresh_accounts();
        assert!(store.state().unsynced_folders.contains(&big));
        let synced = storage::FolderSyncState {
            synced_at: Some(1),
            ..Default::default()
        };
        store
            .database()
            .set_folder_sync_state(big, &synced)
            .unwrap();
        store.refresh_accounts();
        assert!(!store.state().unsynced_folders.contains(&big));
    }

    #[test]
    fn the_inbox_counts_as_synced_once_its_state_says_so() {
        let (_dir, mut store) = sample_store();
        let account = store.state().accounts[0].id;
        let inbox = store.state().folders[&account]
            .iter()
            .find(|folder| folder.path == system::INBOX)
            .map(|folder| folder.id)
            .expect("an Inbox");
        assert!(!store.state().inbox_synced.contains(&account));
        let synced = storage::FolderSyncState {
            synced_at: Some(1),
            ..Default::default()
        };
        store
            .database()
            .set_folder_sync_state(inbox, &synced)
            .unwrap();
        store.refresh_inbox_synced(account);
        assert!(store.state().inbox_synced.contains(&account));
        let before = store.accesses();
        store.refresh_inbox_synced(account);
        assert_eq!(store.accesses(), before, "once synced, never read again");
    }

    #[test]
    fn a_secret_is_in_use_while_an_account_logs_in_with_it() {
        let (_dir, store) = sample_store();
        let config = AccountConfig::from_json(&store.state().accounts[0].config_json);
        if let Some(config) = config {
            assert!(store.secret_in_use(&config));
        }
        let other = AccountConfig {
            email: "nobody@else.test".into(),
            ..Default::default()
        };
        assert!(!store.secret_in_use(&other));
    }
}
