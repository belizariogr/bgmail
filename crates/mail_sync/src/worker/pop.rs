//! The cycle of a POP3 account: its mail is downloaded once, whole, into the local Inbox,
//! and lives here from then on.
//!
//! The server keeps each message until the user deletes it here for good (Thunderbird's
//! default), or loses it once downloaded when the account says so. Deleting there takes
//! an explicit request: a message missing here for any other reason stays on the server.

use std::collections::{HashMap, HashSet};

use mail_core::{parse_message, MessageFlags, PopMessage, RemoteHeader};
use storage::{FolderSyncState, OutgoingRow, PopUidl};

use super::*;
use crate::body::BodyContent;
use crate::events::NewMailNotice;
use crate::plan::{new_remote_message, notice_for_new};

/// Messages downloaded between refreshes of the list.
const REFRESH_EVERY: usize = 20;

/// What a POP3 session has to do, from what the server lists and what is known of it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct PopPlan {
    /// Newest first: the last the server lists are the last that arrived.
    pub download: Vec<PopMessage>,
    pub delete: Vec<u32>,
    /// Known ids the server no longer has.
    pub forget: Vec<String>,
}

pub(super) fn plan_pop(listed: &[PopMessage], known: &[PopUidl], keep: bool) -> PopPlan {
    let by_uidl: HashMap<&str, &PopUidl> =
        known.iter().map(|row| (row.uidl.as_str(), row)).collect();
    let mut seen = HashSet::new();
    let mut plan = PopPlan::default();
    for message in listed {
        if !seen.insert(message.uidl.as_str()) {
            continue;
        }
        match by_uidl.get(message.uidl.as_str()) {
            None => plan.download.push(message.clone()),
            Some(row) if row.delete_requested || !keep => plan.delete.push(message.number),
            Some(_) => {}
        }
    }
    plan.download.reverse();
    plan.forget = known
        .iter()
        .filter(|row| !seen.contains(row.uidl.as_str()))
        .map(|row| row.uidl.clone())
        .collect();
    plan
}

impl Worker {
    /// Outbox → what the server lists → new mail → deletions.
    pub(super) fn pop_cycle(&mut self) -> Result<(), Abort> {
        if self.cancel.is_cancelled() {
            return Err(Abort::Shutdown);
        }
        self.db.create_local_folders(self.account_id)?;
        self.process_outbox()?;
        self.status(AccountStatus::Connecting);
        let mut remote = self.connector.connect_pop(&self.cancel)?;
        self.retry_at = None;
        let keep = !self
            .db
            .get_account(self.account_id)?
            .and_then(|account| AccountConfig::from_json(&account.config_json))
            .is_some_and(|config| config.delete_after_download);
        let listed = remote.list()?;
        let mut plan = plan_pop(&listed, &self.db.pop_uidls(self.account_id)?, keep);
        plan.download
            .retain(|message| !self.rejected_pop.contains(&message.uidl));
        self.db.forget_pop_uidls(self.account_id, &plan.forget)?;
        for number in &plan.delete {
            remote.delete(*number)?;
        }

        let inbox = self
            .db
            .list_folders(self.account_id)?
            .into_iter()
            .find(|folder| folder.path == system::INBOX)
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        // What was there before the account was added isn't news.
        let state = self.db.folder_sync_state(inbox.id)?;
        let announce = state.uid_validity.is_some();
        let total = plan.download.len() as u32;
        let mut notices = Vec::new();
        for (done, message) in plan.download.iter().enumerate() {
            self.check_interrupts()?;
            // Mail doesn't wait for a long first download to go out.
            if let Some(at) = self.queue.iter().position(|c| *c == Command::ProcessQueue) {
                self.queue.remove(at);
                self.process_outbox()?;
            }
            if done % REFRESH_EVERY == 0 {
                if done > 0 {
                    self.mailbox_changed();
                }
                self.status(AccountStatus::Syncing {
                    folder: system::INBOX.into(),
                    done: done as u32,
                    total,
                });
            }
            let raw = match remote.retrieve(message.number) {
                Ok(raw) => raw,
                // The rest of the answer is still on its way: this session is done, and
                // in the next one the numbers may be others.
                Err(error) if error.kind == RemoteErrorKind::TooLarge => {
                    self.reject_pop_message(&message.uidl);
                    return self.pop_cycle();
                }
                Err(error) if is_connection_error(error.kind) => return Err(error.into()),
                Err(error) => {
                    eprintln!("BGMail: could not download {}: {error}", message.uidl);
                    continue;
                }
            };
            let Some(notice) = self.store_pop_message(&message.uidl, &raw, announce)? else {
                // It stays on the server, the only place that has it.
                self.reject_pop_message(&message.uidl);
                continue;
            };
            notices.extend(notice);
            if !keep {
                remote.delete(message.number)?;
            }
        }
        remote.quit()?;

        if !announce {
            let state = FolderSyncState {
                uid_validity: Some(1),
                ..state
            };
            self.db.set_folder_sync_state(inbox.id, &state)?;
        }
        self.run_filters(&mut notices)?;
        if total > 0 {
            self.mailbox_changed();
        }
        if !notices.is_empty() {
            self.emit(SyncEvent::NewMail {
                account_id: self.account_id,
                messages: notices,
            });
        }
        self.last_sync = unix_now();
        self.idle_status();
        Ok(())
    }

