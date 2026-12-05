//! Filters run on what arrives in the Inbox, as in Gmail and Thunderbird; never on what
//! was there before the account was added.

use storage::system;

use super::{enqueue_command, is_connection_error, Abort, Worker};
use crate::actions::primary_folders;
use crate::events::{Command, NewMailNotice, SyncEvent};
use crate::filters::apply_filter;

impl Worker {
    /// Whether mail merged in the Inbox is new there, rather than moved to it by the user:
    /// Gmail's may show in All Mail a moment before.
    pub(super) fn is_recent(&self, created: bool, message_id: i64) -> bool {
        created
            || self
                .newest_at_inbox_sync
                .is_some_and(|newest| message_id > newest)
    }

    /// Puts what arrived through the filters. What leaves the Inbox or is read is no
    /// longer announced.
    pub(super) fn run_filters(&mut self, notices: &mut Vec<NewMailNotice>) -> Result<(), Abort> {
        if self.to_filter.is_empty() {
            return Ok(());
        }
        let mut filters = self.db.filters()?;
        filters.retain(|filter| {
            filter.has_action()
                && filter
                    .account_id
                    .is_none_or(|account| account == self.account_id)
        });
        let (mut changed, mut needs_sync) = (false, false);
        while let Some(&message_id) = self.to_filter.front() {
            for filter in &filters {
                if filter.reads_body() {
                    let mut headers = filter.clone();
                    headers.words.clear();
                    // Only for the body of what the rest of it matches.
                    if !headers.has_condition() || self.db.filter_matches(&headers, message_id)? {
                        match self.try_fetch_body(message_id) {
                            Err(Abort::Remote(error)) if !is_connection_error(error.kind) => {}
                            other => other?,
                        }
                    }
                }
                if self.db.filter_matches(filter, message_id)? {
                    let outcome = apply_filter(&self.db, filter, message_id)?;
                    changed |= outcome.changed;
                    needs_sync |= outcome.needs_sync;
                }
            }
            self.to_filter.pop_front();
        }
        if changed {
            self.mailbox_changed();
            for ix in (0..notices.len()).rev() {
                let message = self.db.get_message(notices[ix].message_id)?;
                let stays = message.is_some_and(|message| {
                    message.unread && primary_folders(&message).iter().any(|f| f == system::INBOX)
                });
                if !stays {
                    notices.remove(ix);
                }
            }
        }
        if needs_sync {
            enqueue_command(&mut self.queue, Command::ProcessQueue);
        }
        Ok(())
    }

    /// Announces what arrived, but from the senders whose mail doesn't notify.
    pub(super) fn announce_new_mail(&mut self, mut notices: Vec<NewMailNotice>) {
        if notices.is_empty() {
            return;
        }
        // A mute Junk set ends after its time even while the app keeps running.
        if let Err(error) = crate::junk::expire_junk_mutes(&self.db) {
            eprintln!("BGMail: could not expire Junk's mutes: {error}");
        }
        // A failed lookup still announces: a missed message is worse than one alert
        // too many.
        notices.retain(|notice| !self.db.sender_muted(&notice.sender_email).unwrap_or(false));
        if !notices.is_empty() {
            self.emit(SyncEvent::NewMail {
                account_id: self.account_id,
                messages: notices,
            });
        }
    }
}
