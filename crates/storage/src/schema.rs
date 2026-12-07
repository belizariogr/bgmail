//! SQLite schema version and DDL.
//!
//! The v1 DDL below is the base every database starts from; later versions are
//! applied as in-place steps by `migration.rs` so existing user data survives.

pub const SCHEMA_VERSION: i64 = 20;

pub const CREATE_ACCOUNTS: &str = "
CREATE TABLE IF NOT EXISTS accounts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    email TEXT NOT NULL UNIQUE
);
";

pub const CREATE_FOLDERS: &str = "
CREATE TABLE IF NOT EXISTS folders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    UNIQUE(account_id, path)
);
";

pub const CREATE_MESSAGES: &str = "
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    sender TEXT NOT NULL,
    sender_email TEXT NOT NULL,
    subject TEXT NOT NULL,
    plain_text TEXT NOT NULL,
    raw_content TEXT NOT NULL,
    raw_format TEXT NOT NULL CHECK (raw_format IN ('html', 'text')),
    preview TEXT NOT NULL,
    search_text TEXT NOT NULL,
    received_at TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    unread INTEGER NOT NULL DEFAULT 0,
    starred INTEGER NOT NULL DEFAULT 0,
    has_attachment INTEGER NOT NULL DEFAULT 0,
    folders_csv TEXT NOT NULL
);
";

pub const CREATE_META: &str = "
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

pub const INDEX_MESSAGES_SEARCH: &str =
    "CREATE INDEX IF NOT EXISTS idx_messages_search ON messages(search_text);";
pub const INDEX_MESSAGES_ACCOUNT: &str =
    "CREATE INDEX IF NOT EXISTS idx_messages_account ON messages(account_id);";
pub const INDEX_MESSAGES_FOLDERS: &str =
    "CREATE INDEX IF NOT EXISTS idx_messages_folders ON messages(folders_csv);";

/// v1 → v2 columns added in place: `(table, column, definition)`.
pub const V2_COLUMNS: &[(&str, &str, &str)] = &[
    ("accounts", "provider", "TEXT NOT NULL DEFAULT 'local'"),
    ("accounts", "config_json", "TEXT NOT NULL DEFAULT '{}'"),
    ("accounts", "sort_order", "INTEGER NOT NULL DEFAULT 0"),
    ("folders", "remote_name", "TEXT"),
    ("folders", "role", "TEXT"),
    ("folders", "uid_validity", "INTEGER"),
    ("folders", "uid_next", "INTEGER"),
    ("folders", "highest_modseq", "INTEGER"),
    ("folders", "synced_at", "INTEGER"),
    ("messages", "message_id_hdr", "TEXT"),
    ("messages", "in_reply_to", "TEXT"),
    ("messages", "references_hdr", "TEXT NOT NULL DEFAULT ''"),
    ("messages", "thread_id", "TEXT"),
    ("messages", "to_addrs", "TEXT NOT NULL DEFAULT ''"),
    ("messages", "cc_addrs", "TEXT NOT NULL DEFAULT ''"),
    ("messages", "reply_to", "TEXT NOT NULL DEFAULT ''"),
    ("messages", "date_ts", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "answered", "INTEGER NOT NULL DEFAULT 0"),
    ("messages", "body_state", "INTEGER NOT NULL DEFAULT 1"),
    ("messages", "gm_msgid", "INTEGER"),
    ("messages", "size", "INTEGER NOT NULL DEFAULT 0"),
];

/// v2 tables, indexes, full-text index and its sync triggers (all idempotent).
pub const V2_OBJECTS: &str = "
CREATE TABLE IF NOT EXISTS message_locations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    uid INTEGER NOT NULL,
    UNIQUE(folder_id, uid)
);
CREATE INDEX IF NOT EXISTS idx_locations_message ON message_locations(message_id);

CREATE TABLE IF NOT EXISTS message_bodies (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    raw BLOB NOT NULL
);

CREATE TABLE IF NOT EXISTS attachments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    part_index INTEGER NOT NULL DEFAULT 0,
    filename TEXT NOT NULL DEFAULT '',
    mime_type TEXT NOT NULL DEFAULT '',
    size INTEGER NOT NULL DEFAULT 0,
    content_id TEXT,
    inline INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_attachments_message ON attachments(message_id);

