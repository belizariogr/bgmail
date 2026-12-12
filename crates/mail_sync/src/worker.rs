//! Per-account worker threads, each with its own `Database` connection and a lazily
//! connected `MailRemote`. The main worker executes commands and sync cycles (queued
//! actions, sending, the folder list and the Inbox) and keeps an IDLE thread watching the
//! Inbox; it starts a background worker that syncs every other folder on a connection of
//! its own, so a large Junk or All Mail never holds up the Inbox or the mail being sent.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mail_core::{
    decode_imap_utf7, parse_header_block, AccountConfig, CancelToken, FolderRole, IdleOutcome,
    MailConnector, MailRemote, MailSender, MessageFlags, RemoteError, RemoteErrorKind,
    RemoteFolder, RemoteHeader, SendError, SendFailure, DEFAULT_SYNC_WINDOW,
};
use storage::{
    system, Database, Folder, FolderSyncState, JunkSource, NewRemoteMessage, OutgoingRow,
    OutgoingState, PendingOp, BODY_STATE_FULL, PROVIDER_LOCAL, PROVIDER_POP3,
};

use crate::actions::{
    account_folder_delimiter, apply_folder_rename, folders_are_labels, set_answered,
    sibling_display_name,
};
use crate::body::{body_content_within, repair_stale_previews};
use crate::contacts;
use crate::drafts::{DraftAction, StaleDraft, DRAFT_OP_KIND};
use crate::engine::EngineOptions;
use crate::events::{AccountStatus, Command, FolderRefusal, SyncEvent};
use crate::junk;
use crate::plan::{
    folder_prefix_of, folder_unchanged, in_flight_uids, is_new_arrival, learns_junk_senders,
    messages_with_pending_flags, new_remote_message, notice_for_new, payload_after_rename,
    plan_folder, plan_folders, should_announce, sync_order, FolderAction, FolderSyncPlan,
    LocalFolderState, PendingAction, FOLDER_OP_KIND,
};

/// Headers fetched per round trip (progress + list refresh after each).
pub(crate) const HEADER_BATCH: usize = 100;
/// UIDs per flag fetch.
pub(crate) const FLAG_BATCH: usize = 500;
/// Failed attempts after which a queued op is dropped (and its folder resynced).
pub(crate) const MAX_OP_ATTEMPTS: u32 = 3;
/// Permanent (5xx) rejections after which an outgoing message becomes
/// `failed` (transient failures never use this budget up).
pub(crate) const MAX_SEND_ATTEMPTS: u32 = 3;
/// Failed Sent-copy APPENDs after which the copy is given up.
pub(crate) const MAX_APPEND_DEFERRALS: u32 = 5;
/// Age at which a message stops being tried and waits for the user (user decision),
/// counted even while the app is closed: it may no longer be what its author wants sent.
pub(crate) const SEND_GIVE_UP_AFTER: Duration = Duration::from_secs(3 * 24 * 60 * 60);
/// A `sending` row older than this belonged to a worker that died mid-send
/// (longer than any SMTP transaction can take with its I/O timeouts).
pub(crate) const SEND_LEASE: Duration = Duration::from_secs(10 * 60);
/// Retry delay while a previous worker of the account still holds its lock.
const HANDOVER_RETRY: Duration = Duration::from_secs(2);
/// Compare-and-swap rounds when re-pointing later ops races the UI.
const RETARGET_ROUNDS: usize = 4;
/// Longest single wait of the command loop (keeps it responsive to bugs).
const MAX_WAIT: Duration = Duration::from_secs(3600);
/// Granularity of cancellable sleeps in the IDLE thread.
const SLEEP_STEP: Duration = Duration::from_millis(20);

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Exponential reconnect delay: `base`, `2·base`, … capped at `max`.
#[derive(Clone, Debug)]
pub(crate) struct Backoff {
    base: Duration,
    max: Duration,
    attempt: u32,
}

impl Backoff {
    pub(crate) fn new(base: Duration, max: Duration) -> Self {
        Self {
            base,
            max,
            attempt: 0,
        }
    }

    /// Delay before the next attempt; grows each call.
    pub(crate) fn next_delay(&mut self) -> Duration {
        let factor = 1u32 << self.attempt.min(20);
        self.attempt = self.attempt.saturating_add(1);
        self.base.saturating_mul(factor).min(self.max)
    }

    pub(crate) fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// Errors that abort the current command.
#[derive(Debug)]
pub(crate) enum Abort {
    Remote(RemoteError),
    Db(rusqlite::Error),
    Shutdown,
}

impl From<RemoteError> for Abort {
    fn from(error: RemoteError) -> Self {
        Self::Remote(error)
    }
}

impl From<rusqlite::Error> for Abort {
    fn from(error: rusqlite::Error) -> Self {
        Self::Db(error)
    }
}

/// Errors that mean the connection (not one folder/message) is unusable.
pub(crate) fn is_connection_error(kind: RemoteErrorKind) -> bool {
    matches!(
        kind,
        RemoteErrorKind::Auth
            | RemoteErrorKind::Network
            | RemoteErrorKind::Tls
            | RemoteErrorKind::Cancelled
            | RemoteErrorKind::Unreadable
    )
}

/// Sends without ever blocking the worker (the UI should use an unbounded
/// channel; a full or closed one just drops the event).
pub(crate) fn emit(events: &async_channel::Sender<SyncEvent>, event: SyncEvent) {
    let _ = events.try_send(event);
}

/// Rounds of emptying a folder before giving up on deleting it.
const EMPTY_FOLDER_ROUNDS: usize = 5;

/// Why a folder change didn't go through.
enum FolderFailure {
    Remote(RemoteError),
    Refused(FolderRefusal),
}

/// Messages moved at a time when a folder is emptied.
const EMPTY_FOLDER_BATCH: usize = 500;

/// Most messages one command acts on.
const MAX_OP_BATCH: usize = 500;

/// Adds `command` to the pending queue, coalescing: duplicates are dropped,
/// `SyncNow` absorbs queued `SyncFolder`/`ProcessQueue`, `FetchBody`
/// jumps ahead of everything but earlier body requests, and `Search` replaces
/// the one queued and goes right after them. Returns `true` for
/// `Shutdown` (not queued).
pub(crate) fn enqueue_command(queue: &mut VecDeque<Command>, command: Command) -> bool {
    match command {
        Command::Shutdown => return true,
        Command::FetchBody(_) | Command::Search(_) => {
            if matches!(command, Command::Search(_)) {
                queue.retain(|c| !matches!(c, Command::Search(_)));
            }
            if !queue.contains(&command) {
                let at = queue
                    .iter()
                    .position(|c| !matches!(c, Command::FetchBody(_)))
                    .unwrap_or(queue.len());
                queue.insert(at, command);
            }
        }
        Command::SyncNow => {
            queue.retain(|c| !matches!(c, Command::SyncFolder(_) | Command::ProcessQueue));
            if !queue.contains(&command) {
                queue.push_back(command);
            }
        }
        Command::SyncFolder(_) | Command::ProcessQueue => {
            if !queue.contains(&Command::SyncNow) && !queue.contains(&command) {
                queue.push_back(command);
            }
        }
        Command::Reconnect => {
            if !queue.contains(&command) {
                queue.push_back(command);
            }
        }
    }
    false
}

/// Which part of an account's sync a worker does. Each folder belongs to one of them, so
/// the two never sync the same folder at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Queued actions, sending, the folder list, the Inbox, bodies and searches the user
    /// asks for; the only one that reports the account's status.
    Main,
    /// Every folder but the Inbox, started by the main worker; says nothing in the
    /// status, so the account shows up to date once its Inbox is.
    Background,
}

/// Shared by an account's two workers. A move without COPYUID leaves its message with no
/// location until its new folder is synced, by either of them; mail without one is
/// purged only once both have synced their folders since the queue last ran. Whichever
/// finishes second purges.
pub(crate) struct PurgeGate {
    /// Bumped before and after each replay of queued actions.
    queue_runs: AtomicU64,
    /// The `queue_runs` each worker's last complete sync started at (`u64::MAX`: none).
    main_synced: AtomicU64,
    background_synced: AtomicU64,
}

impl Default for PurgeGate {
    fn default() -> Self {
        Self {
            queue_runs: AtomicU64::new(0),
            main_synced: AtomicU64::new(u64::MAX),
            background_synced: AtomicU64::new(u64::MAX),
        }
    }
}

impl PurgeGate {
    /// Marks a replay of the queue starting or ending.
    pub(crate) fn queue_ran(&self) {
        self.queue_runs.fetch_add(1, Ordering::SeqCst);
    }

    /// What a sync starting now records when it is done.
    pub(crate) fn run(&self) -> u64 {
        self.queue_runs.load(Ordering::SeqCst)
    }

    /// Records that `role` synced every folder of its own, having started at `run`;
    /// returns whether mail without a location may be purged now.
    pub(crate) fn synced(&self, role: Role, run: u64) -> bool {
        let (mine, theirs) = match role {
            Role::Main => (&self.main_synced, &self.background_synced),
            Role::Background => (&self.background_synced, &self.main_synced),
        };
        mine.store(run, Ordering::SeqCst);
        let now = self.run();
        run == now && theirs.load(Ordering::SeqCst) == now
    }
}

/// Everything a worker thread needs; built by `Engine::start_account` (and by the main
/// worker for its background one).
pub(crate) struct WorkerSetup {
    pub role: Role,
    pub account_id: i64,
    pub db_path: PathBuf,
    pub connector: Arc<dyn MailConnector>,
    pub events: async_channel::Sender<SyncEvent>,
    pub options: EngineOptions,
    pub cancel: CancelToken,
    pub commands: Receiver<Command>,
    /// Clone of the command sender, handed to the IDLE thread.
    pub poke: Sender<Command>,
    /// Shared by every worker this engine starts for the account: held
    /// while replaying ops / sending, so a replaced worker that is still
    /// winding down never runs them concurrently with its successor.
    pub account_lock: Arc<Mutex<()>>,
    pub purge_gate: Arc<PurgeGate>,
}

/// Thread entry point.
pub(crate) fn run_worker(setup: WorkerSetup) {
    let db = match Database::open(&setup.db_path) {
        Ok(db) => db,
        Err(error) => {
            emit(
                &setup.events,
                SyncEvent::Status {
                    account_id: setup.account_id,
                    status: AccountStatus::Error {
                        error: error.to_string(),
                    },
                },
            );
            return;
        }
    };
    if setup.role == Role::Main {
        if let Err(error) = repair_stale_previews(&db, setup.account_id) {
            eprintln!("BGMail: could not repair message previews: {error}");
        }
        if let Err(error) = contacts::backfill(&db, setup.account_id) {
            eprintln!("BGMail: could not fill the contacts: {error}");
        }
    }
    Worker::new(setup, db).run();
}

mod filtering;
mod pop;
mod search;

/// The main worker's handle on its background one.
struct Background {
    commands: Sender<Command>,
    thread: JoinHandle<()>,
}

struct Worker {
    role: Role,
    account_id: i64,
    db_path: PathBuf,
    db: Database,
    connector: Arc<dyn MailConnector>,
    events: async_channel::Sender<SyncEvent>,
    options: EngineOptions,
    cancel: CancelToken,
    commands: Receiver<Command>,
    poke: Sender<Command>,
    remote: Option<Box<dyn MailRemote>>,
    queue: VecDeque<Command>,
    backoff: Backoff,
    /// A message was filed in Sent since that folder last synced.
    sent_is_stale: bool,
    /// Messages whose body was over the limit, not to be downloaded again.
    rejected_bodies: HashSet<i64>,
    /// The same for messages of a POP3 server, by unique id.
    rejected_pop: HashSet<String>,
    /// Arrived, and yet to go through the filters: a lost connection can't lose them.
    to_filter: VecDeque<i64>,
    /// The newest message there was when the Inbox last synced; `None` before it did.
    newest_at_inbox_sync: Option<i64>,
    retry_at: Option<Instant>,
    auth_failed: bool,
    next_poll: Instant,
    last_sync: i64,
    window: u32,
    /// The account uses POP3: no folders, flags or IDLE on the server ([`pop`]).
    pop3: bool,
    idle: Option<JoinHandle<()>>,
    idle_unsupported: Arc<AtomicBool>,
    /// Set by a `Reconnect`: the IDLE thread, waiting out a back-off, tries again now.
    idle_nudge: Arc<AtomicBool>,
    /// The command a full cycle hands the background worker: `Reconnect` from one.
    cycle_command: Command,
    /// Main: the worker syncing the other folders, started on first use.
    background: Option<Background>,
    /// Background: the folder being synced, and those already synced in this pass (a
    /// folder the user opens goes first and isn't synced again when its turn comes).
    folder_in_progress: Option<i64>,
    synced_in_pass: HashSet<i64>,
    /// Background: a folder the user asked for is being synced, ahead of the pass.
    serving_request: bool,
    /// Background: the pass is on headers; bodies wait for every folder to have them.
    bodies_later: bool,
    shutdown: bool,
    account_lock: Arc<Mutex<()>>,
    purge_gate: Arc<PurgeGate>,
    /// When the earliest backed-off outbox row is due (`ProcessQueue`).
    outbox_wake: Option<Instant>,
    /// Inbox checks due after mail sent to the account itself (`check_inbox_after_self_send`).
    inbox_checks: Vec<(Instant, i64)>,
}

impl Worker {
    fn new(setup: WorkerSetup, db: Database) -> Self {
        Self {
            role: setup.role,
            account_id: setup.account_id,
            db_path: setup.db_path,
            db,
            connector: setup.connector,
            events: setup.events,
            backoff: Backoff::new(setup.options.retry_base, setup.options.retry_max),
            sent_is_stale: false,
            rejected_bodies: HashSet::new(),
            rejected_pop: HashSet::new(),
            to_filter: VecDeque::new(),
            newest_at_inbox_sync: None,
            next_poll: Instant::now() + setup.options.poll_interval,
            options: setup.options,
            cancel: setup.cancel,
            commands: setup.commands,
            poke: setup.poke,
            remote: None,
            queue: VecDeque::new(),
            retry_at: None,
            auth_failed: false,
            last_sync: 0,
            window: DEFAULT_SYNC_WINDOW,
            pop3: false,
            idle: None,
            idle_unsupported: Arc::new(AtomicBool::new(false)),
            idle_nudge: Arc::new(AtomicBool::new(false)),
            cycle_command: Command::SyncNow,
            background: None,
            folder_in_progress: None,
            synced_in_pass: HashSet::new(),
            serving_request: false,
            bodies_later: false,
            shutdown: false,
            account_lock: setup.account_lock,
            purge_gate: setup.purge_gate,
            outbox_wake: None,
            inbox_checks: Vec::new(),
        }
    }

    fn emit(&self, event: SyncEvent) {
        emit(&self.events, event);
    }

