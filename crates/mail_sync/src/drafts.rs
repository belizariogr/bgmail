//! Drafts: kept in the local `sys:drafts` at every save and mirrored to the server's
//! Drafts folder by one queued op per draft, however many saves it stands for.
//!
//! IMAP can't change a message, so each version is appended as a new one and the
//! previous copies are deleted after it. The op outlives the draft: a discarded one is
//! what deletes its copies, even one the worker was still appending.

use mail_core::{parse_message, MessageFlags, RemoteHeader};
use rusqlite::Result;
use serde::{Deserialize, Serialize};
use storage::{system, Account, Database, PendingOp};

use crate::actions::{is_local, ActionOutcome};
use crate::body::body_content;
use crate::plan::new_remote_message;

/// `pending_ops.kind` of a [`DraftAction`].
pub const DRAFT_OP_KIND: &str = "draft";

/// A server copy of an older version of a draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleDraft {
    pub folder: String,
    pub uid: u32,
    #[serde(default)]
    pub uid_validity: Option<u32>,
    /// `Message-ID` of that version, to find it again when its UID went stale.
    #[serde(default)]
    pub message_id_hdr: Option<String>,
}

/// What the server still has to do for a draft (JSON payload of its op).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAction {
    /// `Message-ID` of the version to append; `None` once the draft is gone.
    pub version: Option<String>,
    #[serde(default)]
    pub stale: Vec<StaleDraft>,
}

impl DraftAction {
    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// The action of `op`, when it is a draft's.
    pub fn of(op: &PendingOp) -> Option<Self> {
        (op.kind == DRAFT_OP_KIND)
            .then(|| serde_json::from_str(&op.payload).ok())
            .flatten()
    }
}

/// Where the server has the draft now, which a new version makes old.
fn server_copies(db: &Database, message_id: i64) -> Result<Vec<StaleDraft>> {
    let header = db
        .get_message(message_id)?
        .and_then(|message| message.message_id_hdr);
    let mut copies = Vec::new();
    for location in db.message_locations(message_id)? {
        let Some(folder) = location.remote_name else {
            continue;
        };
        copies.push(StaleDraft {
            folder,
            uid: location.uid,
            uid_validity: db.folder_sync_state(location.folder_id)?.uid_validity,
            message_id_hdr: header.clone(),
        });
    }
    Ok(copies)
}

/// Queues `version` for the draft (`None`: it is gone), on the op it may already have.
/// Inside the caller's transaction, so the worker never sees half of it.
fn queue_version(
    db: &Database,
    account_id: i64,
    message_id: i64,
    version: Option<String>,
    copies: Vec<StaleDraft>,
) -> Result<bool> {
    let queued = db
        .pending_ops(account_id)?
        .into_iter()
        .filter(|op| op.message_id == Some(message_id))
        .find_map(|op| DraftAction::of(&op).map(|action| (op, action)));
    match queued {
        Some((op, mut action)) => {
            action.version = version;
            action.stale.extend(copies);
            db.restart_op(op.id, &action.encode())?;
        }
        None if version.is_none() && copies.is_empty() => return Ok(false),
        None => {
            let action = DraftAction {
                version,
                stale: copies,
            };
            db.enqueue_op(
                account_id,
                DRAFT_OP_KIND,
                Some(message_id),
                &action.encode(),
            )?;
        }
    }
    Ok(true)
}

/// Saves `raw` as the draft `existing`, or as a new one; its id. Changing the From
/// account moves the draft there, as the one left behind could never be sent.
pub fn save_draft(
    db: &Database,
    account_id: i64,
    existing: Option<i64>,
    raw: &[u8],
) -> Result<(i64, ActionOutcome)> {
    let account = db
        .get_account(account_id)?
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let parsed = parse_message(raw).unwrap_or_default();
    let body = body_content(raw);
    let header = RemoteHeader {
        flags: MessageFlags {
            seen: true,
            draft: true,
            ..Default::default()
        },
        size: u32::try_from(raw.len()).unwrap_or(u32::MAX),
        has_attachments: Some(body.attachments.iter().any(|a| !a.inline)),
        ..Default::default()
    };
    let mut message = new_remote_message(&header, &parsed);
    message.plain_text.clone_from(&body.plain_text);
    message.preview.clone_from(&body.preview);

    let moved = match existing {
        Some(id) => db
            .get_message(id)?
            .is_some_and(|message| message.account_id != account_id),
        None => false,
    };
    let left = match existing {
        Some(id) if moved => discard_draft(db, id)?,
        _ => ActionOutcome::default(),
    };
    let existing = existing.filter(|_| !moved);
    let local = is_local(&account);
    let id = db.atomically(|| {
        let copies = match existing {
            Some(id) => server_copies(db, id)?,
            None => Vec::new(),
        };
        let id = db.put_local_message(account_id, existing, system::DRAFTS, &message)?;
        db.write_body(
            id,
            raw,
            &body.content,
            body.format,
            &body.plain_text,
            &body.preview,
            &body.attachments,
        )?;
        if !local {
            queue_version(db, account_id, id, parsed.message_id.clone(), copies)?;
        }
        Ok(id)
    })?;
    Ok((
        id,
        ActionOutcome {
            changed: true,
            needs_sync: !local || left.needs_sync,
            no_destination: false,
        },
    ))
}

