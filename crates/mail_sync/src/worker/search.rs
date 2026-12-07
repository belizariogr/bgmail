//! Searching on the server: only the newest headers and a few bodies are here.

use std::collections::{HashMap, HashSet};

use mail_core::parse_header_block;
use storage::Folder;

use super::{is_connection_error, Abort, Worker};
use crate::events::{Command, SyncEvent};
use crate::plan::{in_flight_uids, new_remote_message, sync_order};

/// Headers downloaded of what a search finds in one folder: its newest.
const MAX_NEW_HEADERS: usize = 50;
/// Messages already here a search gives of one folder: its newest.
const MAX_KNOWN: usize = 500;

impl Worker {
    /// Always answers, with what it found until it couldn't go on; `Err` only when the
    /// connection (or the worker) must stop.
    pub(super) fn search_command(&mut self, text: String) -> Result<(), Abort> {
        let mut found = Vec::new();
        // Waiting to try the server again: a search won't hurry that.
        let result = if self.pop3 || self.auth_failed || self.retry_at.is_some() {
            Ok(())
        } else {
            self.search_folders(&text, &mut found)
        };
        self.emit(SyncEvent::SearchFound {
            account_id: self.account_id,
            text,
            message_ids: found,
        });
        result
    }

    fn search_folders(&mut self, text: &str, found: &mut Vec<i64>) -> Result<(), Abort> {
        self.ensure_connected()?;
        let mut seen = HashSet::new();
        let mut created = false;
        let folders = self.db.list_folders(self.account_id)?;
        let searched = match self.gmail_all_mail(&folders)? {
            Some(all_mail) => vec![all_mail],
            None => sync_order(&folders),
        };
        for folder in searched {
            self.serve_bodies()?;
            // Typed further: the answer to this one is no longer wanted.
            if self.queue.iter().any(|c| matches!(c, Command::Search(_))) {
                break;
            }
            match self.search_folder(&folder, text, &mut created) {
                Ok(ids) => found.extend(ids.into_iter().filter(|id| seen.insert(*id))),
                Err(Abort::Remote(error)) if !is_connection_error(error.kind) => {
                    self.ensure_connected()?;
                }
                Err(other) => return Err(other),
            }
        }
        if created {
            self.mailbox_changed();
        }
        Ok(())
    }

    /// On Gmail, its All Mail once synced: every label's mail is there, so one search
    /// finds what a search of each label would, as Gmail's own search does (Spam and
    /// Trash left out, as there). `None` elsewhere, or while All Mail isn't synced.
    fn gmail_all_mail(&mut self, folders: &[Folder]) -> Result<Option<Folder>, Abort> {
        if !self.rm()?.capabilities().gmail {
            return Ok(None);
        }
        let Some(all_mail) = folders
            .iter()
            .find(|folder| folder.role.as_deref() == Some("all") && folder.remote_name.is_some())
        else {
            return Ok(None);
        };
        let synced = self.db.folder_sync_state(all_mail.id)?.uid_next.is_some();
        Ok(synced.then(|| all_mail.clone()))
    }

    /// What the server finds in `folder`, storing the headers not here yet. Those a sync
    /// hasn't got to are left to it, which is what announces new mail.
    fn search_folder(
        &mut self,
        folder: &Folder,
        text: &str,
        created: &mut bool,
    ) -> Result<Vec<i64>, Abort> {
        let Some(name) = folder.remote_name.clone() else {
            return Ok(Vec::new());
        };
        let state = self.db.folder_sync_state(folder.id)?;
        let Some(uid_next) = state.uid_next else {
            return Ok(Vec::new());
        };
        // UIDs of another numbering would name other messages.
        if Some(self.rm()?.select(&name)?.uid_validity) != state.uid_validity {
            return Ok(Vec::new());
        }
        let uids = self.rm()?.search_text(&name, text)?;
        let known: HashMap<u32, i64> = self.db.folder_uids(folder.id)?.into_iter().collect();
        // Moved or deleted here, and still there only until the queue gets to it.
        let in_flight = in_flight_uids(&self.db.pending_ops(self.account_id)?, &name);
        let mut ids: Vec<i64> = uids
            .iter()
            .rev()
            .filter_map(|uid| known.get(uid).copied())
            .take(MAX_KNOWN)
            .collect();
        let missing: Vec<u32> = uids
            .into_iter()
            .rev()
            .filter(|uid| *uid < uid_next && !known.contains_key(uid) && !in_flight.contains(uid))
            .take(MAX_NEW_HEADERS)
            .collect();
        if missing.is_empty() {
            return Ok(ids);
        }
        for header in self.fetch_readable_headers(&name, &missing)? {
            let parsed = parse_header_block(&header.header).unwrap_or_default();
            let message = new_remote_message(&header, &parsed);
            let insert =
                self.db
                    .record_remote_message(self.account_id, folder.id, header.uid, &message)?;
            if insert.created {
                self.record_contacts(&folder.path, &message)?;
            }
            *created = true;
            ids.push(insert.message_id);
        }
        Ok(ids)
    }
}
