//! Filters: carrying out what one says on a message.

use storage::{Database, MailFilter};

use crate::actions::{move_to_folder, set_read, set_starred, ActionOutcome};

/// Does what `filter` says to a message it matches; moving comes last, as it takes the
/// message from where the rest is asked of the server.
pub fn apply_filter(
    db: &Database,
    filter: &MailFilter,
    message_id: i64,
) -> rusqlite::Result<ActionOutcome> {
    let mut done = ActionOutcome::default();
    let mut add = |outcome: ActionOutcome| {
        done.changed |= outcome.changed;
        done.needs_sync |= outcome.needs_sync;
        done.no_destination |= outcome.no_destination;
    };
    if filter.mark_read {
        add(set_read(db, message_id, true)?);
    }
    if filter.star {
        add(set_starred(db, message_id, true)?);
    }
    if let Some(path) = &filter.move_to {
        add(move_to_folder(db, message_id, path)?);
    }
    Ok(done)
}
