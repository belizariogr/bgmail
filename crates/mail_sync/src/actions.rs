//! Optimistic mailbox actions run on the UI's own `storage::Database`.
//!
//! Each function applies the change locally right away and, for server
//! accounts, queues the matching server op (`pending_ops`, payload =
//! [`PendingAction`]). When the outcome says `needs_sync`, the caller sends
//! `Command::ProcessQueue` to the account's worker. `local` accounts only get
//! the local change.
//!
//! Ops are queued *before* the local write so a sync running concurrently
//! already treats the UIDs as in flight and never reverts the edit.

use mail_core::{encode_imap_utf7, MessageFlags};
use storage::{
    child_display_name, is_manual_move_destination_forbidden, is_system_path, message_has_folder,
    parse_folders_csv, system, user_folder_path, Account, Database, Folder, MessageDetail,
    MessageLocation, FOLDER_LEVEL_SEPARATOR, PROVIDER_GMAIL, PROVIDER_LOCAL, PROVIDER_POP3,
};

use crate::junk;
use crate::plan::{name_after_rename, FolderAction, PendingAction, FOLDER_OP_KIND};

/// What an action did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActionOutcome {
    /// The local database changed (reload the list).
    pub changed: bool,
    /// A server op was queued (send `Command::ProcessQueue`).
    pub needs_sync: bool,
    /// Nothing happened: the server has no folder to move it to.
    pub no_destination: bool,
}

impl ActionOutcome {
    const LOCAL: Self = Self {
        changed: true,
        needs_sync: false,
        no_destination: false,
    };
    const QUEUED: Self = Self {
        changed: true,
        needs_sync: true,
        no_destination: false,
    };
}

/// The message and its account, or `None` when either is gone.
fn context(db: &Database, message_id: i64) -> rusqlite::Result<Option<(MessageDetail, Account)>> {
    let Some(message) = db.get_message(message_id)? else {
        return Ok(None);
    };
    Ok(db
        .get_account(message.account_id)?
        .map(|account| (message, account)))
}

/// Whether the account's folders and flags exist only here: a local one, or POP3, whose
/// server only hands mail over.
pub(crate) fn is_local(account: &Account) -> bool {
    [PROVIDER_LOCAL, PROVIDER_POP3].contains(&account.provider.as_str())
}

/// Rounds of [`move_to_folder`] / [`delete_permanently`] retried when the
/// worker changed a queued op between our read and our compare-and-swap.
const CAS_ROUNDS: usize = 8;

/// A queued op as read, so it can be rewritten with a compare-and-swap.
struct QueuedMove {
    id: i64,
    kind: String,
    payload: String,
    action: PendingAction,
}

/// Queued Move ops of the message (it is in flight), oldest first.
fn pending_moves(
    db: &Database,
    account_id: i64,
    message_id: i64,
) -> rusqlite::Result<Vec<QueuedMove>> {
    Ok(db
        .pending_ops(account_id)?
        .into_iter()
        .filter(|op| op.message_id == Some(message_id))
        .filter_map(|op| {
            PendingAction::decode(&op.payload)
                .filter(|action| matches!(action, PendingAction::Move { .. }))
                .map(|action| QueuedMove {
                    id: op.id,
                    kind: op.kind,
                    payload: op.payload,
                    action,
                })
        })
        .collect())
}

/// The server folder of a message with neither a location nor a queued move:
/// a move that reported no COPYUID left it there until a sync re-attaches it.
/// Ops go there with UID 0, found by Message-ID when they run. `None` without
/// a Message-ID, which could never resolve.
fn unresolved_folder(
    db: &Database,
    account_id: i64,
    message: &MessageDetail,
) -> rusqlite::Result<Option<String>> {
    if message.message_id_hdr.is_none() {
        return Ok(None);
    }
    let folders = db.list_folders(account_id)?;
    Ok(primary_folders(message).into_iter().find_map(|path| {
        folders
            .iter()
            .find(|folder| folder.path == *path)
            .and_then(|folder| folder.remote_name.clone())
    }))
}

/// Where a queued op for the message must act: `(folder, uid, uid_validity)`
/// of the first server location; for a message in flight, the source of its
/// last queued move (the worker re-points the op once the move reports the
/// new UID); else its [`unresolved_folder`].
fn flags_target(
    db: &Database,
    account_id: i64,
    message: &MessageDetail,
) -> rusqlite::Result<Option<(String, u32, Option<u32>)>> {
    let message_id = message.id;
    if let Some(location) = db
        .message_locations(message_id)?
        .into_iter()
        .find(|l| l.remote_name.is_some())
    {
        let validity = db.folder_sync_state(location.folder_id)?.uid_validity;
        return Ok(location
            .remote_name
            .map(|name| (name, location.uid, validity)));
    }
    if let Some(queued) = pending_moves(db, account_id, message_id)?.pop() {
        let (folder, uid) = queued.action.source();
        return Ok(Some((
            folder.to_string(),
            uid,
            queued.action.uid_validity(),
        )));
    }
    Ok(unresolved_folder(db, account_id, message)?.map(|folder| (folder, 0, None)))
}

/// Queues a flag change for one location of the message; whether one was
/// queued. Reading the target and queueing are one transaction: otherwise the
/// worker could finish a move in between, and an op pointing at the expunged
/// source would "succeed" without flagging anything.
fn enqueue_flags(
    db: &Database,
    account_id: i64,
    message: &MessageDetail,
    add: MessageFlags,
    remove: MessageFlags,
) -> rusqlite::Result<bool> {
    db.atomically(|| {
        let Some((folder, uid, uid_validity)) = flags_target(db, account_id, message)? else {
            return Ok(false);
        };
        let action = PendingAction::Flags {
            folder,
            uid,
            add,
            remove,
            uid_validity,
            message_id_hdr: message.message_id_hdr.clone(),
        };
        db.enqueue_op(
            account_id,
            action.kind(),
            Some(message.id),
            &action.encode(),
        )?;
        Ok(true)
    })
}

/// `(add, remove)` masks setting or clearing one flag.
fn flag_change(mask: MessageFlags, set: bool) -> (MessageFlags, MessageFlags) {
    if set {
        (mask, MessageFlags::default())
    } else {
        (MessageFlags::default(), mask)
    }
}

/// Marks the message read or unread (`\Seen`).
pub fn set_read(db: &Database, message_id: i64, read: bool) -> rusqlite::Result<ActionOutcome> {
    let Some((message, account)) = context(db, message_id)? else {
        return Ok(ActionOutcome::default());
    };
    if message.unread != read {
        return Ok(ActionOutcome::default());
    }
    let mut needs_sync = false;
    if !is_local(&account) {
        let seen = MessageFlags {
            seen: true,
            ..Default::default()
        };
        let (add, remove) = flag_change(seen, read);
        needs_sync = enqueue_flags(db, account.id, &message, add, remove)?;
    }
    db.set_message_unread(message_id, !read)?;
    Ok(ActionOutcome {
        changed: true,
        needs_sync,
        no_destination: false,
    })
}

/// Marks the message replied to (`\Answered`), once the reply went out.
pub fn set_answered(db: &Database, message_id: i64) -> rusqlite::Result<ActionOutcome> {
    let Some((message, account)) = context(db, message_id)? else {
        return Ok(ActionOutcome::default());
    };
    if message.answered {
        return Ok(ActionOutcome::default());
    }
    let mut needs_sync = false;
    if !is_local(&account) {
        let answered = MessageFlags {
            answered: true,
            ..Default::default()
        };
        needs_sync = enqueue_flags(db, account.id, &message, answered, MessageFlags::default())?;
    }
    db.set_message_answered(message_id)?;
    Ok(ActionOutcome {
        changed: true,
        needs_sync,
        no_destination: false,
    })
}

/// Stars or unstars the message (`\Flagged`).
pub fn set_starred(
    db: &Database,
    message_id: i64,
    starred: bool,
) -> rusqlite::Result<ActionOutcome> {
    let Some((message, account)) = context(db, message_id)? else {
        return Ok(ActionOutcome::default());
    };
    if message.starred == starred {
        return Ok(ActionOutcome::default());
    }
    let mut needs_sync = false;
    if !is_local(&account) {
        let flagged = MessageFlags {
            flagged: true,
            ..Default::default()
        };
        let (add, remove) = flag_change(flagged, starred);
        needs_sync = enqueue_flags(db, account.id, &message, add, remove)?;
    }
    db.toggle_message_starred(message_id)?;
    Ok(ActionOutcome {
        changed: true,
        needs_sync,
        no_destination: false,
    })
}

/// Non-flagged folders the message is shown in.
pub fn primary_folders(message: &MessageDetail) -> Vec<String> {
    parse_folders_csv(&message.folders_csv)
        .into_iter()
        .filter(|path| path != system::FLAGGED)
        .collect()
}

