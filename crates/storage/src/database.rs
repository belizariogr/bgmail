//! SQLite mail store: connection setup and list/detail queries.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::Value;
use rusqlite::{
    params, params_from_iter, Connection, OptionalExtension, Transaction, TransactionBehavior,
};

use crate::folder::{folder_csv_needle, system};
use crate::message_ops::parse_folders_csv;
use crate::migration::KEYCHAIN_PROFILE;
use crate::search::{collapse_spaces, fold_for_search, search_like_pattern};
use crate::types::{
    ListFlag, ListWindow, MailListQuery, MessageDetail, MessageListItem, UnreadCounts,
};

/// Default database path: `~/.config/BGMail/mail.db`.
pub fn database_path() -> PathBuf {
    config_dir().join("mail.db")
}

fn config_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
    {
        home.join(".config").join("BGMail")
    } else {
        PathBuf::from(".config/BGMail")
    }
}

/// How long a connection waits for another one (e.g. the sync thread) to
/// release a write lock before failing with `SQLITE_BUSY`.
const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

/// Columns read into [`MessageListItem`] (see [`list_item_from_row`]).
pub(crate) const LIST_COLUMNS: &str = "id, account_id, sender, sender_email, subject, preview,
    received_at, date_ts, thread_id, unread, starred, has_attachment, folders_csv,
    answered, to_addrs";

/// Newest first; mock rows share `date_ts = 0`, so `sort_order` orders them.
const LIST_ORDER: &str = "ORDER BY date_ts DESC, sort_order ASC, id DESC";

/// Folded queries shorter than this cannot use the trigram index.
const FTS_MIN_CHARS: usize = 3;

/// Local SQLite mail database.
pub struct Database {
    conn: Connection,
}

/// All of the user's mail is in there: other users of the machine can't read it. SQLite
/// gives its `-wal` and `-shm` files the mode of the database. Best effort: nothing to do
/// about a file system that doesn't allow it.
#[cfg(unix)]
fn keep_private(path: &Path) {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let private = std::fs::Permissions::from_mode(0o600);
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path);
    let _ = std::fs::set_permissions(path, private.clone());
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        let _ = std::fs::set_permissions(&sidecar, private.clone());
    }
    if path.parent() == Some(config_dir().as_path()) {
        let _ = std::fs::set_permissions(config_dir(), std::fs::Permissions::from_mode(0o700));
    }
}

#[cfg(not(unix))]
fn keep_private(_: &Path) {}

/// What a new database takes from a damaged one.
const RECOVERED_TABLES: [(&str, &str); 3] = [
    ("signatures", ""),
    ("accounts", ""),
    (
        "outbox",
        "WHERE account_id IN (SELECT id FROM main.accounts)",
    ),
];

/// Whether `error` says the database file is damaged.
pub fn is_corrupt(error: &rusqlite::Error) -> bool {
    use rusqlite::Error::{
        FromSqlConversionFailure, InvalidColumnType, SqlInputError, SqliteFailure,
    };
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    match error {
        SqliteFailure(failure, _) => matches!(failure.code, NotADatabase | DatabaseCorrupt),
        // Fixed queries can only fail these on a schema or values damaged in the file.
        SqlInputError { .. } | FromSqlConversionFailure(..) | InvalidColumnType(..) => true,
        _ => false,
    }
}