    /// Over the limit: not downloaded again in this session of the app.
    fn reject_pop_message(&mut self, uidl: &str) {
        eprintln!("BGMail: a message is over the limit and stays on the server: {uidl}");
        self.rejected_pop.insert(uidl.to_owned());
    }

    /// Files a downloaded message in the Inbox, its unique id in the same transaction;
    /// what to announce of it, or `None` with a body over the limit.
    fn store_pop_message(
        &mut self,
        uidl: &str,
        raw: &[u8],
        announce: bool,
    ) -> Result<Option<Option<NewMailNotice>>, Abort> {
        let flags = MessageFlags::default();
        let limit = self.options.max_message_body;
        let Some((message, body)) = local_message(raw, flags, limit) else {
            return Ok(None);
        };
        let id = self.db.atomically(|| {
            let id = self.put_whole_message(system::INBOX, &message, raw, &body)?;
            self.db.record_pop_uidl(self.account_id, uidl, id)?;
            Ok(id)
        })?;
        self.record_contacts(system::INBOX, &message)?;
        if announce {
            self.to_filter.push_back(id);
        }
        Ok(Some(notice_for_new(id, &message, true, announce)))
    }

    /// The sent message goes to the local Sent, with its `Bcc:`.
    pub(super) fn store_sent_copy(&mut self, row: &OutgoingRow) -> Result<(), Abort> {
        self.db.create_local_folders(self.account_id)?;
        let raw = mail_core::sent_copy(&row.raw, &row.recipients);
        let flags = MessageFlags {
            seen: true,
            ..Default::default()
        };
        // Compose refuses what would be over it.
        let limit = self.options.max_message_body;
        let Some((message, body)) = local_message(&raw, flags, limit) else {
            return Ok(());
        };
        self.db
            .atomically(|| self.put_whole_message(system::SENT, &message, &raw, &body))?;
        self.record_contacts(system::SENT, &message)?;
        self.mailbox_changed();
        Ok(())
    }

    /// Inside the caller's transaction.
    fn put_whole_message(
        &self,
        folder: &str,
        message: &NewRemoteMessage,
        raw: &[u8],
        body: &BodyContent,
    ) -> rusqlite::Result<i64> {
        let id = self
            .db
            .put_local_message(self.account_id, None, folder, message)?;
        self.db.write_body(
            id,
            raw,
            &body.content,
            body.format,
            &body.plain_text,
            &body.preview,
            &body.attachments,
        )?;
        Ok(id)
    }
}

/// The row and the body of a message that lives here; `None` with a body over `limit`
/// bytes.
fn local_message(
    raw: &[u8],
    flags: MessageFlags,
    limit: usize,
) -> Option<(NewRemoteMessage, BodyContent)> {
    let parsed = parse_message(raw).unwrap_or_default();
    let body = body_content_within(raw, limit)?;
    let header = RemoteHeader {
        flags,
        size: u32::try_from(raw.len()).unwrap_or(u32::MAX),
        has_attachments: Some(body.attachments.iter().any(|a| !a.inline)),
        ..Default::default()
    };
    Some((new_remote_message(&header, &parsed), body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(number: u32, uidl: &str) -> PopMessage {
        PopMessage {
            number,
            uidl: uidl.into(),
            size: 1,
        }
    }

    fn known(uidl: &str, delete_requested: bool) -> PopUidl {
        PopUidl {
            uidl: uidl.into(),
            message_id: None,
            delete_requested,
        }
    }

    #[test]
    fn only_what_the_user_deleted_goes_from_the_server() {
        let mailbox = [
            listed(1, "kept"),
            listed(2, "deleted"),
            listed(3, "new"),
            listed(4, "new"),
            listed(5, "newest"),
        ];
        let rows = [
            known("kept", false),
            known("deleted", true),
            known("gone", false),
        ];
        let plan = plan_pop(&mailbox, &rows, true);
        assert_eq!(plan.download, [listed(5, "newest"), listed(3, "new")]);
        assert_eq!(plan.delete, [2]);
        assert_eq!(plan.forget, ["gone"]);
        // Without keeping mail there, what was downloaded before goes too.
        assert_eq!(plan_pop(&mailbox, &rows, false).delete, [1, 2]);
    }

    #[test]
    fn a_body_over_the_limit_is_no_message() {
        let raw = b"From: Ann <a@x>\r\nSubject: Hi\r\n\r\nBody\r\n";
        let (message, body) = local_message(raw, MessageFlags::default(), usize::MAX).unwrap();
        assert_eq!((message.subject.as_str(), message.unread), ("Hi", true));
        assert_eq!(body.plain_text.trim(), "Body");
        assert!(local_message(raw, MessageFlags::default(), 1).is_none());
    }
}