/// Runs `round` until it completes without losing a compare-and-swap race
/// against the worker (bounded; the last round's outcome wins).
fn with_cas_retry(
    mut round: impl FnMut() -> rusqlite::Result<Option<ActionOutcome>>,
) -> rusqlite::Result<ActionOutcome> {
    for _ in 1..CAS_ROUNDS {
        if let Some(outcome) = round()? {
            return Ok(outcome);
        }
    }
    Ok(round()?.unwrap_or(ActionOutcome {
        changed: true,
        needs_sync: true,
        no_destination: false,
    }))
}

/// Moves the message to `target_path` (a folder of its account). Server
/// accounts: the target needs a server mailbox; every location outside the
/// target is detached and gets a queued Move. Gmail-style "All Mail"
/// locations stay attached unless the target is Trash/Junk (All Mail keeps
/// every non-trash message). Moves still queued for the message are
/// re-pointed at the new target (or cancelled when it is their source).
/// Queued ops are rewritten with compare-and-swap: if the worker completed
/// or re-pointed one meanwhile, the whole decision is taken again from the
/// fresh state.
pub fn move_to_folder(
    db: &Database,
    message_id: i64,
    target_path: &str,
) -> rusqlite::Result<ActionOutcome> {
    if is_manual_move_destination_forbidden(target_path) {
        return Ok(ActionOutcome::default());
    }
    let was_in_junk = junk::in_junk(db, message_id);
    let outcome = with_cas_retry(|| move_to_folder_round(db, message_id, target_path))?;
    junk::learn_from_move(db, message_id, was_in_junk, false);
    Ok(outcome)
}

/// Puts the message back in `previous`, the [`primary_folders`] it had before a move,
/// wherever they are: a sent message goes back to Sent, which no one can move mail to.
/// A move the server hasn't seen yet is cancelled, leaving nothing to sync.
pub fn undo_move(
    db: &Database,
    message_id: i64,
    previous: &[String],
) -> rusqlite::Result<ActionOutcome> {
    let was_in_junk = junk::in_junk(db, message_id);
    let outcome = with_cas_retry(|| undo_move_round(db, message_id, previous))?;
    junk::learn_from_move(db, message_id, was_in_junk, true);
    Ok(outcome)
}

/// One attempt of [`undo_move`]; `None` = lost a race, retry.
fn undo_move_round(
    db: &Database,
    message_id: i64,
    previous: &[String],
) -> rusqlite::Result<Option<ActionOutcome>> {
    let Some((message, account)) = context(db, message_id)? else {
        return Ok(Some(ActionOutcome::default()));
    };
    let current = primary_folders(&message);
    if previous.is_empty() || current == previous {
        return Ok(Some(ActionOutcome::default()));
    }
    if is_local(&account) {
        db.restore_message_folders(message_id, previous)?;
        return Ok(Some(ActionOutcome::LOCAL));
    }
    let folders = db.list_folders(account.id)?;
    let mut cancelled = false;
    for queued in pending_moves(db, account.id, message_id)? {
        let (from, uid) = queued.action.source();
        let Some(source) = folders.iter().find(|folder| {
            folder.remote_name.as_deref() == Some(from) && previous.contains(&folder.path)
        }) else {
            continue;
        };
        if !db.complete_op_if_unchanged(queued.id, &queued.kind, &queued.payload)? {
            return Ok(None);
        }
        if uid != 0 {
            db.attach_location(message_id, source.id, uid)?;
        }
        cancelled = true;
    }
    if cancelled {
        db.restore_message_folders(message_id, previous)?;
        return Ok(Some(ActionOutcome::LOCAL));
    }
    // Archived with labels (Gmail): it only has to join the Inbox again.
    let kept_labels = previous
        .iter()
        .any(|path| path != system::ARCHIVE && current.contains(path));
    if kept_labels && previous.iter().any(|path| path == system::INBOX) {
        return rejoin_inbox(db, &message, &folders, previous).map(Some);
    }
    let target = previous
        .iter()
        .find(|path| path.as_str() != system::ARCHIVE)
        .unwrap_or(&previous[0]);
    move_to_folder_round(db, message_id, target)
}

/// Moves a message archived out of the Inbox back from All Mail, which on Gmail puts the
/// Inbox label back and leaves the others alone.
fn rejoin_inbox(
    db: &Database,
    message: &MessageDetail,
    folders: &[Folder],
    previous: &[String],
) -> rusqlite::Result<ActionOutcome> {
    let at = |path: &str| {
        folders
            .iter()
            .find(|folder| folder.path == path)
            .and_then(|folder| Some((folder.id, folder.remote_name.clone()?)))
    };
    let (Some((all_mail_id, from)), Some((inbox_id, to))) =
        (at(system::ARCHIVE), at(system::INBOX))
    else {
        return Ok(ActionOutcome {
            no_destination: true,
            ..Default::default()
        });
    };
    let uid = db
        .message_locations(message.id)?
        .into_iter()
        .find(|location| location.folder_id == all_mail_id)
        .map_or(0, |location| location.uid);
    if uid == 0 && message.message_id_hdr.is_none() {
        return Ok(ActionOutcome::default());
    }
    let action = PendingAction::Move {
        from,
        uid,
        to,
        to_folder_id: inbox_id,
        uid_validity: db.folder_sync_state(all_mail_id)?.uid_validity,
        message_id_hdr: message.message_id_hdr.clone(),
    };
    db.enqueue_op(
        message.account_id,
        action.kind(),
        Some(message.id),
        &action.encode(),
    )?;
    db.detach_location(message.id, all_mail_id)?;
    db.restore_message_folders(message.id, previous)?;
    Ok(ActionOutcome::QUEUED)
}

/// One attempt of [`move_to_folder`]; `None` = lost a race, retry.
fn move_to_folder_round(
    db: &Database,
    message_id: i64,
    target_path: &str,
) -> rusqlite::Result<Option<ActionOutcome>> {
    let Some((message, account)) = context(db, message_id)? else {
        return Ok(Some(ActionOutcome::default()));
    };
    if primary_folders(&message) == [target_path] {
        return Ok(Some(ActionOutcome::default()));
    }
    let here = [target_path.to_string()];
    if is_local(&account) {
        db.restore_message_folders(message_id, &here)?;
        return Ok(Some(ActionOutcome::LOCAL));
    }
    let folders = db.list_folders(account.id)?;
    let Some(target) = folders
        .iter()
        .find(|f| f.path == target_path && f.remote_name.is_some())
    else {
        return Ok(Some(ActionOutcome {
            no_destination: true,
            ..Default::default()
        }));
    };
    let to = target.remote_name.clone().unwrap_or_default();
    let removes_everywhere = matches!(target_path, system::TRASH | system::JUNK);
    let all_mail_ids: Vec<i64> = folders
        .iter()
        .filter(|f| f.role.as_deref() == Some("all"))
        .map(|f| f.id)
        .collect();

    let mut needs_sync = false;
    let queued_moves = pending_moves(db, account.id, message_id)?;
    let in_flight = !queued_moves.is_empty();
    // Moves still queued for this message now go to the new target.
    for queued in queued_moves {
        let PendingAction::Move {
            from,
            uid,
            uid_validity,
            message_id_hdr,
            ..
        } = queued.action
        else {
            continue;
        };
        if from == to {
            // Back where the server still has it: cancel the move and
            // re-attach the location so later actions see it again.
            if !db.complete_op_if_unchanged(queued.id, &queued.kind, &queued.payload)? {
                return Ok(None);
            }
            if uid != 0 {
                db.attach_location(message_id, target.id, uid)?;
            }
            continue;
        }
        let retargeted = PendingAction::Move {
            from,
            uid,
            to: to.clone(),
            to_folder_id: target.id,
            uid_validity,
            message_id_hdr,
        };
        if !db.update_op_if_unchanged(
            queued.id,
            &queued.kind,
            &queued.payload,
            retargeted.kind(),
            &retargeted.encode(),
        )? {
            return Ok(None);
        }
        needs_sync = true;
    }
    let locations = db.message_locations(message_id)?;
    if locations.is_empty() && !in_flight {
        if let Some(from) = unresolved_folder(db, account.id, &message)?.filter(|from| *from != to)
        {
            let action = PendingAction::Move {
                from,
                uid: 0,
                to: to.clone(),
                to_folder_id: target.id,
                uid_validity: None,
                message_id_hdr: message.message_id_hdr.clone(),
            };
            db.enqueue_op(
                account.id,
                action.kind(),
                Some(message_id),
                &action.encode(),
            )?;
            needs_sync = true;
        }
    }
    let has_other_than_all = locations
        .iter()
        .any(|l| l.folder_id != target.id && !all_mail_ids.contains(&l.folder_id));
    for location in locations.iter().filter(|l| l.folder_id != target.id) {
        let keep_in_all_mail =
            all_mail_ids.contains(&location.folder_id) && !removes_everywhere && has_other_than_all;
        if keep_in_all_mail {
            continue;
        }
        let Some(from) = location.remote_name.clone() else {
            continue;
        };
        let action = PendingAction::Move {
            from,
            uid: location.uid,
            to: to.clone(),
            to_folder_id: target.id,
            uid_validity: db.folder_sync_state(location.folder_id)?.uid_validity,
            message_id_hdr: message.message_id_hdr.clone(),
        };
        db.enqueue_op(
            account.id,
            action.kind(),
            Some(message_id),
            &action.encode(),
        )?;
        db.detach_location(message_id, location.folder_id)?;
        needs_sync = true;
    }
    db.restore_message_folders(message_id, &here)?;
    Ok(Some(ActionOutcome {
        changed: true,
        needs_sync,
        no_destination: false,
    }))
}