impl Database {
    /// Opens (or creates) the database at `path` and applies migrations.
    ///
    /// WAL + a busy timeout let the UI and a background sync thread each hold
    /// their own connection to the same file.
    pub fn open(path: impl AsRef<Path>) -> rusqlite::Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        keep_private(path.as_ref());
        let conn = Connection::open(path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        })?;
        // `synchronous` stays FULL (SQLite's default): the sync worker acts on the
        // server from what the UI committed (a send, a discarded draft), so a commit
        // the disk could still lose would let the server lose mail with it.
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    /// [`Self::open`] that survives a damaged file (see [`Self::replace_corrupt`]); the second
    /// value says it did. Aborting would leave the app unable to start, with no message, for good.
    /// Other errors (a full disk, no permission) aren't about the file, which stays untouched.
    pub fn open_or_replace_corrupt(path: impl AsRef<Path>) -> rusqlite::Result<(Self, bool)> {
        let path = path.as_ref();
        match Self::open(path) {
            Err(error) if is_corrupt(&error) => Ok((Self::replace_corrupt(path)?, true)),
            opened => opened.map(|db| (db, false)),
        }
    }

    /// Keeps a damaged file beside as `<name>.corrupt`, with its journals, and starts a new one with
    /// what can be read of the accounts and the unsent mail: mail comes back by syncing, and
    /// these wouldn't. Close the file first. Thunderbird rebuilds damaged indexes the same way,
    /// keeping accounts apart. Only for what can't be loaded at all: a page lost among the
    /// messages isn't worth moving everything for.
    pub fn replace_corrupt(path: impl AsRef<Path>) -> rusqlite::Result<Self> {
        let path = path.as_ref();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let kept = (0..)
            .map(|n| match n {
                0 => format!("{name}.corrupt"),
                n => format!("{name}.corrupt-{n}"),
            })
            .find(|kept| !path.with_file_name(kept).exists())
            .unwrap_or_default();
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::rename(
                path.with_file_name(format!("{name}{suffix}")),
                path.with_file_name(format!("{kept}{suffix}")),
            );
        }
        let db = Self::open(path)?;
        db.recover_from(&path.with_file_name(&kept));
        Ok(db)
    }

    /// Best effort, table by table: what fails stays out.
    fn recover_from(&self, kept: &Path) {
        let attached = self.conn.execute(
            "ATTACH DATABASE ?1 AS old",
            [kept.to_string_lossy().as_ref()],
        );
        if attached.is_err() {
            return;
        }
        let _ = self.conn.execute_batch("PRAGMA foreign_keys = OFF;");
        for (table, only) in RECOVERED_TABLES {
            // The columns both have: the damaged file may be from another version.
            let columns = self.conn.prepare(&format!(
                "SELECT group_concat(name) FROM pragma_table_info('{table}') \
                 WHERE name IN (SELECT name FROM pragma_table_info('{table}', 'old'))"
            ));
            let Ok(Some(columns)) = columns.and_then(|mut statement| {
                statement.query_row([], |row| row.get::<_, Option<String>>(0))
            }) else {
                continue;
            };
            let _ = self.conn.execute_batch(&format!(
                "INSERT OR IGNORE INTO {table} ({columns}) SELECT {columns} FROM old.{table} {only};"
            ));
        }
        // A signature that couldn't be read leaves its accounts without one: its id
        // would go to the next signature created, which nobody chose.
        let _ = self.conn.execute_batch(
            "UPDATE accounts SET signature_new = NULL
                 WHERE signature_new NOT IN (SELECT id FROM signatures);
             UPDATE accounts SET signature_reply = NULL
                 WHERE signature_reply NOT IN (SELECT id FROM signatures);",
        );
        // The recovered accounts find their secrets only under the old profile (or none).
        // One that can't be read keeps the new file's: guessing none could take another
        // profile's secrets, and a password asked again is the lesser harm.
        if let Ok(profile) = self.read_keychain_profile("old") {
            let _ = self.conn.execute(
                "UPDATE meta SET value = ?1 WHERE key = ?2",
                [profile.as_str(), KEYCHAIN_PROFILE],
            );
        }
        let _ = self.conn.execute_batch("PRAGMA foreign_keys = ON;");
        let _ = self.conn.execute_batch("DETACH DATABASE old;");
    }

    /// Tells this database's secrets in the keychain, which every profile of the system
    /// user shares, from those of another: random since its creation, and empty in
    /// databases from before it existed.
    pub fn keychain_profile(&self) -> rusqlite::Result<String> {
        self.read_keychain_profile("main")
    }

    fn read_keychain_profile(&self, schema: &str) -> rusqlite::Result<String> {
        let value = self
            .conn
            .query_row(
                &format!("SELECT value FROM {schema}.meta WHERE key = ?1"),
                [KEYCHAIN_PROFILE],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.unwrap_or_default())
    }

    /// Opens the default database path.
    pub fn open_default() -> rusqlite::Result<Self> {
        Self::open(database_path())
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Starts a write transaction with `BEGIN IMMEDIATE`.
    ///
    /// A deferred transaction that reads first and then writes fails with
    /// `SQLITE_BUSY` (no busy wait) when the other connection committed in
    /// between; taking the write lock up front lets `busy_timeout` serialize
    /// the UI and sync connections instead.
    pub(crate) fn write_transaction(&self) -> rusqlite::Result<Transaction<'_>> {
        Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
    }

    /// Runs `body` in one write transaction, committed when it returns `Ok`.
    /// For callers outside this crate whose read-then-write must not
    /// interleave with the other connection; `body` must not open another
    /// transaction.
    pub fn atomically<T>(&self, body: impl FnOnce() -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        let tx = self.write_transaction()?;
        let value = body()?;
        tx.commit()?;
        Ok(value)
    }

    fn migrate(&self) -> rusqlite::Result<()> {
        crate::migration::migrate(&self.conn)?;
        self.repair_starred_folder_membership()
    }

    /// Ensures starred messages appear in the global flagged folder.
    fn repair_starred_folder_membership(&self) -> rusqlite::Result<()> {
        use crate::folder::folders_csv;

        let needle = folder_csv_needle(system::FLAGGED);
        let mut stmt = self.conn.prepare(
            "SELECT id, folders_csv FROM messages
             WHERE starred = 1 AND instr(folders_csv, ?1) = 0",
        )?;
        let rows = stmt.query_map(params![needle], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        let updates: Vec<(String, i64)> = rows
            .filter_map(|row| row.ok())
            .map(|(id, csv)| {
                let mut paths = crate::message_ops::parse_folders_csv(&csv);
                if !paths.iter().any(|path| path == system::FLAGGED) {
                    paths.push(system::FLAGGED.to_string());
                    paths.sort();
                    paths.dedup();
                }
                (folders_csv(paths.iter().map(String::as_str)), id)
            })
            .collect();

        for (folders_csv, id) in updates {
            self.conn.execute(
                "UPDATE messages SET folders_csv = ?1 WHERE id = ?2",
                params![folders_csv, id],
            )?;
        }
        Ok(())
    }

    pub fn unread_in_folder(
        &self,
        account_id: Option<i64>,
        folder_path: &str,
    ) -> rusqlite::Result<usize> {
        let needle = folder_csv_needle(folder_path);
        let hidden = hidden_from_folder(folder_path);
        let sql = if account_id.is_some() {
            format!(
                "SELECT COUNT(*) FROM messages
                 WHERE account_id = ?1 AND unread = 1 AND instr(folders_csv, ?2) > 0{hidden}"
            )
        } else {
            format!(
                "SELECT COUNT(*) FROM messages WHERE unread = 1 AND instr(folders_csv, ?1) > 0{hidden}"
            )
        };
        let count: i64 = if let Some(account_id) = account_id {
            self.conn
                .query_row(&sql, params![account_id, needle], |row| row.get(0))?
        } else {
            self.conn
                .query_row(&sql, params![needle], |row| row.get(0))?
        };
        Ok(count as usize)
    }

    pub fn global_unread(&self, folder_path: &str) -> rusqlite::Result<usize> {
        self.unread_in_folder(None, folder_path)
    }

    /// Unread messages across every account and folder.
    pub fn unread_count_total(&self) -> rusqlite::Result<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE unread = 1",
            [],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn list_messages(&self, query: &MailListQuery) -> rusqlite::Result<Vec<MessageListItem>> {
        let Some((filter, values)) = query_filter(query) else {
            return Ok(Vec::new());
        };
        let sql = format!("SELECT {LIST_COLUMNS} FROM messages WHERE {filter} {LIST_ORDER}");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), list_item_from_row)?;
        rows.collect()
    }

    /// The rows of `query` that `window` holds, in the list's order: what the list
    /// shows of a folder of any size, read from the folder index without a pass over
    /// the table (schema v19).
    pub fn list_window(
        &self,
        query: &MailListQuery,
        window: &ListWindow,
    ) -> rusqlite::Result<Vec<MessageListItem>> {
        let Some((filter, values)) = window_filter(query) else {
            return Ok(Vec::new());
        };
        let only = only_condition(window.only);
        let limit = window.limit;
        // What is kept stays whatever its flags and wherever it falls, as long as it
        // is still in the folder.
        let keep = if window.keep.is_empty() {
            String::new()
        } else {
            let ids = window.keep.iter().map(i64::to_string).collect::<Vec<_>>();
            format!(
                " UNION SELECT id FROM messages WHERE id IN ({}) AND {filter}",
                ids.join(",")
            )
        };
        let sql = format!(
            "SELECT {LIST_COLUMNS} FROM messages WHERE id IN (
                SELECT id FROM (
                    SELECT id FROM messages WHERE {filter}{only} {LIST_ORDER} LIMIT {limit}
                ){keep}
             ) {LIST_ORDER}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), list_item_from_row)?;
        rows.collect()
    }

    /// The ids of every message of `query` (with `only` when given), for an action on
    /// all of a folder: read from the folder index, without the rows.
    pub fn message_ids(
        &self,
        query: &MailListQuery,
        only: Option<ListFlag>,
    ) -> rusqlite::Result<Vec<i64>> {
        let Some((filter, values)) = window_filter(query) else {
            return Ok(Vec::new());
        };
        let only = only_condition(only);
        let sql = format!("SELECT id FROM messages WHERE {filter}{only} {LIST_ORDER}");
        let mut stmt = self.conn.prepare(&sql)?;
        let ids = stmt.query_map(params_from_iter(values), |row| row.get(0))?;
        ids.collect()
    }

    /// How many messages `query` lists (with `only` when given), counted on the folder
    /// index: the size of a mailbox the list holds only a window of.
    pub fn count_messages(
        &self,
        query: &MailListQuery,
        only: Option<ListFlag>,
    ) -> rusqlite::Result<usize> {
        let Some((filter, values)) = window_filter(query) else {
            return Ok(0);
        };
        let only = only_condition(only);
        let sql = format!("SELECT COUNT(*) FROM messages WHERE {filter}{only}");
        let count: i64 = self
            .conn
            .query_row(&sql, params_from_iter(values), |row| row.get(0))?;
        Ok(count as usize)
    }

    /// The first message of `query` in the list's order (with `only` when given) that
    /// is unread, not among `listed` and, with `after`, below message `after` in that
    /// order: past what a list window holds, it is the next unread one down the list,
    /// not one above where the user is (newer mail, or rows skipped to reach a kept one).
    pub fn first_unread_besides(
        &self,
        query: &MailListQuery,
        only: Option<ListFlag>,
        listed: &[i64],
        after: Option<i64>,
    ) -> rusqlite::Result<Option<i64>> {
        let Some((filter, values)) = window_filter(query) else {
            return Ok(None);
        };
        let only = only_condition(only);
        let listed = listed.iter().map(i64::to_string).collect::<Vec<_>>();
        // Below `after` in LIST_ORDER (date_ts DESC, sort_order ASC, id DESC); the
        // anchor's values are read once (uncorrelated subqueries). Ids are integers, so
        // inlining them is safe, as `listed` is. An anchor gone meanwhile (deleted by a
        // sync the list hasn't caught up with) has no place to go on from: its NULL values
        // would match nothing, so the search goes on without it.
        let after = after.map_or_else(String::new, |anchor| {
            let of = |column: &str| format!("(SELECT {column} FROM messages WHERE id = {anchor})");
            let (date, order) = (of("date_ts"), of("sort_order"));
            format!(
                " AND (NOT EXISTS (SELECT 1 FROM messages WHERE id = {anchor})
                   OR date_ts < {date} OR (date_ts = {date} AND (sort_order > {order}
                   OR (sort_order = {order} AND id < {anchor}))))"
            )
        });
        let sql = format!(
            "SELECT id FROM messages WHERE {filter}{only} AND unread = 1
             AND id NOT IN ({}){after} {LIST_ORDER} LIMIT 1",
            listed.join(",")
        );
        self.conn
            .query_row(&sql, params_from_iter(values), |row| row.get(0))
            .optional()
    }

    /// Whether `query` lists any message (with `only` when given): stops at the first.
    pub fn has_messages(
        &self,
        query: &MailListQuery,
        only: Option<ListFlag>,
    ) -> rusqlite::Result<bool> {
        let Some((filter, values)) = window_filter(query) else {
            return Ok(false);
        };
        let only = only_condition(only);
        let sql = format!("SELECT EXISTS (SELECT 1 FROM messages WHERE {filter}{only})");
        self.conn
            .query_row(&sql, params_from_iter(values), |row| row.get(0))
    }

    /// The ids of conversation `thread_id` of `account_id` that `query` lists (with
    /// `only` when given), newest first: a conversation row acts on all of it, also on
    /// what is past the rows a list window holds.
    pub fn conversation_ids(
        &self,
        query: &MailListQuery,
        only: Option<ListFlag>,
        account_id: i64,
        thread_id: &str,
    ) -> rusqlite::Result<Vec<i64>> {
        let Some((filter, mut values)) = window_filter(query) else {
            return Ok(Vec::new());
        };
        let only = only_condition(only);
        let (account, thread) = (values.len() + 1, values.len() + 2);
        values.push(Value::Integer(account_id));
        values.push(Value::Text(thread_id.to_string()));
        // `+account_id` keeps SQLite on the thread index: a conversation is a few rows.
        let sql = format!(
            "SELECT id FROM messages WHERE {filter}{only} AND +account_id = ?{account}
             AND thread_id = ?{thread} {LIST_ORDER}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let ids = stmt.query_map(params_from_iter(values), |row| row.get(0))?;
        ids.collect()
    }

    /// The rows of the messages `ids`, newest first.
    pub fn messages_by_id(&self, ids: &[i64]) -> rusqlite::Result<Vec<MessageListItem>> {
        let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let sql = format!("SELECT {LIST_COLUMNS} FROM messages WHERE id IN ({list}) {LIST_ORDER}");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], list_item_from_row)?;
        rows.collect()
    }

    pub fn get_message(&self, id: i64) -> rusqlite::Result<Option<MessageDetail>> {
        self.conn
            .query_row(
                "SELECT id, account_id, sender, sender_email, subject,
                        plain_text, raw_content, raw_format, received_at,
                        unread, starred, has_attachment, folders_csv,
                        date_ts, to_addrs, cc_addrs, reply_to, message_id_hdr,
                        in_reply_to, references_hdr, thread_id, body_state, answered
                 FROM messages WHERE id = ?1",
                params![id],
                |row| {
                    Ok(MessageDetail {
                        id: row.get(0)?,
                        account_id: row.get(1)?,
                        sender: row.get(2)?,
                        sender_email: row.get(3)?,
                        subject: row.get(4)?,
                        plain_text: row.get(5)?,
                        raw_content: row.get(6)?,
                        raw_format: row.get(7)?,
                        received_at: row.get(8)?,
                        unread: row.get::<_, i64>(9)? != 0,
                        starred: row.get::<_, i64>(10)? != 0,
                        has_attachment: row.get::<_, i64>(11)? != 0,
                        folders_csv: row.get(12)?,
                        date_ts: row.get(13)?,
                        to_addrs: row.get(14)?,
                        cc_addrs: row.get(15)?,
                        reply_to: row.get(16)?,
                        message_id_hdr: row.get(17)?,
                        in_reply_to: row.get(18)?,
                        references_hdr: row.get(19)?,
                        thread_id: row.get(20)?,
                        body_state: row.get::<_, i64>(21)?.clamp(0, 255) as u8,
                        answered: row.get::<_, i64>(22)? != 0,
                    })
                },
            )
            .optional()
    }

    /// Counts the rows [`Self::list_messages`] would return, without loading them.
    pub fn message_count_for_query(&self, query: &MailListQuery) -> rusqlite::Result<usize> {
        let Some((filter, values)) = query_filter(query) else {
            return Ok(0);
        };
        let sql = format!("SELECT COUNT(*) FROM messages WHERE {filter}");
        let count: i64 = self
            .conn
            .query_row(&sql, params_from_iter(values), |row| row.get(0))?;
        Ok(count as usize)
    }

    /// Unread messages of every folder, per account and over every account, in one
    /// pass over the unread index: what the badges show. Starred leaves out what is in
    /// the Trash, as its list does ([`hidden_from_folder`]).
    pub fn unread_counts(&self) -> rusqlite::Result<UnreadCounts> {
        let mut stmt = self.conn.prepare(
            "SELECT account_id, folders_csv, COUNT(*) FROM messages
             WHERE unread = 1 GROUP BY account_id, folders_csv",
        )?;
        let mut counts = UnreadCounts::default();
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (account_id, csv, count) = row?;
            let count = count as usize;
            let mut folders = parse_folders_csv(&csv);
            folders.sort();
            folders.dedup();
            let in_trash = folders.iter().any(|path| path == system::TRASH);
            for path in folders {
                if in_trash && path == system::FLAGGED {
                    continue;
                }
                *counts.global.entry(path.clone()).or_default() += count;
                *counts
                    .by_account
                    .entry(account_id)
                    .or_default()
                    .entry(path)
                    .or_default() += count;
            }
        }
        Ok(counts)
    }

    pub fn message_count_all(&self) -> rusqlite::Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))?;
        Ok(count as usize)
    }
}

