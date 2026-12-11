//! Messages between the UI and the per-account sync workers.

/// What an account's worker is doing, for the sidebar/status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountStatus {
    Connecting,
    /// `folder` is the storage path or display name of the folder being
    /// synced; `done` / `total` count header fetches in it.
    Syncing {
        folder: String,
        done: u32,
        total: u32,
    },
    /// Up to date; `last_sync` in unix seconds.
    Idle {
        last_sync: i64,
    },
    /// Network/TLS failure; the worker retries by itself in `retry_in_secs`.
    Offline {
        error: String,
        retry_in_secs: u64,
    },
    /// Credentials rejected; no retries until `Command::SyncNow` /
    /// `Command::Reconnect`.
    AuthFailed {
        /// What the server said, without the error kind (shown to the user).
        error: String,
    },
    /// Unexpected failure (protocol, database); the next poll tries again.
    Error {
        error: String,
    },
}

/// One message worth a desktop notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMailNotice {
    pub message_id: i64,
    pub sender: String,
    /// Their address, for the senders whose mail doesn't notify.
    pub sender_email: String,
    pub subject: String,
}

/// Why the engine itself wouldn't go on with a folder change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderRefusal {
    HoldsSystemFolder,
    NoTrash,
    MailKeepsArriving,
}

/// Engine → UI notifications. Ids are storage ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncEvent {
    Status {
        account_id: i64,
        status: AccountStatus,
    },
    /// Messages of the account changed (list/counters must reload).
    MailboxChanged {
        account_id: i64,
    },
    /// The account's folder list changed.
    FoldersChanged {
        account_id: i64,
    },
    /// The background worker is done with what it was asked: a pass over every folder
    /// but the Inbox, or one of them. The account's status already said "up to date" once
    /// its Inbox was.
    FoldersSynced {
        account_id: i64,
    },
    /// Unread mail that arrived in the Inbox after its first sync.
    NewMail {
        account_id: i64,
        messages: Vec<NewMailNotice>,
    },
    BodyReady {
        message_id: i64,
    },
    BodyFailed {
        message_id: i64,
        error: String,
    },
    /// Its body is over the limit: it won't be stored or shown.
    BodyRejected {
        message_id: i64,
    },
    Sent {
        account_id: i64,
        outbox_id: i64,
    },
    /// `permanent`: the engine stopped retrying (the row stays in the outbox
    /// with its `last_error` for the UI to resolve).
    SendFailed {
        account_id: i64,
        outbox_id: i64,
        error: String,
        permanent: bool,
    },
    /// A folder has its new name, the server having agreed; those under it moved too.
    FolderRenamed {
        account_id: i64,
        old_path: String,
        new_path: String,
    },
    /// The server refused to create, rename or delete a folder.
    FolderActionFailed {
        account_id: i64,
        error: String,
        /// Why, when it is not the server's own words.
        refusal: Option<FolderRefusal>,
    },
    /// The message was delivered, but the engine gave up filing its copy in
    /// the Sent folder (the outbox row is gone).
    SentCopyFailed {
        account_id: i64,
        outbox_id: i64,
        error: String,
    },
    /// The account's server was searched, as far as it could be: what it found of `text`,
    /// all of it stored by now.
    SearchFound {
        account_id: i64,
        text: String,
        message_ids: Vec<i64>,
    },
}

/// UI → worker requests. Duplicates waiting in the queue are coalesced.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    /// Full cycle: queue, outbox, folder list, the Inbox; every other folder at the same
    /// time on the background connection.
    SyncNow,
    /// One folder (storage folder id): the Inbox after the queue; any other on the
    /// background connection, ahead of the rest of its pass. The UI sends it for the
    /// folder the user opens.
    SyncFolder(i64),
    /// Download one body now, ahead of any running cycle.
    FetchBody(i64),
    /// Look for a text on the server, where the mail not downloaded is. A later one
    /// takes its place.
    Search(String),
    /// Replay pending ops and send the outbox.
    ProcessQueue,
    /// Forget back-off/auth-failure state, reconnect and sync.
    Reconnect,
    Shutdown,
}