/// Moves to the Archive folder (Gmail: All Mail, which sync maps there). A message
/// with labels only leaves the Inbox and keeps them, as in Gmail (user decision).
pub fn archive(db: &Database, message_id: i64) -> rusqlite::Result<ActionOutcome> {
    if let Some(outcome) = archive_keeping_labels(db, message_id)? {
        return Ok(outcome);
    }
    move_to_folder(db, message_id, system::ARCHIVE)
}

/// [`archive`] for a message of an All Mail account that also has labels; `None`
/// for any other, or with moves queued elsewhere, which [`move_to_folder`] re-points.
fn archive_keeping_labels(
    db: &Database,
    message_id: i64,
) -> rusqlite::Result<Option<ActionOutcome>> {
    let Some((message, account)) = context(db, message_id)? else {
        return Ok(None);
    };
    if is_local(&account) {
        return Ok(None);
    }
    let folders = db.list_folders(account.id)?;
    let Some(all_mail) = folders.iter().find(|folder| {
        folder.path == system::ARCHIVE
            && folder.role.as_deref() == Some("all")
            && folder.remote_name.is_some()
    }) else {
        return Ok(None);
    };
    let inbox = folders.iter().find(|folder| folder.path == system::INBOX);
    let locations = db.message_locations(message_id)?;
    // Spam and Trash are where a message is, not labels: it is archived out of them.
    let has_label = locations.iter().any(|location| {
        folders.iter().any(|folder| {
            folder.id == location.folder_id
                && !matches!(
                    folder.path.as_str(),
                    system::INBOX | system::ARCHIVE | system::JUNK | system::TRASH
                )
        })
    });
    if !has_label {
        return Ok(None);
    }
    let queued = pending_moves(db, account.id, message_id)?;
    if !queued.is_empty() {
        // Already on its way out of the Inbox: going on would take the labels too.
        let archiving = queued.iter().all(|queued| {
            matches!(&queued.action, PendingAction::Move { to, .. }
                if Some(to) == all_mail.remote_name.as_ref())
        });
        return Ok(archiving.then(ActionOutcome::default));
    }
    let Some(location) = locations
        .iter()
        .find(|location| inbox.is_some_and(|i| i.id == location.folder_id))
    else {
        // Out of the Inbox already: archived, as far as labels go.
        return Ok(Some(ActionOutcome::default()));
    };
    let Some(from) = location.remote_name.clone() else {
        return Ok(None);
    };
    let action = PendingAction::Move {
        from,
        uid: location.uid,
        to: all_mail.remote_name.clone().unwrap_or_default(),
        to_folder_id: all_mail.id,
        uid_validity: db.folder_sync_state(location.folder_id)?.uid_validity,
        message_id_hdr: message.message_id_hdr.clone(),
    };
    db.enqueue_op(
        account.id,
        action.kind(),
        Some(message_id),
        &action.encode(),
    )?;
    db.detach_location(message_id, location.folder_id)?;
    db.swap_message_folder(message_id, system::INBOX, system::ARCHIVE)?;
    Ok(Some(ActionOutcome {
        changed: true,
        needs_sync: true,
        no_destination: false,
    }))
}

/// Moves to Trash; a message already in Trash is deleted permanently.
pub fn trash(db: &Database, message_id: i64) -> rusqlite::Result<ActionOutcome> {
    if db.message_is_in_trash(message_id)? {
        return delete_permanently(db, message_id);
    }
    move_to_folder(db, message_id, system::TRASH)
}

/// Moves to the Junk folder.
pub fn junk(db: &Database, message_id: i64) -> rusqlite::Result<ActionOutcome> {
    move_to_folder(db, message_id, system::JUNK)
}

/// Moves a trashed message back to the Inbox (no-op outside Trash).
pub fn restore_from_trash(db: &Database, message_id: i64) -> rusqlite::Result<ActionOutcome> {
    if !db.message_is_in_trash(message_id)? {
        return Ok(ActionOutcome::default());
    }
    move_to_folder(db, message_id, system::INBOX)
}

/// Deletes the message locally, from whatever folder it is in (as Thunderbird's
/// Shift+Delete), and queues a server delete for each of its locations; queued moves
/// of an in-flight message become deletes at their source (compare-and-swap, retried
/// like [`move_to_folder`]). On Gmail one location is enough: a message is deleted
/// with all its labels, and the worker takes it through the Trash (see
/// `Worker::delete_for_good`). A draft is discarded, its queued save with it.
pub fn delete_permanently(db: &Database, message_id: i64) -> rusqlite::Result<ActionOutcome> {
    let draft = db.get_message(message_id)?.is_some_and(|message| {
        message_has_folder(&message.folders_csv, system::DRAFTS)
            && !message_has_folder(&message.folders_csv, system::TRASH)
    });
    if draft {
        return crate::drafts::discard_draft(db, message_id);
    }
    with_cas_retry(|| delete_permanently_round(db, message_id))
}

/// One attempt of [`delete_permanently`]; `None` = lost a race, retry.
fn delete_permanently_round(
    db: &Database,
    message_id: i64,
) -> rusqlite::Result<Option<ActionOutcome>> {
    let Some((message, account)) = context(db, message_id)? else {
        return Ok(Some(ActionOutcome::default()));
    };
    // A POP3 server's copy goes at the next connection.
    db.request_pop_delete(message_id)?;
    let mut needs_sync = false;
    if !is_local(&account) {
        let mut locations = db.message_locations(message_id)?;
        let mut also = Vec::new();
        if folders_are_labels(&account) {
            also = gmail_delete_location(db, account.id, &mut locations)?;
        }
        if locations.is_empty() {
            let queued_moves = pending_moves(db, account.id, message_id)?;
            if queued_moves.is_empty() {
                if let Some(folder) = unresolved_folder(db, account.id, &message)? {
                    let action = PendingAction::Delete {
                        folder,
                        uid: 0,
                        uid_validity: None,
                        message_id_hdr: message.message_id_hdr.clone(),
                        also: Vec::new(),
                    };
                    db.enqueue_op(
                        account.id,
                        action.kind(),
                        Some(message_id),
                        &action.encode(),
                    )?;
                    needs_sync = true;
                }
            }
            for queued in queued_moves {
                let (folder, uid) = queued.action.source();
                let delete = PendingAction::Delete {
                    folder: folder.to_string(),
                    uid,
                    uid_validity: queued.action.uid_validity(),
                    message_id_hdr: queued
                        .action
                        .message_id_hdr()
                        .map(str::to_string)
                        .or_else(|| message.message_id_hdr.clone()),
                    also: Vec::new(),
                };
                if !db.update_op_if_unchanged(
                    queued.id,
                    &queued.kind,
                    &queued.payload,
                    delete.kind(),
                    &delete.encode(),
                )? {
                    return Ok(None);
                }
                needs_sync = true;
            }
        }
        for location in &locations {
            let Some(folder) = location.remote_name.clone() else {
                continue;
            };
            let action = PendingAction::Delete {
                folder,
                uid: location.uid,
                uid_validity: db.folder_sync_state(location.folder_id)?.uid_validity,
                message_id_hdr: message.message_id_hdr.clone(),
                also: std::mem::take(&mut also),
            };
            db.enqueue_op(
                account.id,
                action.kind(),
                Some(message_id),
                &action.encode(),
            )?;
            needs_sync = true;
        }
    }
    let changed = db.delete_message(message_id)?;
    Ok(Some(ActionOutcome {
        changed,
        needs_sync,
        no_destination: false,
    }))
}

/// Leaves in `locations` the one a Gmail message is deleted from, and returns its other
/// copies, which go with it (`PendingAction::Delete::also`): deleting at every label would act on copies
/// the first delete already took. Trash or Spam first, where Gmail deletes in place;
/// else All Mail, which holds every other message, so a selection's deletes share a
/// folder and go together; else the first.
fn gmail_delete_location(
    db: &Database,
    account_id: i64,
    locations: &mut Vec<MessageLocation>,
) -> rusqlite::Result<Vec<(String, u32)>> {
    let folders = db.list_folders(account_id)?;
    let path_of = |location: &MessageLocation| {
        folders
            .iter()
            .find(|folder| folder.id == location.folder_id)
            .map(|folder| folder.path.as_str())
    };
    let rank = |location: &MessageLocation| match path_of(location) {
        Some(system::TRASH | system::JUNK) => 0,
        Some(system::ARCHIVE) => 1,
        _ => 2,
    };
    let Some(at) = (0..locations.len()).min_by_key(|at| rank(&locations[*at])) else {
        return Ok(Vec::new());
    };
    let chosen = locations.swap_remove(at);
    let also = std::mem::replace(locations, vec![chosen])
        .into_iter()
        .filter_map(|location| Some((location.remote_name?, location.uid)))
        .collect();
    Ok(also)
}

