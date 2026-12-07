//! The snapshot of the mail data the windows draw from.
//!
//! Plain data: no database handle, no GPUI. [`super::MailStore`] replaces each part
//! when an event changes it; drawing a frame only reads it.

use std::collections::{HashMap, HashSet};

use storage::{MailFilter, NotifySender};

use crate::data::GlobalMailbox;

/// What the windows show of the mail besides the list and the reader: accounts and
/// their folders, the counts, the outbox's trouble, and the user's sender lists.
#[derive(Default)]
pub(crate) struct MailState {
    /// Every account, minus those being removed.
    pub accounts: Vec<storage::Account>,
    /// Each account's folders, in sidebar order.
    pub folders: HashMap<i64, Vec<storage::Folder>>,
    /// Accounts whose Inbox was synced to its end at least once.
    pub inbox_synced: HashSet<i64>,
    /// Server folders (by id) never synced to their end: their mail is on its way.
    pub unsynced_folders: HashSet<i64>,
    /// Unread badges and the status bar's total.
    pub counts: MailCounts,
    /// Outgoing mail that failed or waits for its time (the status bar's panel).
    pub unsent: Vec<UnsentItem>,
    /// Senders whose remote images always load, in lowercase.
    pub image_senders: HashSet<String>,
    /// Senders muted or always notified, sorted.
    pub notify_senders: Vec<NotifySender>,
    /// The user's filters, in the order they run.
    pub filters: Vec<MailFilter>,
}

/// What the sidebar badges and the status bar count.
#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct MailCounts {
    /// Unread messages per account and folder path (folders that show a badge).
    pub folders: HashMap<i64, HashMap<String, usize>>,
    /// Unread messages of each unified mailbox, in [`GlobalMailbox::ALL`] order.
    pub global: [usize; GlobalMailbox::ALL.len()],
    /// Every message of every account.
    pub messages: Option<usize>,
}

impl MailCounts {
    /// Unread messages of one folder; 0 for a folder without a badge.
    pub fn folder_unread(&self, account_id: i64, path: &str) -> usize {
        self.folders
            .get(&account_id)
            .and_then(|folders| folders.get(path))
            .copied()
            .unwrap_or(0)
    }

    /// Unread messages of a unified mailbox, every account together.
    pub fn global_unread(&self, global: GlobalMailbox) -> usize {
        GlobalMailbox::ALL
            .iter()
            .position(|candidate| *candidate == global)
            .map_or(0, |ix| self.global[ix])
    }
}

/// An outgoing message that failed (stopped, or still being retried), as listed in
/// the status bar's "unsent" panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnsentItem {
    pub id: i64,
    pub account_id: i64,
    /// Parsed from the raw message; empty when it has none.
    pub subject: String,
    /// Envelope recipients (Bcc included), comma-separated.
    pub recipients: String,
    pub error: Option<String>,
    /// The connection broke mid-send: the server may have accepted it.
    pub maybe_sent: bool,
    /// More tries are coming unless the user stops them.
    pub retrying: bool,
    /// When the user asked for it to go out; `None` for mail that failed.
    pub scheduled_at: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_answer_zero_for_what_they_do_not_know() {
        let mut counts = MailCounts::default();
        counts
            .folders
            .entry(1)
            .or_default()
            .insert("INBOX".into(), 3);
        counts.global[1] = 7;
        assert_eq!(counts.folder_unread(1, "INBOX"), 3);
        assert_eq!(counts.folder_unread(1, "Work"), 0);
        assert_eq!(counts.folder_unread(2, "INBOX"), 0);
        assert_eq!(counts.global_unread(GlobalMailbox::ALL[1]), 7);
        assert_eq!(counts.global_unread(GlobalMailbox::ALL[0]), 0);
    }
}
