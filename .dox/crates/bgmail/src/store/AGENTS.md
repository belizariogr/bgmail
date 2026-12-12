# crates/bgmail/src/store/ — Mail data layer

## Purpose

The only code of the `bgmail` crate that talks to the database. Three layers:
`storage::Database` (SQLite) → **`store::adapter`** (pure loaders: rows → what
the windows show) → **`store::MailStore`** (controller: owns the connection and the
`MailState` snapshot).

## Ownership

- Owns: `mod.rs` (`MailStore`, `Snapshot`, `SnapshotReader`), `state.rs`
  (`MailState`, `MailCounts`, `UnsentItem`), `adapter.rs` (loaders).
- Does not own: when events happen or what the views do with the snapshot
  (`root.rs`, parent `.dox/crates/bgmail/src/AGENTS.md`); SQL and schema
  (`.dox/crates/storage/src/AGENTS.md`).

## Local Contracts

- Windows read `MailStore::state()` while drawing and call queries/commands only
  from event handlers (`root::tests::drawing_reads_no_database`).
- Every change to what shows bumps `changes`: refreshes do it themselves, every
  command writes through the private `write()` (which bumps it; `db()` is for reads
  only), and work that changes mail off the UI thread brackets itself with
  `begin_local_work`/`end_local_work` (no snapshot is current in between). A
  background `Snapshot` read before a bump, or during such work, is dropped
  (`is_current`), never applied.
- `adapter` functions take the database and return data: no caching, no timing.

## Work Guidance

- After adding/removing/renaming a function, update this catalog in the same change.

## Verification

- `cargo test -p bgmail store::`

## Child DOX Index

_(none)_

## API Catalog

### `src/store/state.rs`

- **struct `MailState`** (pub(crate), `Default`): `accounts` (minus hidden),
  `folders` (per account, sidebar order), `inbox_synced`, `unsynced_folders` (server
  folder ids never synced: the sidebar mark and "Downloading messages…"), `counts: MailCounts`,
  `unsent: Vec<UnsentItem>`, `image_senders` (lowercase), `notify_senders`
  (sorted), `filters` (run order). Plain data: no handle, no GPUI.
- **struct `MailCounts`** (`folders`: account → path → unread for folders with a
  badge; `global`: per `GlobalMailbox::ALL`; `messages`: total or `None`).
  - **`folder_unread(account_id, path)`**: that folder's unread count; 0 when unknown.
  - **`global_unread(global)`**: a unified mailbox's unread count; 0 when unknown.
- **struct `UnsentItem { id, account_id, subject, recipients, error, maybe_sent,
  retrying, scheduled_at }`**: one row of the status bar's unsent panel.
- Test: `counts_answer_zero_for_what_they_do_not_know`.

### `src/store/adapter.rs` (pure functions; no caching, no timing decisions)