/// The folder at `path` of the account, if it is one of the user's: system folders are
/// neither renamed, nor deleted, nor given subfolders.
fn user_folder(db: &Database, account_id: i64, path: &str) -> rusqlite::Result<Option<Folder>> {
    Ok(db
        .list_folders(account_id)?
        .into_iter()
        .find(|folder| folder.path == path && !is_system_path(&folder.path)))
}

/// The delimiter of `folder`, or the one the rest of the account's folders use: one still
/// queued has none on record, or `/` when nothing is known yet.
pub(crate) fn account_folder_delimiter(
    db: &Database,
    account_id: i64,
    folder: Option<&Folder>,
) -> rusqlite::Result<String> {
    if let Some(folder) = folder {
        if let Some(delimiter) = db.folder_delimiter(folder.id)? {
            return Ok(delimiter);
        }
    }
    Ok(db
        .account_delimiters(account_id)?
        .into_iter()
        .next()
        .unwrap_or_else(|| FOLDER_LEVEL_SEPARATOR.to_string()))
}

/// Whether the account's folders are Gmail labels, whichever way it signs in: one with an
/// app password is a plain `imap` account to the rest of the app.
pub fn folders_are_labels(account: &Account) -> bool {
    account.provider == PROVIDER_GMAIL
        || mail_core::AccountConfig::from_json(&account.config_json)
            .is_some_and(|config| mail_core::is_gmail_host(&config.imap.host))
}

/// The last level of a folder's display name.
pub fn folder_leaf(display_name: &str) -> &str {
    display_name
        .rsplit(FOLDER_LEVEL_SEPARATOR)
        .next()
        .unwrap_or(display_name)
}

/// The display name of the level `leaf` beside `display_name`.
pub(crate) fn sibling_display_name(display_name: &str, leaf: &str) -> String {
    let parent = display_name
        .rsplit_once(FOLDER_LEVEL_SEPARATOR)
        .map(|(parent, _)| parent);
    child_display_name(parent, leaf)
}

/// The server's name for the folder `display_name` once its last level is `leaf`. All
/// before that level stays as the server has it: its delimiter, and a prefix like the
/// `INBOX.` that some servers put on everything. `delimiter` is for a name written in
/// some other way than expected, like raw UTF-8.
fn sibling_remote_name(
    remote_name: &str,
    display_name: &str,
    leaf: &str,
    delimiter: Option<&str>,
) -> String {
    let old_leaf = folder_leaf(display_name);
    let prefix = remote_name
        .strip_suffix(&encode_imap_utf7(old_leaf))
        .or_else(|| remote_name.strip_suffix(old_leaf))
        .unwrap_or_else(|| {
            let delimiter = delimiter.unwrap_or("/");
            remote_name
                .rfind(delimiter)
                .map_or("", |ix| &remote_name[..ix + delimiter.len()])
        });
    format!("{prefix}{}", encode_imap_utf7(leaf))
}

/// Whether renaming the folder `old_display` to `new_display` would land it, or one under
/// it, on a folder outside it. The caller's check of the name itself doesn't see those.
pub fn rename_collides(display_names: &[&str], old_display: &str, new_display: &str) -> bool {
    let under = format!("{old_display}{FOLDER_LEVEL_SEPARATOR}");
    let moved = |name: &str| name == old_display || name.starts_with(&under);
    display_names.iter().filter(|name| moved(name)).any(|name| {
        let target = format!("{new_display}{}", &name[old_display.len()..]);
        display_names
            .iter()
            .any(|other| !moved(other) && other.to_lowercase() == target.to_lowercase())
    })
}

/// Creates a folder, inside `parent_path` if given: on a server account it shows now and
/// the server gets it with the queue; if the server refuses, the next folder list takes
/// it away again.
pub fn create_folder(
    db: &Database,
    account_id: i64,
    parent_path: Option<&str>,
    leaf: &str,
) -> rusqlite::Result<ActionOutcome> {
    let Some(account) = db.get_account(account_id)? else {
        return Ok(ActionOutcome::default());
    };
    let parent = match parent_path {
        Some(path) => match user_folder(db, account_id, path)? {
            Some(folder) => Some(folder),
            None => return Ok(ActionOutcome::default()),
        },
        None => None,
    };
    let name = encode_imap_utf7(leaf);
    let parent_remote = parent.as_ref().and_then(|p| p.remote_name.clone());
    let display_name = child_display_name(parent.as_ref().map(|p| p.display_name.as_str()), leaf);
    // As the server last said it writes names, so that what is queued after this, like a
    // message moved here, reaches the folder that the server will have.
    let remote_name = match (&parent, &parent_remote) {
        (Some(parent), Some(parent_remote)) => {
            let delimiter = account_folder_delimiter(db, account_id, Some(parent))?;
            format!("{parent_remote}{delimiter}{name}")
        }
        _ => format!("{}{name}", db.folder_prefix(account_id)?),
    };
    let queued = !is_local(&account);
    db.atomically(|| {
        if queued {
            let action = FolderAction::Create {
                name,
                parent: parent_remote,
                guess: remote_name.clone(),
            };
            db.enqueue_op(account_id, FOLDER_OP_KIND, None, &action.encode())?;
        }
        db.upsert_remote_folder(
            account_id,
            &user_folder_path(&display_name),
            &display_name,
            &remote_name,
            None,
        )
    })?;
    Ok(if queued {
        ActionOutcome::QUEUED
    } else {
        ActionOutcome::LOCAL
    })
}

/// Renames in storage the folder `old_display` and those under it, which a server renames
/// along with it, so none has to be downloaded again.
pub(crate) fn apply_folder_rename(
    db: &Database,
    account_id: i64,
    old_display: &str,
    new_display: &str,
    old_remote: Option<&str>,
    new_remote: Option<&str>,
) -> rusqlite::Result<()> {
    let under = format!("{old_display}{FOLDER_LEVEL_SEPARATOR}");
    let folders = db.list_folders(account_id)?;
    let renamed = folders.iter().find(|f| f.display_name == old_display);
    let delimiter = account_folder_delimiter(db, account_id, renamed)?;
    let mut renames = Vec::new();
    for folder in &folders {
        let display = if folder.display_name == old_display {
            new_display.to_string()
        } else if let Some(rest) = folder.display_name.strip_prefix(&under) {
            // Under it on the server too: a `/` can be part of a name where `.` separates.
            let moves = match (&folder.remote_name, old_remote) {
                (Some(remote), Some(old)) => remote
                    .strip_prefix(old)
                    .is_some_and(|rest| rest.starts_with(delimiter.as_str())),
                _ => true,
            };
            if !moves {
                continue;
            }
            format!("{new_display}{FOLDER_LEVEL_SEPARATOR}{rest}")
        } else {
            continue;
        };
        let remote = match (&folder.remote_name, old_remote, new_remote) {
            (Some(remote), Some(old), Some(new)) => Some(
                name_after_rename(remote, old, new, &delimiter).unwrap_or_else(|| remote.clone()),
            ),
            (remote, _, _) => remote.clone(),
        };
        renames.push((folder.id, display, remote));
    }
    db.rename_folders(account_id, &renames)
}

/// Whether a system folder lives under the folder at `path`, as a server may have it:
/// neither renaming nor deleting can take that along.
pub fn holds_system_folder(db: &Database, account_id: i64, path: &str) -> rusqlite::Result<bool> {
    let Some(folder) = user_folder(db, account_id, path)? else {
        return Ok(false);
    };
    let Some(remote) = &folder.remote_name else {
        return Ok(false);
    };
    let delimiter = account_folder_delimiter(db, account_id, Some(&folder))?;
    let under = format!("{remote}{delimiter}");
    Ok(db.list_folders(account_id)?.iter().any(|other| {
        is_system_path(&other.path)
            && other
                .remote_name
                .as_deref()
                .is_some_and(|name| name.starts_with(&under))
    }))
}

/// Gives a folder of the user's a new last level, `leaf`, leaving it where it is; system
/// folders are never renamed. On a server account it takes the new name once the server
/// has it: until then, everything queued and every folder sync means the same folder by
/// the same name, here and there.
pub fn rename_folder(
    db: &Database,
    account_id: i64,
    path: &str,
    leaf: &str,
) -> rusqlite::Result<ActionOutcome> {
    let Some(account) = db.get_account(account_id)? else {
        return Ok(ActionOutcome::default());
    };
    let Some(folder) = user_folder(db, account_id, path)? else {
        return Ok(ActionOutcome::default());
    };
    if folder_leaf(&folder.display_name) == leaf {
        return Ok(ActionOutcome::default());
    }
    let to_display = sibling_display_name(&folder.display_name, leaf);
    let folders = db.list_folders(account_id)?;
    let names: Vec<&str> = folders.iter().map(|f| f.display_name.as_str()).collect();
    if rename_collides(&names, &folder.display_name, &to_display) {
        return Ok(ActionOutcome::default());
    }
    let delimiter = db.folder_delimiter(folder.id)?;
    let to = folder.remote_name.as_deref().map(|remote| {
        sibling_remote_name(remote, &folder.display_name, leaf, delimiter.as_deref())
    });
    if holds_system_folder(db, account_id, path)? {
        return Ok(ActionOutcome::default());
    }
    if let (Some(from), Some(to), false) = (&folder.remote_name, &to, is_local(&account)) {
        let action = FolderAction::Rename {
            from: from.clone(),
            to: to.clone(),
            leaf: leaf.to_string(),
        };
        db.enqueue_op(account_id, FOLDER_OP_KIND, None, &action.encode())?;
        return Ok(ActionOutcome::QUEUED);
    }
    apply_folder_rename(
        db,
        account_id,
        &folder.display_name,
        &to_display,
        folder.remote_name.as_deref(),
        to.as_deref(),
    )?;
    Ok(ActionOutcome::LOCAL)
}

