//! The adapter between `storage` (SQLite rows) and the app's state.
//!
//! Each function reads what one part of [`super::MailState`] (or one view of the
//! reader) needs and shapes it the way the windows use it. They take the database
//! and return data: no caching and no decisions about *when* to read, which belong
//! to [`super::MailStore`].

use std::collections::{HashMap, HashSet};

use storage::{AttachmentRow, MessageDetail, OutgoingRow, OutgoingState, FOLDER_LEVEL_SEPARATOR};

use super::state::{MailCounts, UnsentItem};
use crate::data::GlobalMailbox;
use crate::dates;
use crate::db_seed;

/// Every account, minus `hidden` ones (being removed).
pub(crate) fn accounts(
    db: &storage::Database,
    hidden: &HashSet<i64>,
) -> rusqlite::Result<Vec<storage::Account>> {
    let mut accounts = db.list_accounts()?;
    accounts.retain(|account| !hidden.contains(&account.id));
    Ok(accounts)
}

/// The folders of each of `accounts`, in sidebar order.
pub(crate) fn folders(
    db: &storage::Database,
    accounts: &[storage::Account],
) -> rusqlite::Result<HashMap<i64, Vec<storage::Folder>>> {
    accounts
        .iter()
        .map(|account| Ok((account.id, sidebar_ordered(db.list_folders(account.id)?))))
        .collect()
}

/// Which of the accounts of `folders` had their Inbox synced to its end at least once.
pub(crate) fn inbox_synced(
    db: &storage::Database,
    folders: &HashMap<i64, Vec<storage::Folder>>,
) -> HashSet<i64> {
    folders
        .iter()
        .filter(|(_, folders)| {
            folders
                .iter()
                .find(|folder| folder.path == storage::system::INBOX)
                .and_then(|inbox| db.folder_sync_state(inbox.id).ok())
                .is_some_and(|state| state.synced_at.is_some())
        })
        .map(|(account_id, _)| *account_id)
        .collect()
}

/// The server folders never synced to their end. Empty when it can't be read: a
/// folder then shows as it is rather than as waiting for mail.
pub(crate) fn unsynced_folders(db: &storage::Database) -> HashSet<i64> {
    db.unsynced_folders().unwrap_or_else(|error| {
        eprintln!("BGMail: could not read which folders are synced: {error}");
        HashSet::new()
    })
}

/// Whether a folder's row counts unread mail: what is in the Trash is done with.
pub(crate) fn folder_shows_unread(path: &str) -> bool {
    path != storage::system::TRASH
}

/// The unread badges of `folders` (those that show one), the unified mailboxes'
/// and the total of messages, from one pass over the unread index
/// ([`storage::Database::unread_counts`]). A total that can't be read is `None`.
pub(crate) fn counts(
    db: &storage::Database,
    folders: &HashMap<i64, Vec<storage::Folder>>,
) -> rusqlite::Result<MailCounts> {
    let unread = db.unread_counts()?;
    // Over the accounts of `folders` only: one being removed leaves the unified
    // mailboxes' badges as it leaves their lists.
    let global = GlobalMailbox::ALL.map(|global| {
        let path = db_seed::global_folder_path(global);
        folders
            .keys()
            .map(|account_id| unread.folder(*account_id, path))
            .sum()
    });
    let folders = folders
        .iter()
        .map(|(account_id, folders)| {
            let badges = folders
                .iter()
                .filter(|folder| folder_shows_unread(&folder.path))
                .map(|folder| {
                    let count = unread.folder(*account_id, &folder.path);
                    (folder.path.clone(), count)
                })
                .collect();
            (*account_id, badges)
        })
        .collect();
    Ok(MailCounts {
        folders,
        global,
        messages: db.message_count_all().ok(),
    })
}