- **`accounts(db, hidden)`**: `list_accounts` minus `hidden`.
- **`folders(db, accounts)`**: each account's `list_folders`, `sidebar_ordered`.
- **`inbox_synced(db, folders)`**: accounts whose INBOX `folder_sync_state.synced_at` is set.
- **`unsynced_folders(db)`**: `Database::unsynced_folders`; empty (logged) when it can't be read.
- **`folder_shows_unread(path)`**: false only for the Trash.
- **`counts(db, folders)`**: one `Database::unread_counts` pass (badges of folders
  that show one; unified mailboxes via `db_seed::global_folder_path`, summed over
  the accounts of `folders` only, so one being removed leaves them) plus
  `message_count_all` (`messages: None` when the total can't be read); `Err` when the
  unread counts can't be read, so the caller keeps the counts that show whole.
- **`unsent_item(row, subject)`**: outbox row → `UnsentItem` (recipients joined,
  blank `last_error` → `None`, `maybe_sent` from `MaybeSent`, `retrying` from `Queued`).
- **`unsent(db, hidden, previous)`**: `unsent_outgoing` then `scheduled_outgoing(now)`
  (with `scheduled_at`), minus hidden accounts; subjects reused from `previous` by
  id, else parsed from one `outgoing` raw read; a failed listing is logged and
  returns `previous`.
- **`visible_attachments(db, detail)`**: non-inline attachments; none without a
  detail or while `body_state == BODY_STATE_HEADERS`.
- **`system_folder_rank(path)`**: Inbox, Drafts, Sent, Archive, Junk, Trash, Flagged → 0..6; user folders `None`.
- **`sidebar_ordered(folders)`**: system folders by rank, then user folders by
  lowercase display name (path when empty), level by level (subfolders right after
  their parent).

### `src/store/mod.rs`

- **struct `MailStore`** (pub(crate)): `db`, `path`, `replaced`, `keychain_profile`
  (`OnceCell`, read once), `hidden_accounts`, `state: MailState`, `signatures`
  (`RefCell<Option<Vec<SignatureEntry>>>`, lazy), `reader` (the background
  connection, `Arc<Mutex<Option<Database>>>`), `changes: Cell<u64>` (bumped by
  `refresh_accounts`/`refresh_counts`, by `refresh_inbox_synced`/`refresh_unsent`
  when they change something, by `hide_account`/`unhide_account`, and by
  `begin_local_work`/`end_local_work`), `local_work: Cell<usize>` (unfinished
  off-thread work), test-only `accesses: Cell<usize>`.
- Basics:
  - **`open(path, seed, first_list) -> (Self, Vec<MessageListItem>)`**: opens or
    creates the DB (seeds an empty one when `seed`), starts over on a database too
    damaged to read accounts/folders (`was_replaced`), runs
    `mail_sync::expire_junk_mutes`, fills the whole snapshot and returns the rows of
    `first_list` (a `ListRequest`: the first frame's window of the Inbox).
  - **`db()`** (private): the connection; counts accesses in tests.
  - **`path()`**: the database file, for work on its own connection (sync engine,
    bulk actions, account removal, signature writer).
  - **`was_replaced()`**, **`state()`**: the snapshot the windows draw from.
  - **`note_change(&self)`** (private): bumps `changes`, making background
    snapshots read before now stale.
  - **`begin_local_work(&self)`** / **`end_local_work(&self)`**: bracket work that
    changes mail on another connection (`RootView::run_bulk_action`: the rows left the
    list already, its reload comes once it is done); each bumps `changes`, and
    `is_current` is false while any is unfinished. **`has_local_work()`**: whether
    any is; `RootView::schedule_reload` waits for it to end before reading.
  - **`hide_account(id)`** / **`unhide_account(id)`** / **`hidden_accounts()`**:
    accounts being removed stay out of every refresh and snapshot until their
    removal ends.
- Refreshes (after an event; never while drawing):
  - **`refresh_accounts()`**: accounts + folders + `inbox_synced` + `unsynced_folders` + filters (a folder rename rewrites the filters moving to it; removing an account deletes its own); accounts that can't be read keep what shows, minus hidden ones (an empty list would read as every account removed).
  - **`refresh_counts()`**: `adapter::counts`; counts that can't be read keep what shows.
  - **`take_counts(counts)`** (private): shows `counts` (from a refresh or `apply`),
    keeping the shown message total when theirs is `None`.
  - **`refresh_inbox_synced(account_id)`**: re-reads one account's Inbox state; no
    read once it is known synced.
  - **`refresh_unsent() -> bool`**: `adapter::unsent`; whether it changed.
  - **`refresh_senders() -> bool`**: notify + image senders; a failed read keeps the old list.
  - **`refresh_filters()`** (private): a failed read keeps the old list.
- Background reload:
  - **`snapshot_reader() -> SnapshotReader`**: path, shared connection, hidden
    accounts, the current unsent list (subject reuse) and `changes`.
  - **`is_current(&snapshot) -> bool`**: nothing was refreshed since the snapshot
    started being read and no local work (`begin_local_work`) is unfinished; a stale one would show mail the user read or moved meanwhile
    as it was, so the caller reads again instead of applying it.
  - **`apply(snapshot) -> Option<Vec<MessageListItem>>`**: takes in a background
    snapshot, dropping accounts hidden since it was read; returns its list rows. It
    bumps `changes`: a list read before it may miss what it brought.
  - **`unchanged_since(changes)`** (private): `changes` is the current count and no
    local work is unfinished (behind `is_current` / `list_is_current`).
  - **struct `Snapshot { accounts, folders, inbox_synced, unsynced_folders, counts, unsent, list, changes }`**.
  - **struct `SnapshotReader`** / **`read(self, list) -> rusqlite::Result<Snapshot>`**
    (body in private **`read_on`**): blocking read in one read transaction so its
    parts agree.
  - **`with_reader(path, connection, read)`** (private): runs `read` on the background
    reader's connection (opened on first use and kept: opening runs the migration
    check, which writes); a poisoned mutex is recovered.
- List windows (user decision: a list never reads a whole folder):
  - **struct `ListRequest { query, limit, only, keep }`**: the newest `limit` rows of
    a mailbox, narrowed to the flag `only` (the list's filter, in SQL), plus the
    messages `keep` (what is selected) whatever their flags and age.
    **`same_rows(&other)`**: same query, limit and filter (`keep` only follows the
    selection). Private **`read(db) -> ListRows`**: `Database::list_window`, plus
    `count_messages` when the rows fill the window, plus the kept rows outside the
    filter (private **`has_flag(row, flag)`**), which are listed but not counted.
    `Database::newest_message_id` is read first (ids only grow; mail stored between
    shows but isn't taken). Private **`read_alone(db)`**: `read` in a read
    transaction of its own (`list_rows`, `ListReader::read`), so a total counted after
    the sync engine deleted mail can't say no rows follow; a snapshot reads within
    its own transaction instead.
  - **struct `ListRows { rows, total, newest }`**: what a request read; `total` (the
    mailbox's size, as filtered) only when the rows fill the window; `newest` the
    newest message stored when they were read (`None` unreadable, or a search): Select
    All stops there. **`has_more()`**: `total` exceeds the rows.
  - **`list_rows(&request)`**: reads it here (`read_alone`).
- Background lists (a large store):
  - **const `BACKGROUND_LIST_MESSAGES`** (10 000): from this many messages in the
    store, lists are read off the UI thread (measured on 112 000 messages: a window of
    any folder takes ~6 ms, the pass over the folder index).
  - **`lists_read_in_background()`**: `counts.messages` ≥ that.
  - **`list_reader(request) -> ListReader`** / **struct `ListReader`** /
    **`read(self) -> rusqlite::Result<ListRead>`**: a window of one mailbox, blocking,
    on the background connection.
  - **struct `ListRead { request, rows, changes }`**; **`list_is_current(&read)`**: as
    `is_current`, for a list.
- Queries (event handlers only): **`list_messages(query)`** (a search's rows),
  **`has_messages(query, only)`** (stops at the first),
  **`first_unread_besides(query, only, listed, after)`** (next unread past a window, below row `after`),
  **`conversation_ids(query, only, account_id, thread_id)`** (thread index), **`message_count(query)`**
  (on the folder index), **`messages_by_id(ids)`**,
  **`message(id)`**, **`attachments(detail)`**, **`message_head(id)`**,
  **`message_raw(id)`**, **`conversation(id)`** (thread, oldest first),
  **`message_place(id)`** (account + folders, for undo), **`message_is_in_trash(id)`**,
  **`account(id)`** (hidden too), **`contacts()`**, **`account_delimiters(id)`**,
  **`folders_settled(id)`** (no folder op queued), **`secret_key(config)`** (keychain
  key with the profile read once; `None` without a profile),
  **`secret_in_use(config)`** (another stored account uses the secret; a read error
  answers "in use", so a secret is never deleted on a guess), **`outgoing(id)`**,
  **`try_outgoing(id)`**, **`due_outgoing(account_id, until)`**,
  **`signatures(pending)`** (read once, then kept current by the commands; `pending`
  overlays edits not written yet; a failed read isn't kept).
- **`write()`** (private): the connection for a change; bumps `changes` first. Every
  command below uses it.
- Commands (user actions): **`apply_to_message(id, command)`**, **`save_draft`** /
  **`discard_draft`**,
  **`enqueue_outgoing(message, replaces)`** (`Ok(None)` when the
  replaced one is already going out), **`stop_outgoing`**, **`release_outgoing(id,
  now)`**, **`retry_outgoing`**, **`delete_outgoing`**, **`record_written_to`**
  (+ senders refresh), **`set_account_names`**, **`create_account`** (local folders
  for POP3), **`set_account_signatures`** (these three refresh the accounts),
  **`set_sender_rule`** (+ senders), **`set_image_sender`** (saved but not read back: the shown set follows the change; test `an_image_sender_saved_shows_though_it_cant_be_read_back`), **`save_filter`** /
  **`delete_filter`** (+ filters), **`create_signature`**, **`signature_edited(entry)`**
  (kept list only), **`write_signature`**, **`delete_signature`**,
  **`holds_system_folder`**, **`create_folder`**, **`rename_folder`**, **`delete_folder`**.
- Test-only: **`database()`**, **`forget_signatures()`**, **`state_mut()`**, **`accesses()`**.
- Tests: `opening_reads_what_the_first_frame_needs`,
  `reading_the_state_uses_no_database_and_queries_do`,
  `a_background_snapshot_reads_what_the_refreshes_do`,
  `a_snapshot_read_before_a_refresh_is_not_current`,
  `a_snapshot_read_before_a_command_is_not_current` (drafts, outbox; queries leave it current),
  `a_list_read_off_the_ui_thread_is_current_until_the_mail_changes`,
  `a_list_holds_as_many_rows_as_it_asks_for`, `a_row_kept_outside_the_filter_leaves_more_to_read`, `what_a_list_keeps_doesnt_make_it_another`,
  `a_folder_counts_and_holds_what_it_lists`,
  `hidden_accounts_stay_out_of_refreshes_and_snapshots`,
  `accounts_that_cant_be_read_stay_as_they_show`,
  `an_account_being_removed_leaves_the_unified_badges`,
  `commands_keep_the_snapshot_current`, `signatures_are_read_once_and_kept_current`,
  `the_inbox_counts_as_synced_once_its_state_says_so`,
  `a_server_folder_waits_for_its_mail_until_its_first_sync`,
  `filters_follow_folder_and_account_changes`,
  `counts_that_cant_be_read_stay_as_they_show`,
  `a_total_that_cant_be_read_keeps_the_one_that_shows`,
  `a_secret_is_in_use_while_an_account_logs_in_with_it`.