/// Extra condition of a folder's listing: deleted mail keeps its star, for when
/// it is restored, but no longer belongs to Starred.
fn hidden_from_folder(folder_path: &str) -> &'static str {
    if folder_path == system::FLAGGED {
        " AND folders_csv NOT LIKE '%,sys:trash,%'"
    } else {
        ""
    }
}

/// The messages whose `folders_csv` holds parameter `?{param}` (a folder needle).
///
/// Through a subquery that only needs `id` and `folders_csv`, so SQLite scans the
/// small `idx_messages_folders` instead of every row of the table with its previews
/// and search text: about 9× faster on a large mailbox. `instr` can't use an index
/// to seek, but a covering index is still the cheapest thing to scan.
fn in_folder(param: usize) -> String {
    format!("id IN (SELECT id FROM messages WHERE instr(folders_csv, ?{param}) > 0)")
}

/// The condition narrowing a list to `only`, appended to its filter.
fn only_condition(only: Option<ListFlag>) -> String {
    only.map(|flag| format!(" AND {} = 1", flag.column()))
        .unwrap_or_default()
}

/// [`query_filter`] for [`Database::list_window`]: a folder's condition reads only
/// the folder index (`+account_id` keeps SQLite off the account index, which would
/// read the table for every message of the account).
fn window_filter(query: &MailListQuery) -> Option<(Cow<'static, str>, Vec<Value>)> {
    match query {
        MailListQuery::GlobalSystemFolder(path) => Some((
            format!("instr(folders_csv, ?1) > 0{}", hidden_from_folder(path)).into(),
            vec![Value::Text(folder_csv_needle(path))],
        )),
        MailListQuery::AccountFolder {
            account_id,
            folder_path,
        } => Some((
            format!(
                "instr(folders_csv, ?1) > 0 AND +account_id = ?2{}",
                hidden_from_folder(folder_path)
            )
            .into(),
            vec![
                Value::Text(folder_csv_needle(folder_path)),
                Value::Integer(*account_id),
            ],
        )),
        MailListQuery::Search(_) | MailListQuery::SearchInFolders { .. } => query_filter(query),
    }
}