/// Deletes a folder of the user's; system folders never are. Its mail goes to the Trash,
/// so nothing is lost. On Gmail, where a folder is a label, only what shows nowhere else
/// does, and the worker refuses there if that needs a Trash the account lacks. On a server
/// account all of it happens there, in one go, when the queue gets to it: however big
/// the folder, this only queues one op.
pub fn delete_folder(
    db: &Database,
    account_id: i64,
    path: &str,
) -> rusqlite::Result<ActionOutcome> {
    let Some(account) = db.get_account(account_id)? else {
        return Ok(ActionOutcome::default());
    };
    let Some(folder) = user_folder(db, account_id, path)? else {
        return Ok(ActionOutcome::default());
    };
    if !folders_are_labels(&account) {
        let has_trash = db
            .list_folders(account_id)?
            .iter()
            .any(|folder| folder.path == system::TRASH);
        if !has_trash {
            return Ok(ActionOutcome {
                no_destination: true,
                ..Default::default()
            });
        }
    }
    let name = folder.remote_name.clone().filter(|_| !is_local(&account));
    let Some(name) = name else {
        // Nothing on a server: here it all happens now, the folder and those under it.
        let under = format!("{}{FOLDER_LEVEL_SEPARATOR}", folder.display_name);
        for target in db.list_folders(account_id)? {
            if target.id != folder.id && !target.display_name.starts_with(&under) {
                continue;
            }
            db.trash_folder_messages(account_id, &target.path)?;
            db.delete_folder(target.id)?;
        }
        return Ok(ActionOutcome::LOCAL);
    };
    let action = FolderAction::Delete { name };
    db.enqueue_op(account_id, FOLDER_OP_KIND, None, &action.encode())?;
    Ok(ActionOutcome::QUEUED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::{FolderSyncState, NewRemoteMessage, PendingOp, PROVIDER_GMAIL, PROVIDER_IMAP};
    use tempfile::NamedTempFile;

    struct Fx {
        _file: NamedTempFile,
        db: Database,
        account: i64,
        inbox: i64,
        archive: i64,
        trash: i64,
        work: i64,
    }

    /// `provider` account with INBOX/Archive/Trash/Junk/Work server folders
    /// (Gmail: Archive is `[Gmail]/All Mail` with role `all`) and a local
    /// folder without a server mailbox.
    fn fixture(provider: &str) -> Fx {
        let file = NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        let account = db.create_account("A", "a@x.com", provider, "{}").unwrap();
        // Every server folder has been synced once (UIDVALIDITY 7).
        let folder = |path: &str, remote: &str, role: Option<&str>| {
            let id = db
                .upsert_remote_folder(account, path, "", remote, role)
                .unwrap();
            let state = FolderSyncState {
                uid_validity: Some(7),
                ..Default::default()
            };
            db.set_folder_sync_state(id, &state).unwrap();
            id
        };
        let inbox = folder(system::INBOX, "INBOX", Some("inbox"));
        let archive = if provider == PROVIDER_GMAIL {
            folder(system::ARCHIVE, "[Gmail]/All Mail", Some("all"))
        } else {
            folder(system::ARCHIVE, "Archive", Some("archive"))
        };
        let trash = folder(system::TRASH, "Trash", Some("trash"));
        folder(system::JUNK, "Junk", Some("junk"));
        let work = folder("user:Work", "Work", None);
        db.conn()
            .execute(
                "INSERT INTO folders (account_id, path, display_name) VALUES (?1, 'user:Local', 'Local')",
                [account],
            )
            .unwrap();
        Fx {
            _file: file,
            db,
            account,
            inbox,
            archive,
            trash,
            work,
        }
    }

    fn message(fx: &Fx, folder: i64, uid: u32, subject: &str) -> i64 {
        let message = NewRemoteMessage {
            subject: subject.into(),
            message_id_hdr: Some(format!("{subject}@x")),
            gm_msgid: Some(u64::from(uid) + 1000),
            unread: true,
            ..Default::default()
        };
        fx.db
            .insert_remote_message(fx.account, folder, uid, &message)
            .unwrap()
    }

    fn ops(fx: &Fx) -> Vec<(PendingOp, PendingAction)> {
        fx.db
            .pending_ops(fx.account)
            .unwrap()
            .into_iter()
            .map(|op| {
                let action = PendingAction::decode(&op.payload).unwrap();
                assert_eq!(op.kind, action.kind());
                (op, action)
            })
            .collect()
    }

    fn csv(fx: &Fx, id: i64) -> String {
        fx.db.get_message(id).unwrap().unwrap().folders_csv
    }

    /// Plays the worker finishing every queued move of `id`, as if the server had told
    /// the new UID.
    fn finish_moves(fx: &Fx, id: i64, uid: u32) {
        for (op, action) in ops(fx) {
            let PendingAction::Move { to_folder_id, .. } = action else {
                continue;
            };
            fx.db.complete_op(op.id).unwrap();
            fx.db.attach_location(id, to_folder_id, uid).unwrap();
            fx.db.refresh_membership(id).unwrap();
        }
    }

    #[test]
    fn undoing_a_move_the_server_has_not_seen_cancels_it() {
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.inbox, 5, "a");
        trash(&fx.db, id).unwrap();
        let outcome = undo_move(&fx.db, id, &[system::INBOX.into()]).unwrap();
        assert!(outcome.changed && !outcome.needs_sync);
        assert!(ops(&fx).is_empty());
        assert_eq!(csv(&fx, id), ",sys:inbox,");
        assert_eq!(fx.db.message_locations(id).unwrap()[0].uid, 5);
        let again = undo_move(&fx.db, id, &[system::INBOX.into()]).unwrap();
        assert_eq!(again, ActionOutcome::default());
    }

    #[test]
    fn undoing_a_move_the_server_did_moves_it_back() {
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.work, 5, "a");
        trash(&fx.db, id).unwrap();
        finish_moves(&fx, id, 9);
        assert_eq!(csv(&fx, id), ",sys:trash,");
        assert!(
            undo_move(&fx.db, id, &["user:Work".into()])
                .unwrap()
                .needs_sync
        );
        let [(_, PendingAction::Move { from, uid, to, .. })] = &ops(&fx)[..] else {
            panic!("one move");
        };
        assert_eq!((from.as_str(), *uid, to.as_str()), ("Trash", 9, "Work"));
        assert_eq!(csv(&fx, id), ",user:Work,");
    }

    #[test]
    fn undoing_gmails_archive_keeps_the_labels() {
        for finished in [false, true] {
            let fx = fixture(PROVIDER_GMAIL);
            let id = message(&fx, fx.inbox, 5, "a");
            for (folder, uid) in [(fx.work, 6), (fx.archive, 7)] {
                fx.db.attach_location(id, folder, uid).unwrap();
            }
            fx.db.refresh_membership(id).unwrap();
            let before = primary_folders(&fx.db.get_message(id).unwrap().unwrap());
            archive(&fx.db, id).unwrap();
            if finished {
                finish_moves(&fx, id, 7);
            }
            let outcome = undo_move(&fx.db, id, &before).unwrap();
            assert_eq!(outcome.needs_sync, finished);
            assert_eq!(
                primary_folders(&fx.db.get_message(id).unwrap().unwrap()),
                before
            );
            if finished {
                let [(_, PendingAction::Move { from, to, .. })] = &ops(&fx)[..] else {
                    panic!("one move");
                };
                assert_eq!((from.as_str(), to.as_str()), ("[Gmail]/All Mail", "INBOX"));
            } else {
                assert!(ops(&fx).is_empty());
            }
        }
    }

    #[test]
    fn undoing_puts_sent_mail_back_in_sent() {
        let fx = fixture(PROVIDER_LOCAL);
        let id = message(&fx, fx.inbox, 5, "a");
        let sent = [system::SENT.to_string()];
        fx.db.restore_message_folders(id, &sent).unwrap();
        trash(&fx.db, id).unwrap();
        assert_eq!(csv(&fx, id), ",sys:trash,");
        assert_eq!(undo_move(&fx.db, id, &sent).unwrap(), ActionOutcome::LOCAL);
        assert_eq!(csv(&fx, id), ",sys:sent,");
        // Moving there by hand stays forbidden.
        trash(&fx.db, id).unwrap();
        let moved = move_to_folder(&fx.db, id, system::SENT).unwrap();
        assert_eq!(moved, ActionOutcome::default());
    }

    fn seen() -> MessageFlags {
        MessageFlags {
            seen: true,
            ..Default::default()
        }
    }

    const QUEUED: ActionOutcome = ActionOutcome {
        changed: true,
        needs_sync: true,
        no_destination: false,
    };

    #[test]
    fn a_renamed_folder_keeps_all_before_its_last_level() {
        assert_eq!(folder_leaf("Work/Acme"), "Acme");
        assert_eq!(folder_leaf("Work"), "Work");
        assert_eq!(sibling_display_name("Work/Acme", "New"), "Work/New");
        assert_eq!(sibling_display_name("Work", "New"), "New");
        for (remote, display, delimiter, renamed) in [
            ("Work", "Work", None, "Novo"),
            ("Work/Acme", "Work/Acme", None, "Work/Novo"),
            ("Work.Acme", "Work/Acme", Some("."), "Work.Novo"),
            ("INBOX.Work.Acme", "Work/Acme", Some("."), "INBOX.Work.Novo"),
            ("Work/S&AOM-o", "Work/São", Some("/"), "Work/Novo"),
            // Raw UTF-8, as some servers list it.
            ("INBOX.Work.São", "Work/São", Some("."), "INBOX.Work.Novo"),
            // A name that doesn't end like its display name.
            ("INBOX.Work.Other", "Work/São", Some("."), "INBOX.Work.Novo"),
        ] {
            assert_eq!(
                sibling_remote_name(remote, display, "Novo", delimiter),
                renamed,
                "{remote}"
            );
        }
        assert_eq!(sibling_remote_name("Work", "Work", "São", None), "S&AOM-o");
    }

    #[test]
    fn a_rename_must_not_land_a_subfolder_on_another_folder() {
        let names = ["A", "A/C", "B/C", "D"];
        assert!(rename_collides(&names, "A", "B"), "A/C on B/C");
        assert!(
            rename_collides(&names, "A", "d"),
            "A on D, whatever the case"
        );
        assert!(!rename_collides(&names, "A", "E"));
        assert!(
            !rename_collides(&names, "A", "a"),
            "only its own case changes"
        );
    }

    #[test]
    fn set_answered_queues_the_flag_once() {
        let fx = fixture(PROVIDER_GMAIL);
        let id = message(&fx, fx.inbox, 5, "a");
        assert_eq!(set_answered(&fx.db, id).unwrap(), QUEUED);
        assert!(fx.db.get_message(id).unwrap().unwrap().answered);
        assert_eq!(
            set_answered(&fx.db, id).unwrap(),
            ActionOutcome::default(),
            "once is enough"
        );
        let queued = ops(&fx);
        assert_eq!(queued.len(), 1);
        assert!(matches!(
            &queued[0].1,
            PendingAction::Flags { add, remove, .. }
                if add.answered && *remove == MessageFlags::default()
        ));
        assert_eq!(set_answered(&fx.db, 999).unwrap(), ActionOutcome::default());
    }

    #[test]
    fn set_read_queues_one_flags_op() {
        let fx = fixture(PROVIDER_GMAIL);
        let id = message(&fx, fx.inbox, 5, "a");
        fx.db
            .insert_remote_message(
                fx.account,
                fx.archive,
                9,
                &NewRemoteMessage {
                    gm_msgid: Some(1005),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(set_read(&fx.db, id, true).unwrap(), QUEUED);
        assert!(!fx.db.get_message(id).unwrap().unwrap().unread);
        let queued = ops(&fx);
        assert_eq!(queued.len(), 1, "one location is enough");
        assert_eq!(queued[0].0.message_id, Some(id));
        assert_eq!(
            queued[0].1,
            PendingAction::Flags {
                folder: "INBOX".into(),
                uid: 5,
                add: seen(),
                remove: MessageFlags::default(),
                uid_validity: Some(7),
                message_id_hdr: Some("a@x".into()),
            }
        );
        assert_eq!(
            set_read(&fx.db, id, true).unwrap(),
            ActionOutcome::default()
        );
        assert_eq!(set_read(&fx.db, id, false).unwrap(), QUEUED);
        assert!(matches!(
            &ops(&fx)[1].1,
            PendingAction::Flags { add, remove, .. } if *add == MessageFlags::default() && *remove == seen()
        ));
        assert_eq!(
            set_read(&fx.db, 9999, true).unwrap(),
            ActionOutcome::default()
        );
    }

    #[test]
    fn set_starred_queues_flagged_and_updates_membership() {
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.inbox, 5, "a");
        assert_eq!(set_starred(&fx.db, id, true).unwrap(), QUEUED);
        assert_eq!(csv(&fx, id), ",sys:flagged,sys:inbox,");
        assert!(matches!(
            &ops(&fx)[0].1,
            PendingAction::Flags { add, .. } if add.flagged
        ));
        assert_eq!(
            set_starred(&fx.db, id, true).unwrap(),
            ActionOutcome::default()
        );
        assert_eq!(set_starred(&fx.db, id, false).unwrap(), QUEUED);
        assert_eq!(csv(&fx, id), ",sys:inbox,");
        assert_eq!(
            set_starred(&fx.db, 9999, true).unwrap(),
            ActionOutcome::default()
        );
    }

    #[test]
    fn local_accounts_change_locally_only() {
        let fx = fixture(PROVIDER_LOCAL);
        let id = message(&fx, fx.inbox, 1, "a");
        fx.db.detach_locations(id).unwrap();
        let local = ActionOutcome::LOCAL;
        assert_eq!(set_read(&fx.db, id, true).unwrap(), local);
        assert_eq!(set_starred(&fx.db, id, true).unwrap(), local);
        assert_eq!(archive(&fx.db, id).unwrap(), local);
        assert_eq!(csv(&fx, id), ",sys:archive,sys:flagged,");
        assert_eq!(move_to_folder(&fx.db, id, "user:Local").unwrap(), local);
        assert_eq!(trash(&fx.db, id).unwrap(), local);
        assert_eq!(restore_from_trash(&fx.db, id).unwrap(), local);
        assert_eq!(csv(&fx, id), ",sys:flagged,sys:inbox,");
        assert_eq!(delete_permanently(&fx.db, id).unwrap(), local);
        assert!(fx.db.get_message(id).unwrap().is_none());
        assert!(ops(&fx).is_empty());
    }

    #[test]
    fn move_detaches_source_and_queues_move() {
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.inbox, 5, "a");
        assert_eq!(move_to_folder(&fx.db, id, "user:Work").unwrap(), QUEUED);
        assert_eq!(csv(&fx, id), ",user:Work,");
        assert!(fx.db.message_locations(id).unwrap().is_empty());
        assert_eq!(
            ops(&fx)[0].1,
            PendingAction::Move {
                from: "INBOX".into(),
                uid: 5,
                to: "Work".into(),
                to_folder_id: fx.work,
                uid_validity: Some(7),
                message_id_hdr: Some("a@x".into()),
            }
        );
        // Already there, forbidden, unknown or local-only targets: nothing.
        let nothing = ActionOutcome::default();
        assert_eq!(move_to_folder(&fx.db, id, "user:Work").unwrap(), nothing);
        assert_eq!(move_to_folder(&fx.db, id, system::SENT).unwrap(), nothing);
        for target in ["user:Nope", "user:Local"] {
            let outcome = move_to_folder(&fx.db, id, target).unwrap();
            assert!(outcome.no_destination && !outcome.changed && !outcome.needs_sync);
        }
        assert_eq!(
            move_to_folder(&fx.db, 9999, system::TRASH).unwrap(),
            nothing
        );
        assert_eq!(ops(&fx).len(), 1);
    }

    #[test]
    fn deleting_a_folder_queues_one_op_and_needs_a_trash_up_front_unless_gmail() {
        for provider in [PROVIDER_IMAP, PROVIDER_GMAIL] {
            let fx = fixture(provider);
            let outcome = delete_folder(&fx.db, fx.account, "user:Work").unwrap();
            assert_eq!(outcome, ActionOutcome::QUEUED, "{provider}");
            let queued = fx.db.pending_ops(fx.account).unwrap();
            assert_eq!(queued.len(), 1, "{provider}");
            assert_eq!(
                FolderAction::decode(&queued[0].payload),
                Some(FolderAction::Delete {
                    name: "Work".into()
                }),
                "{provider}"
            );
            // Without a Trash to keep its mail, nothing is deleted. A Gmail label may
            // have none to move: its worker refuses only if it does.
            let fx = fixture(provider);
            fx.db.delete_folder(fx.trash).unwrap();
            let outcome = delete_folder(&fx.db, fx.account, "user:Work").unwrap();
            let queued = fx.db.pending_ops(fx.account).unwrap();
            if provider == PROVIDER_GMAIL {
                assert_eq!(outcome, ActionOutcome::QUEUED);
                assert_eq!(queued.len(), 1);
            } else {
                assert!(outcome.no_destination && !outcome.changed, "{outcome:?}");
                assert!(queued.is_empty());
            }
        }
    }

    #[test]
    fn moving_an_in_flight_message_retargets_its_moves() {
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.inbox, 5, "a");
        move_to_folder(&fx.db, id, "user:Work").unwrap();
        // Flag edits while in flight target the move's source.
        set_read(&fx.db, id, true).unwrap();
        assert!(
            matches!(&ops(&fx)[1].1, PendingAction::Flags { folder, uid: 5, .. } if folder == "INBOX")
        );

        assert_eq!(archive(&fx.db, id).unwrap(), QUEUED);
        assert_eq!(csv(&fx, id), ",sys:archive,");
        assert_eq!(
            ops(&fx)[0].1,
            PendingAction::Move {
                from: "INBOX".into(),
                uid: 5,
                to: "Archive".into(),
                to_folder_id: fx.archive,
                uid_validity: Some(7),
                message_id_hdr: Some("a@x".into()),
            }
        );
        // Back to where the server still has it: the move is dropped.
        assert_eq!(
            move_to_folder(&fx.db, id, system::INBOX).unwrap(),
            ActionOutcome::LOCAL
        );
        assert_eq!(ops(&fx).len(), 1, "only the flag op is left");
        assert_eq!(csv(&fx, id), ",sys:inbox,");
        assert_eq!(fx.db.folder_uids(fx.inbox).unwrap(), vec![(5, id)]);
    }

    #[test]
    fn gmail_keeps_all_mail_unless_trashing() {
        let fx = fixture(PROVIDER_GMAIL);
        let id = message(&fx, fx.inbox, 5, "a");
        fx.db
            .insert_remote_message(
                fx.account,
                fx.archive,
                50,
                &NewRemoteMessage {
                    gm_msgid: Some(1005),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(csv(&fx, id), ",sys:archive,sys:inbox,");
        assert_eq!(move_to_folder(&fx.db, id, "user:Work").unwrap(), QUEUED);
        let queued = ops(&fx);
        assert_eq!(queued.len(), 1);
        assert!(matches!(&queued[0].1, PendingAction::Move { from, .. } if from == "INBOX"));
        let locations = fx.db.message_locations(id).unwrap();
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].folder_id, fx.archive);

        assert_eq!(trash(&fx.db, id).unwrap(), QUEUED);
        let queued = ops(&fx);
        assert_eq!(
            queued.len(),
            2,
            "in-flight Work move retargeted + All Mail move"
        );
        assert!(queued
            .iter()
            .all(|(_, action)| matches!(action, PendingAction::Move { to, .. } if to == "Trash")));
        assert!(fx.db.message_locations(id).unwrap().is_empty());
        assert_eq!(csv(&fx, id), ",sys:trash,");
    }

    /// A Gmail message in the Inbox and the `work` label.
    fn labeled(fx: &Fx) -> i64 {
        let id = message(fx, fx.inbox, 5, "a");
        fx.db.attach_location(id, fx.work, 6).unwrap();
        id
    }

    #[test]
    fn archiving_only_takes_a_labeled_message_out_of_the_inbox() {
        let fx = fixture(PROVIDER_GMAIL);
        let id = labeled(&fx);
        assert_eq!(archive(&fx.db, id).unwrap(), QUEUED);
        let queued = ops(&fx);
        assert_eq!(queued.len(), 1);
        assert!(
            matches!(&queued[0].1, PendingAction::Move { from, to, .. } if from == "INBOX" && to == "[Gmail]/All Mail")
        );
        assert_eq!(csv(&fx, id), ",sys:archive,user:Work,");
        let locations = fx.db.message_locations(id).unwrap();
        assert!(locations.iter().any(|l| l.folder_id == fx.work));
        assert!(!locations.iter().any(|l| l.folder_id == fx.inbox));

        // Already out of the Inbox: nothing left to do, and the label stays.
        assert_eq!(archive(&fx.db, id).unwrap(), ActionOutcome::default());
        assert_eq!(ops(&fx).len(), 1, "the queued move is enough");

        let queued = ops(&fx).remove(0).0;
        fx.db.complete_op(queued.id).unwrap();
        assert_eq!(archive(&fx.db, id).unwrap(), ActionOutcome::default());
        assert_eq!(csv(&fx, id), ",sys:archive,user:Work,");
    }

    #[test]
    fn spam_is_not_a_label_to_keep_when_archiving() {
        let fx = fixture(PROVIDER_GMAIL);
        let junk = fx
            .db
            .list_folders(fx.account)
            .unwrap()
            .into_iter()
            .find(|folder| folder.path == system::JUNK)
            .unwrap();
        let id = message(&fx, junk.id, 5, "a");
        assert_eq!(archive(&fx.db, id).unwrap(), QUEUED);
        assert_eq!(csv(&fx, id), ",sys:archive,");
    }

    #[test]
    fn a_missing_destination_is_reported_and_nothing_changes() {
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.inbox, 5, "a");
        fx.db
            .conn()
            .execute("DELETE FROM folders WHERE id = ?1", [fx.trash])
            .unwrap();
        let outcome = trash(&fx.db, id).unwrap();
        assert!(outcome.no_destination);
        assert!(!outcome.changed);
        assert_eq!(csv(&fx, id), ",sys:inbox,");
    }

    #[test]
    fn moving_and_trashing_still_leave_every_label() {
        let fx = fixture(PROVIDER_GMAIL);
        let id = labeled(&fx);
        assert_eq!(trash(&fx.db, id).unwrap(), QUEUED);
        assert_eq!(ops(&fx).len(), 2);
    }

    #[test]
    fn archive_only_message_moves_out_of_all_mail() {
        let fx = fixture(PROVIDER_GMAIL);
        let id = message(&fx, fx.archive, 50, "a");
        assert_eq!(move_to_folder(&fx.db, id, system::INBOX).unwrap(), QUEUED);
        assert!(
            matches!(&ops(&fx)[0].1, PendingAction::Move { from, to, .. } if from == "[Gmail]/All Mail" && to == "INBOX")
        );
    }

    #[test]
    fn trash_junk_restore_and_delete() {
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.inbox, 5, "a");
        assert_eq!(
            restore_from_trash(&fx.db, id).unwrap(),
            ActionOutcome::default()
        );
        assert_eq!(junk(&fx.db, id).unwrap(), QUEUED);
        assert_eq!(csv(&fx, id), ",sys:junk,");
        assert_eq!(trash(&fx.db, id).unwrap(), QUEUED);
        assert_eq!(csv(&fx, id), ",sys:trash,");
        // Restoring cancels the queued move and re-attaches the location.
        assert_eq!(
            restore_from_trash(&fx.db, id).unwrap(),
            ActionOutcome::LOCAL
        );
        assert_eq!(csv(&fx, id), ",sys:inbox,");
        assert!(ops(&fx).is_empty());
        assert_eq!(fx.db.folder_uids(fx.inbox).unwrap(), vec![(5, id)]);
        assert_eq!(trash(&fx.db, id).unwrap(), QUEUED);
        // Trash again = delete permanently: the queued move becomes a delete
        // at its source.
        assert_eq!(trash(&fx.db, id).unwrap(), QUEUED);
        assert!(fx.db.get_message(id).unwrap().is_none());
        let queued = ops(&fx);
        assert_eq!(queued.len(), 1);
        assert_eq!(
            queued[0].1,
            PendingAction::Delete {
                folder: "INBOX".into(),
                uid: 5,
                uid_validity: Some(7),
                message_id_hdr: Some("a@x".into()),
                also: Vec::new(),
            }
        );
    }

    #[test]
    fn marking_junk_mutes_the_sender_and_taking_it_out_lifts_that() {
        let fx = fixture(PROVIDER_IMAP);
        let from = |id: i64| {
            fx.db
                .conn()
                .execute(
                    "UPDATE messages SET sender_email = 'Ads@Spam.test' WHERE id = ?1",
                    [id],
                )
                .unwrap();
        };
        let id = message(&fx, fx.inbox, 5, "a");
        from(id);
        junk(&fx.db, id).unwrap();
        assert!(fx.db.sender_muted("ads@spam.test").unwrap());

        // Undo, or "Not spam".
        undo_move(&fx.db, id, &[system::INBOX.into()]).unwrap();
        assert!(!fx.db.sender_muted("ads@spam.test").unwrap());
        junk(&fx.db, id).unwrap();
        move_to_folder(&fx.db, id, "user:Work").unwrap();
        assert!(!fx.db.sender_muted("ads@spam.test").unwrap());

        // Deleting spam is no "Not spam".
        junk(&fx.db, id).unwrap();
        trash(&fx.db, id).unwrap();
        assert!(fx.db.sender_muted("ads@spam.test").unwrap());

        // Only the mute Junk set is lifted, and the user's exception holds.
        let other = message(&fx, fx.inbox, 6, "b");
        from(other);
        fx.db
            .set_sender_rule("ads@spam.test", Some(storage::SenderRule::Allowed))
            .unwrap();
        junk(&fx.db, other).unwrap();
        assert!(!fx.db.sender_muted("ads@spam.test").unwrap());
        fx.db
            .set_sender_rule("ads@spam.test", Some(storage::SenderRule::Muted))
            .unwrap();
        move_to_folder(&fx.db, other, system::INBOX).unwrap();
        assert!(fx.db.sender_muted("ads@spam.test").unwrap());
    }

    #[test]
    fn gmail_deletes_in_its_trash_when_the_message_is_there() {
        let fx = fixture(PROVIDER_GMAIL);
        let id = message(&fx, fx.trash, 3, "a");
        fx.db
            .insert_remote_message(
                fx.account,
                fx.archive,
                4,
                &NewRemoteMessage {
                    gm_msgid: Some(1003),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(delete_permanently(&fx.db, id).unwrap(), QUEUED);
        let actions: Vec<_> = ops(&fx).into_iter().map(|(_, a)| a).collect();
        // Gmail deletes in its Trash for good, labels and all: once is enough.
        assert_eq!(
            actions,
            vec![PendingAction::Delete {
                folder: "Trash".into(),
                uid: 3,
                uid_validity: Some(7),
                message_id_hdr: Some("a@x".into()),
                also: vec![("[Gmail]/All Mail".into(), 4)],
            }]
        );
        assert_eq!(
            delete_permanently(&fx.db, id).unwrap(),
            ActionOutcome::default()
        );
        let _ = fx.trash;
    }

    #[test]
    fn delete_permanently_outside_the_trash_deletes_where_the_message_is() {
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.inbox, 5, "a");
        assert_eq!(delete_permanently(&fx.db, id).unwrap(), QUEUED);
        assert!(fx.db.get_message(id).unwrap().is_none());
        let actions: Vec<_> = ops(&fx).into_iter().map(|(_, a)| a).collect();
        assert_eq!(
            actions,
            vec![PendingAction::Delete {
                folder: "INBOX".into(),
                uid: 5,
                uid_validity: Some(7),
                message_id_hdr: Some("a@x".into()),
                also: Vec::new(),
            }]
        );
    }

    #[test]
    fn gmail_deletes_from_one_location() {
        let fx = fixture(PROVIDER_GMAIL);
        let id = message(&fx, fx.inbox, 5, "a");
        fx.db.attach_location(id, fx.archive, 50).unwrap();
        fx.db.attach_location(id, fx.work, 60).unwrap();
        assert_eq!(delete_permanently(&fx.db, id).unwrap(), QUEUED);
        let actions: Vec<_> = ops(&fx).into_iter().map(|(_, a)| a).collect();
        // From All Mail, where a selection's deletes go together; the worker takes it
        // through the Trash, labels and all, and syncs leave those alone meanwhile.
        assert_eq!(
            actions,
            vec![PendingAction::Delete {
                folder: "[Gmail]/All Mail".into(),
                uid: 50,
                uid_validity: Some(7),
                message_id_hdr: Some("a@x".into()),
                also: vec![("INBOX".into(), 5), ("Work".into(), 60)],
            }]
        );
    }

    #[test]
    fn a_message_in_flight_is_deleted_where_its_move_starts() {
        for provider in [PROVIDER_IMAP, PROVIDER_GMAIL] {
            let fx = fixture(provider);
            let id = message(&fx, fx.inbox, 5, "a");
            move_to_folder(&fx.db, id, "user:Work").unwrap();
            assert!(fx.db.message_locations(id).unwrap().is_empty());
            assert_eq!(delete_permanently(&fx.db, id).unwrap(), QUEUED);
            // A retried round finds a delete, not a move: nothing is queued twice.
            assert_eq!(
                delete_permanently(&fx.db, id).unwrap(),
                ActionOutcome::default()
            );
            let actions: Vec<_> = ops(&fx).into_iter().map(|(_, a)| a).collect();
            assert!(
                matches!(&actions[..], [PendingAction::Delete { folder, uid: 5, .. }] if folder == "INBOX"),
                "{provider}: {actions:?}"
            );
        }
    }

    #[test]
    fn deleting_a_draft_for_good_discards_it() {
        let fx = fixture(PROVIDER_IMAP);
        let drafts = fx
            .db
            .upsert_remote_folder(fx.account, system::DRAFTS, "", "Drafts", Some("drafts"))
            .unwrap();
        let id = message(&fx, drafts, 3, "d");
        assert!(delete_permanently(&fx.db, id).unwrap().changed);
        assert!(fx.db.get_message(id).unwrap().is_none());
        let kinds: Vec<String> = fx
            .db
            .pending_ops(fx.account)
            .unwrap()
            .into_iter()
            .map(|op| op.kind)
            .collect();
        assert_eq!(kinds, [crate::drafts::DRAFT_OP_KIND]);
    }

    #[test]
    fn move_retries_when_the_worker_changed_the_queued_op() {
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.inbox, 5, "a");
        move_to_folder(&fx.db, id, "user:Work").unwrap();
        let (op, _) = ops(&fx).remove(0);
        // The worker ran the move and completed the op, attaching the new
        // location, between our read and our rewrite.
        let mut calls = 0;
        let outcome = with_cas_retry(|| {
            calls += 1;
            if calls == 1 {
                fx.db.complete_op(op.id).unwrap();
                fx.db.attach_location(id, fx.work, 40).unwrap();
                return Ok(None);
            }
            move_to_folder_round(&fx.db, id, system::ARCHIVE)
        })
        .unwrap();
        assert_eq!(outcome, QUEUED);
        let queued = ops(&fx);
        assert_eq!(queued.len(), 1);
        assert!(matches!(
            &queued[0].1,
            PendingAction::Move { from, uid: 40, to, .. } if from == "Work" && to == "Archive"
        ));
        assert_eq!(csv(&fx, id), ",sys:archive,");
    }

    #[test]
    fn stale_op_rewrite_restarts_the_round() {
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.inbox, 5, "a");
        move_to_folder(&fx.db, id, "user:Work").unwrap();
        let (op, mut action) = ops(&fx).remove(0);
        // Rewritten behind our back: the round reports a lost race.
        action.retarget("Work", 41, Some(7));
        fx.db
            .update_op_if_unchanged(
                op.id,
                &op.kind,
                &op.payload,
                action.kind(),
                &action.encode(),
            )
            .unwrap();
        let stale = QueuedMove {
            id: op.id,
            kind: op.kind.clone(),
            payload: op.payload.clone(),
            action: PendingAction::decode(&op.payload).unwrap(),
        };
        assert!(!fx
            .db
            .update_op_if_unchanged(stale.id, &stale.kind, &stale.payload, "move", "{}")
            .unwrap());
        // A full call converges on the fresh state.
        assert_eq!(move_to_folder(&fx.db, id, system::ARCHIVE).unwrap(), QUEUED);
        assert!(matches!(
            &ops(&fx)[0].1,
            PendingAction::Move { uid: 41, to, .. } if to == "Archive"
        ));
        // Every round losing still terminates.
        let mut rounds = 0;
        let outcome = with_cas_retry(|| {
            rounds += 1;
            Ok(None)
        })
        .unwrap();
        assert_eq!(rounds, CAS_ROUNDS);
        assert_eq!(outcome, QUEUED);
    }

    #[test]
    fn helpers() {
        assert_eq!(flag_change(seen(), true), (seen(), MessageFlags::default()));
        assert_eq!(
            flag_change(seen(), false),
            (MessageFlags::default(), seen())
        );
        let fx = fixture(PROVIDER_IMAP);
        let id = message(&fx, fx.inbox, 5, "a");
        assert_eq!(
            flags_target(&fx.db, fx.account, &fx.db.get_message(id).unwrap().unwrap()).unwrap(),
            Some(("INBOX".into(), 5, Some(7)))
        );
        assert!(pending_moves(&fx.db, fx.account, id).unwrap().is_empty());
        fx.db.detach_locations(id).unwrap();
        let detail = fx.db.get_message(id).unwrap().unwrap();
        assert_eq!(
            flags_target(&fx.db, fx.account, &detail).unwrap(),
            Some(("INBOX".into(), 0, None)),
            "no location, no queued move: found by Message-ID when it runs"
        );
        assert_eq!(
            unresolved_folder(&fx.db, fx.account, &detail)
                .unwrap()
                .as_deref(),
            Some("INBOX")
        );
        let no_header = MessageDetail {
            message_id_hdr: None,
            ..detail.clone()
        };
        assert_eq!(flags_target(&fx.db, fx.account, &no_header).unwrap(), None);
        assert!(!enqueue_flags(&fx.db, fx.account, &no_header, seen(), seen()).unwrap());
        assert!(enqueue_flags(&fx.db, fx.account, &detail, seen(), seen()).unwrap());
        assert_eq!(primary_folders(&detail), vec![system::INBOX]);
        assert!(context(&fx.db, 9999).unwrap().is_none());
        assert!(is_local(&Account {
            id: 1,
            name: String::new(),
            email: String::new(),
            provider: PROVIDER_LOCAL.into(),
            config_json: String::new(),
            sender_name: String::new(),
            signature_new: None,
            signature_reply: None,
            aliases: String::new(),
        }));
    }
}