CREATE TABLE IF NOT EXISTS pending_ops (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    message_id INTEGER,
    payload TEXT NOT NULL DEFAULT '{}',
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_pending_ops_account ON pending_ops(account_id);

CREATE TABLE IF NOT EXISTS outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    sender TEXT NOT NULL,
    recipients TEXT NOT NULL,
    raw BLOB NOT NULL,
    message_id_hdr TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_messages_msgid ON messages(account_id, message_id_hdr);
CREATE INDEX IF NOT EXISTS idx_messages_gm_msgid ON messages(account_id, gm_msgid);
CREATE INDEX IF NOT EXISTS idx_messages_thread ON messages(thread_id);
CREATE INDEX IF NOT EXISTS idx_messages_date ON messages(date_ts);

CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    search_text,
    content = 'messages',
    content_rowid = 'id',
    tokenize = 'trigram'
);
CREATE TRIGGER IF NOT EXISTS messages_fts_insert AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, search_text) VALUES (new.id, new.search_text);
END;
CREATE TRIGGER IF NOT EXISTS messages_fts_delete AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, search_text)
    VALUES ('delete', old.id, old.search_text);
END;
CREATE TRIGGER IF NOT EXISTS messages_fts_update AFTER UPDATE OF search_text ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, search_text)
    VALUES ('delete', old.id, old.search_text);
    INSERT INTO messages_fts(rowid, search_text) VALUES (new.id, new.search_text);
END;
";

/// v2 → v3 outbox columns (delivery state machine + retry backoff):
/// `(table, column, definition)`.
pub const V3_COLUMNS: &[(&str, &str, &str)] = &[
    ("outbox", "state", "TEXT NOT NULL DEFAULT 'queued'"),
    ("outbox", "next_attempt_at", "INTEGER NOT NULL DEFAULT 0"),
    ("outbox", "lease_at", "INTEGER"),
    ("outbox", "deferrals", "INTEGER NOT NULL DEFAULT 0"),
];

/// v3 indexes (idempotent).
pub const V3_OBJECTS: &str = "
CREATE INDEX IF NOT EXISTS idx_outbox_account_state ON outbox(account_id, state);
";

/// v4: people the user exchanged mail with, offered when addressing a message.
pub const V4_OBJECTS: &str = "
CREATE TABLE IF NOT EXISTS contacts (
    email TEXT PRIMARY KEY COLLATE NOCASE,
    name TEXT NOT NULL DEFAULT ''
);
";

/// v5: the name an account's mail goes out with, apart from the one it is listed
/// under. Blank until set: mail keeps going out with the account's name.
pub const V5_COLUMNS: &[(&str, &str, &str)] =
    &[("accounts", "sender_name", "TEXT NOT NULL DEFAULT ''")];

/// v8: how the server writes folder names, read from its list, for naming new ones.
pub const V8_COLUMNS: &[(&str, &str, &str)] = &[
    ("folders", "delimiter", "TEXT"),
    ("accounts", "folder_prefix", "TEXT NOT NULL DEFAULT ''"),
];

/// v9: verified brand logos (BIMI) per sender domain, and domains found to have
/// none (`svg` NULL), with when that was found out.
pub const V9_OBJECTS: &str = "
CREATE TABLE IF NOT EXISTS brand_logos (
    domain TEXT PRIMARY KEY COLLATE NOCASE,
    svg BLOB,
    checked_at INTEGER NOT NULL
);
";

/// v7: when the user last asked for a retry, from which an unsent message's age counts.
pub const V7_COLUMNS: &[(&str, &str, &str)] =
    &[("outbox", "retry_from", "INTEGER NOT NULL DEFAULT 0")];

/// v10: signatures (`document` is the editor's, opaque here) and which one each
/// account puts in new mail and in replies/forwards; deleting one leaves them without.
pub const V10_OBJECTS: &str = "
CREATE TABLE IF NOT EXISTS signatures (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    document TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL DEFAULT 0
);
";