/// SQL `WHERE` clause + parameters for a list query; `None` means "no rows"
/// (blank search).
fn query_filter(query: &MailListQuery) -> Option<(Cow<'static, str>, Vec<Value>)> {
    match query {
        MailListQuery::Search(text) => {
            search_filter(text).map(|(filter, values)| (filter.into(), values))
        }
        MailListQuery::SearchInFolders { text, folders } => {
            if folders.is_empty() {
                return None;
            }
            // No text yet: all that is in them.
            let (filter, mut values) = search_filter(text).unwrap_or(("1", Vec::new()));
            let any: Vec<String> = folders
                .iter()
                .map(|path| {
                    values.push(Value::Text(folder_csv_needle(path)));
                    let in_folder = format!("instr(folders_csv, ?{}) > 0", values.len());
                    if path == system::FLAGGED {
                        format!("({in_folder} AND folders_csv NOT LIKE '%,sys:trash,%')")
                    } else {
                        in_folder
                    }
                })
                .collect();
            Some((
                format!("{filter} AND ({})", any.join(" OR ")).into(),
                values,
            ))
        }
        MailListQuery::GlobalSystemFolder(path) if path == system::FLAGGED => Some((
            format!("{} AND folders_csv NOT LIKE '%,sys:trash,%'", in_folder(1)).into(),
            vec![Value::Text(folder_csv_needle(path))],
        )),
        MailListQuery::GlobalSystemFolder(path) => Some((
            in_folder(1).into(),
            vec![Value::Text(folder_csv_needle(path))],
        )),
        MailListQuery::AccountFolder {
            account_id,
            folder_path,
        } => Some((
            // An account's Starred leaves out its Trash, as the unified one and the
            // badge do.
            format!(
                "account_id = ?1 AND {}{}",
                in_folder(2),
                hidden_from_folder(folder_path)
            )
            .into(),
            vec![
                Value::Integer(*account_id),
                Value::Text(folder_csv_needle(folder_path)),
            ],
        )),
    }
}

/// Accent/case-insensitive substring search over `search_text`.
///
/// Queries of [`FTS_MIN_CHARS`]+ characters go through the trigram FTS index
/// (a quoted phrase is a substring match there); shorter ones fall back to
/// `LIKE`, which trigrams cannot answer.
fn search_filter(query: &str) -> Option<(&'static str, Vec<Value>)> {
    let folded = collapse_spaces(&fold_for_search(query));
    if folded.is_empty() {
        return None;
    }
    // A phrase costs its trigrams: 64 KB pasted here took 12 s and 2 GB. What starts with this
    // is still found, among the few things that also do.
    let folded: String = folded.chars().take(MAX_QUERY_CHARS).collect();
    if folded.chars().count() >= FTS_MIN_CHARS {
        Some((
            "id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?1)",
            vec![Value::Text(fts_phrase(&folded))],
        ))
    } else {
        Some((
            "search_text LIKE ?1 ESCAPE '\\'",
            vec![Value::Text(search_like_pattern(&folded)?)],
        ))
    }
}

/// Longest search looked for.
const MAX_QUERY_CHARS: usize = 1024;