/// Summarizes an unsent outbox row (`subject` comes from its parsed raw).
pub(crate) fn unsent_item(row: &OutgoingRow, subject: String) -> UnsentItem {
    UnsentItem {
        id: row.id,
        account_id: row.account_id,
        subject,
        recipients: row.recipients.join(", "),
        error: row
            .last_error
            .as_deref()
            .map(str::trim)
            .filter(|error| !error.is_empty())
            .map(str::to_string),
        maybe_sent: row.state == OutgoingState::MaybeSent,
        retrying: row.state == OutgoingState::Queued,
        scheduled_at: None,
    }
}

/// Outbox rows that failed, then those scheduled for later, minus `hidden` accounts.
/// Subjects of rows already in `previous` are reused instead of re-parsing the raw (it
/// may carry large attachments); `previous` comes back whole when the outbox can't be
/// read.
pub(crate) fn unsent(
    db: &storage::Database,
    hidden: &HashSet<i64>,
    previous: Vec<UnsentItem>,
) -> Vec<UnsentItem> {
    let rows = match db.unsent_outgoing() {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("BGMail: could not read the outbox: {error}");
            return previous;
        }
    };
    let scheduled = db.scheduled_outgoing(dates::now_unix()).unwrap_or_default();
    let mut subjects: HashMap<i64, String> = previous
        .into_iter()
        .map(|item| (item.id, item.subject))
        .collect();
    // The listing has no raw bytes: read them once, for rows new to the list.
    let subject_of = |id: i64| {
        db.outgoing(id)
            .ok()
            .flatten()
            .and_then(|row| mail_core::parse_message(&row.raw))
            .map(|parsed| parsed.subject)
            .unwrap_or_default()
    };
    rows.iter()
        .map(|row| (row, None))
        .chain(scheduled.iter().map(|row| (row, Some(row.next_attempt_at))))
        .filter(|(row, _)| !hidden.contains(&row.account_id))
        .map(|(row, scheduled_at)| {
            let subject = subjects
                .remove(&row.id)
                .unwrap_or_else(|| subject_of(row.id));
            UnsentItem {
                scheduled_at,
                retrying: scheduled_at.is_none() && row.state == OutgoingState::Queued,
                ..unsent_item(row, subject)
            }
        })
        .collect()
}

/// The attachment chips of `detail`: its non-inline attachments, and none
/// while only the headers are downloaded (`BodyReady` reloads them).
pub(crate) fn visible_attachments(
    db: &storage::Database,
    detail: Option<&MessageDetail>,
) -> Vec<AttachmentRow> {
    let Some(detail) = detail.filter(|detail| detail.body_state != storage::BODY_STATE_HEADERS)
    else {
        return Vec::new();
    };
    db.list_attachments(detail.id)
        .unwrap_or_default()
        .into_iter()
        .filter(|attachment| !attachment.inline)
        .collect()
}

/// Sidebar position of a system folder (Inbox, Drafts, Sent, Archive, Junk,
/// Trash, then Flagged); `None` for user folders.
pub(crate) fn system_folder_rank(path: &str) -> Option<usize> {
    use storage::system;
    [
        system::INBOX,
        system::DRAFTS,
        system::SENT,
        system::ARCHIVE,
        system::JUNK,
        system::TRASH,
        system::FLAGGED,
    ]
    .iter()
    .position(|system_path| *system_path == path)
}

/// Folders in sidebar order: system folders by [`system_folder_rank`], then
/// user folders alphabetically (case-insensitive) by display name, each level on its
/// own: a folder's subfolders come right after it, before a sibling like "Work 2".
pub(crate) fn sidebar_ordered(mut folders: Vec<storage::Folder>) -> Vec<storage::Folder> {
    folders.sort_by_cached_key(|folder| {
        let rank = system_folder_rank(&folder.path);
        let name = if folder.display_name.is_empty() {
            folder.path.to_lowercase()
        } else {
            folder.display_name.to_lowercase()
        };
        let levels: Vec<String> = name
            .split(FOLDER_LEVEL_SEPARATOR)
            .map(str::to_string)
            .collect();
        (rank.is_none(), rank, levels)
    });
    folders
}
