//! What the last actions did, so that they can be undone, and the notice offering it at
//! the bottom of the window, as in Gmail.

use std::time::Duration;

use gpui::SharedString;

/// How long the notice of a move stays.
pub const MOVE_NOTICE: Duration = Duration::from_secs(8);
/// Moves kept to go back through, as Thunderbird does; Gmail only undoes the last.
const MAX_STEPS: usize = 20;

/// A message that changed folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovedMessage {
    pub id: i64,
    pub account_id: i64,
    /// Its folders before, Flagged aside.
    pub before: Vec<String>,
    pub after: Vec<String>,
}

impl MovedMessage {
    /// The folder it went to.
    pub fn target(&self) -> &str {
        self.after
            .iter()
            .find(|path| !self.before.contains(path))
            // Gmail's All Mail already had it: archiving only takes it out of the Inbox.
            .unwrap_or(&self.after[0])
    }
}

/// `place` is a message's account and folders, from `Database::message_place`. `None` if
/// the action left the message where it was, or deleted it for good.
pub fn moved_message(
    id: i64,
    before: Option<(i64, Vec<String>)>,
    after: Option<(i64, Vec<String>)>,
) -> Option<MovedMessage> {
    let folders = |place: Option<(i64, Vec<String>)>| {
        let (account_id, mut folders) = place?;
        folders.retain(|path| !storage::is_virtual_flagged_folder(path));
        (!folders.is_empty()).then_some((account_id, folders))
    };
    let ((account_id, before), (_, after)) = (folders(before)?, folders(after)?);
    (before != after).then_some(MovedMessage {
        id,
        account_id,
        before,
        after,
    })
}

/// Something that can be undone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoStep {
    Moved(Vec<MovedMessage>),
    /// An outbox row held, or scheduled, before it goes out.
    Queued(i64),
}

/// The notice at the bottom of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub text: SharedString,
    pub can_undo: bool,
}

#[derive(Debug, Default)]
pub struct UndoHistory {
    steps: Vec<UndoStep>,
    notice: Option<Notice>,
    /// Tells a notice from the one that replaced it.
    notice_seq: u64,
}

impl UndoHistory {
    pub fn push(&mut self, step: UndoStep) {
        self.steps.push(step);
        if self.steps.len() > MAX_STEPS {
            self.steps.remove(0);
        }
    }

    pub fn pop(&mut self) -> Option<UndoStep> {
        self.steps.pop()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// A message went out, or its time to undo passed.
    pub fn forget_queued(&mut self, outbox_id: i64) {
        self.steps
            .retain(|step| *step != UndoStep::Queued(outbox_id));
    }

    /// Shows a notice in place of any other; its number, to hide it by.
    pub fn show(&mut self, text: impl Into<SharedString>, can_undo: bool) -> u64 {
        self.notice = Some(Notice {
            text: text.into(),
            can_undo,
        });
        self.notice_seq += 1;
        self.notice_seq
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// Hides notice `seq`, unless another took its place; `None` hides any.
    pub fn hide(&mut self, seq: Option<u64>) -> bool {
        let hides = self.notice.is_some() && seq.is_none_or(|seq| seq == self.notice_seq);
        if hides {
            self.notice = None;
        }
        hides
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::system;

    fn place(folders: &[&str]) -> Option<(i64, Vec<String>)> {
        Some((7, folders.iter().map(|path| path.to_string()).collect()))
    }

    #[test]
    fn only_a_message_that_changed_folders_was_moved() {
        let inbox = || place(&[system::INBOX]);
        assert_eq!(moved_message(1, inbox(), inbox()), None);
        assert_eq!(
            moved_message(1, inbox(), place(&[system::FLAGGED, system::INBOX])),
            None
        );
        assert_eq!(moved_message(1, inbox(), None), None, "deleted");
        assert_eq!(moved_message(1, None, inbox()), None);
        let moved = moved_message(1, inbox(), place(&[system::TRASH])).unwrap();
        assert_eq!((moved.account_id, moved.target()), (7, system::TRASH));
        let archived = moved_message(
            1,
            place(&[system::ARCHIVE, system::INBOX]),
            place(&[system::ARCHIVE]),
        );
        assert_eq!(archived.unwrap().target(), system::ARCHIVE);
    }

    #[test]
    fn the_last_steps_come_back_first_and_the_oldest_are_dropped() {
        let mut history = UndoHistory::default();
        assert!(history.is_empty());
        for id in 0..=MAX_STEPS as i64 {
            history.push(UndoStep::Queued(id));
        }
        history.forget_queued(MAX_STEPS as i64 - 1);
        assert_eq!(history.pop(), Some(UndoStep::Queued(MAX_STEPS as i64)));
        assert_eq!(history.pop(), Some(UndoStep::Queued(MAX_STEPS as i64 - 2)));
        let mut left = 0;
        while history.pop().is_some() {
            left += 1;
        }
        assert_eq!(left, MAX_STEPS - 3);
    }

    #[test]
    fn a_notice_is_only_hidden_by_its_own_timer() {
        let mut history = UndoHistory::default();
        let first = history.show("a", true);
        let second = history.show("b", false);
        assert!(!history.hide(Some(first)));
        assert_eq!(history.notice().unwrap().text, "b");
        assert!(history.hide(Some(second)) && history.notice().is_none());
        assert!(!history.hide(None));
        history.show("c", true);
        assert!(history.hide(None));
    }
}