/// Deletes the draft for good, here and on the server: it was sent, or discarded
/// (Gmail's Discard doesn't go through the Trash either).
pub fn discard_draft(db: &Database, message_id: i64) -> Result<ActionOutcome> {
    let Some(message) = db.get_message(message_id)? else {
        return Ok(ActionOutcome::default());
    };
    let local = db
        .get_account(message.account_id)?
        .as_ref()
        .is_none_or(|account: &Account| is_local(account));
    let queued = db.atomically(|| {
        let copies = server_copies(db, message_id)?;
        let queued = !local && queue_version(db, message.account_id, message_id, None, copies)?;
        db.delete_message(message_id)?;
        Ok(queued)
    })?;
    Ok(ActionOutcome {
        changed: true,
        needs_sync: queued,
        no_destination: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::{PROVIDER_IMAP, PROVIDER_LOCAL};
    use tempfile::NamedTempFile;

    fn raw(version: u32) -> Vec<u8> {
        format!(
            "From: me@x.test\r\nTo: ann@x.test\r\nSubject: v{version}\r\n\
             Message-ID: <v{version}@x.test>\r\n\r\nbody {version}\r\n"
        )
        .into_bytes()
    }

    fn database(provider: &str) -> (NamedTempFile, Database, i64, i64) {
        let file = NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        let account = db
            .create_account("Me", "me@x.test", provider, "{}")
            .unwrap();
        let drafts = db
            .upsert_remote_folder(account, system::DRAFTS, "", "Drafts", Some("drafts"))
            .unwrap();
        (file, db, account, drafts)
    }

    fn actions(db: &Database, account: i64) -> Vec<DraftAction> {
        let ops = db.pending_ops(account).unwrap();
        ops.iter().filter_map(DraftAction::of).collect()
    }

    #[test]
    fn saves_share_one_op_and_remember_the_copies_to_delete() {
        let (_file, db, account, drafts) = database(PROVIDER_IMAP);
        let (id, outcome) = save_draft(&db, account, None, &raw(1)).unwrap();
        assert!(outcome.changed && outcome.needs_sync);
        let stored = db.get_message(id).unwrap().unwrap();
        assert_eq!((stored.subject.as_str(), stored.unread), ("v1", false));
        assert_eq!(stored.folders_csv, ",sys:drafts,");
        assert_eq!(db.message_raw(id).unwrap().unwrap(), raw(1));
        assert_eq!(db.purge_orphans(account).unwrap(), 0, "its op keeps it");

        // The worker appended it, and it changed again.
        let op = db.pending_ops(account).unwrap().remove(0);
        db.complete_op(op.id).unwrap();
        db.attach_location(id, drafts, 9).unwrap();
        assert_eq!(save_draft(&db, account, Some(id), &raw(2)).unwrap().0, id);
        assert_eq!(save_draft(&db, account, Some(id), &raw(3)).unwrap().0, id);
        let queued = actions(&db, account);
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].version.as_deref(), Some("v3@x.test"));
        assert_eq!(queued[0].stale.len(), 1);
        assert_eq!(queued[0].stale[0].uid, 9);
        assert_eq!(
            queued[0].stale[0].message_id_hdr.as_deref(),
            Some("v1@x.test")
        );
        assert!(db.message_locations(id).unwrap().is_empty());

        assert!(discard_draft(&db, id).unwrap().needs_sync);
        assert!(db.get_message(id).unwrap().is_none());
        let queued = actions(&db, account);
        assert_eq!(queued.len(), 1);
        assert!(queued[0].version.is_none() && queued[0].stale.len() == 1);
        assert!(!discard_draft(&db, id).unwrap().changed, "already gone");
    }

    #[test]
    fn a_local_account_keeps_its_drafts_without_a_server() {
        let (_file, db, account, _) = database(PROVIDER_LOCAL);
        let (id, outcome) = save_draft(&db, account, None, &raw(1)).unwrap();
        assert!(outcome.changed && !outcome.needs_sync);
        assert!(db.pending_ops(account).unwrap().is_empty());
        assert!(!discard_draft(&db, id).unwrap().needs_sync);
        assert!(db.get_message(id).unwrap().is_none());
    }

    #[test]
    fn a_draft_follows_its_from_account() {
        let (_file, db, account, _) = database(PROVIDER_IMAP);
        let other = db
            .create_account("Two", "two@x.test", PROVIDER_IMAP, "{}")
            .unwrap();
        let (first, _) = save_draft(&db, account, None, &raw(1)).unwrap();
        let (second, _) = save_draft(&db, other, Some(first), &raw(2)).unwrap();
        assert!(db.get_message(first).unwrap().is_none());
        assert_eq!(db.get_message(second).unwrap().unwrap().account_id, other);
        assert!(actions(&db, account)[0].version.is_none());
        assert!(actions(&db, other)[0].version.is_some());
    }
}