    fn status(&self, status: AccountStatus) {
        if self.role == Role::Background {
            // The main worker speaks for the account; the background's failures are retried
            // with its next pass.
            if let AccountStatus::Error { error } | AccountStatus::Offline { error, .. } = &status {
                eprintln!(
                    "BGMail: background sync of account {}: {error}",
                    self.account_id
                );
            }
            return;
        }
        self.emit(SyncEvent::Status {
            account_id: self.account_id,
            status,
        });
    }

    fn mailbox_changed(&self) {
        self.emit(SyncEvent::MailboxChanged {
            account_id: self.account_id,
        });
    }

    fn run(mut self) {
        match self.db.get_account(self.account_id) {
            Ok(Some(account)) if account.provider != PROVIDER_LOCAL => {
                self.pop3 = account.provider == PROVIDER_POP3;
            }
            Ok(_) => {
                self.status(AccountStatus::Error {
                    error: "account has no server to sync with".into(),
                });
                return;
            }
            Err(error) => {
                self.status(AccountStatus::Error {
                    error: error.to_string(),
                });
                return;
            }
        }
        if self.role == Role::Main {
            // The background worker waits for the main one's passes.
            self.queue.push_back(Command::SyncNow);
        }
        while !self.shutdown && !self.cancel.is_cancelled() {
            self.drain_channel();
            if self.shutdown {
                break;
            }
            let command = match self.queue.pop_front() {
                Some(command) => command,
                None => match self.wait() {
                    Some(command) => command,
                    None => continue,
                },
            };
            self.execute(command);
        }
        self.finish();
    }