/// Wraps `text` as one FTS5 string (phrase), escaping embedded quotes, so user
/// input is never parsed as FTS query syntax.
fn fts_phrase(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// A text column, whatever it holds: only damage or another tool can leave anything but valid
/// text there, and a replacement character beats losing the database to one subject.
pub(crate) fn lossy_text(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<String> {
    use rusqlite::types::ValueRef;
    Ok(match row.get_ref(index)? {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
            String::from_utf8_lossy(bytes).into_owned()
        }
        ValueRef::Null | ValueRef::Integer(_) | ValueRef::Real(_) => String::new(),
    })
}

/// Maps a row selected with [`LIST_COLUMNS`].
pub(crate) fn list_item_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MessageListItem> {
    Ok(MessageListItem {
        id: row.get(0)?,
        account_id: row.get(1)?,
        sender: lossy_text(row, 2)?,
        sender_email: lossy_text(row, 3)?,
        subject: lossy_text(row, 4)?,
        preview: lossy_text(row, 5)?,
        received_at: row.get(6)?,
        date_ts: row.get(7)?,
        thread_id: row.get(8)?,
        unread: row.get::<_, i64>(9)? != 0,
        starred: row.get::<_, i64>(10)? != 0,
        has_attachment: row.get::<_, i64>(11)? != 0,
        folders_csv: row.get(12)?,
        answered: row.get::<_, i64>(13)? != 0,
        to_addrs: lossy_text(row, 14)?,
    })
}

/// Maps a [`GlobalMailbox`]-style name to a system folder path.
pub fn global_folder_path(name: &str) -> Option<&'static str> {
    match name {
        "inbox" => Some(system::INBOX),
        "flagged" => Some(system::FLAGGED),
        "drafts" => Some(system::DRAFTS),
        "sent" => Some(system::SENT),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed::{seed, SeedAccount, SeedMailbox, SeedMessage};
    use tempfile::NamedTempFile;

    #[test]
    fn connections_use_wal_and_durable_commits() {
        let file = NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        let pragma = |name: &str| -> String {
            db.conn
                .query_row(&format!("PRAGMA {name}"), [], |row| {
                    row.get::<_, rusqlite::types::Value>(0)
                })
                .map(|value| match value {
                    rusqlite::types::Value::Integer(n) => n.to_string(),
                    rusqlite::types::Value::Text(text) => text,
                    other => format!("{other:?}"),
                })
                .unwrap()
        };
        assert_eq!(pragma("journal_mode"), "wal");
        // 2 = FULL: what the worker sends to the server survives a power cut.
        assert_eq!(pragma("synchronous"), "2");
    }

    #[test]
    fn database_path_uses_dot_config_bgmail() {
        let path = database_path();
        assert!(path.to_string_lossy().contains("BGMail"));
        assert_eq!(path.file_name().unwrap(), "mail.db");
    }

    #[test]
    fn messages_by_id_lists_those_there_are() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let add = |uid: u32| {
            let message = crate::test_support::remote_message(&format!("m{uid}"), None);
            db.insert_remote_message(fx.account, fx.inbox, uid, &message)
                .unwrap()
        };
        let (a, _, c) = (add(1), add(2), add(3));
        let mut ids: Vec<i64> = db
            .messages_by_id(&[c, a, c, 999])
            .unwrap()
            .iter()
            .map(|m| m.id)
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, [a, c]);
        assert!(db.messages_by_id(&[]).unwrap().is_empty());
    }

    #[test]
    fn account_folder_lists_only_that_account() {
        let file = NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        seed(
            db.conn(),
            &[
                SeedAccount {
                    name: "A".into(),
                    email: "a@test.com".into(),
                    mailboxes: vec![SeedMailbox {
                        system_path: Some(system::INBOX),
                        custom_name: None,
                        unread: 0,
                    }],
                },
                SeedAccount {
                    name: "B".into(),
                    email: "b@test.com".into(),
                    mailboxes: vec![SeedMailbox {
                        system_path: Some(system::INBOX),
                        custom_name: None,
                        unread: 0,
                    }],
                },
            ],
            &[
                SeedMessage {
                    account_email: "a@test.com".into(),
                    sender: "X".into(),
                    sender_email: "x@a.com".into(),
                    subject: "A only".into(),
                    preview: "p".into(),
                    plain_text: "p".into(),
                    raw_content: "p".into(),
                    raw_format: "text",
                    received_at: "1".into(),
                    sort_order: 0,
                    unread: false,
                    starred: false,
                    has_attachment: false,
                    extra_folders: vec![],
                },
                SeedMessage {
                    account_email: "b@test.com".into(),
                    sender: "Y".into(),
                    sender_email: "y@b.com".into(),
                    subject: "B only".into(),
                    preview: "p".into(),
                    plain_text: "p".into(),
                    raw_content: "p".into(),
                    raw_format: "text",
                    received_at: "2".into(),
                    sort_order: 0,
                    unread: false,
                    starred: false,
                    has_attachment: false,
                    extra_folders: vec![],
                },
            ],
        )
        .unwrap();
        let accounts = db.list_accounts().unwrap();
        let a_id = accounts[0].id;
        let list = db
            .list_messages(&MailListQuery::AccountFolder {
                account_id: a_id,
                folder_path: system::INBOX.into(),
            })
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].subject, "A only");
    }

    fn search_ids(db: &Database, query: &str) -> Vec<i64> {
        let mut ids: Vec<i64> = db
            .list_messages(&MailListQuery::Search(query.into()))
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        ids.sort_unstable();
        assert_eq!(
            db.message_count_for_query(&MailListQuery::Search(query.into()))
                .unwrap(),
            ids.len(),
            "count/list mismatch for {query:?}"
        );
        ids
    }

    /// Same query answered with the v1 `LIKE` scan, as the parity oracle.
    fn like_ids(db: &Database, query: &str) -> Vec<i64> {
        let Some(pattern) = crate::search::search_like_pattern(query) else {
            return Vec::new();
        };
        let mut stmt = db
            .conn()
            .prepare("SELECT id FROM messages WHERE search_text LIKE ?1 ESCAPE '\\' ORDER BY id")
            .unwrap();
        stmt.query_map(params![pattern], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<i64>>>()
            .unwrap()
    }

    #[test]
    fn fts_search_matches_like_semantics() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let mut ids = Vec::new();
        for (uid, (subject, body)) in [
            ("Relatório anual", "São Paulo café"),
            ("GitHub notification", "Pull request merged"),
            ("Ação necessária", "Por favor confirme"),
            ("Quote \"test\"", "x"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut message = crate::test_support::remote_message(subject, None);
            message.plain_text = body.into();
            ids.push(
                db.insert_remote_message(fx.account, fx.inbox, uid as u32 + 1, &message)
                    .unwrap(),
            );
        }
        for query in [
            "relatorio",
            "RELATÓRIO",
            "latór",
            "sao paulo",
            "o pa",
            "CAFÉ",
            "github",
            "ithu",
            "merged",
            "acao",
            "ão",
            "a",
            "gi",
            "   ",
            "",
            "nothing here",
            "\"test\"",
            "quote \"",
            "sender@test",
            "AND",
            "OR x",
        ] {
            assert_eq!(
                search_ids(&db, query),
                like_ids(&db, query),
                "query {query:?}"
            );
        }
        assert_eq!(search_ids(&db, "relatorio"), vec![ids[0]]);
        assert_eq!(search_ids(&db, "ão"), vec![ids[0], ids[2]]);
        assert!(search_ids(&db, "  ").is_empty());
    }

    /// One message in each of `paths`, of the fixture's remote account.
    fn messages_in_folders(paths: &[&str]) -> (tempfile::NamedTempFile, Database, i64) {
        let (file, db, fx) = crate::test_support::remote_db();
        for (ix, path) in paths.iter().enumerate() {
            let folder = db
                .upsert_remote_folder(fx.account, path, "", path, None)
                .unwrap();
            let message = crate::types::NewRemoteMessage {
                unread: true,
                ..crate::test_support::remote_message(&format!("m{ix}"), None)
            };
            db.insert_remote_message(fx.account, folder, 1, &message)
                .unwrap();
        }
        (file, db, fx.account)
    }

    fn folder_subjects(db: &Database, account_id: i64, folder_path: &str) -> Vec<String> {
        let query = MailListQuery::AccountFolder {
            account_id,
            folder_path: folder_path.into(),
        };
        db.list_messages(&query)
            .unwrap()
            .into_iter()
            .map(|message| message.subject)
            .collect()
    }

    #[test]
    fn a_folder_lists_only_its_own_messages_whatever_its_name() {
        // Wildcards of `LIKE`, its case folding, and the separator of `folders_csv`.
        let (_file, db, account) = messages_in_folders(&[
            "user:My_Work",
            "user:MyXWork",
            "user:100%",
            "user:1000",
            "user:work",
            "user:WORK",
            "user:Clients",
            "user:Clients, VIP",
        ]);
        for (ix, path) in [
            "user:My_Work",
            "user:MyXWork",
            "user:100%",
            "user:1000",
            "user:work",
            "user:WORK",
            "user:Clients",
            "user:Clients, VIP",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(folder_subjects(&db, account, path), [format!("m{ix}")]);
            assert_eq!(db.unread_in_folder(Some(account), path).unwrap(), 1);
        }
    }

    #[test]
    fn a_folder_named_after_the_trash_does_not_make_a_message_trash() {
        let (_file, db, account) = messages_in_folders(&["user:x,sys:trash"]);
        let query = MailListQuery::AccountFolder {
            account_id: account,
            folder_path: "user:x,sys:trash".into(),
        };
        let id = db.list_messages(&query).unwrap()[0].id;
        assert!(!db.message_is_in_trash(id).unwrap());
        let message = db.get_message(id).unwrap().unwrap();
        assert_eq!(
            crate::parse_folders_csv(&message.folders_csv),
            ["user:x,sys:trash"]
        );
        assert!(crate::message_has_folder(
            &message.folders_csv,
            "user:x,sys:trash"
        ));
        assert!(!crate::message_has_folder(&message.folders_csv, "user:x"));
    }

    #[cfg(unix)]
    #[test]
    fn only_its_owner_can_read_the_database() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let mode = |file: &Path| std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
        drop(Database::open(&path).unwrap());
        assert_eq!(mode(&path), 0o600);

        // One created before this keeps nothing open to others either.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let db = Database::open(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&dir.path().join("mail.db-wal")), 0o600);
        drop(db);
    }

    #[test]
    fn a_phrase_is_found_across_a_line_break() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let id = db
            .insert_remote_message(
                fx.account,
                fx.inbox,
                1,
                &crate::test_support::remote_message("s", None),
            )
            .unwrap();
        db.conn()
            .execute(
                "UPDATE messages SET search_text = ?1 WHERE id = ?2",
                params![
                    crate::search::build_search_text(
                        "",
                        "",
                        "",
                        "",
                        "encontro na reuniao\nde amanha"
                    ),
                    id
                ],
            )
            .unwrap();
        for query in ["reuniao de amanha", "reuniao   de\tamanha"] {
            let found = db
                .list_messages(&MailListQuery::Search(query.into()))
                .unwrap();
            assert_eq!(found.len(), 1, "{query}");
        }
    }

    #[test]
    fn search_finds_the_name_and_the_address_of_the_sender() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let mut message = crate::test_support::remote_message("A subject", None);
        message.sender = "João da Silva".into();
        message.sender_email = "joao.silva@example.com".into();
        db.insert_remote_message(fx.account, fx.inbox, 1, &message)
            .unwrap();
        for query in [
            "João",
            "joao da silva",
            "SILVA",
            "joao.silva@example.com",
            "@example",
        ] {
            assert_eq!(search_ids(&db, query).len(), 1, "{query}");
        }
        assert!(search_ids(&db, "someone else").is_empty());
    }

    #[test]
    fn a_search_can_be_limited_to_folders() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let message = crate::test_support::remote_message("Needle", None);
        let id = db
            .insert_remote_message(fx.account, fx.inbox, 1, &message)
            .unwrap();
        let in_folders = |text: &str, folders: &[&str]| -> Vec<i64> {
            let query = MailListQuery::SearchInFolders {
                text: text.into(),
                folders: folders.iter().map(|f| f.to_string()).collect(),
            };
            let found = db.list_messages(&query).unwrap();
            assert_eq!(db.message_count_for_query(&query).unwrap(), found.len());
            found.into_iter().map(|m| m.id).collect()
        };
        for text in ["needle", "ne"] {
            assert_eq!(in_folders(text, &[system::INBOX]), [id], "{text}");
            assert_eq!(in_folders(text, &[system::TRASH, system::INBOX]), [id]);
            assert!(in_folders(text, &[system::TRASH]).is_empty(), "{text}");
            assert!(in_folders(text, &[]).is_empty(), "{text}");
        }
        assert_eq!(in_folders("  ", &[system::TRASH, system::INBOX]), [id]);
        assert!(in_folders("", &[system::TRASH]).is_empty());
    }

    #[test]
    fn a_short_search_takes_its_wildcards_literally() {
        let (_file, db, fx) = crate::test_support::remote_db();
        for (uid, subject) in [(1, "a_b"), (2, "axb"), (3, "100%")] {
            db.insert_remote_message(
                fx.account,
                fx.inbox,
                uid,
                &crate::test_support::remote_message(subject, None),
            )
            .unwrap();
        }
        let subjects = |query: &str| -> Vec<String> {
            db.list_messages(&MailListQuery::Search(query.into()))
                .unwrap()
                .into_iter()
                .map(|message| message.subject)
                .collect()
        };
        assert_eq!(subjects("a_"), ["a_b"]);
        assert_eq!(subjects("%"), ["100%"]);
    }

    #[test]
    fn message_count_for_query_counts_without_loading() {
        let (_file, db, fx) = crate::test_support::remote_db();
        for uid in 1..=3 {
            db.insert_remote_message(
                fx.account,
                fx.inbox,
                uid,
                &crate::test_support::remote_message(&format!("m{uid}"), None),
            )
            .unwrap();
        }
        let query = MailListQuery::AccountFolder {
            account_id: fx.account,
            folder_path: system::INBOX.into(),
        };
        assert_eq!(db.message_count_for_query(&query).unwrap(), 3);
        assert_eq!(
            db.message_count_for_query(&MailListQuery::GlobalSystemFolder(system::TRASH.into()))
                .unwrap(),
            0
        );
    }

    /// The one-pass counts agree with counting each folder on its own, Starred
    /// leaving out what is in the Trash.
    #[test]
    fn unread_counts_match_counting_each_folder() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let add = |account, folder, uid, unread: bool| {
            let mut message = crate::test_support::remote_message(&format!("m{uid}"), None);
            message.unread = unread;
            db.insert_remote_message(account, folder, uid, &message)
                .unwrap()
        };
        add(fx.account, fx.inbox, 1, true);
        add(fx.account, fx.inbox, 2, true);
        add(fx.account, fx.inbox, 3, false);
        add(fx.local_account, fx.local_inbox, 1, true);
        let starred = add(fx.account, fx.inbox, 4, true);
        let trashed = add(fx.account, fx.inbox, 5, true);
        let csv = |paths: &[&str]| format!(",{},", paths.join(","));
        let set_csv = |id: i64, csv: String| {
            db.conn
                .execute(
                    "UPDATE messages SET folders_csv = ?1 WHERE id = ?2",
                    params![csv, id],
                )
                .unwrap()
        };
        set_csv(starred, csv(&[system::INBOX, system::FLAGGED]));
        set_csv(trashed, csv(&[system::TRASH, system::FLAGGED]));

        let counts = db.unread_counts().unwrap();
        for path in [system::INBOX, system::FLAGGED, system::TRASH, system::SENT] {
            assert_eq!(
                counts.global(path),
                db.global_unread(path).unwrap(),
                "{path}"
            );
            for account in [fx.account, fx.local_account] {
                assert_eq!(
                    counts.folder(account, path),
                    db.unread_in_folder(Some(account), path).unwrap(),
                    "{account} {path}"
                );
            }
        }
        assert_eq!(counts.global(system::INBOX), 4);
        assert_eq!(
            counts.global(system::FLAGGED),
            1,
            "the trashed one isn't starred"
        );
    }

    /// An account's Starred lists what its badge counts: not what is in the Trash.
    #[test]
    fn an_accounts_starred_leaves_out_its_trash() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let add = |uid| {
            let message = crate::test_support::remote_message(&format!("m{uid}"), None);
            db.insert_remote_message(fx.account, fx.inbox, uid, &message)
                .unwrap()
        };
        let (starred, trashed) = (add(1), add(2));
        let set_csv = |id: i64, paths: &[&str]| {
            db.conn
                .execute(
                    "UPDATE messages SET folders_csv = ?1 WHERE id = ?2",
                    params![format!(",{},", paths.join(",")), id],
                )
                .unwrap()
        };
        set_csv(starred, &[system::INBOX, system::FLAGGED]);
        set_csv(trashed, &[system::TRASH, system::FLAGGED]);
        let query = MailListQuery::AccountFolder {
            account_id: fx.account,
            folder_path: system::FLAGGED.into(),
        };
        let ids: Vec<i64> = db
            .list_messages(&query)
            .unwrap()
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, [starred]);
        assert_eq!(db.message_count_for_query(&query).unwrap(), 1);
    }

    /// Folder lists go through the folders index, and still list exactly the folder.
    #[test]
    fn folder_lists_use_the_folders_index() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let message = crate::test_support::remote_message("m", None);
        let id = db
            .insert_remote_message(fx.account, fx.inbox, 1, &message)
            .unwrap();
        let query = MailListQuery::AccountFolder {
            account_id: fx.account,
            folder_path: system::INBOX.into(),
        };
        let ids = |query: &MailListQuery| -> Vec<i64> {
            db.list_messages(query)
                .unwrap()
                .iter()
                .map(|m| m.id)
                .collect()
        };
        assert_eq!(ids(&query), [id]);
        assert_eq!(
            ids(&MailListQuery::GlobalSystemFolder(system::INBOX.into())),
            [id]
        );
        assert!(ids(&MailListQuery::GlobalSystemFolder(system::TRASH.into())).is_empty());
        let (filter, _) = query_filter(&query).unwrap();
        let plan: Vec<String> = db
            .conn
            .prepare(&format!(
                "EXPLAIN QUERY PLAN SELECT id FROM messages WHERE {filter}"
            ))
            .unwrap()
            .query_map(
                params![fx.account, folder_csv_needle(system::INBOX)],
                |row| row.get(3),
            )
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|step| step.contains("idx_messages_folders")),
            "{plan:?}"
        );
    }

    /// Inbox messages `m0`… of the remote account, newest last, `unread(i)` deciding
    /// which are unread.
    fn inbox_messages(
        db: &Database,
        fx: &crate::test_support::Fixture,
        count: i64,
        unread: impl Fn(i64) -> bool,
    ) -> Vec<i64> {
        (0..count)
            .map(|i| {
                let mut message = crate::test_support::remote_message(&format!("m{i}"), None);
                message.date_ts = 1_000 + i;
                message.unread = unread(i);
                db.insert_remote_message(fx.account, fx.inbox, i as u32 + 1, &message)
                    .unwrap()
            })
            .collect()
    }

    fn ids_of(rows: Vec<MessageListItem>) -> Vec<i64> {
        rows.iter().map(|m| m.id).collect()
    }

    /// A window holds the newest rows of the folder, as the whole list orders them.
    #[test]
    fn a_list_window_holds_the_newest_rows_of_the_folder() {
        let (_file, db, fx) = crate::test_support::remote_db();
        inbox_messages(&db, &fx, 5, |_| false);
        let window = ListWindow {
            limit: 3,
            ..Default::default()
        };
        for query in [
            MailListQuery::GlobalSystemFolder(system::INBOX.into()),
            MailListQuery::AccountFolder {
                account_id: fx.account,
                folder_path: system::INBOX.into(),
            },
        ] {
            let all = ids_of(db.list_messages(&query).unwrap());
            assert_eq!(all.len(), 5);
            assert_eq!(ids_of(db.list_window(&query, &window).unwrap()), all[..3]);
        }
        let other = MailListQuery::AccountFolder {
            account_id: fx.local_account,
            folder_path: system::INBOX.into(),
        };
        assert!(db.list_window(&other, &window).unwrap().is_empty());
        let trash = MailListQuery::GlobalSystemFolder(system::TRASH.into());
        assert!(db.list_window(&trash, &window).unwrap().is_empty());
    }

    /// A narrowed window holds only the flagged rows, and those it is told to keep.
    #[test]
    fn a_narrowed_window_keeps_what_it_is_told_to() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let ids = inbox_messages(&db, &fx, 6, |i| i % 2 == 0);
        let query = MailListQuery::GlobalSystemFolder(system::INBOX.into());
        let mut window = ListWindow {
            limit: 10,
            only: Some(crate::ListFlag::Unread),
            keep: Vec::new(),
        };
        assert_eq!(
            ids_of(db.list_window(&query, &window).unwrap()),
            [ids[4], ids[2], ids[0]]
        );
        window.keep = vec![ids[3]];
        assert_eq!(
            ids_of(db.list_window(&query, &window).unwrap()),
            [ids[4], ids[3], ids[2], ids[0]]
        );
        window.limit = 1;
        assert_eq!(
            ids_of(db.list_window(&query, &window).unwrap()),
            [ids[4], ids[3]],
            "kept past the window"
        );
        window.only = None;
        window.keep = vec![ids[0]];
        assert_eq!(
            ids_of(db.list_window(&query, &window).unwrap()),
            [ids[5], ids[0]]
        );
        let trash = MailListQuery::GlobalSystemFolder(system::TRASH.into());
        assert!(
            db.list_window(&trash, &window).unwrap().is_empty(),
            "only what is in the folder is kept"
        );
        window.only = Some(crate::ListFlag::Starred);
        window.keep.clear();
        assert!(db.list_window(&query, &window).unwrap().is_empty());
    }

    /// Actions on a whole folder read its ids alone, and asking whether it holds
    /// anything stops at the first message.
    #[test]
    fn a_folders_ids_and_whether_it_holds_any() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let ids = inbox_messages(&db, &fx, 4, |i| i == 1);
        let inbox = MailListQuery::GlobalSystemFolder(system::INBOX.into());
        let newest_first: Vec<i64> = ids.iter().rev().copied().collect();
        assert_eq!(db.message_ids(&inbox, None).unwrap(), newest_first);
        assert_eq!(
            db.message_ids(&inbox, Some(ListFlag::Unread)).unwrap(),
            [ids[1]]
        );
        assert!(db.has_messages(&inbox, None).unwrap());
        assert!(db.has_messages(&inbox, Some(ListFlag::Unread)).unwrap());
        assert!(!db.has_messages(&inbox, Some(ListFlag::Starred)).unwrap());
        let trash = MailListQuery::GlobalSystemFolder(system::TRASH.into());
        assert!(!db.has_messages(&trash, None).unwrap());
        assert!(db.message_ids(&trash, None).unwrap().is_empty());
        assert_eq!(db.count_messages(&inbox, None).unwrap(), 4);
        assert_eq!(
            db.count_messages(&inbox, Some(ListFlag::Unread)).unwrap(),
            1
        );
        assert_eq!(db.count_messages(&trash, None).unwrap(), 0);
    }

    /// The next unread message past what a list holds is the newest unread one it
    /// doesn't.
    #[test]
    fn the_first_unread_besides_what_is_listed() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let ids = inbox_messages(&db, &fx, 5, |i| i != 2);
        let inbox = MailListQuery::GlobalSystemFolder(system::INBOX.into());
        let listed = [ids[4], ids[3]];
        assert_eq!(
            db.first_unread_besides(&inbox, None, &listed, None)
                .unwrap(),
            Some(ids[1])
        );
        assert_eq!(
            db.first_unread_besides(&inbox, None, &[], None).unwrap(),
            Some(ids[4])
        );
        assert_eq!(
            db.first_unread_besides(&inbox, Some(ListFlag::Starred), &[], None)
                .unwrap(),
            None
        );
        let all: Vec<i64> = ids.clone();
        assert_eq!(
            db.first_unread_besides(&inbox, None, &all, None).unwrap(),
            None
        );
    }

    /// With a row to go on from, the next unread is below it in the list's order: not
    /// newer mail above it, also on equal dates (sort order, then id).
    #[test]
    fn the_first_unread_besides_comes_after_a_row() {
        let (_file, db, fx) = crate::test_support::remote_db();
        // Newest first in the list: ids[4], ids[3], ids[2], ids[1], ids[0].
        let ids = inbox_messages(&db, &fx, 5, |i| i != 2);
        let inbox = MailListQuery::GlobalSystemFolder(system::INBOX.into());
        assert_eq!(
            db.first_unread_besides(&inbox, None, &[], Some(ids[2]))
                .unwrap(),
            Some(ids[1])
        );
        assert_eq!(
            db.first_unread_besides(&inbox, None, &[ids[1]], Some(ids[2]))
                .unwrap(),
            Some(ids[0])
        );
        assert_eq!(
            db.first_unread_besides(&inbox, None, &[], Some(ids[0]))
                .unwrap(),
            None
        );
        // Same date: the order goes on by id, newest first.
        let mut twin = crate::test_support::remote_message("twin", None);
        twin.date_ts = 1_002;
        twin.unread = true;
        let twin = db
            .insert_remote_message(fx.account, fx.inbox, 99, &twin)
            .unwrap();
        assert_eq!(
            db.first_unread_besides(&inbox, None, &[], Some(twin))
                .unwrap(),
            Some(ids[1])
        );
        assert_eq!(
            db.first_unread_besides(&inbox, None, &[ids[3]], Some(ids[4]))
                .unwrap(),
            Some(twin)
        );
        // An anchor deleted meanwhile doesn't hide every unread message.
        let gone = ids[4] + 1_000;
        assert_eq!(
            db.first_unread_besides(&inbox, None, &[ids[4]], Some(gone))
                .unwrap(),
            Some(ids[3])
        );
    }

    /// A conversation's ids are those of the folder, whatever a window holds of them,
    /// narrowed as the list is.
    #[test]
    fn a_conversations_ids_are_read_from_its_folder() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let ids = inbox_messages(&db, &fx, 4, |i| i == 2);
        for id in [ids[0], ids[2], ids[3]] {
            db.conn
                .execute(
                    "UPDATE messages SET thread_id = 't' WHERE id = ?1",
                    params![id],
                )
                .unwrap();
        }
        for query in [
            MailListQuery::GlobalSystemFolder(system::INBOX.into()),
            MailListQuery::AccountFolder {
                account_id: fx.account,
                folder_path: system::INBOX.into(),
            },
        ] {
            assert_eq!(
                db.conversation_ids(&query, None, fx.account, "t").unwrap(),
                [ids[3], ids[2], ids[0]]
            );
            assert_eq!(
                db.conversation_ids(&query, Some(ListFlag::Unread), fx.account, "t")
                    .unwrap(),
                [ids[2]]
            );
            assert!(db
                .conversation_ids(&query, None, fx.local_account, "t")
                .unwrap()
                .is_empty());
        }
        let trash = MailListQuery::GlobalSystemFolder(system::TRASH.into());
        assert!(db
            .conversation_ids(&trash, None, fx.account, "t")
            .unwrap()
            .is_empty());
    }

    /// Picking a window's rows reads only the folder index, never the table: its cost
    /// doesn't grow with what each message holds.
    #[test]
    fn a_window_is_picked_from_the_folder_index_alone() {
        let (_file, db, fx) = crate::test_support::remote_db();
        inbox_messages(&db, &fx, 3, |_| true);
        for query in [
            MailListQuery::GlobalSystemFolder(system::INBOX.into()),
            MailListQuery::AccountFolder {
                account_id: fx.account,
                folder_path: system::INBOX.into(),
            },
        ] {
            let (filter, values) = window_filter(&query).unwrap();
            let plan: Vec<String> = db
                .conn
                .prepare(&format!(
                    "EXPLAIN QUERY PLAN SELECT id FROM messages WHERE {filter} {LIST_ORDER} LIMIT 5"
                ))
                .unwrap()
                .query_map(params_from_iter(values), |row| row.get(3))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert!(
                plan.iter()
                    .any(|step| step.contains("COVERING INDEX idx_messages_folders")),
                "{query:?}: {plan:?}"
            );
        }
    }

    #[test]
    fn unread_count_total_spans_accounts() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let mut message = crate::test_support::remote_message("u", None);
        message.unread = true;
        db.insert_remote_message(fx.account, fx.inbox, 1, &message)
            .unwrap();
        db.insert_remote_message(fx.local_account, fx.local_inbox, 1, &message)
            .unwrap();
        assert_eq!(db.unread_count_total().unwrap(), 2);
        assert_eq!(db.global_unread(system::INBOX).unwrap(), 2);
        assert_eq!(
            db.unread_in_folder(Some(fx.account), system::INBOX)
                .unwrap(),
            1
        );
    }

    #[test]
    fn each_database_has_its_own_keychain_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        let first = Database::open(&path).unwrap().keychain_profile().unwrap();
        assert_eq!(first.len(), 16);
        let again = Database::open(&path).unwrap().keychain_profile().unwrap();
        assert_eq!(first, again);
        let other = Database::open(dir.path().join("b.db")).unwrap();
        assert_ne!(first, other.keychain_profile().unwrap());
    }

    #[test]
    fn a_replaced_database_keeps_the_keychain_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let before = Database::open(&path).unwrap().keychain_profile().unwrap();
        let replaced = Database::replace_corrupt(&path).unwrap();
        assert_eq!(replaced.keychain_profile().unwrap(), before);
        // One from before profiles stays without one.
        replaced
            .conn()
            .execute("DELETE FROM meta WHERE key = ?1", [KEYCHAIN_PROFILE])
            .unwrap();
        drop(replaced);
        let replaced = Database::replace_corrupt(&path).unwrap();
        assert_eq!(replaced.keychain_profile().unwrap(), "");
        // One whose profile can't be read keeps the new file's, not another profile's.
        replaced.conn().execute_batch("DROP TABLE meta").unwrap();
        drop(replaced);
        let replaced = Database::replace_corrupt(&path).unwrap();
        assert_eq!(replaced.keychain_profile().unwrap().len(), 16);
    }

    #[test]
    fn open_enables_wal() {
        let file = NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        let mode: String = db
            .conn()
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }

    #[test]
    fn two_connections_read_and_write_concurrently() {
        let (file, ui, fx) = crate::test_support::remote_db();
        let path = file.path().to_path_buf();
        let worker = std::thread::spawn(move || {
            let sync = Database::open(&path).unwrap();
            for uid in 1..=50 {
                sync.insert_remote_message(
                    fx.account,
                    fx.inbox,
                    uid,
                    &crate::test_support::remote_message(&format!("s{uid}"), None),
                )
                .unwrap();
            }
        });
        // The UI keeps reading and writing while the sync thread inserts.
        for _ in 0..50 {
            ui.list_messages(&MailListQuery::GlobalSystemFolder(system::INBOX.into()))
                .unwrap();
            ui.enqueue_op(fx.account, "noop", None, "{}").unwrap();
        }
        worker.join().unwrap();
        assert_eq!(ui.message_count_all().unwrap(), 50);
        assert_eq!(ui.pending_ops(fx.account).unwrap().len(), 50);
    }

    #[test]
    fn a_damaged_database_is_kept_aside_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        std::fs::write(&path, vec![b'x'; 4096]).unwrap();
        let (_, replaced) = Database::open_or_replace_corrupt(&path).unwrap();
        assert!(replaced);
        assert_eq!(
            std::fs::read(dir.path().join("mail.db.corrupt")).unwrap(),
            vec![b'x'; 4096]
        );
        // A good one stays, and a second damaged one keeps the first copy.
        let (_, replaced) = Database::open_or_replace_corrupt(&path).unwrap();
        assert!(!replaced);
        std::fs::remove_file(dir.path().join("mail.db-wal")).ok();
        std::fs::remove_file(dir.path().join("mail.db-shm")).ok();
        std::fs::write(&path, vec![b'y'; 4096]).unwrap();
        assert!(Database::open_or_replace_corrupt(&path).unwrap().1);
        assert!(dir.path().join("mail.db.corrupt-1").exists());
    }

    #[test]
    fn a_replaced_database_keeps_its_accounts_and_signatures() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let db = Database::open(&path).unwrap();
        db.conn()
            .execute(
                "INSERT INTO accounts (name, email) VALUES ('Ann', 'ann@x.test')",
                [],
            )
            .unwrap();
        let signature = db.create_signature("Ann", "{}").unwrap();
        let account = db.list_accounts().unwrap()[0].id;
        db.set_account_signatures(account, Some(signature), None)
            .unwrap();
        drop(db);
        let db = Database::replace_corrupt(&path).unwrap();
        let accounts = db.list_accounts().unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].signature_new, Some(signature));
        assert_eq!(db.list_signatures().unwrap()[0].name, "Ann");
        assert!(dir.path().join("mail.db.corrupt").exists());
    }

    #[test]
    fn a_replaced_database_drops_the_choice_of_a_signature_it_lost() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let old = rusqlite::Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE accounts (id INTEGER PRIMARY KEY, name TEXT, email TEXT,
                 signature_new INTEGER, signature_reply INTEGER);
             INSERT INTO accounts VALUES (1, 'Ann', 'ann@x.test', 1, 2);",
        )
        .unwrap();
        drop(old);
        let db = Database::replace_corrupt(&path).unwrap();
        let account = db.list_accounts().unwrap()[0].clone();
        assert_eq!(
            (account.signature_new, account.signature_reply),
            (None, None)
        );
        db.create_signature("New", "").unwrap();
        let account = db.list_accounts().unwrap()[0].clone();
        assert_eq!(account.signature_new, None, "the new one wasn't chosen");
    }

    #[test]
    fn a_replaced_database_takes_the_columns_it_can() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.db");
        let old = rusqlite::Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE accounts (id INTEGER PRIMARY KEY, name TEXT, email TEXT);
             INSERT INTO accounts VALUES (1, 'Ann', 'ann@x.test');",
        )
        .unwrap();
        drop(old);
        let db = Database::replace_corrupt(&path).unwrap();
        assert_eq!(db.list_accounts().unwrap()[0].email, "ann@x.test");
    }

    #[test]
    fn a_subject_that_isnt_text_doesnt_stop_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("mail.db")).unwrap();
        let row = db
            .conn()
            .query_row("SELECT CAST(x'41ff42' AS TEXT)", [], |row| {
                lossy_text(row, 0)
            })
            .unwrap();
        assert_eq!(row, "A\u{fffd}B");
    }

    #[test]
    fn only_a_damaged_file_counts_as_corrupt() {
        let locked = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        );
        assert!(!is_corrupt(&locked));
        let damaged = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            None,
        );
        assert!(is_corrupt(&damaged));
    }
}