/// v10 account columns: `(table, column, definition)`.
pub const V10_COLUMNS: &[(&str, &str, &str)] = &[
    (
        "accounts",
        "signature_new",
        "INTEGER REFERENCES signatures(id) ON DELETE SET NULL",
    ),
    (
        "accounts",
        "signature_reply",
        "INTEGER REFERENCES signatures(id) ON DELETE SET NULL",
    ),
];

/// v11: what the app knows of each message of a POP3 server, by its unique id. A row
/// outlives its message, or a deleted one would be downloaded again.
pub const V11_OBJECTS: &str = "
CREATE TABLE IF NOT EXISTS pop_uidls (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    uidl TEXT NOT NULL,
    message_id INTEGER REFERENCES messages(id) ON DELETE SET NULL,
    delete_requested INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, uidl)
);
CREATE INDEX IF NOT EXISTS idx_pop_uidls_message ON pop_uidls(message_id);
";

/// v12: senders whose remote images are always loaded, in lowercase.
pub const V12_OBJECTS: &str = "
CREATE TABLE IF NOT EXISTS image_senders (
    email TEXT PRIMARY KEY
);
";

/// v13: the messages whose recipients the index for searches lacks, the id of the
/// newest. [`crate::Database::index_recipients`] works through them in the background.
pub const V13_OBJECTS: &str = "
INSERT OR REPLACE INTO meta (key, value)
SELECT 'recipients_to_index', MAX(id) FROM messages HAVING MAX(id) IS NOT NULL;
";

/// v14: what to do with mail as it arrives; no account is all of them.
pub const V14_OBJECTS: &str = "
CREATE TABLE IF NOT EXISTS filters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER REFERENCES accounts(id) ON DELETE CASCADE,
    from_text TEXT NOT NULL,
    to_text TEXT NOT NULL,
    subject_text TEXT NOT NULL,
    words TEXT NOT NULL,
    has_attachment INTEGER NOT NULL,
    move_to TEXT,
    mark_read INTEGER NOT NULL,
    star INTEGER NOT NULL
);
";

/// v15: the other addresses an account's mail can go out with, as in a header.
pub const V15_COLUMNS: &[(&str, &str, &str)] =
    &[("accounts", "aliases", "TEXT NOT NULL DEFAULT ''")];

/// v16: senders whose new mail does or doesn't notify, in lowercase. `automatic` marks a
/// mute learned from Junk; `junk_sources` holds the mail of theirs that landed there,
/// which keeps it (until it expires, or that mail is taken out of Junk).
pub const V16_OBJECTS: &str = "
CREATE TABLE IF NOT EXISTS notify_senders (
    email TEXT PRIMARY KEY,
    allowed INTEGER NOT NULL,
    automatic INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS junk_sources (
    email TEXT NOT NULL,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL,
    header TEXT,
    at INTEGER NOT NULL,
    PRIMARY KEY (email, message_id)
);
CREATE INDEX IF NOT EXISTS idx_junk_sources_message ON junk_sources(message_id);
CREATE INDEX IF NOT EXISTS idx_junk_sources_header ON junk_sources(account_id, header);
";

/// v17: whether the user wrote to a contact (sent them mail), which Junk never mutes.
pub const V17_COLUMNS: &[(&str, &str, &str)] =
    &[("contacts", "written", "INTEGER NOT NULL DEFAULT 0")];

/// v18: the unread badges read this small index, once for every folder together,
/// instead of every message once per folder (see `Database::unread_counts`).
pub const V18_OBJECTS: &str = "
CREATE INDEX IF NOT EXISTS idx_messages_unread ON messages(account_id, folders_csv)
    WHERE unread = 1;
";

/// v20: a folder's message count at its last sync: with the rest of the checkpoint it
/// tells a folder that hasn't changed, whose sync then stops at its `SELECT`.
pub const V20_COLUMNS: &[(&str, &str, &str)] = &[("folders", "exists_count", "INTEGER")];

/// v19: a list reads only the newest rows of a folder (`Database::list_window`). The
/// folder index carries what picks and orders them, so finding them never reads the
/// table: one pass over the index, whatever the folder's size.
pub const V19_OBJECTS: &str = "
DROP INDEX IF EXISTS idx_messages_folders;
CREATE INDEX idx_messages_folders ON messages(
    folders_csv, account_id, date_ts, sort_order, id, unread, starred, has_attachment
);
";