    /// Moves every waiting command into the coalescing queue.
    fn drain_channel(&mut self) {
        loop {
            match self.commands.try_recv() {
                Ok(command) => self.accept(command),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.shutdown = true;
                    return;
                }
            }
        }
    }

    /// Queues a command that arrived, coalescing it with those waiting. On the main worker
    /// a folder of the background one goes straight there, even in the middle of a cycle:
    /// it is what the user just opened.
    fn accept(&mut self, command: Command) {
        if let Command::SyncFolder(folder_id) = command {
            if self.role == Role::Main
                && self.is_background_folder(folder_id)
                && self.delegate(Command::SyncFolder(folder_id))
            {
                return;
            }
        }
        if enqueue_command(&mut self.queue, command) {
            self.shutdown = true;
        }
    }

    /// Blocks until a command arrives or a timer (retry / poll) fires. The background
    /// worker has no poll of its own: the main one starts its passes.
    fn wait(&mut self) -> Option<Command> {
        let now = Instant::now();
        let deadline = match (self.retry_at, self.auth_failed) {
            (Some(retry), _) => retry,
            (None, true) => now + MAX_WAIT,
            (None, false) if self.role == Role::Background => now + MAX_WAIT,
            (None, false) => self.next_poll,
        };
        let deadline = match self.outbox_wake {
            Some(wake) if !self.auth_failed => deadline.min(wake),
            _ => deadline,
        };
        let deadline = match self.inbox_checks.iter().map(|(at, _)| *at).min() {
            Some(check) if !self.auth_failed => deadline.min(check),
            _ => deadline,
        };
        match self
            .commands
            .recv_timeout(deadline.saturating_duration_since(now).min(MAX_WAIT))
        {
            Ok(command) => {
                self.accept(command);
                None
            }
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                if self.retry_at.is_some_and(|retry| retry <= now) {
                    self.retry_at = None;
                    return Some(Command::SyncNow);
                }
                if self.outbox_wake.is_some_and(|wake| wake <= now) {
                    self.outbox_wake = None;
                    return Some(Command::ProcessQueue);
                }
                if let Some(due) = self.inbox_checks.iter().position(|(at, _)| *at <= now) {
                    let (_, inbox) = self.inbox_checks.swap_remove(due);
                    return Some(Command::SyncFolder(inbox));
                }
                (self.role == Role::Main
                    && self.retry_at.is_none()
                    && !self.auth_failed
                    && now >= self.next_poll)
                    .then_some(Command::SyncNow)
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.shutdown = true;
                None
            }
        }
    }

    fn execute(&mut self, command: Command) {
        if self.role == Role::Background {
            return self.execute_in_background(command);
        }
        let was_connected = self.remote.is_some();
        let is_full_cycle = matches!(command, Command::SyncNow | Command::Reconnect);
        let on_open_connection = was_connected && command == Command::SyncNow;
        let serves_the_user = matches!(command, Command::FetchBody(_) | Command::Search(_));
        let result = match command {
            Command::Shutdown => {
                self.shutdown = true;
                return;
            }
            Command::SyncNow => {
                self.auth_failed = false;
                self.full_cycle()
            }
            Command::Reconnect => {
                self.reconnect_now();
                // The user's "try again" reaches the account's other threads too.
                self.idle_nudge.store(true, Ordering::SeqCst);
                self.cycle_command = Command::Reconnect;
                let result = self.full_cycle();
                self.cycle_command = Command::SyncNow;
                result
            }
            Command::SyncFolder(folder_id) => {
                if self.auth_failed {
                    return;
                }
                self.folder_cycle(folder_id)
            }
            Command::ProcessQueue => {
                if self.auth_failed {
                    return;
                }
                self.queue_cycle()
            }
            Command::FetchBody(message_id) => self.fetch_body_command(message_id),
            Command::Search(text) => self.search_command(text),
        };
        let result = self.once_more_if_dropped(on_open_connection, result, Self::full_cycle);
        if serves_the_user && result.is_ok() && !was_connected && self.remote.is_some() {
            self.status(AccountStatus::Idle {
                last_sync: self.last_sync,
            });
        }
        if is_full_cycle {
            self.next_poll = Instant::now() + self.options.poll_interval;
        }
        match result {
            Ok(()) => {}
            Err(Abort::Shutdown) => self.shutdown = true,
            Err(Abort::Remote(error)) => self.on_remote_error(error),
            Err(Abort::Db(error)) => self.status(AccountStatus::Error {
                error: error.to_string(),
            }),
        }
    }

    /// Drops the connection (and its state) after a failure; classifies it.
    fn on_remote_error(&mut self, error: RemoteError) {
        if self.cancel.is_cancelled() {
            self.shutdown = true;
            return;
        }
        self.disconnect(false);
        match error.kind {
            RemoteErrorKind::Auth => {
                self.auth_failed = true;
                self.retry_at = None;
                // The server's own words: the app shows them to the user as they are.
                self.status(AccountStatus::AuthFailed {
                    error: error.message,
                });
            }
            kind if is_connection_error(kind) => {
                let delay = self.backoff.next_delay();
                self.retry_at = Some(Instant::now() + delay);
                self.status(AccountStatus::Offline {
                    error: error.to_string(),
                    retry_in_secs: delay.as_secs(),
                });
            }
            _ => self.status(AccountStatus::Error {
                error: error.to_string(),
            }),
        }
    }

    fn disconnect(&mut self, logout: bool) {
        if let Some(mut remote) = self.remote.take() {
            if logout && !self.cancel.is_cancelled() {
                remote.logout();
            }
        }
    }

    fn finish(&mut self) {
        self.disconnect(true);
        // Stops the IDLE and background threads too (shared token); the background one
        // may be waiting for a command rather than on the network.
        self.cancel.cancel();
        let background = self.background.take().map(|background| {
            let _ = background.commands.send(Command::Shutdown);
            background.thread
        });
        let deadline = Instant::now() + Duration::from_millis(500);
        for thread in self.idle.take().into_iter().chain(background) {
            while !thread.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
    }

    fn ensure_connected(&mut self) -> Result<(), Abort> {
        if self.cancel.is_cancelled() {
            return Err(Abort::Shutdown);
        }
        if self.remote.is_none() {
            self.status(AccountStatus::Connecting);
            self.remote = Some(self.connector.connect(&self.cancel)?);
            self.retry_at = None;
        }
        Ok(())
    }

    /// The live connection; only called after `ensure_connected`.
    fn rm(&mut self) -> Result<&mut dyn MailRemote, Abort> {
        match self.remote.as_deref_mut() {
            Some(remote) => Ok(remote),
            None => Err(RemoteError::new(RemoteErrorKind::Network, "not connected").into()),
        }
    }

    /// Between folders/batches: serves body requests and searches right away, queues
    /// the rest, aborts on shutdown.
    fn check_interrupts(&mut self) -> Result<(), Abort> {
        self.serve_bodies()?;
        if let Some(at) = self
            .queue
            .iter()
            .position(|command| matches!(command, Command::Search(_)))
        {
            if let Some(Command::Search(text)) = self.queue.remove(at) {
                self.search_command(text)?;
            }
        }
        Ok(())
    }

    fn serve_bodies(&mut self) -> Result<(), Abort> {
        if self.cancel.is_cancelled() {
            return Err(Abort::Shutdown);
        }
        self.drain_channel();
        if self.shutdown {
            return Err(Abort::Shutdown);
        }
        while let Some(&Command::FetchBody(message_id)) = self.queue.front() {
            self.queue.pop_front();
            self.fetch_body_command(message_id)?;
        }
        Ok(())
    }

    fn idle_status(&mut self) {
        // A connection opening proves little: a server can log in and then fail every
        // command, and retrying at the base delay would hammer it with logins.
        self.backoff.reset();
        self.status(AccountStatus::Idle {
            last_sync: self.last_sync,
        });
    }

    /// The headers of `uids`, around a message whose structure the client can't parse: it
    /// would otherwise fail its whole batch at every sync, and with it all the mail after.
    /// Fetches without the structure, then one by one, skipping what still can't be read.
    /// Each failure needs a new connection, as the rest of that answer stays unread.
    fn fetch_readable_headers(
        &mut self,
        folder: &str,
        uids: &[u32],
    ) -> Result<Vec<RemoteHeader>, Abort> {
        let unreadable = |error: &RemoteError| error.kind == RemoteErrorKind::Unreadable;
        match self.rm()?.fetch_headers(folder, uids) {
            Err(error) if unreadable(&error) => self.disconnect(false),
            other => return Ok(other?),
        }
        self.ensure_connected()?;
        match self.rm()?.fetch_headers_plain(folder, uids) {
            Err(error) if unreadable(&error) => self.disconnect(false),
            other => return Ok(other?),
        }
        let mut headers = Vec::new();
        for uid in uids {
            self.ensure_connected()?;
            match self.rm()?.fetch_headers_plain(folder, &[*uid]) {
                Err(error) if unreadable(&error) => {
                    eprintln!("BGMail: skipping unreadable message {uid} of {folder}");
                    self.disconnect(false);
                }
                other => headers.extend(other?),
            }
        }
        // The last one may have cost the connection, and the sync goes on after this.
        self.ensure_connected()?;
        Ok(headers)
    }

    /// The account's sync window (newest messages kept per folder).
    fn load_window(&mut self) -> Result<(), Abort> {
        self.window = self
            .db
            .get_account(self.account_id)?
            .and_then(|account| AccountConfig::from_json(&account.config_json))
            .map_or(DEFAULT_SYNC_WINDOW, |config| config.sync_window);
        Ok(())
    }

    /// Queue → outbox → folder list → the Inbox → orphan purge, the other folders going to
    /// the background worker at the same time (here only when there is none).
    fn full_cycle(&mut self) -> Result<(), Abort> {
        if self.pop3 {
            return self.pop_cycle();
        }
        self.ensure_connected()?;
        self.load_window()?;
        let mut changed = self.process_queue()?;
        self.process_outbox()?;
        // The pass syncs Sent anyway.
        self.sent_is_stale = false;
        self.sync_folder_list()?;
        let run = self.purge_gate.run();
        let delegated = self.delegate(self.cycle_command.clone());
        for folder in sync_order(&self.db.list_folders(self.account_id)?) {
            if delegated && folder.path != system::INBOX {
                continue;
            }
            self.check_interrupts()?;
            self.sync_folder_or_skip(&folder)?;
        }
        if !delegated || self.purge_gate.synced(Role::Main, run) {
            changed |= self.db.purge_orphans(self.account_id)? > 0;
        }
        if changed {
            self.mailbox_changed();
        }
        self.last_sync = unix_now();
        self.idle_status();
        self.ensure_idle_thread();
        Ok(())
    }

    /// Queue + one folder.
    fn folder_cycle(&mut self, folder_id: i64) -> Result<(), Abort> {
        if self.pop3 {
            // Nothing of a folder is on the server, and new mail comes with the full cycle.
            return Ok(());
        }
        self.ensure_connected()?;
        if self.process_queue()? {
            self.mailbox_changed();
        }
        if let Some(folder) = self.db.folder_by_id(folder_id)? {
            if folder.account_id == self.account_id && folder.remote_name.is_some() {
                if self.is_background_folder(folder.id)
                    && self.delegate(Command::SyncFolder(folder.id))
                {
                    self.idle_status();
                    return Ok(());
                }
                self.sync_folder_unless_waiting(&folder)?;
                // An IDLE-triggered Inbox refresh is the freshest check the
                // user cares about; the status bar shows its time.
                self.last_sync = unix_now();
            }
        }
        self.idle_status();
        Ok(())
    }

    /// Queue + outbox.
    fn queue_cycle(&mut self) -> Result<(), Abort> {
        let has_work = !self.db.pending_ops(self.account_id)?.is_empty()
            || !self
                .db
                .due_outgoing(self.account_id, unix_now())?
                .is_empty();
        if !has_work {
            // What was just queued may be for later.
            self.schedule_outbox_wake()?;
            return Ok(());
        }
        if self.pop3 {
            self.process_outbox()?;
            self.idle_status();
            return Ok(());
        }
        self.ensure_connected()?;
        if self.process_queue()? {
            self.mailbox_changed();
        }
        self.process_outbox()?;
        self.refresh_sent_if_stale()?;
        self.idle_status();
        Ok(())
    }

    /// What was just sent shows in Sent now, rather than at the next poll.
    fn refresh_sent_if_stale(&mut self) -> Result<(), Abort> {
        if !std::mem::take(&mut self.sent_is_stale) {
            return Ok(());
        }
        let sent = self
            .db
            .list_folders(self.account_id)?
            .into_iter()
            .find(|folder| folder.path == system::SENT && folder.remote_name.is_some());
        if let Some(folder) = sent {
            if !self.delegate(Command::SyncFolder(folder.id)) {
                self.sync_folder(&folder)?;
            }
        }
        Ok(())
    }

    /// Whether the folder is the background worker's: any of the account's server
    /// folders but the Inbox, which the main worker keeps (it alone announces new mail
    /// and runs the filters).
    fn is_background_folder(&self, folder_id: i64) -> bool {
        !self.pop3
            && self
                .db
                .folder_by_id(folder_id)
                .ok()
                .flatten()
                .is_some_and(|folder| {
                    folder.account_id == self.account_id
                        && folder.remote_name.is_some()
                        && folder.path != system::INBOX
                })
    }

    /// Main: hands work to the background worker, started on first use. `false` when
    /// there is none to take it (POP3, or a thread that couldn't start): the caller does
    /// the work itself.
    fn delegate(&mut self, command: Command) -> bool {
        if self.role != Role::Main || self.pop3 || self.cancel.is_cancelled() {
            return false;
        }
        if let Some(background) = &self.background {
            if background.commands.send(command.clone()).is_ok() {
                return true;
            }
        }
        self.background = self.spawn_background();
        self.background
            .as_ref()
            .is_some_and(|background| background.commands.send(command).is_ok())
    }

    fn spawn_background(&self) -> Option<Background> {
        let (commands, receiver) = mpsc::channel();
        let setup = WorkerSetup {
            role: Role::Background,
            account_id: self.account_id,
            db_path: self.db_path.clone(),
            connector: self.connector.clone(),
            events: self.events.clone(),
            options: self.options.clone(),
            cancel: self.cancel.clone(),
            commands: receiver,
            poke: commands.clone(),
            account_lock: self.account_lock.clone(),
            purge_gate: self.purge_gate.clone(),
        };
        let thread = std::thread::Builder::new()
            .name(format!("bgmail-folders-{}", self.account_id))
            // As the main worker's: BODYSTRUCTURE is parsed recursively.
            .stack_size(16 << 20)
            .spawn(move || run_worker(setup))
            .ok()?;
        Some(Background { commands, thread })
    }

    /// Background: what the main worker asked for. `FoldersSynced` says when it is done.
    /// Forgets the back-off and the refused sign-in, and drops the connection: the next
    /// step connects afresh, now.
    fn reconnect_now(&mut self) {
        self.auth_failed = false;
        self.backoff.reset();
        self.retry_at = None;
        self.disconnect(true);
    }

    /// `result`, unless it is a connection error on a connection open before the command
    /// (`was_open`): that one may have been dropped while it sat unused (a laptop asleep,
    /// a NAT timeout, the server's own), so `again` runs once on a fresh connection
    /// before the account reads as offline, as a reconnect would have done.
    fn once_more_if_dropped(
        &mut self,
        was_open: bool,
        result: Result<(), Abort>,
        again: impl FnOnce(&mut Self) -> Result<(), Abort>,
    ) -> Result<(), Abort> {
        match result {
            Err(Abort::Remote(error))
                if was_open && is_connection_error(error.kind) && !self.cancel.is_cancelled() =>
            {
                self.disconnect(false);
                again(self)
            }
            other => other,
        }
    }

    fn execute_in_background(&mut self, command: Command) {
        let was_open = self.remote.is_some();
        let result = match command {
            Command::Shutdown => {
                self.shutdown = true;
                return;
            }
            Command::SyncNow | Command::Reconnect => {
                if command == Command::Reconnect {
                    self.reconnect_now();
                }
                self.auth_failed = false;
                let result = self.background_cycle();
                self.once_more_if_dropped(was_open, result, Self::background_cycle)
            }
            Command::SyncFolder(folder_id) => {
                if self.auth_failed {
                    return;
                }
                let result = self.background_folder(folder_id);
                self.once_more_if_dropped(was_open, result, |worker| {
                    worker.background_folder(folder_id)
                })
            }
            // The main worker keeps everything else.
            _ => return,
        };
        match result {
            Ok(()) => self.emit(SyncEvent::FoldersSynced {
                account_id: self.account_id,
            }),
            Err(Abort::Shutdown) => self.shutdown = true,
            Err(Abort::Remote(error)) => self.on_remote_error(error),
            Err(Abort::Db(error)) => {
                eprintln!(
                    "BGMail: background sync of account {}: {error}",
                    self.account_id
                );
            }
        }
    }

    /// Background: every folder but the Inbox, in sync order, a folder the user opens
    /// going ahead of the rest (`serve_requested_folders`). Headers of every folder first,
    /// then their bodies: a folder listed sooner beats a preview sooner (Thunderbird
    /// downloads headers before offline bodies too).
    fn background_cycle(&mut self) -> Result<(), Abort> {
        self.ensure_connected()?;
        self.load_window()?;
        let run = self.purge_gate.run();
        self.synced_in_pass.clear();
        self.bodies_later = true;
        let headers = self.background_headers();
        self.bodies_later = false;
        headers?;
        for folder in sync_order(&self.db.list_folders(self.account_id)?) {
            self.between_batches()?;
            let Some(name) = folder.remote_name.clone() else {
                continue;
            };
            if folder.path == system::INBOX {
                continue;
            }
            match self.prefetch_bodies(&folder, &name) {
                Err(Abort::Remote(error)) if !is_connection_error(error.kind) => {}
                other => other?,
            }
        }
        if self.purge_gate.synced(Role::Background, run)
            && self.db.purge_orphans(self.account_id)? > 0
        {
            self.mailbox_changed();
        }
        self.backoff.reset();
        Ok(())
    }

    /// The header part of [`Self::background_cycle`].
    fn background_headers(&mut self) -> Result<(), Abort> {
        for folder in sync_order(&self.db.list_folders(self.account_id)?) {
            self.between_batches()?;
            if folder.path == system::INBOX || self.synced_in_pass.contains(&folder.id) {
                continue;
            }
            self.synced_in_pass.insert(folder.id);
            self.sync_folder_or_skip(&folder)?;
        }
        Ok(())
    }

    /// Background: one folder, asked for by the main worker (opened by the user, or
    /// changed by a queued action), bodies included: it is being looked at.
    fn background_folder(&mut self, folder_id: i64) -> Result<(), Abort> {
        let bodies_later = std::mem::take(&mut self.bodies_later);
        let result = self.background_folder_now(folder_id);
        self.bodies_later = bodies_later;
        result
    }

    fn background_folder_now(&mut self, folder_id: i64) -> Result<(), Abort> {
        if !self.is_background_folder(folder_id) {
            return Ok(());
        }
        let Some(folder) = self.db.folder_by_id(folder_id)? else {
            return Ok(());
        };
        self.ensure_connected()?;
        self.load_window()?;
        self.synced_in_pass.insert(folder.id);
        self.sync_folder_or_skip(&folder)
    }

    /// Background, between batches: a folder asked for meanwhile is synced right away, so
    /// the one the user opens never waits for a large one to finish. One at a time: what
    /// is asked during it waits for the next batch of the folder it interrupted. A request
    /// for the folder in progress waits for it to end, then syncs it again: that sync was
    /// planned before what the request is for (the copy of a mail just sent).
    fn serve_requested_folders(&mut self) -> Result<(), Abort> {
        if self.serving_request {
            return Ok(());
        }
        let in_progress = self.folder_in_progress;
        while let Some(at) = self.queue.iter().position(
            |command| matches!(command, Command::SyncFolder(id) if in_progress != Some(*id)),
        ) {
            let Some(Command::SyncFolder(folder_id)) = self.queue.remove(at) else {
                break;
            };
            self.serving_request = true;
            let result = self.background_folder(folder_id);
            self.serving_request = false;
            result?;
        }
        Ok(())
    }

    /// Main, between batches of the Inbox: mail the user sent goes out now rather than
    /// after the folder (its queued actions wait for the end of the cycle).
    fn send_waiting_mail(&mut self) -> Result<(), Abort> {
        if self.pop3
            || !self.queue.contains(&Command::ProcessQueue)
            || self
                .db
                .due_outgoing(self.account_id, unix_now())?
                .is_empty()
        {
            return Ok(());
        }
        self.process_outbox()?;
        self.refresh_sent_if_stale()
    }

    /// Between batches of a folder: what `check_interrupts` serves, and what each worker
    /// puts ahead of the folder it is on.
    fn between_batches(&mut self) -> Result<(), Abort> {
        self.check_interrupts()?;
        match self.role {
            Role::Main => self.send_waiting_mail(),
            Role::Background => self.serve_requested_folders(),
        }
    }

    /// Takes the per-account lock shared with any previous worker of this
    /// account that may still be finishing (see `Engine::start_account`).
    /// `None` while that worker holds it: the caller skips its queue/outbox
    /// work and a retry is scheduled.
    fn try_account_lock(lock: &Mutex<()>) -> Option<MutexGuard<'_, ()>> {
        match lock.try_lock() {
            Ok(guard) => Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Another worker of the account still holds the lock: try again soon.
    fn retry_after_handover(&mut self) {
        let at = Instant::now() + HANDOVER_RETRY;
        self.retry_at = Some(self.retry_at.map_or(at, |retry| retry.min(at)));
    }

    /// Replays queued ops oldest first. Returns whether any completed.
    ///
    /// Each op is checked before it runs: the source folder is SELECTed
    /// (once per pass) and its UIDVALIDITY compared with the one recorded in
    /// the op; stale or unresolved UIDs are re-found (see `resolve_uid`).
    /// Completion is a compare-and-swap on the op row, so a UI rewrite or
    /// cancel that raced with the server call is reconciled instead of lost.
    fn process_queue(&mut self) -> Result<bool, Abort> {
        if self.db.pending_ops(self.account_id)?.is_empty() {
            return Ok(false);
        }
        // On both sides, so that a sync overlapping the replay leaves the purge to the next.
        self.purge_gate.queue_ran();
        let replayed = self.replay_queue();
        self.purge_gate.queue_ran();
        replayed
    }

    /// [`Self::process_queue`] itself.
    fn replay_queue(&mut self) -> Result<bool, Abort> {
        let lock = self.account_lock.clone();
        let Some(_guard) = Self::try_account_lock(&lock) else {
            self.retry_after_handover();
            return Ok(false);
        };
        let mut changed = false;
        let mut validities: HashMap<String, u32> = HashMap::new();
        let ids: Vec<i64> = self
            .db
            .pending_ops(self.account_id)?
            .iter()
            .map(|op| op.id)
            .collect();
        // Ops up to here run one by one: run together, some server refused them.
        let mut alone_until = 0;
        let mut next = 0;
        while let Some(id) = ids.get(next).copied() {
            let ix = next;
            next += 1;
            self.check_interrupts()?;
            // Re-read: an earlier op of this pass (or the UI) may have
            // re-pointed or removed it.
            let Some(op) = self.db.pending_op(id)? else {
                continue;
            };
            if op.kind == FOLDER_OP_KIND {
                // After all queued before it, which may name the folder: one kept for a
                // retry would find it renamed or gone. What is queued after it may need
                // it, so that waits too.
                // A draft's op names no user folder, and one given up stays queued.
                let queued = self.db.pending_ops(self.account_id)?;
                let first = queued.iter().find(|o| o.kind != DRAFT_OP_KIND);
                if first.map(|o| o.id) != Some(op.id) {
                    break;
                }
                changed |= self.run_folder_op(&op)?;
                continue;
            }
            if op.kind == DRAFT_OP_KIND {
                changed |= self.run_draft_op(&op)?;
                continue;
            }
            let Some(action) = PendingAction::decode(&op.payload) else {
                self.db.complete_op(op.id)?;
                continue;
            };
            let resolved = match self.resolve_uid(&mut validities, &op, &action) {
                Ok(resolved) => resolved,
                Err(Abort::Remote(error)) if !is_connection_error(error.kind) => {
                    changed |= self.op_failed(&op, &action, None, &error.to_string())?;
                    continue;
                }
                Err(other) => return Err(other),
            };
            let Some(uid) = resolved else {
                changed |= self.op_target_missing(&op, &action)?;
                continue;
            };
            let folder = action.source().0.to_string();
            let mut batch = vec![(op.clone(), action.clone(), uid)];
            if ix >= alone_until {
                let validity = validities.get(&folder).copied();
                self.ops_like(&mut batch, &ids[ix + 1..], validity)?;
            }
            let uids: Vec<u32> = batch.iter().map(|(_, _, uid)| *uid).collect();
            let through_trash = match &action {
                PendingAction::Delete { .. } => self.gmail_trash_for_delete(&folder)?,
                _ => None,
            };
            let remote = self.rm()?;
            let result = match &action {
                PendingAction::Flags { add, remove, .. } => remote
                    .store_flags(&folder, &uids, *add, *remove)
                    .map(|()| None),
                PendingAction::Move { to, .. } => remote.move_messages(&folder, &uids, to),
                PendingAction::Delete { .. } => match &through_trash {
                    Some(trash) => {
                        let headers: Vec<&str> = batch
                            .iter()
                            .filter_map(|(_, action, _)| action.message_id_hdr())
                            .collect();
                        delete_through_trash(remote, &folder, &uids, trash, &headers).map(|()| None)
                    }
                    None => remote.delete_messages(&folder, &uids).map(|()| None),
                },
            };
            match result {
                Ok(new_uids) => {
                    changed = true;
                    // Fewer than asked for: which is whose can't be told.
                    let new_uids = new_uids.filter(|new| new.len() == batch.len());
                    for (at, (op, action, _)) in batch.iter().enumerate() {
                        let new_uid = new_uids.as_ref().map(|new| new[at]);
                        self.op_done(op, action, new_uid)?;
                    }
                }
                Err(error) if is_connection_error(error.kind) => return Err(error.into()),
                Err(_) if batch.len() > 1 => {
                    alone_until = ix + batch.len();
                    next = ix;
                }
                Err(error) => {
                    changed |= self.op_failed(&op, &action, Some(uid), &error.to_string())?;
                }
            }
        }
        Ok(changed)
    }

    /// Whether the server is Gmail, whose folders are labels on one copy of a message:
    /// it says so, or the account was set up for it (an app password, or OAuth).
    fn is_gmail(&mut self) -> Result<bool, Abort> {
        Ok(self.rm()?.capabilities().gmail
            || self
                .db
                .get_account(self.account_id)?
                .is_some_and(|account| folders_are_labels(&account)))
    }

    /// The Trash a delete in `folder` must go through: Gmail deletes for good only in
    /// its Trash and Spam, and keeps in All Mail what is expunged anywhere else. `None`
    /// on other servers, in those two folders, and without a Trash on record.
    fn gmail_trash_for_delete(&mut self, folder: &str) -> Result<Option<String>, Abort> {
        if !self.is_gmail()? {
            return Ok(None);
        }
        let folders = self.db.list_folders(self.account_id)?;
        let remote_of = |path: &str| {
            folders
                .iter()
                .find(|known| known.path == path)
                .and_then(|known| known.remote_name.clone())
        };
        let junk = remote_of(system::JUNK);
        Ok(remote_of(system::TRASH)
            .filter(|trash| trash != folder && junk.as_deref() != Some(folder)))
    }

    /// Adds to `batch` the ops right after it that ask the same of other messages of the
    /// folder: marking a folder read, or emptying the Trash, would take the server one
    /// round trip per message.
    fn ops_like(
        &self,
        batch: &mut Vec<(PendingOp, PendingAction, u32)>,
        next: &[i64],
        validity: Option<u32>,
    ) -> Result<(), Abort> {
        for id in next {
            if batch.len() >= MAX_OP_BATCH {
                break;
            }
            // One that is gone was run, or cancelled by the UI.
            let Some(op) = self.db.pending_op(*id)? else {
                continue;
            };
            let Some(action) = PendingAction::decode(&op.payload) else {
                break;
            };
            let uid = action.source().1;
            let known = uid != 0 && action.uid_validity() == validity;
            if !known
                || !action.asks_the_same(&batch[0].1)
                || batch.iter().any(|(_, _, other)| *other == uid)
            {
                break;
            }
            batch.push((op, action, uid));
        }
        Ok(())
    }

    /// Mirrors a draft to the server's Drafts folder: appends its current version, then
    /// deletes the older copies. The append is found again by Message-ID first, since one
    /// whose answer was lost would be there twice.
    fn run_draft_op(&mut self, op: &PendingOp) -> Result<bool, Abort> {
        let Some(action) = DraftAction::of(op) else {
            self.db.complete_op(op.id)?;
            return Ok(false);
        };
        match self.push_draft(op, &action) {
            Ok(done) => Ok(done),
            Err(Abort::Remote(error)) if !is_connection_error(error.kind) => {
                self.db.fail_op(op.id, &error.to_string())?;
                // Given up, the draft stays here alone: dropping its op would make it an
                // orphan. The next save tries again.
                self.status(AccountStatus::Error {
                    error: error.to_string(),
                });
                Ok(false)
            }
            Err(other) => Err(other),
        }
    }

    fn push_draft(&mut self, op: &PendingOp, action: &DraftAction) -> Result<bool, Abort> {
        if op.attempts >= MAX_OP_ATTEMPTS {
            if action.version.is_none() {
                self.db.complete_op(op.id)?;
            }
            return Ok(false);
        }
        let mut appended = None;
        if let (Some(version), Some(message_id)) = (&action.version, op.message_id) {
            let raw = self.db.message_raw(message_id)?.unwrap_or_default();
            let stored = mail_core::parse_message(&raw).and_then(|parsed| parsed.message_id);
            if stored.as_deref() != Some(version) {
                // Being saved right now: the save pokes the worker when it ends.
                return Ok(false);
            }
            let folder = self.drafts_folder()?;
            let remote = self.rm()?;
            remote.select(&folder)?;
            let mut uid = remote.find_uid_by_message_id(&folder, version)?;
            if uid.is_none() {
                let flags = MessageFlags {
                    seen: true,
                    draft: true,
                    ..Default::default()
                };
                remote.append(&folder, flags, &raw)?;
                uid = remote.find_uid_by_message_id(&folder, version)?;
            }
            appended = Some((message_id, folder, uid, version.clone()));
        }
        for copy in &action.stale {
            // The current version, saved and then saved back to the same: never deletes it.
            if copy.message_id_hdr.is_some() && copy.message_id_hdr == action.version {
                continue;
            }
            self.delete_draft_copy(copy)?;
        }
        // Where the draft is now, with Gmail's id for it: the same message then shows up
        // under All Mail.
        let landed = match &appended {
            Some((message_id, folder, Some(uid), _)) => {
                let local = self.db.folder_by_remote_name(self.account_id, folder)?;
                let headers = self.rm()?.fetch_headers(folder, &[*uid])?;
                local.map(|local| {
                    let gm_msgid = headers.first().and_then(|header| header.gm_msgid);
                    (*message_id, local.id, *uid, gm_msgid)
                })
            }
            _ => None,
        };
        // Together, so a save in between can't take an older copy for the current one.
        let done = self.db.atomically(|| {
            let done = self
                .db
                .complete_op_if_unchanged(op.id, &op.kind, &op.payload)?;
            if let (true, Some((message_id, folder_id, uid, gm_msgid))) = (done, landed) {
                // Unless something queued after it already takes the draft elsewhere:
                // that op finds it by Message-ID.
                let ops = self.db.pending_ops(self.account_id)?;
                if !ops.iter().any(|op| op.message_id == Some(message_id)) {
                    self.db
                        .locate_local_message(message_id, folder_id, uid, gm_msgid)?;
                }
            }
            Ok(done)
        })?;
        if done {
            if let Some((_, folder, None, _)) = appended {
                self.mark_for_resync(&folder)?;
            }
            return Ok(true);
        }
        // Saved or discarded again meanwhile: what was just appended is an older copy too.
        if let Some((_, folder, uid, version)) = appended {
            let uid_validity = self.rm()?.select(&folder)?.uid_validity;
            self.db.atomically(|| {
                let current = self.db.pending_op(op.id)?;
                let Some((current, mut latest)) =
                    current.and_then(|op| DraftAction::of(&op).map(|action| (op, action)))
                else {
                    return Ok(());
                };
                latest.stale.retain(|copy| !action.stale.contains(copy));
                latest.stale.push(StaleDraft {
                    folder,
                    uid: uid.unwrap_or(0),
                    uid_validity: Some(uid_validity),
                    message_id_hdr: Some(version),
                });
                self.db
                    .update_op(current.id, DRAFT_OP_KIND, &latest.encode())
            })?;
        }
        Ok(true)
    }

    /// The server's Drafts folder, created as "Drafts" where there is none.
    fn drafts_folder(&mut self) -> Result<String, Abort> {
        let find = |db: &Database, account_id| -> Result<Option<String>, Abort> {
            Ok(db
                .list_folders(account_id)?
                .into_iter()
                .find(|folder| folder.path == system::DRAFTS)
                .and_then(|folder| folder.remote_name))
        };
        if let Some(name) = find(&self.db, self.account_id)? {
            return Ok(name);
        }
        self.sync_folder_list()?;
        if let Some(name) = find(&self.db, self.account_id)? {
            return Ok(name);
        }
        self.create_remote_folder("Drafts", None)??;
        self.sync_folder_list()?;
        find(&self.db, self.account_id)?.ok_or_else(|| {
            RemoteError::new(RemoteErrorKind::NotFound, "no Drafts folder on the server").into()
        })
    }

    /// Deletes one server copy of a draft for good. Gmail only does that in the Trash: it
    /// keeps in All Mail what is expunged anywhere else.
    fn delete_draft_copy(&mut self, copy: &StaleDraft) -> Result<(), Abort> {
        let current = match self.rm()?.select(&copy.folder) {
            Ok(status) => status.uid_validity,
            Err(error) if error.kind == RemoteErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let uid = if copy.uid != 0 && copy.uid_validity == Some(current) {
            Some(copy.uid)
        } else {
            match &copy.message_id_hdr {
                Some(id) => self.rm()?.find_uid_by_message_id(&copy.folder, id)?,
                None => None,
            }
        };
        let Some(uid) = uid else {
            return Ok(());
        };
        let trash = self
            .db
            .list_folders(self.account_id)?
            .into_iter()
            .find(|folder| folder.path == system::TRASH)
            .and_then(|folder| folder.remote_name);
        let remote = self.rm()?;
        match trash {
            Some(trash) if remote.capabilities().gmail && trash != copy.folder => {
                let headers: Vec<&str> = copy.message_id_hdr.as_deref().into_iter().collect();
                delete_through_trash(remote, &copy.folder, &[uid], &trash, &headers)?;
            }
            _ => remote.delete_messages(&copy.folder, &[uid])?,
        }
        Ok(())
    }

    /// Runs a queued folder change. Queued in order, so the moves made before it are
    /// done. A refusal is final: the user hears of it and the next folder list shows
    /// what is really there.
    fn run_folder_op(&mut self, op: &PendingOp) -> Result<bool, Abort> {
        let action = FolderAction::decode(&op.payload);
        // Whether a delete moved mail to the Trash, which on Gmail leaves All Mail too.
        let mut moved = false;
        let result: Result<(), FolderFailure> = match &action {
            Some(FolderAction::Create {
                name,
                parent,
                guess,
            }) => {
                let created = self.create_remote_folder(name, parent.as_deref())?;
                match created {
                    Ok(full) => {
                        // What was queued after it reaches the folder it really is.
                        if full != *guess {
                            let delimiter =
                                account_folder_delimiter(&self.db, self.account_id, None)?;
                            self.rewrite_queued_names(guess, &full, &delimiter)?;
                        }
                        Ok(())
                    }
                    Err(error) => Err(FolderFailure::Remote(error)),
                }
            }
            Some(FolderAction::Delete { name }) => self.delete_remote_folder(name, &mut moved)?,
            Some(FolderAction::Rename { from, to, .. }) => self
                .rename_remote_folder(from, to)?
                .map_err(FolderFailure::Remote),
            None => Ok(()),
        };
        match result {
            Ok(()) => {
                if let Some(FolderAction::Rename { from, to, leaf }) = &action {
                    if from != to {
                        self.follow_remote_rename(from, to, leaf)?;
                    }
                }
            }
            Err(FolderFailure::Remote(error)) if is_connection_error(error.kind) => {
                return Err(error.into())
            }
            Err(failure) => {
                let (error, refusal) = match failure {
                    FolderFailure::Remote(error) => (error.to_string(), None),
                    FolderFailure::Refused(refusal) => (String::new(), Some(refusal)),
                };
                self.emit(SyncEvent::FolderActionFailed {
                    account_id: self.account_id,
                    error,
                    refusal,
                });
            }
        }
        self.db.complete_op(op.id)?;
        self.sync_folder_list()?;
        // What the server moved there arrives with that folder's sync. On Gmail it left
        // All Mail too, which a sync only notices from scratch (`moved` is only set there).
        if matches!(action, Some(FolderAction::Delete { .. })) {
            let folders = self.db.list_folders(self.account_id)?;
            let of = |path: &str| folders.iter().find(|folder| folder.path == path);
            if let Some(trash) = of(system::TRASH) {
                enqueue_command(&mut self.queue, Command::SyncFolder(trash.id));
            }
            // Again, once done: a sync while it ran may have taken the mark already.
            if moved {
                self.resync_all_mail()?;
            }
        }
        Ok(true)
    }

    /// The server has renamed `from` to `to`: the folder takes the name here too, and what
    /// is queued, written with the old name, follows. In that order: what the UI queues from
    /// here on reads the new name, and what it queued before gets rewritten.
    fn follow_remote_rename(&mut self, from: &str, to: &str, leaf: &str) -> Result<(), Abort> {
        let folder = self.db.folder_by_remote_name(self.account_id, from)?;
        let delimiter = account_folder_delimiter(&self.db, self.account_id, folder.as_ref())?;
        if let Some(folder) = folder {
            let display = sibling_display_name(&folder.display_name, leaf);
            // A name taken meanwhile is for the next folder list to settle: never to block
            // the queue behind this op.
            let renamed = apply_folder_rename(
                &self.db,
                self.account_id,
                &folder.display_name,
                &display,
                Some(from),
                Some(to),
            );
            if renamed.is_ok() {
                self.emit(SyncEvent::FolderRenamed {
                    account_id: self.account_id,
                    old_path: folder.path,
                    new_path: storage::user_folder_path(&display),
                });
                self.emit(SyncEvent::FoldersChanged {
                    account_id: self.account_id,
                });
            }
        }
        self.rewrite_queued_names(from, to, &delimiter)
    }

    /// Points what is queued at the server's `to` where it says `from`.
    fn rewrite_queued_names(&mut self, from: &str, to: &str, delimiter: &str) -> Result<(), Abort> {
        for op in self.db.pending_ops(self.account_id)? {
            let payload = payload_after_rename(&op.kind, &op.payload, from, to, delimiter);
            if let Some(payload) = payload {
                // Lost to a UI edit, the op was rewritten with the name it shows now.
                self.db
                    .update_op_if_unchanged(op.id, &op.kind, &op.payload, &op.kind, &payload)?;
            }
        }
        Ok(())
    }

    /// Renames a folder on the server. A refusal that the server had in fact done it,
    /// before a connection dropped ahead of its answer, is no refusal: `to` is there and
    /// `from` isn't.
    fn rename_remote_folder(
        &mut self,
        from: &str,
        to: &str,
    ) -> Result<Result<(), RemoteError>, Abort> {
        // A rename queued twice, the second one following the first.
        if from == to {
            return Ok(Ok(()));
        }
        let remote = self.rm()?;
        let error = match remote.rename_folder(from, to) {
            Ok(()) => return Ok(Ok(())),
            Err(error) if is_connection_error(error.kind) => return Ok(Err(error)),
            Err(error) => error,
        };
        let folders = match remote.list_folders() {
            Ok(folders) => folders,
            // Only a dropped connection leaves it open whether it was done: retried, it says.
            Err(list_error) if is_connection_error(list_error.kind) => return Ok(Err(list_error)),
            Err(_) => return Ok(Err(error)),
        };
        let has = |name: &str| folders.iter().any(|folder| folder.name == name);
        Ok(if has(to) && !has(from) {
            Ok(())
        } else {
            Err(error)
        })
    }

    /// Creates a folder on the server, inside `parent` with the delimiter the server uses,
    /// or with the prefix it puts on everything: both from its list now, since the stored
    /// ones may be missing yet. Already there, it is a retry after a connection dropped
    /// ahead of the server's answer.
    fn create_remote_folder(
        &mut self,
        name: &str,
        parent: Option<&str>,
    ) -> Result<Result<String, RemoteError>, Abort> {
        let remote = self.rm()?;
        let folders = match remote.list_folders() {
            Ok(folders) => folders,
            Err(error) => return Ok(Err(error)),
        };
        let full = match parent {
            Some(parent) => {
                let delimiter = folders
                    .iter()
                    .find(|folder| folder.name == parent)
                    .and_then(|folder| folder.delimiter.clone())
                    .filter(|delimiter| !delimiter.is_empty())
                    .unwrap_or_else(|| "/".to_string());
                format!("{parent}{delimiter}{name}")
            }
            None => format!("{}{name}", folder_prefix_of(&folders)),
        };
        // A level another client left, with nothing of its own, is no folder yet: some
        // servers make it one on `CREATE`, the rest say why not.
        if folders
            .iter()
            .any(|folder| folder.name == full && folder.selectable)
        {
            return Ok(Ok(full));
        }
        Ok(remote.create_folder(&full).map(|()| full))
    }

    /// Deletes a folder on the server without losing mail: what is in it goes to the
    /// Trash first, even what was never downloaded, since `DELETE` takes it all. On Gmail
    /// a folder is a label, and a message has one copy wherever it shows: only what would
    /// be left in no folder goes to the Trash (user decision); what is also in the Inbox,
    /// Sent or another label stays there, as Gmail keeps it when a label is deleted.
    /// `gmail_moved` is set once mail moved on Gmail, failure or not.
    fn delete_remote_folder(
        &mut self,
        name: &str,
        gmail_moved: &mut bool,
    ) -> Result<Result<(), FolderFailure>, Abort> {
        let gmail = self.is_gmail()?;
        let trash = self
            .db
            .list_folders(self.account_id)?
            .into_iter()
            .find(|folder| folder.path == system::TRASH)
            .and_then(|folder| folder.remote_name);
        let folders = match self.rm()?.list_folders() {
            Ok(folders) => folders,
            Err(error) => return Ok(Err(FolderFailure::Remote(error))),
        };
        let under = |folder: &&RemoteFolder| {
            let delimiter = folder.delimiter.as_deref().filter(|d| !d.is_empty());
            delimiter.is_some_and(|delimiter| {
                folder
                    .name
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with(delimiter))
            })
        };
        // A Trash or Sent that lives under it is never to go: not the mail in the Trash.
        let holds_system_folder = folders
            .iter()
            .filter(under)
            .any(|folder| folder.role.is_some_and(|role| role != FolderRole::Custom));
        if holds_system_folder {
            return Ok(Err(FolderFailure::Refused(
                FolderRefusal::HoldsSystemFolder,
            )));
        }
        // The folder goes with those under it, deepest first: a server would keep them
        // or refuse, or take them with their mail.
        let mut targets: Vec<(&str, bool)> = folders
            .iter()
            .filter(under)
            .map(|folder| (folder.name.as_str(), folder.selectable))
            .collect();
        targets.sort_by_key(|(target, _)| std::cmp::Reverse(target.len()));
        // Another client may have left it only as a level, with nothing of its own to open.
        let selectable = folders
            .iter()
            .find(|folder| folder.name == name)
            .is_none_or(|folder| folder.selectable);
        targets.push((name, selectable));
        // On Gmail, the labels going away are no place for a message to stay in.
        let deleting: HashSet<String> = targets
            .iter()
            .map(|(target, _)| decode_imap_utf7(target))
            .collect();
        let deleting = gmail.then_some(&deleting);
        // Without a Trash, a Gmail label goes only if none of them has mail to move: else
        // the refusal would come with the deeper ones already gone.
        if trash.is_none() && gmail {
            for (target, selectable) in &targets {
                if !selectable {
                    continue;
                }
                match self.trash_bound(target, deleting)? {
                    Ok(uids) if uids.is_empty() => {}
                    Ok(_) => {
                        return Ok(Err(FolderFailure::Refused(FolderRefusal::NoTrash)));
                    }
                    Err(error) => return Ok(Err(error)),
                }
            }
        }
        let mut moved = false;
        for (target, selectable) in targets {
            if selectable {
                let emptied =
                    self.empty_into_trash(target, trash.as_deref(), deleting, &mut moved)?;
                *gmail_moved |= gmail && moved;
                if let Err(error) = emptied {
                    return Ok(Err(error));
                }
            }
            match self.rm()?.delete_folder(target) {
                Err(error) if error.kind != RemoteErrorKind::NotFound => {
                    return Ok(Err(FolderFailure::Remote(error)))
                }
                _ => {}
            }
        }
        Ok(Ok(()))
    }

    /// Moves all that is in `folder` to the Trash, until nothing is left: mail can arrive
    /// while the rest moves, and whatever is still there goes with the folder for good.
    /// In batches, for a message the user opens meanwhile not to wait for all of it. On
    /// Gmail (`deleting`: the labels going away) only what shows nowhere else moves.
    /// `moved` is set once anything moved.
    fn empty_into_trash(
        &mut self,
        folder: &str,
        trash: Option<&str>,
        deleting: Option<&HashSet<String>>,
        moved: &mut bool,
    ) -> Result<Result<(), FolderFailure>, Abort> {
        for _ in 0..EMPTY_FOLDER_ROUNDS {
            let uids = match self.trash_bound(folder, deleting)? {
                Ok(uids) => uids,
                Err(error) => return Ok(Err(error)),
            };
            if uids.is_empty() {
                return Ok(Ok(()));
            }
            let Some(trash) = trash else {
                return Ok(Err(FolderFailure::Refused(FolderRefusal::NoTrash)));
            };
            // On Gmail, what moves leaves All Mail too: its full resync is on record before
            // the first move, for a retry after a dropped connection to find nothing left
            // to move and still not leave it unsynced.
            if deleting.is_some() && !*moved {
                self.resync_all_mail()?;
            }
            for batch in uids.chunks(EMPTY_FOLDER_BATCH) {
                // Before the answer: a move that fails may have done part of it.
                *moved = true;
                if let Err(error) = self.rm()?.move_messages(folder, batch, trash) {
                    return Ok(Err(FolderFailure::Remote(error)));
                }
                self.check_interrupts()?;
            }
        }
        Ok(Err(FolderFailure::Refused(
            FolderRefusal::MailKeepsArriving,
        )))
    }

    /// What in `folder` must go to the Trash for it to be deleted: all of it, or on Gmail
    /// (`deleting`: the labels going away) what shows nowhere else. Nothing once it is gone.
    fn trash_bound(
        &mut self,
        folder: &str,
        deleting: Option<&HashSet<String>>,
    ) -> Result<Result<Vec<u32>, FolderFailure>, Abort> {
        let uids = match self.rm()?.uids(folder) {
            Ok(uids) => uids,
            Err(error) if error.kind == RemoteErrorKind::NotFound => return Ok(Ok(Vec::new())),
            Err(error) => return Ok(Err(FolderFailure::Remote(error))),
        };
        let Some(deleting) = deleting.filter(|_| !uids.is_empty()) else {
            return Ok(Ok(uids));
        };
        Ok(match self.rm()?.fetch_labels(folder, &uids) {
            // A message the answer leaves out stays: it may show elsewhere.
            Ok(labels) => Ok(labels
                .into_iter()
                .filter(|(_, labels)| !shows_elsewhere(labels, deleting))
                .map(|(uid, _)| uid)
                .collect()),
            Err(error) => Err(FolderFailure::Remote(error)),
        })
    }

    /// Syncs All Mail from scratch next time (Gmail), on record at once.
    fn resync_all_mail(&mut self) -> Result<(), Abort> {
        let all_mail = self
            .db
            .list_folders(self.account_id)?
            .into_iter()
            .find(|folder| folder.path == system::ARCHIVE)
            .and_then(|folder| folder.remote_name);
        match all_mail {
            Some(all_mail) => self.mark_for_resync(&all_mail),
            None => Ok(()),
        }
    }

    /// The UID the op must act on now, or `None` when the message is not in
    /// the op's folder any more. In order:
    /// 1. the recorded UID, when the recorded UIDVALIDITY equals the
    ///    server's (selected once per pass);
    /// 2. a stored location of the message in that folder whose checkpoint
    ///    matches the server (a sync re-attached it);
    /// 3. `UID SEARCH HEADER Message-ID` (the op's header, else the stored
    ///    message's);
    /// 4. payloads written before UIDVALIDITY was recorded: the recorded UID
    ///    while the folder's stored checkpoint still matches the server.
    ///
    /// A failed search that nothing else resolved is an error, not `None`.
    fn resolve_uid(
        &mut self,
        validities: &mut HashMap<String, u32>,
        op: &PendingOp,
        action: &PendingAction,
    ) -> Result<Option<u32>, Abort> {
        let (folder, uid) = action.source();
        let current = match validities.get(folder) {
            Some(validity) => *validity,
            None => {
                let validity = self.rm()?.select(folder)?.uid_validity;
                validities.insert(folder.to_string(), validity);
                validity
            }
        };
        if uid != 0 && action.uid_validity() == Some(current) {
            return Ok(Some(uid));
        }
        let mut search_failed = None;
        let mut header = action.message_id_hdr().map(str::to_string);
        if let Some(message_id) = op.message_id {
            for location in self.db.message_locations(message_id)? {
                if location.remote_name.as_deref() == Some(folder)
                    && self.db.folder_sync_state(location.folder_id)?.uid_validity == Some(current)
                {
                    return Ok(Some(location.uid));
                }
            }
            if header.is_none() {
                header = self
                    .db
                    .get_message(message_id)?
                    .and_then(|message| message.message_id_hdr);
            }
        }
        if let Some(header) = header {
            match self.rm()?.find_uid_by_message_id(folder, &header) {
                Ok(Some(found)) => return Ok(Some(found)),
                Ok(None) => {}
                Err(error) if is_connection_error(error.kind) => return Err(error.into()),
                // A server that cannot search falls through to the checkpoint.
                Err(error) => search_failed = Some(error),
            }
        }
        if uid != 0 && action.uid_validity().is_none() {
            if let Some(local) = self.db.folder_by_remote_name(self.account_id, folder)? {
                if self.db.folder_sync_state(local.id)?.uid_validity == Some(current) {
                    return Ok(Some(uid));
                }
            }
        }
        // Unknown is not "gone": a failed search counts as a failed attempt,
        // so the op isn't dropped as if another client had acted on it.
        match search_failed {
            Some(error) => Err(error.into()),
            None => Ok(None),
        }
    }

    /// The op's message is not in its folder (any more). Flag ops wait for
    /// a sync to re-attach it (counted as a failed attempt); a Move/Delete
    /// has nothing left to act on (another client moved/deleted it): it is
    /// dropped and both folders resynced so the server's truth wins.
    fn op_target_missing(&mut self, op: &PendingOp, action: &PendingAction) -> Result<bool, Abort> {
        let folder = action.source().0.to_string();
        if let PendingAction::Flags { .. } = action {
            let error = format!("message not found in {folder}");
            return self.op_failed(op, action, None, &error);
        }
        if self
            .db
            .complete_op_if_unchanged(op.id, &op.kind, &op.payload)?
        {
            self.mark_for_resync(&folder)?;
            if let PendingAction::Move { to, .. } = action {
                self.mark_for_resync(to)?;
            }
            for (also, _) in action.also() {
                self.mark_for_resync(also)?;
            }
        }
        Ok(true)
    }

    /// Records a failed attempt; after [`MAX_OP_ATTEMPTS`] the op is dropped,
    /// the source location of a Move/Delete restored (see
    /// `restore_source`) and the folder resynced. Returns whether local
    /// state changed.
    fn op_failed(
        &mut self,
        op: &PendingOp,
        action: &PendingAction,
        resolved_uid: Option<u32>,
        error: &str,
    ) -> Result<bool, Abort> {
        self.db.fail_op(op.id, error)?;
        if op.attempts + 1 < MAX_OP_ATTEMPTS {
            return Ok(false);
        }
        // `fail_op` leaves kind/payload alone, so the CAS only fails when
        // the UI rewrote the op meanwhile: then the new intent gets its turn.
        if !self
            .db
            .complete_op_if_unchanged(op.id, &op.kind, &op.payload)?
        {
            return Ok(false);
        }
        if matches!(
            action,
            PendingAction::Move { .. } | PendingAction::Delete { .. }
        ) {
            self.restore_source(op, action, resolved_uid)?;
        }
        self.mark_for_resync(action.source().0)?;
        for (also, _) in action.also() {
            self.mark_for_resync(also)?;
        }
        Ok(true)
    }

    /// A Move/Delete the server kept refusing was dropped: the message is
    /// still at its source (and a Delete's `also` copies), but the UI detached
    /// (move) or deleted (delete) it locally. Re-attach each location, or — when
    /// the row is gone — fetch its header again regardless of the sync window, so
    /// `purge_orphans` cannot delete the only local copy of mail that still
    /// exists on the server.
    fn restore_source(
        &mut self,
        op: &PendingOp,
        action: &PendingAction,
        resolved_uid: Option<u32>,
    ) -> Result<(), Abort> {
        let (folder, recorded) = action.source();
        if let Some(uid) = resolved_uid.or((recorded != 0).then_some(recorded)) {
            self.restore_copy(op, folder, uid)?;
        }
        for (folder, uid) in action.also() {
            self.restore_copy(op, folder, *uid)?;
        }
        Ok(())
    }

    /// [`Self::restore_source`] for the copy at `uid` of `folder`.
    fn restore_copy(&mut self, op: &PendingOp, folder: &str, uid: u32) -> Result<(), Abort> {
        let Some(local) = self.db.folder_by_remote_name(self.account_id, folder)? else {
            return Ok(());
        };
        if let Some(message_id) = op.message_id {
            if self.db.get_message(message_id)?.is_some() {
                self.db.attach_location(message_id, local.id, uid)?;
                return Ok(());
            }
        }
        let folder = folder.to_string();
        match self.rm()?.fetch_headers(&folder, &[uid]) {
            Ok(headers) => {
                for header in headers {
                    let parsed = parse_header_block(&header.header).unwrap_or_default();
                    let message = new_remote_message(&header, &parsed);
                    let insert = self.db.record_remote_message(
                        self.account_id,
                        local.id,
                        header.uid,
                        &message,
                    )?;
                    if insert.created {
                        self.record_contacts(&local.path, &message)?;
                    }
                }
                Ok(())
            }
            Err(error) if is_connection_error(error.kind) => Err(error.into()),
            Err(_) => Ok(()),
        }
    }

    /// The server applied `action`. Completes the op with a compare-and-swap;
    /// for a Move also records the new location (when the server reported
    /// COPYUID) and re-points later ops of the message there — unresolved
    /// (`uid` 0, found by Message-ID later) without COPYUID, so flag edits
    /// made while the move was queued are not lost. If the UI rewrote or
    /// cancelled the op meanwhile, see `reconcile_move`.
    fn op_done(
        &mut self,
        op: &PendingOp,
        action: &PendingAction,
        new_uid: Option<u32>,
    ) -> Result<(), Abort> {
        let PendingAction::Move {
            from,
            to,
            to_folder_id,
            ..
        } = action
        else {
            self.db
                .complete_op_if_unchanged(op.id, &op.kind, &op.payload)?;
            return Ok(());
        };
        let Some(message_id) = op.message_id else {
            self.db
                .complete_op_if_unchanged(op.id, &op.kind, &op.payload)?;
            return Ok(());
        };
        let validity = match new_uid {
            Some(_) => self.db.folder_sync_state(*to_folder_id)?.uid_validity,
            None => None,
        };
        let landed = (to.as_str(), new_uid.unwrap_or(0), validity);
        // Location first: a UI round that reads after our CAS must already
        // see where the message is.
        if let Some(uid) = new_uid {
            self.db.attach_location(message_id, *to_folder_id, uid)?;
        }
        if self
            .db
            .complete_op_if_unchanged(op.id, &op.kind, &op.payload)?
        {
            self.retarget_later_ops(op.id, message_id, from, landed)?;
            if new_uid.is_none() {
                // No location until a sync of the target re-finds it: do that
                // now rather than at the next poll.
                self.mark_for_resync(to)?;
            }
        } else {
            self.reconcile_move(op, message_id, from, *to_folder_id, landed)?;
        }
        Ok(())
    }

    /// The server moved the message `from` → `landed`, but the UI changed
    /// the op while it ran. Converge on the UI's latest intent:
    /// - rewritten Move to the folder it landed in: done, keep the location;
    /// - rewritten otherwise (another target, or a delete): the op (and
    ///   later ones) now start from `landed`; the `landed` location attached
    ///   by `op_done` is detached again and the list shows the rewrite's
    ///   target, as the UI left it;
    /// - cancelled (moved back to `from`): later ops are re-pointed to
    ///   `landed` and a compensating Move `landed` → `from` is queued after
    ///   them; the stale `from` location the UI re-attached is detached (the
    ///   server expunged that UID), so the message stays listed in `from`
    ///   while in flight.
    fn reconcile_move(
        &mut self,
        op: &PendingOp,
        message_id: i64,
        from: &str,
        to_folder_id: i64,
        landed: (&str, u32, Option<u32>),
    ) -> Result<(), Abort> {
        let (to, new_uid, validity) = landed;
        let current = self
            .db
            .pending_ops(self.account_id)?
            .into_iter()
            .find(|row| row.id == op.id);
        if let Some(current) = current {
            let rewritten = PendingAction::decode(&current.payload);
            if let Some(PendingAction::Move {
                to: wanted,
                to_folder_id: wanted_id,
                ..
            }) = &rewritten
            {
                if wanted == to {
                    self.db.complete_op_if_unchanged(
                        current.id,
                        &current.kind,
                        &current.payload,
                    )?;
                    self.retarget_later_ops(op.id, message_id, from, landed)?;
                    return Ok(());
                }
                self.db.detach_location(message_id, to_folder_id)?;
                if self.db.message_locations(message_id)?.is_empty() {
                    if let Some(target) = self.db.folder_by_id(*wanted_id)? {
                        self.db.move_message_to_folder(message_id, &target.path)?;
                    }
                }
            } else {
                self.db.detach_location(message_id, to_folder_id)?;
            }
            // Includes the rewritten op itself (id > op.id - 1).
            self.retarget_later_ops(op.id - 1, message_id, from, landed)?;
            return Ok(());
        }
        // Cancelled: the UI expects the message back in `from`.
        self.retarget_later_ops(op.id, message_id, from, landed)?;
        let (Some(source), Some(message)) = (
            self.db.folder_by_remote_name(self.account_id, from)?,
            self.db.get_message(message_id)?,
        ) else {
            return Ok(());
        };
        self.db.detach_location(message_id, to_folder_id)?;
        self.db.detach_location(message_id, source.id)?;
        let back = PendingAction::Move {
            from: to.to_string(),
            uid: new_uid,
            to: from.to_string(),
            to_folder_id: source.id,
            uid_validity: validity,
            message_id_hdr: message.message_id_hdr,
        };
        self.db.enqueue_op(
            self.account_id,
            back.kind(),
            Some(message_id),
            &back.encode(),
        )?;
        enqueue_command(&mut self.queue, Command::ProcessQueue);
        Ok(())
    }

    /// Ops queued after `after_op` for the same message that still act on
    /// its old folder `from` now act on `landed` (`uid` 0 = unresolved).
    /// Compare-and-swap per row, re-read when the UI changed it meanwhile.
    fn retarget_later_ops(
        &mut self,
        after_op: i64,
        message_id: i64,
        from: &str,
        landed: (&str, u32, Option<u32>),
    ) -> Result<(), Abort> {
        let (folder, new_uid, validity) = landed;
        for _ in 0..RETARGET_ROUNDS {
            let mut lost_race = false;
            for op in self.db.pending_ops(self.account_id)? {
                if op.id <= after_op || op.message_id != Some(message_id) {
                    continue;
                }
                let Some(mut action) = PendingAction::decode(&op.payload) else {
                    continue;
                };
                if action.source().0 != from {
                    continue;
                }
                action.retarget(folder, new_uid, validity);
                lost_race |= !self.db.update_op_if_unchanged(
                    op.id,
                    &op.kind,
                    &op.payload,
                    action.kind(),
                    &action.encode(),
                )?;
            }
            if !lost_race {
                break;
            }
        }
        Ok(())
    }

    /// A dropped op left local state diverged: forget the folder's modseq
    /// (forcing a full flag check) and sync it again.
    fn mark_for_resync(&mut self, remote_name: &str) -> Result<(), Abort> {
        if let Some(folder) = self
            .db
            .folder_by_remote_name(self.account_id, remote_name)?
        {
            let mut state = self.db.folder_sync_state(folder.id)?;
            state.highest_modseq = None;
            self.db.set_folder_sync_state(folder.id, &state)?;
            enqueue_command(&mut self.queue, Command::SyncFolder(folder.id));
        }
        Ok(())
    }

    /// Delay before retry number `n` (0-based) of an outgoing row.
    fn send_retry_delay(&self, n: u32) -> i64 {
        let delays = &self.options.send_retry_delays;
        delays
            .get(n as usize)
            .or(delays.last())
            .map_or(0, |delay| delay.as_secs() as i64)
    }

    /// Sends due outbox rows and retries pending Sent copies.
    ///
    /// State machine (`storage::OutgoingState`): a `queued` row is claimed
    /// (`sending` + lease) so no other worker sends it too, then
    /// - accepted → `append_pending` (raw kept) until the Sent copy is
    ///   filed (or right away deleted when the server files it itself);
    /// - transient failure (4xx, connection/auth before the data) →
    ///   `queued` again with back-off; attempts are not used up;
    /// - permanent rejection (5xx) → `queued` with back-off, `failed` after
    ///   [`MAX_SEND_ATTEMPTS`];
    /// - uncertain (connection lost after the data) → `maybe_sent`, never
    ///   resent automatically.
    ///
    /// Runs under the per-account lock; `sending` rows whose lease is older
    /// than [`SEND_LEASE`] belonged to a worker that died mid-send and
    /// become `maybe_sent`.
    fn process_outbox(&mut self) -> Result<(), Abort> {
        let lock = self.account_lock.clone();
        let Some(_guard) = Self::try_account_lock(&lock) else {
            self.retry_after_handover();
            return Ok(());
        };
        let now = unix_now();
        for id in self
            .db
            .expire_outgoing_leases(self.account_id, now - SEND_LEASE.as_secs() as i64)?
        {
            self.emit(SyncEvent::SendFailed {
                account_id: self.account_id,
                outbox_id: id,
                error: "the app was interrupted while sending; it may have been sent".into(),
                permanent: true,
            });
        }
        for (id, error) in
            self.db
                .give_up_outgoing(self.account_id, now, SEND_GIVE_UP_AFTER.as_secs() as i64)?
        {
            self.emit(SyncEvent::SendFailed {
                account_id: self.account_id,
                outbox_id: id,
                error: error.unwrap_or_else(|| "not sent in time".into()),
                permanent: true,
            });
        }
        let rows = self.db.due_outgoing(self.account_id, now)?;
        let mut sender: Option<Box<dyn MailSender>> = None;
        let mut result = Ok(());
        for row in rows {
            if let Err(abort) = self.check_interrupts() {
                result = Err(abort);
                break;
            }
            if row.state == OutgoingState::AppendPending {
                if let Err(abort) = self.retry_sent_copy(&row) {
                    result = Err(abort);
                    break;
                }
                continue;
            }
            if row.attempts >= MAX_SEND_ATTEMPTS {
                // Rows from before the state machine that already used up
                // their attempts.
                let error = row.last_error.clone().unwrap_or_default();
                self.db
                    .fail_outgoing(row.id, &error, 0, MAX_SEND_ATTEMPTS)?;
                self.emit(SyncEvent::SendFailed {
                    account_id: self.account_id,
                    outbox_id: row.id,
                    error,
                    permanent: true,
                });
                continue;
            }
            if !self.db.claim_outgoing(row.id, now)? {
                continue;
            }
            let attempt = match &mut sender {
                Some(sender) => Ok(sender),
                None => self
                    .connector
                    .connect_sender(&self.cancel)
                    .map(|connected| sender.insert(connected))
                    .map_err(SendError::from),
            };
            match attempt.and_then(|sender| sender.send(&row.sender, &row.recipients, &row.raw)) {
                Ok(()) => self.sent(&row)?,
                Err(error) => {
                    let stop = self.send_failed(&row, error, now)?;
                    if self.cancel.is_cancelled() {
                        result = Err(Abort::Shutdown);
                        break;
                    }
                    if stop {
                        // Same server, same problem: the rest waits.
                        break;
                    }
                    sender = None;
                }
            }
        }
        self.schedule_outbox_wake()?;
        result
    }

    /// Mail sent to the account itself reaches its Inbox in a second or two, but a
    /// server's IDLE may say so much later (Gmail took ~25 s when measured): the Inbox
    /// is checked again at each of `options.self_sent_checks` after the send.
    fn check_inbox_after_self_send(&mut self, row: &OutgoingRow) -> Result<(), Abort> {
        let to_self = row
            .recipients
            .iter()
            .any(|recipient| recipient.eq_ignore_ascii_case(&row.sender));
        if self.pop3 || !to_self {
            return Ok(());
        }
        let folders = self.db.list_folders(self.account_id)?;
        let Some(inbox) = folders.iter().find(|folder| folder.path == system::INBOX) else {
            return Ok(());
        };
        let now = Instant::now();
        self.inbox_checks.extend(
            self.options
                .self_sent_checks
                .iter()
                .map(|delay| (now + *delay, inbox.id)),
        );
        Ok(())
    }

    /// The server accepted `row`: keep its raw for the Sent copy (unless the
    /// server files it), announce it, then try the copy.
    fn sent(&mut self, row: &OutgoingRow) -> Result<(), Abort> {
        if self.pop3 {
            self.store_sent_copy(row)?;
        }
        let files_copy = !self.pop3 && !self.connector.saves_sent_copy();
        if files_copy {
            self.db.mark_outgoing_append_pending(row.id)?;
        } else {
            self.db.complete_outgoing(row.id)?;
            self.sent_is_stale = true;
        }
        self.emit(SyncEvent::Sent {
            account_id: self.account_id,
            outbox_id: row.id,
        });
        self.check_inbox_after_self_send(row)?;
        self.mark_answered(&row.raw)?;
        if files_copy {
            self.retry_sent_copy(row)?;
        }
        Ok(())
    }

    /// The message the one just sent replies to is marked replied, here and on the
    /// server: SMTP knows nothing of the mailbox.
    fn mark_answered(&mut self, raw: &[u8]) -> Result<(), Abort> {
        let Some(id) = mail_core::parse_message(raw).and_then(|parsed| parsed.in_reply_to) else {
            return Ok(());
        };
        let mut changed = false;
        for id in self.db.messages_with_message_id(self.account_id, &id)? {
            let outcome = set_answered(&self.db, id)?;
            changed |= outcome.changed;
            if outcome.needs_sync {
                enqueue_command(&mut self.queue, Command::ProcessQueue);
            }
        }
        if changed {
            self.mailbox_changed();
        }
        Ok(())
    }

    /// Records a failed send by its classification; releases the claim in
    /// every case. Returns whether the remaining rows should wait (the
    /// failure is about the connection, not this message).
    fn send_failed(
        &mut self,
        row: &OutgoingRow,
        error: SendError,
        now: i64,
    ) -> Result<bool, Abort> {
        let message = error.to_string();
        let (permanent, stop) = match error.failure {
            SendFailure::Transient => {
                let next = now + self.send_retry_delay(row.deferrals);
                self.db.defer_outgoing(row.id, &message, next)?;
                (false, is_connection_error(error.error.kind))
            }
            SendFailure::Permanent => {
                let next = now + self.send_retry_delay(row.attempts);
                let state = self
                    .db
                    .fail_outgoing(row.id, &message, next, MAX_SEND_ATTEMPTS)?;
                (state == OutgoingState::Failed, false)
            }
            SendFailure::Uncertain => {
                self.db.mark_outgoing_maybe_sent(row.id, &message)?;
                (true, true)
            }
        };
        self.emit(SyncEvent::SendFailed {
            account_id: self.account_id,
            outbox_id: row.id,
            error: message,
            permanent,
        });
        Ok(stop)
    }

    /// Wakes the command loop when the earliest backed-off outbox row is due.
    fn schedule_outbox_wake(&mut self) -> Result<(), Abort> {
        let now = unix_now();
        self.outbox_wake = self
            .db
            .next_outgoing_due(self.account_id, now)?
            .map(|at| Instant::now() + Duration::from_secs((at - now).max(0) as u64));
        Ok(())
    }

    fn sent_folder(&self) -> Result<Option<String>, Abort> {
        Ok(self
            .db
            .list_folders(self.account_id)?
            .into_iter()
            .find(|f| f.path == system::SENT)
            .and_then(|f| f.remote_name))
    }

    /// Files the copy of an accepted message in Sent (IMAP APPEND), then
    /// deletes the row. A failure keeps the row `append_pending` with
    /// back-off; after [`MAX_APPEND_DEFERRALS`] the copy is given up (the
    /// message itself was sent; it must never be resent for this).
    fn retry_sent_copy(&mut self, row: &OutgoingRow) -> Result<(), Abort> {
        let mut sent = self.sent_folder()?;
        if sent.is_none() {
            // First cycle of a new account: folders are not listed yet.
            self.ensure_connected()?;
            self.sync_folder_list()?;
            sent = self.sent_folder()?;
        }
        let Some(sent) = sent else {
            self.db.complete_outgoing(row.id)?;
            self.emit(SyncEvent::SentCopyFailed {
                account_id: self.account_id,
                outbox_id: row.id,
                error: "no Sent folder on the server".into(),
            });
            return Ok(());
        };
        let seen = MessageFlags {
            seen: true,
            ..Default::default()
        };
        self.ensure_connected()?;
        let copy = mail_core::sent_copy(&row.raw, &row.recipients);
        match self.rm()?.append(&sent, seen, &copy) {
            Ok(()) => {
                self.db.complete_outgoing(row.id)?;
                self.sent_is_stale = true;
                Ok(())
            }
            Err(error) => {
                let deferrals = if row.state == OutgoingState::AppendPending {
                    row.deferrals
                } else {
                    0
                };
                if deferrals + 1 >= MAX_APPEND_DEFERRALS {
                    self.db.complete_outgoing(row.id)?;
                    self.emit(SyncEvent::SentCopyFailed {
                        account_id: self.account_id,
                        outbox_id: row.id,
                        error: error.to_string(),
                    });
                } else {
                    let next = unix_now() + self.send_retry_delay(deferrals);
                    self.db.defer_outgoing(row.id, &error.to_string(), next)?;
                }
                if is_connection_error(error.kind) {
                    return Err(error.into());
                }
                self.status(AccountStatus::Error {
                    error: error.to_string(),
                });
                Ok(())
            }
        }
    }

    /// Updates the contact catalog from a message that just arrived.
    fn record_contacts(&self, folder_path: &str, message: &NewRemoteMessage) -> Result<(), Abort> {
        if let Some(account) = self.db.get_account(self.account_id)? {
            contacts::record_message(&self.db, &account, folder_path, message)?;
        }
        Ok(())
    }

    /// Remembers how the server writes folder names, for naming new ones.
    fn save_folder_naming(&self, remote: &[RemoteFolder]) -> Result<(), Abort> {
        self.db
            .set_folder_prefix(self.account_id, &folder_prefix_of(remote))?;
        let delimiters: Vec<(&str, Option<&str>)> = remote
            .iter()
            .map(|folder| {
                let delimiter = folder.delimiter.as_deref().filter(|d| !d.is_empty());
                (folder.name.as_str(), delimiter)
            })
            .collect();
        self.db
            .set_folder_delimiters(self.account_id, &delimiters)?;
        Ok(())
    }

    fn folder_op_waiting(&self) -> Result<bool, Abort> {
        Ok(self
            .db
            .pending_ops(self.account_id)?
            .iter()
            .any(|op| op.kind == FOLDER_OP_KIND))
    }

    /// Syncs a folder; one that vanished or the server refused is skipped.
    fn sync_folder_or_skip(&mut self, folder: &Folder) -> Result<(), Abort> {
        match self.sync_folder_unless_waiting(folder) {
            Err(Abort::Remote(error)) if !is_connection_error(error.kind) => {
                self.status(AccountStatus::Error {
                    error: error.to_string(),
                });
                Ok(())
            }
            other => other,
        }
    }

    /// Syncs a folder, unless a change still queued means the server doesn't have it yet.
    fn sync_folder_unless_waiting(&mut self, folder: &Folder) -> Result<(), Abort> {
        match self.sync_folder(folder) {
            Err(Abort::Remote(error))
                if error.kind == RemoteErrorKind::NotFound && self.folder_op_waiting()? =>
            {
                Ok(())
            }
            result => result,
        }
    }

    /// Applies the server folder list; emits `FoldersChanged` on changes.
    fn sync_folder_list(&mut self) -> Result<(), Abort> {
        let remote = self.rm()?.list_folders()?;
        let local = self.db.list_folders(self.account_id)?;
        // A folder change still queued is on the local list and not yet on the server's:
        // going by the server's now would delete the local one, and its messages with it.
        // Checked after both reads: changes queue before they touch the local list, so one
        // not seen here isn't in what was read either.
        if self.folder_op_waiting()? {
            return Ok(());
        }
        let plan = plan_folders(&remote, &local);
        if plan.is_empty() {
            return self.save_folder_naming(&remote);
        }
        let mut lost_mail = !plan.deletes.is_empty();
        for upsert in &plan.upserts {
            let id = self.db.upsert_remote_folder(
                self.account_id,
                &upsert.path,
                &upsert.display_name,
                &upsert.remote_name,
                upsert.role.as_deref(),
            )?;
            if upsert.reset {
                self.db.clear_folder_locations(id)?;
                self.db
                    .set_folder_sync_state(id, &FolderSyncState::default())?;
                lost_mail = true;
            }
        }
        for id in plan.deletes {
            self.db.delete_folder(id)?;
        }
        self.save_folder_naming(&remote)?;
        self.emit(SyncEvent::FoldersChanged {
            account_id: self.account_id,
        });
        if lost_mail {
            self.mailbox_changed();
        }
        Ok(())
    }

    fn sync_folder(&mut self, folder: &Folder) -> Result<(), Abort> {
        let outer = self.folder_in_progress.replace(folder.id);
        let result = self.sync_folder_now(folder);
        self.folder_in_progress = outer;
        result
    }

    fn sync_folder_now(&mut self, folder: &Folder) -> Result<(), Abort> {
        let Some(name) = folder.remote_name.clone() else {
            return Ok(());
        };
        let label = if folder.display_name.is_empty() {
            folder.path.clone()
        } else {
            folder.display_name.clone()
        };
        let progress = |done: usize, total: usize| AccountStatus::Syncing {
            folder: label.clone(),
            done: done as u32,
            total: total as u32,
        };
        self.status(progress(0, 0));

        // What is stored is read before the server's list: the account's other worker may
        // file mail here meanwhile (a move's COPYUID), and a message read after the list
        // would look expunged.
        let before = self.db.folder_sync_state(folder.id)?;
        let uid_next_before = before.uid_next;
        let local = LocalFolderState {
            sync: before,
            uids: self
                .db
                .folder_uids(folder.id)?
                .into_iter()
                .map(|(uid, _)| uid)
                .collect(),
        };
        let status = self.rm()?.select(&name)?;
        let queued = in_flight_uids(&self.db.pending_ops(self.account_id)?, &name);
        let plan = if folder_unchanged(&local, &status, self.window, &queued) {
            // Nothing arrived, left or changed since the last sync: no UID list, no flags.
            FolderSyncPlan::default()
        } else {
            let remote_uids = self.rm()?.uids(&name)?;
            // Read after the list: an op queued meanwhile still counts.
            let ops = self.db.pending_ops(self.account_id)?;
            let in_flight = in_flight_uids(&ops, &name);
            plan_folder(&local, &status, &remote_uids, self.window, &in_flight)
        };

        if plan.reset {
            self.db.clear_folder_locations(folder.id)?;
        }
        // Mail leaving Junk on the server may have been taken out of it elsewhere.
        let left_junk: Vec<String> = if folder.path == system::JUNK && !plan.removed.is_empty() {
            self.headers_at(folder.id, &plan.removed)
        } else {
            Vec::new()
        };
        if !plan.removed.is_empty() {
            self.db.remove_locations(folder.id, &plan.removed)?;
        }
        for header in &left_junk {
            junk::learn_from_server(&self.db, self.account_id, Some(header));
        }
        if plan.reset || !plan.removed.is_empty() {
            self.mailbox_changed();
        }

        let announce = should_announce(&folder.path, &before, plan.reset);
        let learns_junk = learns_junk_senders(&folder.path, &before, plan.reset);
        let total = plan.to_fetch.len();
        let mut done = 0;
        let mut notices = Vec::new();
        for batch in plan.to_fetch.chunks(HEADER_BATCH) {
            self.between_batches()?;
            let headers = self.fetch_readable_headers(&name, batch)?;
            // Read after the fetch: the UI may have queued an edit meanwhile,
            // and these flags predate it.
            let flags_pending = messages_with_pending_flags(&self.db.pending_ops(self.account_id)?);
            for header in headers {
                let parsed = parse_header_block(&header.header).unwrap_or_default();
                let message = new_remote_message(&header, &parsed);
                // New to the folder since its last sync, not just new to this database
                // (a wider sync window brings in old mail).
                let new_here = uid_next_before.is_some_and(|next| header.uid >= next);
                let spam_filtered = learns_junk
                    && new_here
                    && !junk::copy_in_junk(
                        &self.db,
                        self.account_id,
                        message.message_id_hdr.as_deref(),
                    );
                let insert = self.db.record_remote_message(
                    self.account_id,
                    folder.id,
                    header.uid,
                    &message,
                )?;
                if insert.created {
                    self.record_contacts(&folder.path, &message)?;
                }
                if !insert.created && !flags_pending.contains(&insert.message_id) {
                    // Merged into a known message (other label, moved mail):
                    // the server's flags for this copy are current — unless
                    // a queued flag edit has not reached the server yet.
                    self.db.apply_remote_flags(
                        folder.id,
                        header.uid,
                        message.unread,
                        message.starred,
                        message.answered,
                    )?;
                }
                let arrived = is_new_arrival(
                    insert.created,
                    message.gm_msgid,
                    header.uid,
                    uid_next_before,
                );
                if spam_filtered {
                    let source = JunkSource {
                        account_id: self.account_id,
                        message_id: insert.message_id,
                        header: message.message_id_hdr.as_deref(),
                    };
                    junk::learn_from_spam_filter(&self.db, &message.sender_email, source);
                }
                if announce && new_here {
                    junk::learn_from_server(
                        &self.db,
                        self.account_id,
                        message.message_id_hdr.as_deref(),
                    );
                }
                if announce && arrived && self.is_recent(insert.created, insert.message_id) {
                    self.to_filter.push_back(insert.message_id);
                }
                notices.extend(notice_for_new(
                    insert.message_id,
                    &message,
                    arrived,
                    announce,
                ));
            }
            done += batch.len();
            self.status(progress(done, total));
            self.mailbox_changed();
        }

        let mut flags_changed = false;
        for chunk in plan.flags_check.chunks(FLAG_BATCH) {
            self.between_batches()?;
            let flags = self
                .rm()?
                .fetch_flags(&name, chunk, plan.flags_changed_since)?;
            // Re-read: the UI may have queued an edit while we fetched.
            let ops = self.db.pending_ops(self.account_id)?;
            let in_flight = in_flight_uids(&ops, &name);
            let flags_pending = messages_with_pending_flags(&ops);
            let owners: HashMap<u32, i64> = self.db.folder_uids(folder.id)?.into_iter().collect();
            for remote in flags {
                let pending = owners
                    .get(&remote.uid)
                    .is_some_and(|message_id| flags_pending.contains(message_id));
                if in_flight.contains(&remote.uid) || pending {
                    continue;
                }
                flags_changed |= self.db.apply_remote_flags(
                    folder.id,
                    remote.uid,
                    !remote.flags.seen,
                    remote.flags.flagged,
                    remote.flags.answered,
                )?;
            }
        }
        if flags_changed {
            self.mailbox_changed();
        }

        self.db.set_folder_sync_state(
            folder.id,
            &FolderSyncState {
                uid_validity: Some(status.uid_validity),
                uid_next: status.uid_next,
                highest_modseq: status.highest_modseq,
                exists: Some(status.exists),
                synced_at: Some(unix_now()),
            },
        )?;
        // A folder's first sync changes how it shows even when it is empty: it no
        // longer waits for its mail.
        if before.synced_at.is_none() {
            self.mailbox_changed();
        }
        let mut filtered = Ok(());
        if folder.path == system::INBOX {
            self.newest_at_inbox_sync = Some(self.db.newest_message_id()?);
            filtered = self.run_filters(&mut notices);
        }
        self.announce_new_mail(notices);
        filtered?;
        if self.bodies_later {
            return Ok(());
        }
        self.prefetch_bodies(folder, &name)
    }

    /// The `Message-ID`s of the mail at these UIDs of the folder; best effort, like
    /// everything Junk teaches, so a failed read never fails the sync.
    fn headers_at(&self, folder_id: i64, uids: &[u32]) -> Vec<String> {
        let Ok(owners) = self.db.folder_uids(folder_id) else {
            return Vec::new();
        };
        let owners: HashMap<u32, i64> = owners.into_iter().collect();
        uids.iter()
            .filter_map(|uid| owners.get(uid))
            .filter_map(|&id| self.db.message_sender_place(id).ok().flatten())
            .filter_map(|place| place.message_id_hdr)
            .collect()
    }

    /// Downloads the newest headers-only bodies of the folder (small ones).
    fn prefetch_bodies(&mut self, folder: &Folder, name: &str) -> Result<(), Abort> {
        let (limit, max_size) = if folder.path == system::INBOX {
            (self.options.body_prefetch_inbox, self.options.max_body_size)
        } else {
            (self.options.body_prefetch, self.options.max_body_size_other)
        };
        if limit == 0 {
            return Ok(());
        }
        let candidates =
            self.db
                .folder_messages_without_body(folder.id, limit, u64::from(max_size))?;
        let mut stored = false;
        for (message_id, uid) in candidates {
            self.between_batches()?;
            match self.download_body(message_id, name, uid) {
                Ok(()) => {
                    stored = true;
                    self.emit(SyncEvent::BodyReady { message_id });
                }
                Err(Abort::Remote(error)) if !is_connection_error(error.kind) => {}
                Err(other) => return Err(other),
            }
        }
        if stored {
            self.mailbox_changed();
        }
        Ok(())
    }

    fn download_body(&mut self, message_id: i64, folder: &str, uid: u32) -> Result<(), Abort> {
        let raw = self.rm()?.fetch_body(folder, uid)?;
        let Some(body) = body_content_within(&raw, self.options.max_message_body) else {
            self.rejected_bodies.insert(message_id);
            return Err(
                RemoteError::new(RemoteErrorKind::TooLarge, "message body over the limit").into(),
            );
        };
        self.db.store_body(
            message_id,
            &raw,
            &body.content,
            body.format,
            &body.plain_text,
            &body.preview,
            &body.attachments,
        )?;
        Ok(())
    }

    /// On-demand body: emits `BodyReady` / `BodyFailed`; returns `Err` only
    /// when the connection (or the worker) must stop.
    fn fetch_body_command(&mut self, message_id: i64) -> Result<(), Abort> {
        match self.try_fetch_body(message_id) {
            Ok(()) => {
                self.emit(SyncEvent::BodyReady { message_id });
                Ok(())
            }
            Err(Abort::Shutdown) => Err(Abort::Shutdown),
            Err(Abort::Remote(error)) if error.kind == RemoteErrorKind::TooLarge => {
                self.emit(SyncEvent::BodyRejected { message_id });
                Ok(())
            }
            Err(Abort::Remote(error)) => {
                self.emit(SyncEvent::BodyFailed {
                    message_id,
                    error: error.to_string(),
                });
                if is_connection_error(error.kind) {
                    Err(error.into())
                } else {
                    Ok(())
                }
            }
            Err(Abort::Db(error)) => {
                self.emit(SyncEvent::BodyFailed {
                    message_id,
                    error: error.to_string(),
                });
                Ok(())
            }
        }
    }

    fn try_fetch_body(&mut self, message_id: i64) -> Result<(), Abort> {
        // Once per session: opening it again shouldn't download it all again.
        if self.rejected_bodies.contains(&message_id) {
            return Err(
                RemoteError::new(RemoteErrorKind::TooLarge, "message body over the limit").into(),
            );
        }
        let not_found = |what: &str| RemoteError::new(RemoteErrorKind::NotFound, what);
        let Some(message) = self.db.get_message(message_id)? else {
            return Err(not_found("message no longer exists").into());
        };
        if message.account_id != self.account_id {
            return Err(not_found("message belongs to another account").into());
        }
        if message.body_state == BODY_STATE_FULL {
            return Ok(());
        }
        if self.auth_failed {
            return Err(RemoteError::new(RemoteErrorKind::Auth, "sign-in failed").into());
        }
        let Some((folder, uid)) = self
            .db
            .message_locations(message_id)?
            .into_iter()
            .find_map(|l| l.remote_name.map(|name| (name, l.uid)))
        else {
            return Err(not_found("message is not on the server yet").into());
        };
        self.ensure_connected()?;
        self.download_body(message_id, &folder, uid)
    }

    /// Starts (or restarts) the IDLE thread on the Inbox when the server
    /// supports it.
    fn ensure_idle_thread(&mut self) {
        if self.options.idle_timeout.is_zero() || self.idle_unsupported.load(Ordering::SeqCst) {
            return;
        }
        if self.idle.as_ref().is_some_and(|idle| !idle.is_finished()) {
            return;
        }
        if let Some(remote) = self.remote.as_deref() {
            if !remote.capabilities().idle {
                self.idle_unsupported.store(true, Ordering::SeqCst);
                return;
            }
        }
        let Ok(folders) = self.db.list_folders(self.account_id) else {
            return;
        };
        let Some(inbox) = folders.into_iter().find(|f| f.path == system::INBOX) else {
            return;
        };
        let Some(folder_name) = inbox.remote_name else {
            return;
        };
        let setup = IdleSetup {
            connector: self.connector.clone(),
            cancel: self.cancel.clone(),
            poke: self.poke.clone(),
            folder_id: inbox.id,
            folder_name,
            timeout: self.options.idle_timeout,
            unsupported: self.idle_unsupported.clone(),
            nudge: self.idle_nudge.clone(),
            backoff: Backoff::new(self.options.retry_base, self.options.retry_max),
        };
        self.idle = std::thread::Builder::new()
            .name(format!("bgmail-idle-{}", self.account_id))
            .spawn(move || run_idle(setup))
            .ok();
    }
}

pub(crate) struct IdleSetup {
    pub connector: Arc<dyn MailConnector>,
    pub cancel: CancelToken,
    pub poke: Sender<Command>,
    pub folder_id: i64,
    pub folder_name: String,
    pub timeout: Duration,
    pub unsupported: Arc<AtomicBool>,
    /// The worker's "try again now" (`Reconnect`): ends a back-off wait early.
    pub nudge: Arc<AtomicBool>,
    pub backoff: Backoff,
}

/// Waits out the IDLE thread's next back-off delay; a nudge ends it early and resets
/// the back-off. `false` when cancelled meanwhile.
fn idle_pause(setup: &mut IdleSetup) -> bool {
    let deadline = Instant::now() + setup.backoff.next_delay();
    while !setup.cancel.is_cancelled() {
        if setup.nudge.swap(false, Ordering::SeqCst) {
            setup.backoff.reset();
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        std::thread::sleep((deadline - now).min(SLEEP_STEP));
    }
    false
}

/// IDLE loop on its own connection: every change pokes the worker with
/// `SyncFolder(inbox)`. Exits on cancellation, a closed worker, auth failure
/// or `Unsupported` (then the worker relies on polling alone).
pub(crate) fn run_idle(mut setup: IdleSetup) {
    while !setup.cancel.is_cancelled() {
        let mut remote = match setup.connector.connect(&setup.cancel) {
            Ok(remote) => remote,
            Err(error) if error.kind == RemoteErrorKind::Auth => return,
            Err(_) => {
                if !idle_pause(&mut setup) {
                    return;
                }
                continue;
            }
        };
        loop {
            match remote.idle(&setup.folder_name, setup.timeout, &setup.cancel) {
                Ok(IdleOutcome::Changed) => {
                    setup.backoff.reset();
                    if setup
                        .poke
                        .send(Command::SyncFolder(setup.folder_id))
                        .is_err()
                    {
                        return;
                    }
                }
                Ok(IdleOutcome::Timeout) => setup.backoff.reset(),
                Ok(IdleOutcome::Stopped) => return,
                Err(error) if error.kind == RemoteErrorKind::Unsupported => {
                    setup.unsupported.store(true, Ordering::SeqCst);
                    remote.logout();
                    return;
                }
                Err(error) if error.kind == RemoteErrorKind::Auth => return,
                Err(_) => break,
            }
            if setup.cancel.is_cancelled() {
                return;
            }
        }
        if !idle_pause(&mut setup) {
            return;
        }
    }
}

/// Deletes `uids` of `folder` for good through `trash`, as Gmail needs: one move of
/// them all, then one delete there, found by the UIDs the move reports or else by
/// their `headers` (Message-IDs).
fn delete_through_trash(
    remote: &mut dyn MailRemote,
    folder: &str,
    uids: &[u32],
    trash: &str,
    headers: &[&str],
) -> Result<(), RemoteError> {
    let in_trash = match remote.move_messages(folder, uids, trash)? {
        Some(moved) if !moved.is_empty() => moved,
        _ => {
            let mut found = Vec::new();
            for header in headers {
                found.extend(remote.find_uid_by_message_id(trash, header)?);
            }
            found
        }
    };
    if in_trash.is_empty() {
        return Ok(());
    }
    remote.delete_messages(trash, &in_trash)
}

/// Whether a Gmail message with `labels` shows somewhere besides All Mail once the labels
/// in `deleting` (decoded names) are gone: in the Inbox, Sent, Drafts, Starred (as Gmail
/// keeps it there) or another label. Important is a mark, not a place. Labels compare
/// decoded, whichever form the server sends them in.
fn shows_elsewhere(labels: &[String], deleting: &HashSet<String>) -> bool {
    labels.iter().any(|label| {
        !deleting.contains(&decode_imap_utf7(label)) && !label.eq_ignore_ascii_case("\\Important")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_core::fake::{FakeConnector, FakeRemote, FakeSender};

    #[test]
    fn a_gmail_message_shows_elsewhere_only_in_a_place_that_stays() {
        let deleting: HashSet<String> = ["Work".to_string(), "Work/Acme".to_string()].into();
        let labels =
            |items: &[&str]| -> Vec<String> { items.iter().map(|item| item.to_string()).collect() };
        assert!(!shows_elsewhere(&[], &deleting));
        assert!(!shows_elsewhere(&labels(&["Work", "Work/Acme"]), &deleting));
        assert!(!shows_elsewhere(
            &labels(&["Work", "\\IMPORTANT"]),
            &deleting
        ));
        // A name in either form: Gmail's own, or the mailbox name's modified UTF-7.
        let accented: HashSet<String> = ["Requisições".to_string()].into();
        assert!(!shows_elsewhere(&labels(&["Requisi&AOcA9Q-es"]), &accented));
        assert!(!shows_elsewhere(&labels(&["Requisições"]), &accented));
        for place in [
            "\\Inbox",
            "\\Sent",
            "\\Draft",
            "\\Starred",
            "Clients",
            "Work/Other",
        ] {
            assert!(
                shows_elsewhere(&labels(&["Work", place]), &deleting),
                "{place}"
            );
        }
    }

    #[test]
    fn backoff_doubles_up_to_the_cap_and_resets() {
        let mut backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(300));
        let delays: Vec<u64> = (0..12).map(|_| backoff.next_delay().as_secs()).collect();
        assert_eq!(
            delays,
            vec![1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300, 300]
        );
        for _ in 0..100 {
            backoff.next_delay();
        }
        assert_eq!(backoff.next_delay(), Duration::from_secs(300));
        backoff.reset();
        assert_eq!(backoff.next_delay(), Duration::from_secs(1));
    }

    #[test]
    fn mail_without_a_location_waits_for_both_workers_after_the_queue() {
        let gate = PurgeGate::default();
        let run = gate.run();
        assert!(
            !gate.synced(Role::Main, run),
            "the background hasn't synced yet"
        );
        assert!(
            gate.synced(Role::Background, run),
            "the second to finish purges"
        );

        // A replay overlapping a sync leaves the purge to the next.
        let run = gate.run();
        gate.queue_ran();
        assert!(!gate.synced(Role::Background, run));
        gate.queue_ran();
        assert!(!gate.synced(Role::Main, run));
        let run = gate.run();
        assert!(
            !gate.synced(Role::Background, run),
            "main synced before the replay"
        );
        assert!(gate.synced(Role::Main, run));
    }

    #[test]
    fn connection_errors() {
        use RemoteErrorKind::*;
        for kind in [Auth, Network, Tls, Cancelled] {
            assert!(is_connection_error(kind), "{kind:?}");
        }
        for kind in [Protocol, NotFound, Unsupported, Other] {
            assert!(!is_connection_error(kind), "{kind:?}");
        }
    }

    #[test]
    fn enqueue_command_coalesces() {
        let mut queue = VecDeque::new();
        assert!(!enqueue_command(&mut queue, Command::SyncFolder(1)));
        enqueue_command(&mut queue, Command::SyncFolder(1));
        enqueue_command(&mut queue, Command::ProcessQueue);
        enqueue_command(&mut queue, Command::FetchBody(5));
        enqueue_command(&mut queue, Command::FetchBody(6));
        enqueue_command(&mut queue, Command::FetchBody(5));
        assert_eq!(
            Vec::from(queue.clone()),
            vec![
                Command::FetchBody(5),
                Command::FetchBody(6),
                Command::SyncFolder(1),
                Command::ProcessQueue
            ]
        );
        enqueue_command(&mut queue, Command::Search("a".into()));
        enqueue_command(&mut queue, Command::Search("ab".into()));
        assert_eq!(queue.remove(2), Some(Command::Search("ab".into())));
        assert!(!queue.iter().any(|c| matches!(c, Command::Search(_))));

        enqueue_command(&mut queue, Command::SyncNow);
        enqueue_command(&mut queue, Command::SyncFolder(2));
        enqueue_command(&mut queue, Command::ProcessQueue);
        enqueue_command(&mut queue, Command::SyncNow);
        enqueue_command(&mut queue, Command::Reconnect);
        enqueue_command(&mut queue, Command::Reconnect);
        assert_eq!(
            Vec::from(queue.clone()),
            vec![
                Command::FetchBody(5),
                Command::FetchBody(6),
                Command::SyncNow,
                Command::Reconnect
            ]
        );
        assert!(enqueue_command(&mut queue, Command::Shutdown));
        assert_eq!(queue.len(), 4);
    }

    #[test]
    fn idle_pause_ends_early_on_a_nudge_or_when_cancelled() {
        let connector = FakeConnector::default();
        let long = |connector: &FakeConnector| {
            let (mut setup, _) = idle_setup(connector);
            setup.backoff = Backoff::new(Duration::from_secs(30), Duration::from_secs(60));
            setup
        };
        let (mut setup, _commands) = idle_setup(&connector);
        assert!(idle_pause(&mut setup), "a short delay runs out");

        // The worker's "try again now": over at once, the back-off back to its start.
        let mut setup = long(&connector);
        setup.backoff.next_delay();
        let nudge = setup.nudge.clone();
        let started = Instant::now();
        let handle = std::thread::spawn(move || (idle_pause(&mut setup), setup));
        std::thread::sleep(Duration::from_millis(30));
        nudge.store(true, Ordering::SeqCst);
        let (went_on, mut setup) = handle.join().unwrap();
        assert!(went_on);
        assert!(!nudge.load(Ordering::SeqCst), "taken");
        assert_eq!(setup.backoff.next_delay(), Duration::from_secs(30));
        assert!(started.elapsed() < Duration::from_secs(5));

        let setup = long(&connector);
        let cancel = setup.cancel.clone();
        let handle = std::thread::spawn(move || {
            let mut setup = setup;
            idle_pause(&mut setup)
        });
        std::thread::sleep(Duration::from_millis(30));
        cancel.cancel();
        assert!(!handle.join().unwrap());
    }

    #[test]
    fn emit_never_blocks_on_a_full_or_closed_channel() {
        let (tx, rx) = async_channel::bounded(1);
        emit(&tx, SyncEvent::BodyReady { message_id: 1 });
        emit(&tx, SyncEvent::BodyReady { message_id: 2 });
        assert_eq!(
            rx.try_recv().unwrap(),
            SyncEvent::BodyReady { message_id: 1 }
        );
        drop(rx);
        emit(&tx, SyncEvent::BodyReady { message_id: 3 });
    }

    #[test]
    fn unix_now_is_recent() {
        assert!(unix_now() > 1_700_000_000);
    }

    fn idle_setup(connector: &FakeConnector) -> (IdleSetup, Receiver<Command>) {
        let (poke, commands) = std::sync::mpsc::channel();
        let setup = IdleSetup {
            connector: Arc::new(connector.clone()),
            cancel: CancelToken::new(),
            poke,
            folder_id: 7,
            folder_name: "INBOX".into(),
            timeout: Duration::from_secs(30),
            unsupported: Arc::new(AtomicBool::new(false)),
            nudge: Arc::new(AtomicBool::new(false)),
            backoff: Backoff::new(Duration::from_millis(1), Duration::from_millis(5)),
        };
        (setup, commands)
    }

    #[test]
    fn run_idle_pokes_on_change_and_stops_on_cancel() {
        let server = FakeRemote::new();
        server.add_folder("INBOX", &[]);
        let connector = FakeConnector::new(server.clone(), FakeSender::new());
        connector.fail_next_connect(RemoteErrorKind::Network); // retried
        let (setup, commands) = idle_setup(&connector);
        let cancel = setup.cancel.clone();
        let handle = std::thread::spawn(move || run_idle(setup));
        while !server.calls().iter().any(|c| c == "idle INBOX") {
            std::thread::sleep(Duration::from_millis(1));
        }
        server.deliver("INBOX", b"Subject: x\r\n\r\n", MessageFlags::default());
        assert_eq!(
            commands.recv_timeout(Duration::from_secs(5)).unwrap(),
            Command::SyncFolder(7)
        );
        cancel.cancel();
        handle.join().unwrap();
    }

    #[test]
    fn run_idle_flags_unsupported_and_exits_on_auth() {
        let server = FakeRemote::new();
        server.add_folder("INBOX", &[]);
        server.set_capabilities(mail_core::Capabilities::default());
        let connector = FakeConnector::new(server.clone(), FakeSender::new());
        let (setup, _commands) = idle_setup(&connector);
        let unsupported = setup.unsupported.clone();
        run_idle(setup);
        assert!(unsupported.load(Ordering::SeqCst));
        assert!(server.is_logged_out());

        connector.fail_next_connect(RemoteErrorKind::Auth);
        let (setup, _commands) = idle_setup(&connector);
        let unsupported = setup.unsupported.clone();
        run_idle(setup); // returns instead of retrying forever
        assert!(!unsupported.load(Ordering::SeqCst));

        // IDLE failing with auth on an open connection also exits.
        let server = FakeRemote::new();
        server.add_folder("INBOX", &[]);
        server.fail_next(RemoteErrorKind::Auth);
        let (setup, _commands) = idle_setup(&FakeConnector::new(server, FakeSender::new()));
        run_idle(setup);
    }

    #[test]
    fn a_connection_that_fails_right_after_login_still_backs_off() {
        let server = FakeRemote::new();
        server.add_folder("INBOX", &[]);
        for _ in 0..3 {
            server.fail_next(RemoteErrorKind::Protocol);
        }
        let connector = FakeConnector::new(server.clone(), FakeSender::new());
        let (mut setup, commands) = idle_setup(&connector);
        setup.backoff = Backoff::new(Duration::from_millis(40), Duration::from_secs(10));
        drop(commands);
        let started = Instant::now();
        let handle = std::thread::spawn(move || run_idle(setup));
        while connector.connects() < 4 {
            std::thread::sleep(Duration::from_millis(1));
        }
        // 40 + 80 + 160 ms: at the base delay it would take 120 ms.
        assert!(started.elapsed() >= Duration::from_millis(280));
        // A change made before the IDLE starts is no change to it: poke until it wakes.
        while !handle.is_finished() {
            server.deliver("INBOX", b"Subject: x\r\n\r\n", MessageFlags::default());
            std::thread::sleep(Duration::from_millis(20));
        }
        handle.join().unwrap();
    }

    #[test]
    fn run_idle_reconnects_after_network_errors_and_exits_when_worker_is_gone() {
        let server = FakeRemote::new();
        server.add_folder("INBOX", &[]);
        server.fail_next(RemoteErrorKind::Network); // first idle fails → reconnect
        let connector = FakeConnector::new(server.clone(), FakeSender::new());
        let (setup, commands) = idle_setup(&connector);
        drop(commands);
        let handle = std::thread::spawn(move || run_idle(setup));
        while connector.connects() < 2 {
            std::thread::sleep(Duration::from_millis(1));
        }
        while server.calls().iter().filter(|c| *c == "idle INBOX").count() < 2 {
            std::thread::sleep(Duration::from_millis(1));
        }
        server.deliver("INBOX", b"Subject: x\r\n\r\n", MessageFlags::default());
        handle.join().unwrap(); // poke fails → exits
    }
}
