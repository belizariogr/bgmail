//! Pure sync decisions (no I/O): which server folders map to which storage
//! folders, in what order they sync, what one folder sync must fetch/remove,
//! queued-op payloads, and header → storage conversion.
//!
//! Everything here is table-tested; the worker only executes these plans.

use std::collections::HashSet;

use mail_core::{
    decode_imap_utf7, format_address_list, role_from_special_use, thread_key, FolderRole,
    FolderStatus, MessageFlags, ParsedMessage, RemoteFolder, RemoteHeader,
};
use serde::{Deserialize, Serialize};
use storage::{system, user_folder_path, Folder, FolderSyncState, NewRemoteMessage, PendingOp};

use crate::drafts::DraftAction;
use crate::events::NewMailNotice;

/// Storage path + display name for a server folder, or `None` when the
/// folder is not synced (non-selectable, Flagged/Important virtual views, a
/// second All-Mail-like folder). The first folder of each system role claims
/// the system path (recorded in `used_system_paths`); later ones become user
/// folders. Gmail's All Mail (`All` role) takes the Archive path when no
/// Archive-role folder claimed it — callers must offer Archive-role folders
/// first (see [`plan_folders`]).
pub fn folder_path_for(
    remote: &RemoteFolder,
    used_system_paths: &mut HashSet<&'static str>,
) -> Option<(String, String)> {
    if !remote.selectable {
        return None;
    }
    let system_path = match remote.role {
        Some(FolderRole::Flagged | FolderRole::Important) => return None,
        Some(FolderRole::Inbox) => Some(system::INBOX),
        Some(FolderRole::Sent) => Some(system::SENT),
        Some(FolderRole::Drafts) => Some(system::DRAFTS),
        Some(FolderRole::Trash) => Some(system::TRASH),
        Some(FolderRole::Junk) => Some(system::JUNK),
        Some(FolderRole::Archive | FolderRole::All) => Some(system::ARCHIVE),
        Some(FolderRole::Custom) | None => None,
    };
    if let Some(path) = system_path {
        if used_system_paths.insert(path) {
            return Some((path.to_string(), String::new()));
        }
        // Syncing a second "everything" folder would duplicate the archive.
        if remote.role == Some(FolderRole::All) {
            return None;
        }
    }
    let display = user_display_name(remote);
    Some((user_folder_path(&display), display))
}

/// Full decoded name of a user folder: every path segment decoded from IMAP
/// modified UTF-7 and joined with `/`. A leading `INBOX` segment (Courier /
/// cPanel servers nest everything under it) is dropped.
fn user_display_name(remote: &RemoteFolder) -> String {
    let segments: Vec<String> = match remote.delimiter.as_deref().filter(|d| !d.is_empty()) {
        Some(delimiter) => remote.name.split(delimiter).map(decode_imap_utf7).collect(),
        None => vec![decode_imap_utf7(&remote.name)],
    };
    let skip = usize::from(segments.len() > 1 && segments[0].eq_ignore_ascii_case("inbox"));
    segments[skip..].join(&storage::FOLDER_LEVEL_SEPARATOR.to_string())
}

/// One storage folder to create or update from the server list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderUpsert {
    pub path: String,
    pub display_name: String,
    pub remote_name: String,
    pub role: Option<String>,
    /// The local folder at `path` pointed at another server mailbox: its
    /// locations and sync checkpoint are stale and must be cleared.
    pub reset: bool,
}

/// Changes that bring the local folder table in line with the server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderPlan {
    /// Only new or changed folders.
    pub upserts: Vec<FolderUpsert>,
    /// Local server-backed folders that vanished (or are no longer synced).
    pub deletes: Vec<i64>,
}

impl FolderPlan {
    pub fn is_empty(&self) -> bool {
        self.upserts.is_empty() && self.deletes.is_empty()
    }
}

/// How deep a folder is, not counting a leading `INBOX` (some servers keep every
/// folder under it).
fn folder_depth(folder: &RemoteFolder) -> usize {
    let Some(delimiter) = folder.delimiter.as_deref().filter(|d| !d.is_empty()) else {
        return 0;
    };
    let mut segments = folder.name.split(delimiter).peekable();
    if segments
        .peek()
        .is_some_and(|first| first.eq_ignore_ascii_case("inbox"))
    {
        segments.next();
    }
    segments.count()
}

/// Diffs the server folder list against the local one. Local-only folders
/// (`remote_name == None`) are never touched.
pub fn plan_folders(remote: &[RemoteFolder], local: &[Folder]) -> FolderPlan {
    // A folder the server declares (SPECIAL-USE) goes before one that only has a
    // matching name: Gmail's `[Gmail]/Rascunhos` over a label `Rascunhos`, and All Mail
    // over a label `Archive`. A declared Archive goes before All Mail. Among names, the
    // one nearest the top: `Sent` over `Old/Sent`.
    let mut ordered: Vec<&RemoteFolder> = remote.iter().collect();
    ordered.sort_by_key(|folder| {
        (
            role_from_special_use(&folder.attributes).is_none(),
            folder.role == Some(FolderRole::All),
            folder_depth(folder),
        )
    });

    let mut used_system = HashSet::new();
    let mut planned_paths = HashSet::new();
    let mut plan = FolderPlan::default();
    for folder in ordered {
        let Some((path, display_name)) = folder_path_for(folder, &mut used_system) else {
            continue;
        };
        if !planned_paths.insert(path.clone()) {
            continue; // two server folders decode to the same user path
        }
        let role = folder.role.map(|role| role.as_str().to_string());
        let existing = local.iter().find(|l| l.path == path);
        let unchanged = existing.is_some_and(|l| {
            l.display_name == display_name
                && l.remote_name.as_deref() == Some(folder.name.as_str())
                && l.role == role
        });
        if unchanged {
            continue;
        }
        plan.upserts.push(FolderUpsert {
            reset: existing
                .and_then(|l| l.remote_name.as_deref())
                .is_some_and(|name| name != folder.name),
            path,
            display_name,
            remote_name: folder.name.clone(),
            role,
        });
    }
    plan.deletes = local
        .iter()
        .filter(|l| l.remote_name.is_some() && !planned_paths.contains(&l.path))
        .map(|l| l.id)
        .collect();
    plan
}

/// Rank of a storage path in a sync cycle (lower first).
fn sync_rank(path: &str) -> u8 {
    match path {
        system::INBOX => 0,
        system::SENT => 1,
        system::DRAFTS => 2,
        system::ARCHIVE => 3,
        system::JUNK => 5,
        system::TRASH => 6,
        _ => 4,
    }
}

/// Server-backed folders in sync order: Inbox, Sent, Drafts, Archive/All
/// Mail, user folders, Junk, Trash (ties by id). Local-only folders are
/// dropped.
pub fn sync_order(folders: &[Folder]) -> Vec<Folder> {
    let mut ordered: Vec<Folder> = folders
        .iter()
        .filter(|f| f.remote_name.is_some())
        .cloned()
        .collect();
    ordered.sort_by_key(|f| (sync_rank(&f.path), f.id));
    ordered
}

/// What storage knows about a folder before syncing it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalFolderState {
    pub sync: FolderSyncState,
    /// UIDs with a stored location.
    pub uids: Vec<u32>,
}

/// Work for one folder sync.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderSyncPlan {
    /// UIDVALIDITY changed: clear every location first; nothing local is
    /// trusted.
    pub reset: bool,
    /// Known UIDs expunged on the server.
    pub removed: Vec<u32>,
    /// Headers to fetch, newest first.
    pub to_fetch: Vec<u32>,
    /// Known UIDs whose flags must be re-read.
    pub flags_check: Vec<u32>,
    /// CONDSTORE `CHANGEDSINCE` value for `flags_check`.
    pub flags_changed_since: Option<u64>,
}

/// Whether a folder is as its last sync left it, so its sync can stop at the `SELECT`:
/// the same UIDVALIDITY, UIDNEXT and message count (nothing arrived or left) and, with
/// CONDSTORE only, the same HIGHESTMODSEQ (no flag changed); nothing of it queued here;
/// and what is stored covers the window (a larger window has more to fetch). A message
/// of the window missing here while counts match (an unreadable header skipped) waits
/// for the folder's next change.
pub fn folder_unchanged(
    local: &LocalFolderState,
    remote: &FolderStatus,
    window: u32,
    in_flight: &HashSet<u32>,
) -> bool {
    let sync = &local.sync;
    sync.synced_at.is_some()
        && sync.uid_validity == Some(remote.uid_validity)
        && remote.uid_next.is_some()
        && sync.uid_next == remote.uid_next
        && sync.exists == Some(remote.exists)
        && remote.highest_modseq.is_some()
        && sync.highest_modseq == remote.highest_modseq
        && in_flight.is_empty()
        && local.uids.len() >= remote.exists.min(window) as usize
}

/// Plans one folder sync. Only the newest `window` server UIDs are fetched
/// (older known messages are kept); UIDs in `in_flight` (referenced by queued
/// ops) are neither fetched nor flag-checked so a just-moved message is not
/// re-attached to its source folder and local flag edits are not reverted.
/// Flags are skipped entirely when both sides report the same modseq.
pub fn plan_folder(
    local: &LocalFolderState,
    remote: &FolderStatus,
    remote_uids: &[u32],
    window: u32,
    in_flight: &HashSet<u32>,
) -> FolderSyncPlan {
    let reset = local
        .sync
        .uid_validity
        .is_some_and(|validity| validity != remote.uid_validity);
    let known: HashSet<u32> = if reset {
        HashSet::new()
    } else {
        local.uids.iter().copied().collect()
    };
    let on_server: HashSet<u32> = remote_uids.iter().copied().collect();

    let mut removed: Vec<u32> = known
        .iter()
        .copied()
        .filter(|uid| !on_server.contains(uid))
        .collect();
    removed.sort_unstable();

    let mut sorted_remote = remote_uids.to_vec();
    sorted_remote.sort_unstable();
    sorted_remote.dedup();
    let window_start = sorted_remote.len().saturating_sub(window as usize);
    let to_fetch = sorted_remote[window_start..]
        .iter()
        .rev()
        .copied()
        .filter(|uid| !known.contains(uid) && !in_flight.contains(uid))
        .collect();

    let mut candidates: Vec<u32> = known
        .iter()
        .copied()
        .filter(|uid| on_server.contains(uid) && !in_flight.contains(uid))
        .collect();
    candidates.sort_unstable();
    let (flags_check, flags_changed_since) = if reset {
        (Vec::new(), None)
    } else {
        match (local.sync.highest_modseq, remote.highest_modseq) {
            (Some(ours), Some(theirs)) if ours == theirs => (Vec::new(), None),
            // A lower server value means the modseq space was reset: re-read all.
            (Some(ours), Some(theirs)) if ours < theirs => (candidates, Some(ours)),
            _ => (candidates, None),
        }
    };
    FolderSyncPlan {
        reset,
        removed,
        to_fetch,
        flags_check,
        flags_changed_since,
    }
}

/// A server-side action queued by the UI (`storage::PendingOp` payload).
/// Folder names are server (remote) names.
///
/// Every variant records where the message was when the op was queued:
/// `uid` plus the folder's `uid_validity` at that time, and the message's
/// `Message-ID` header (`message_id_hdr`, no angle brackets). Before running
/// an op the worker SELECTs the folder; when the UIDVALIDITY differs (or was
/// never recorded — payloads written before these fields existed decode
/// with `None`) the UID is re-resolved by Message-ID instead of trusted.
/// `uid == 0` means "unresolved": the message is in `folder` but its UID is
/// unknown (a move without COPYUID); it is found by Message-ID too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum PendingAction {
    Flags {
        folder: String,
        uid: u32,
        add: MessageFlags,
        remove: MessageFlags,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uid_validity: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id_hdr: Option<String>,
    },
    Move {
        from: String,
        uid: u32,
        to: String,
        to_folder_id: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uid_validity: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id_hdr: Option<String>,
    },
    Delete {
        folder: String,
        uid: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uid_validity: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id_hdr: Option<String>,
        /// The other `(folder, uid)` copies the delete takes with it: a Gmail message's
        /// labels, gone with it. Kept out of syncs while it waits (`in_flight_uids`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        also: Vec<(String, u32)>,
    },
}

/// `name` once the server's folder `from` is called `to`: it, or one under it.
pub fn name_after_rename(name: &str, from: &str, to: &str, delimiter: &str) -> Option<String> {
    if name == from {
        return Some(to.to_string());
    }
    if delimiter.is_empty() {
        return None;
    }
    let rest = name.strip_prefix(from)?.strip_prefix(delimiter)?;
    Some(format!("{to}{delimiter}{rest}"))
}

/// `name` up to and with its last delimiter: where a folder beside it starts.
fn parent_part<'a>(name: &'a str, delimiter: &str) -> &'a str {
    if delimiter.is_empty() {
        return "";
    }
    name.rfind(delimiter)
        .map_or("", |ix| &name[..ix + delimiter.len()])
}

fn follow_names(names: Vec<&mut String>, from: &str, to: &str, delimiter: &str) -> bool {
    let mut changed = false;
    for name in names {
        if let Some(new) = name_after_rename(name, from, to, delimiter) {
            *name = new;
            changed = true;
        }
    }
    changed
}

/// The payload of a queued op once it follows a rename of `from` to `to`, if it changes.
pub fn payload_after_rename(
    kind: &str,
    payload: &str,
    from: &str,
    to: &str,
    delimiter: &str,
) -> Option<String> {
    if kind == FOLDER_OP_KIND {
        let mut action = FolderAction::decode(payload)?;
        action
            .follow_rename(from, to, delimiter)
            .then(|| action.encode())
    } else {
        let mut action = PendingAction::decode(payload)?;
        action
            .follow_rename(from, to, delimiter)
            .then(|| action.encode())
    }
}

impl PendingAction {
    /// Follows a rename of the server's folder `from` to `to`; whether anything changed.
    pub fn follow_rename(&mut self, from: &str, to: &str, delimiter: &str) -> bool {
        let names = match self {
            Self::Flags { folder, .. } => vec![folder],
            Self::Delete { folder, also, .. } => std::iter::once(folder)
                .chain(also.iter_mut().map(|(name, _)| name))
                .collect(),
            Self::Move { from: f, to: t, .. } => vec![f, t],
        };
        follow_names(names, from, to, delimiter)
    }

    /// Whether `other` does the same to another message of the same folder.
    pub fn asks_the_same(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Flags {
                    folder,
                    add,
                    remove,
                    ..
                },
                Self::Flags {
                    folder: other_folder,
                    add: other_add,
                    remove: other_remove,
                    ..
                },
            ) => (folder, add, remove) == (other_folder, other_add, other_remove),
            (
                Self::Move { from, to, .. },
                Self::Move {
                    from: other_from,
                    to: other_to,
                    ..
                },
            ) => (from, to) == (other_from, other_to),
            (
                Self::Delete { folder, .. },
                Self::Delete {
                    folder: other_folder,
                    ..
                },
            ) => folder == other_folder,
            _ => false,
        }
    }

    /// `pending_ops.kind` value.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Flags { .. } => "flags",
            Self::Move { .. } => "move",
            Self::Delete { .. } => "delete",
        }
    }

    /// JSON payload for `pending_ops.payload`.
    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Parses a payload; `None` for anything this version did not write.
    pub fn decode(payload: &str) -> Option<Self> {
        serde_json::from_str(payload).ok()
    }

    /// The other copies a Delete takes with it (`Delete::also`); none for the rest.
    pub fn also(&self) -> &[(String, u32)] {
        match self {
            Self::Delete { also, .. } => also,
            _ => &[],
        }
    }

    /// The `(folder, uid)` the action operates on (`uid` 0 = unresolved).
    pub fn source(&self) -> (&str, u32) {
        match self {
            Self::Flags { folder, uid, .. } | Self::Delete { folder, uid, .. } => (folder, *uid),
            Self::Move { from, uid, .. } => (from, *uid),
        }
    }

    /// UIDVALIDITY of the source folder when `uid` was recorded.
    pub fn uid_validity(&self) -> Option<u32> {
        match self {
            Self::Flags { uid_validity, .. }
            | Self::Move { uid_validity, .. }
            | Self::Delete { uid_validity, .. } => *uid_validity,
        }
    }

    /// The message's `Message-ID` header, when known.
    pub fn message_id_hdr(&self) -> Option<&str> {
        match self {
            Self::Flags { message_id_hdr, .. }
            | Self::Move { message_id_hdr, .. }
            | Self::Delete { message_id_hdr, .. } => message_id_hdr.as_deref(),
        }
    }

    /// Points the action at a new location (the message was moved first).
    /// `new_uid` 0 / `uid_validity` `None` leave it unresolved.
    pub fn retarget(&mut self, folder: &str, new_uid: u32, new_validity: Option<u32>) {
        match self {
            Self::Flags {
                folder: f,
                uid,
                uid_validity,
                ..
            }
            | Self::Delete {
                folder: f,
                uid,
                uid_validity,
                ..
            }
            | Self::Move {
                from: f,
                uid,
                uid_validity,
                ..
            } => {
                *f = folder.to_string();
                *uid = new_uid;
                *uid_validity = new_validity;
            }
        }
    }
}

/// UIDs of `folder_remote_name` that queued ops still act on (unresolved
/// `uid == 0` entries excluded).
pub fn in_flight_uids(ops: &[PendingOp], folder_remote_name: &str) -> HashSet<u32> {
    let acted_on = ops
        .iter()
        .filter_map(|op| PendingAction::decode(&op.payload))
        .flat_map(|action| {
            let (folder, uid) = action.source();
            let mut copies = vec![(folder.to_string(), uid)];
            copies.extend_from_slice(action.also());
            copies
        })
        .filter(|(folder, uid)| folder == folder_remote_name && *uid != 0)
        .map(|(_, uid)| uid);
    // Old versions of a draft, waiting to be deleted.
    let stale = ops
        .iter()
        .filter_map(DraftAction::of)
        .flat_map(|action| action.stale)
        .filter(|copy| copy.folder == folder_remote_name && copy.uid != 0)
        .map(|copy| copy.uid);
    acted_on.chain(stale).collect()
}

/// Storage ids of messages with a queued flag edit: a sync must not
/// overwrite their local flags with the server's (not yet updated) ones,
/// wherever the op currently points (it may await a Message-ID lookup).
pub fn messages_with_pending_flags(ops: &[PendingOp]) -> HashSet<i64> {
    ops.iter()
        .filter(|op| {
            matches!(
                PendingAction::decode(&op.payload),
                Some(PendingAction::Flags { .. })
            )
        })
        .filter_map(|op| op.message_id)
        .collect()
}

/// Whether new mail found in this folder sync should be announced: only in
/// the Inbox, never on its first sync or after a UIDVALIDITY reset (that
/// would announce the whole mailbox).
pub fn should_announce(folder_path: &str, before: &FolderSyncState, reset: bool) -> bool {
    folder_path == system::INBOX && before.synced_at.is_some() && !reset
}

/// Whether the senders of new arrivals in this folder sync are muted: only in Junk,
/// where the server put their mail (arriving or moved from the Inbox), as Gmail and
/// Thunderbird keep spam out of new-mail alerts. Never on its first sync or after a
/// UIDVALIDITY reset: what was already there didn't just arrive.
pub fn learns_junk_senders(folder_path: &str, before: &FolderSyncState, reset: bool) -> bool {
    folder_path == system::JUNK && before.synced_at.is_some() && !reset
}

/// Whether a header stored by a folder sync is a new arrival in that folder.
/// Gmail shows one message under many labels: a sync pass may meet new mail
/// in All Mail just before the Inbox, so a merged row still counts when its
/// UID is above the folder's previous UIDNEXT. Plain IMAP only merges mail
/// moved by the UI, which never is an arrival.
pub fn is_new_arrival(
    created: bool,
    gm_msgid: Option<u64>,
    uid: u32,
    uid_next_before: Option<u32>,
) -> bool {
    created || (gm_msgid.is_some() && uid_next_before.is_some_and(|next| uid >= next))
}

/// Notification for a stored header: only for unread new arrivals (see
/// [`is_new_arrival`]) when the folder sync announces (see [`should_announce`]).
pub fn notice_for_new(
    message_id: i64,
    message: &NewRemoteMessage,
    arrived: bool,
    announce: bool,
) -> Option<NewMailNotice> {
    (arrived && announce && message.unread).then(|| NewMailNotice {
        message_id,
        sender: message.sender.clone(),
        sender_email: message.sender_email.clone(),
        subject: message.subject.clone(),
    })
}

/// Storage row for a fetched header (`parsed` = `parse_message(&header.header)`).
/// Body-derived fields (preview, plain text) stay empty until the body is
/// downloaded.
pub fn new_remote_message(header: &RemoteHeader, parsed: &ParsedMessage) -> NewRemoteMessage {
    let from = parsed.from.as_ref().or(parsed.sender.as_ref());
    let thread_id = match header.gm_thrid {
        Some(thread) => Some(format!("gm:{thread}")),
        None => thread_key(
            parsed.message_id.as_deref(),
            parsed.in_reply_to.as_deref(),
            &parsed.references,
        ),
    };
    let date_ts = parsed.date.unwrap_or(0);
    NewRemoteMessage {
        sender: from.map(|a| a.label().to_string()).unwrap_or_default(),
        sender_email: from.map(|a| a.email.clone()).unwrap_or_default(),
        subject: parsed.subject.clone(),
        preview: String::new(),
        plain_text: String::new(),
        to_addrs: format_address_list(&parsed.to),
        cc_addrs: format_address_list(&parsed.cc),
        reply_to: format_address_list(&parsed.reply_to),
        message_id_hdr: parsed.message_id.clone(),
        in_reply_to: parsed.in_reply_to.clone(),
        // One per line: an id can hold spaces.
        references_hdr: parsed
            .references
            .iter()
            .map(|id| format!("{id}\n"))
            .collect(),
        thread_id,
        date_ts,
        received_at: received_at(date_ts),
        unread: !header.flags.seen,
        starred: header.flags.flagged,
        answered: header.flags.answered,
        has_attachment: header
            .has_attachments
            .unwrap_or_else(|| is_multipart_mixed(&header.header)),
        size: u64::from(header.size),
        gm_msgid: header.gm_msgid,
    }
}

/// Fallback attachment guess when the server sent no BODYSTRUCTURE: a
/// top-level `multipart/mixed` Content-Type usually carries attachments.
fn is_multipart_mixed(header: &[u8]) -> bool {
    let text = String::from_utf8_lossy(header).to_ascii_lowercase();
    let unfolded = text
        .replace("\r\n ", " ")
        .replace("\r\n\t", " ")
        .replace("\n ", " ")
        .replace("\n\t", " ");
    unfolded.lines().any(|line| {
        line.strip_prefix("content-type:")
            .is_some_and(|value| value.trim_start().starts_with("multipart/mixed"))
    })
}

/// UTC `YYYY-MM-DD HH:MM` for `messages.received_at`; empty for 0 (unknown
/// date). The UI formats `date_ts` itself; this is only a stable fallback.
pub fn received_at(date_ts: i64) -> String {
    if date_ts == 0 {
        return String::new();
    }
    let days = date_ts.div_euclid(86_400);
    let seconds = date_ts.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        seconds / 3600,
        seconds % 3600 / 60
    )
}

/// Days since 1970-01-01 → proleptic Gregorian `(year, month, day)`
/// (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// What the server puts before the name of a new top-level folder, read from its list:
/// `INBOX.` where every folder is inside the Inbox, as on Courier. The IMAP `NAMESPACE`
/// command would say it, but the `imap` crate's parser takes the answer for a broken
/// connection. With nothing but the Inbox to go by, no prefix.
pub fn folder_prefix_of(remote: &[RemoteFolder]) -> String {
    let is_inbox = |folder: &&RemoteFolder| folder.name.eq_ignore_ascii_case("INBOX");
    let Some(inbox) = remote.iter().find(is_inbox) else {
        return String::new();
    };
    let Some(delimiter) = inbox.delimiter.as_deref().filter(|d| !d.is_empty()) else {
        return String::new();
    };
    let prefix = format!("{}{delimiter}", inbox.name);
    // Shared and other users' folders live in namespaces of their own, beside the
    // personal one.
    let shared = |folder: &&RemoteFolder| {
        let top = folder.name.split(delimiter).next().unwrap_or_default();
        let top = top.trim_start_matches('#').to_ascii_lowercase();
        matches!(
            top.as_str(),
            "shared"
                | "public"
                | "user"
                | "users"
                | "other users"
                | "shared folders"
                | "public folders"
        )
    };
    let mut others = remote
        .iter()
        .filter(|folder| !is_inbox(folder) && !shared(folder))
        .peekable();
    if others.peek().is_some() && others.all(|folder| folder.name.starts_with(&prefix)) {
        prefix
    } else {
        String::new()
    }
}

/// `pending_ops.kind` of a [`FolderAction`].
pub const FOLDER_OP_KIND: &str = "folder";

/// A queued change to the account's folders on the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "folder_action", rename_all = "snake_case")]
pub enum FolderAction {
    /// `name` is one level, as the server writes it; `parent` the server's name of the
    /// folder it goes in, whose delimiter only the server knows.
    /// `guess` is what the local folder and the ops after this one call it until then.
    Create {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        guess: String,
    },
    Delete {
        name: String,
    },
    /// Server names, and the folder's new last level as the user reads it.
    Rename {
        from: String,
        to: String,
        leaf: String,
    },
}

impl FolderAction {
    /// Follows a rename, done just now, of the server's folder `from` to `to`.
    pub fn follow_rename(&mut self, from: &str, to: &str, delimiter: &str) -> bool {
        let names: Vec<&mut String> = match self {
            Self::Create { parent, guess, .. } => {
                parent.iter_mut().chain(std::iter::once(guess)).collect()
            }
            Self::Delete { name } => vec![name],
            Self::Rename { from: f, to: t, .. } => {
                // The folder itself moved, as when it was created with another name than
                // the one guessed: its new name goes beside it, wherever it now is.
                if *f == from && name_after_rename(t, from, to, delimiter).is_none() {
                    let old_parent = parent_part(from, delimiter);
                    if let Some(leaf) = t.strip_prefix(old_parent) {
                        *t = format!("{}{leaf}", parent_part(to, delimiter));
                    }
                    *f = to.to_string();
                    return true;
                }
                vec![f, t]
            }
        };
        follow_names(names, from, to, delimiter)
    }

    /// JSON payload for `pending_ops.payload`.
    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Parses a payload; `None` for anything this version did not write.
    pub fn decode(payload: &str) -> Option<Self> {
        serde_json::from_str(payload).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_core::{parse_message, Address};
    use storage::is_system_path;

    fn remote(name: &str, attributes: &[&str]) -> RemoteFolder {
        RemoteFolder::new(
            name,
            Some("/"),
            attributes.iter().map(|a| a.to_string()).collect(),
        )
    }

    fn local(id: i64, path: &str, remote_name: Option<&str>, role: Option<&str>) -> Folder {
        Folder {
            id,
            account_id: 1,
            path: path.into(),
            display_name: if is_system_path(path) {
                String::new()
            } else {
                path.trim_start_matches("user:").into()
            },
            remote_name: remote_name.map(str::to_string),
            role: role.map(str::to_string),
        }
    }

    #[test]
    fn the_prefix_of_new_folders_comes_from_where_the_others_are() {
        let list = |names: &[&str], delimiter: &str| -> Vec<RemoteFolder> {
            names
                .iter()
                .map(|name| RemoteFolder::new(name.to_string(), Some(delimiter), Vec::new()))
                .collect()
        };
        assert_eq!(
            folder_prefix_of(&list(&["INBOX", "INBOX.Sent", "INBOX.Trash"], ".")),
            "INBOX."
        );
        // One folder outside the Inbox is enough to say there is no prefix.
        assert_eq!(
            folder_prefix_of(&list(&["INBOX", "INBOX.A", "Trash"], ".")),
            ""
        );
        // Shared namespaces sit beside the personal one.
        assert_eq!(
            folder_prefix_of(&list(
                &["INBOX", "INBOX.Sent", "shared.Team", "#public.News"],
                "."
            )),
            "INBOX."
        );
        assert_eq!(folder_prefix_of(&list(&["INBOX", "Sent"], "/")), "");
        assert_eq!(folder_prefix_of(&list(&["INBOX"], ".")), "");
        assert_eq!(folder_prefix_of(&list(&["Sent"], ".")), "");
    }

    #[test]
    fn queued_actions_follow_a_folder_rename() {
        let mut moved = PendingAction::Move {
            from: "A.B".into(),
            uid: 1,
            to: "A".into(),
            to_folder_id: 1,
            uid_validity: None,
            message_id_hdr: None,
        };
        assert!(moved.follow_rename("A", "Z", "."));
        assert!(
            matches!(&moved, PendingAction::Move { from, to, .. } if from == "Z.B" && to == "Z")
        );
        assert!(!moved.follow_rename("Z.", "Y", "."));
        assert_eq!(name_after_rename("AB", "A", "Z", "."), None);
        assert_eq!(name_after_rename("AB", "A", "Z", ""), None);
    }

    #[test]
    fn queued_folder_changes_follow_a_rename() {
        let mut create = FolderAction::Create {
            name: "C".into(),
            parent: Some("A".into()),
            guess: "A/C".into(),
        };
        assert!(create.follow_rename("A", "B", "/"));
        assert_eq!(
            create,
            FolderAction::Create {
                name: "C".into(),
                parent: Some("B".into()),
                guess: "B/C".into(),
            }
        );
        let mut delete = FolderAction::Delete { name: "A/X".into() };
        assert!(delete.follow_rename("A", "B", "/"));
        assert_eq!(delete, FolderAction::Delete { name: "B/X".into() });
        let mut other = FolderAction::Delete { name: "Z".into() };
        assert!(!other.follow_rename("A", "B", "/"));
        // Created elsewhere than guessed: its rename lands beside where it really is.
        let mut rename = FolderAction::Rename {
            from: "INBOX.New".into(),
            to: "INBOX.Better".into(),
            leaf: "Better".into(),
        };
        assert!(rename.follow_rename("INBOX.New", "New", "."));
        assert_eq!(
            rename,
            FolderAction::Rename {
                from: "New".into(),
                to: "Better".into(),
                leaf: "Better".into(),
            }
        );
        // Under the renamed folder, both names move along.
        let mut inner = FolderAction::Rename {
            from: "A/X".into(),
            to: "A/Y".into(),
            leaf: "Y".into(),
        };
        assert!(inner.follow_rename("A", "B", "/"));
        assert!(
            matches!(&inner, FolderAction::Rename { from, to, .. } if from == "B/X" && to == "B/Y")
        );
    }

    #[test]
    fn folder_actions_round_trip_and_are_not_message_actions() {
        for action in [
            FolderAction::Create {
                name: "A b".into(),
                parent: Some("Work".into()),
                guess: "Work/A b".into(),
            },
            FolderAction::Delete { name: "A b".into() },
            FolderAction::Rename {
                from: "A b".into(),
                to: "C".into(),
                leaf: "C".into(),
            },
        ] {
            let payload = action.encode();
            assert_eq!(FolderAction::decode(&payload).as_ref(), Some(&action));
            assert_eq!(PendingAction::decode(&payload), None);
        }
        assert_eq!(FolderAction::decode("garbage"), None);
    }

    #[test]
    fn folder_path_for_maps_roles_and_user_folders() {
        type Case<'a> = (&'a str, &'a [&'a str], Option<(&'a str, &'a str)>);
        let cases: &[Case] = &[
            ("INBOX", &[], Some((system::INBOX, ""))),
            ("Sent", &["\\Sent"], Some((system::SENT, ""))),
            ("Drafts", &[], Some((system::DRAFTS, ""))),
            ("Lixeira", &[], Some((system::TRASH, ""))),
            ("Spam", &["\\Junk"], Some((system::JUNK, ""))),
            ("Archive", &["\\Archive"], Some((system::ARCHIVE, ""))),
            ("[Gmail]/Starred", &["\\Flagged"], None),
            ("[Gmail]/Important", &["\\Important"], None),
            ("[Gmail]", &["\\Noselect"], None),
            (
                "Clients/Acme",
                &[],
                Some(("user:Clients/Acme", "Clients/Acme")),
            ),
            ("INBOX/Work", &[], Some(("user:Work", "Work"))),
            ("Reuni&APU-es", &[], Some(("user:Reuniões", "Reuniões"))),
        ];
        for (name, attributes, expected) in cases {
            let mut used = HashSet::new();
            let got = folder_path_for(&remote(name, attributes), &mut used);
            let expected = expected.map(|(p, d)| (p.to_string(), d.to_string()));
            assert_eq!(got, expected, "{name}");
        }
    }

    #[test]
    fn first_folder_of_a_role_wins_and_all_mail_needs_free_archive() {
        let mut used = HashSet::new();
        assert_eq!(
            folder_path_for(&remote("Trash", &["\\Trash"]), &mut used)
                .unwrap()
                .0,
            system::TRASH
        );
        assert_eq!(
            folder_path_for(&remote("Old Trash", &["\\Trash"]), &mut used),
            Some(("user:Old Trash".into(), "Old Trash".into()))
        );
        let all = remote("[Gmail]/All Mail", &["\\All"]);
        assert_eq!(folder_path_for(&all, &mut used).unwrap().0, system::ARCHIVE);
        let mut with_archive: HashSet<&'static str> = [system::ARCHIVE].into();
        assert_eq!(folder_path_for(&all, &mut with_archive), None);
    }

    #[test]
    fn user_display_name_without_delimiter() {
        let folder = RemoteFolder::new("A.B", None, Vec::new());
        assert_eq!(user_display_name(&folder), "A.B");
        let dotted = RemoteFolder::new("INBOX.Clients.Acme", Some("."), Vec::new());
        assert_eq!(user_display_name(&dotted), "Clients/Acme");
    }

    #[test]
    fn plan_folders_creates_updates_resets_and_deletes() {
        let server = vec![
            remote("INBOX", &[]),
            remote("[Gmail]/All Mail", &["\\All"]),
            remote("[Gmail]/Sent Mail", &["\\Sent"]),
            remote("Work", &[]),
            remote("Work", &[]), // duplicate path ignored
            remote("[Gmail]/Starred", &["\\Flagged"]),
        ];
        let local = vec![
            local(1, system::INBOX, Some("INBOX"), Some("inbox")),
            local(2, system::SENT, Some("Sent"), Some("sent")),
            local(3, "user:Gone", Some("Gone"), None),
            local(4, "user:Local only", None, None),
        ];
        let plan = plan_folders(&server, &local);
        assert_eq!(plan.deletes, vec![3]);
        let paths: Vec<_> = plan.upserts.iter().map(|u| u.path.as_str()).collect();
        assert_eq!(paths, vec![system::SENT, system::ARCHIVE, "user:Work"]);
        let sent = &plan.upserts[0];
        assert!(sent.reset, "Sent now points at another mailbox");
        assert_eq!(sent.remote_name, "[Gmail]/Sent Mail");
        assert_eq!(sent.role.as_deref(), Some("sent"));
        assert!(!plan.upserts[1].reset);
        assert_eq!(plan.upserts[1].role.as_deref(), Some("all"));
        assert!(!plan.is_empty());
    }

    #[test]
    fn plan_folders_prefers_archive_role_over_all_mail_regardless_of_order() {
        let server = vec![remote("All", &["\\All"]), remote("Archive", &["\\Archive"])];
        let plan = plan_folders(&server, &[]);
        assert_eq!(plan.upserts.len(), 1);
        assert_eq!(plan.upserts[0].remote_name, "Archive");
    }

    #[test]
    fn a_label_named_archive_does_not_take_the_place_of_all_mail() {
        let mut label = remote("Arquivo", &[]);
        label.role = mail_core::role_from_name("Arquivo", None);
        assert_eq!(label.role, Some(FolderRole::Archive));
        let plan = plan_folders(&[remote("[Gmail]/All Mail", &["\\All"]), label], &[]);
        let archive = plan
            .upserts
            .iter()
            .find(|upsert| upsert.path == system::ARCHIVE)
            .expect("an archive");
        assert_eq!(archive.remote_name, "[Gmail]/All Mail");
    }

    #[test]
    fn a_name_near_the_top_takes_the_system_path() {
        let named = |name: &str, role| {
            let mut folder = remote(name, &[]);
            folder.delimiter = Some("/".into());
            folder.role = Some(role);
            folder
        };
        let plan = plan_folders(
            &[
                named("Old/Sent", FolderRole::Sent),
                named("Sent", FolderRole::Sent),
                named("Old/Trash", FolderRole::Trash),
                named("INBOX/Trash", FolderRole::Trash),
            ],
            &[],
        );
        let remote_of = |path: &str| {
            plan.upserts
                .iter()
                .find(|upsert| upsert.path == path)
                .map(|upsert| upsert.remote_name.as_str())
        };
        assert_eq!(remote_of(system::SENT), Some("Sent"));
        assert_eq!(remote_of(system::TRASH), Some("INBOX/Trash"));
    }

    #[test]
    fn plan_folders_gives_the_system_path_to_the_declared_folder() {
        let server = vec![
            remote("Rascunhos", &[]),
            remote("[Gmail]/Rascunhos", &["\\Drafts"]),
        ];
        let local = vec![
            local(1, system::DRAFTS, Some("Rascunhos"), Some("drafts")),
            local(
                2,
                "user:[Gmail]/Rascunhos",
                Some("[Gmail]/Rascunhos"),
                Some("drafts"),
            ),
        ];
        let plan = plan_folders(&server, &local);
        let drafts = &plan.upserts[0];
        assert_eq!(drafts.path, system::DRAFTS);
        assert_eq!(drafts.remote_name, "[Gmail]/Rascunhos");
        assert!(drafts.reset);
        assert_eq!(plan.upserts[1].path, "user:Rascunhos");
        assert_eq!(plan.deletes, vec![2]);
    }

    #[test]
    fn plan_folders_is_empty_when_in_sync() {
        let server = vec![remote("INBOX", &[]), remote("Work", &[])];
        let local = vec![
            local(1, system::INBOX, Some("INBOX"), Some("inbox")),
            local(2, "user:Work", Some("Work"), None),
        ];
        assert!(plan_folders(&server, &local).is_empty());
        assert!(FolderPlan::default().is_empty());
    }

    #[test]
    fn sync_order_follows_roles() {
        let folders = vec![
            local(1, system::TRASH, Some("Trash"), None),
            local(2, "user:B", Some("B"), None),
            local(3, system::JUNK, Some("Junk"), None),
            local(4, system::ARCHIVE, Some("All"), None),
            local(5, system::DRAFTS, Some("Drafts"), None),
            local(6, system::SENT, Some("Sent"), None),
            local(7, system::INBOX, Some("INBOX"), None),
            local(8, "user:A", Some("A"), None),
            local(9, "user:Local", None, None),
        ];
        let ids: Vec<i64> = sync_order(&folders).iter().map(|f| f.id).collect();
        assert_eq!(ids, vec![7, 6, 5, 4, 2, 8, 3, 1]);
    }

    fn status(uid_validity: u32, modseq: Option<u64>) -> FolderStatus {
        FolderStatus {
            uid_validity,
            uid_next: Some(100),
            exists: 0,
            highest_modseq: modseq,
        }
    }

    fn state(validity: u32, modseq: Option<u64>, uids: &[u32]) -> LocalFolderState {
        LocalFolderState {
            sync: FolderSyncState {
                uid_validity: Some(validity),
                uid_next: None,
                highest_modseq: modseq,
                exists: None,
                synced_at: Some(1),
            },
            uids: uids.to_vec(),
        }
    }

    #[test]
    fn a_folder_is_unchanged_only_when_every_count_matches() {
        let remote = FolderStatus {
            uid_validity: 7,
            uid_next: Some(10),
            exists: 3,
            highest_modseq: Some(50),
        };
        let synced = LocalFolderState {
            sync: FolderSyncState {
                uid_validity: Some(7),
                uid_next: Some(10),
                highest_modseq: Some(50),
                exists: Some(3),
                synced_at: Some(1),
            },
            uids: vec![4, 6, 9],
        };
        let none = HashSet::new();
        assert!(folder_unchanged(&synced, &remote, 100, &none));
        // A window of 2 is covered by 3 stored.
        assert!(folder_unchanged(&synced, &remote, 2, &none));

        let differs = |change: fn(&mut LocalFolderState, &mut FolderStatus)| {
            let (mut local, mut remote) = (synced.clone(), remote);
            change(&mut local, &mut remote);
            !folder_unchanged(&local, &remote, 100, &HashSet::new())
        };
        assert!(differs(|l, _| l.sync.synced_at = None), "never synced");
        assert!(differs(|_, r| r.uid_validity = 8), "renumbered");
        assert!(differs(|_, r| r.uid_next = Some(11)), "mail arrived");
        assert!(differs(|_, r| r.uid_next = None), "no UIDNEXT to compare");
        assert!(differs(|_, r| r.exists = 2), "mail left");
        assert!(
            differs(|l, _| l.sync.exists = None),
            "count unknown (older checkpoint)"
        );
        assert!(
            differs(|_, r| r.highest_modseq = Some(51)),
            "a flag changed"
        );
        assert!(
            differs(|l, r| {
                l.sync.highest_modseq = None;
                r.highest_modseq = None;
            }),
            "without CONDSTORE flags can't be known unchanged"
        );
        assert!(
            differs(|l, _| l.uids.truncate(2)),
            "the window isn't all here"
        );
        assert!(
            !folder_unchanged(&synced, &remote, 100, &HashSet::from([6])),
            "queued here"
        );
    }

    #[test]
    fn plan_folder_table() {
        struct Case {
            name: &'static str,
            local: LocalFolderState,
            remote: FolderStatus,
            remote_uids: &'static [u32],
            window: u32,
            in_flight: &'static [u32],
            expected: FolderSyncPlan,
        }
        let cases = vec![
            Case {
                name: "first sync fetches newest first",
                local: LocalFolderState::default(),
                remote: status(1, Some(5)),
                remote_uids: &[1, 2, 3],
                window: 100,
                in_flight: &[],
                expected: FolderSyncPlan {
                    to_fetch: vec![3, 2, 1],
                    ..Default::default()
                },
            },
            Case {
                name: "window caps the fetch",
                local: LocalFolderState::default(),
                remote: status(1, None),
                remote_uids: &[5, 1, 9, 7],
                window: 2,
                in_flight: &[],
                expected: FolderSyncPlan {
                    to_fetch: vec![9, 7],
                    ..Default::default()
                },
            },
            Case {
                name: "window counts known messages",
                local: state(1, None, &[7]),
                remote: status(1, None),
                remote_uids: &[1, 5, 7, 9],
                window: 2,
                in_flight: &[],
                expected: FolderSyncPlan {
                    to_fetch: vec![9],
                    flags_check: vec![7],
                    ..Default::default()
                },
            },
            Case {
                name: "incremental with expunge and modseq",
                local: state(1, Some(10), &[1, 2, 3]),
                remote: status(1, Some(12)),
                remote_uids: &[1, 3, 4],
                window: 100,
                in_flight: &[],
                expected: FolderSyncPlan {
                    removed: vec![2],
                    to_fetch: vec![4],
                    flags_check: vec![1, 3],
                    flags_changed_since: Some(10),
                    ..Default::default()
                },
            },
            Case {
                name: "equal modseq skips flags",
                local: state(1, Some(10), &[1, 2]),
                remote: status(1, Some(10)),
                remote_uids: &[1, 2],
                window: 100,
                in_flight: &[],
                expected: FolderSyncPlan::default(),
            },
            Case {
                name: "lower server modseq re-reads everything",
                local: state(1, Some(10), &[1]),
                remote: status(1, Some(3)),
                remote_uids: &[1],
                window: 100,
                in_flight: &[],
                expected: FolderSyncPlan {
                    flags_check: vec![1],
                    ..Default::default()
                },
            },
            Case {
                name: "uidvalidity change resets",
                local: state(1, Some(10), &[1, 2]),
                remote: status(2, Some(10)),
                remote_uids: &[1, 2],
                window: 100,
                in_flight: &[],
                expected: FolderSyncPlan {
                    reset: true,
                    to_fetch: vec![2, 1],
                    ..Default::default()
                },
            },
            Case {
                name: "in-flight uids are neither fetched nor flag-checked",
                local: state(1, None, &[1, 2]),
                remote: status(1, None),
                remote_uids: &[1, 2, 3],
                window: 100,
                in_flight: &[2, 3],
                expected: FolderSyncPlan {
                    flags_check: vec![1],
                    ..Default::default()
                },
            },
        ];
        for case in cases {
            let in_flight: HashSet<u32> = case.in_flight.iter().copied().collect();
            let got = plan_folder(
                &case.local,
                &case.remote,
                case.remote_uids,
                case.window,
                &in_flight,
            );
            assert_eq!(got, case.expected, "{}", case.name);
        }
    }

    fn op(id: i64, action: &PendingAction) -> PendingOp {
        PendingOp {
            id,
            account_id: 1,
            kind: action.kind().into(),
            message_id: Some(id),
            payload: action.encode(),
            attempts: 0,
            last_error: None,
            created_at: 0,
        }
    }

    fn flags(folder: &str, uid: u32) -> PendingAction {
        PendingAction::Flags {
            folder: folder.into(),
            uid,
            add: MessageFlags {
                seen: true,
                ..Default::default()
            },
            remove: MessageFlags::default(),
            uid_validity: Some(3),
            message_id_hdr: Some("a@x".into()),
        }
    }

    fn mv(from: &str, uid: u32, to: &str) -> PendingAction {
        PendingAction::Move {
            from: from.into(),
            uid,
            to: to.into(),
            to_folder_id: 9,
            uid_validity: Some(3),
            message_id_hdr: None,
        }
    }

    fn del(folder: &str, uid: u32) -> PendingAction {
        PendingAction::Delete {
            folder: folder.into(),
            uid,
            uid_validity: None,
            message_id_hdr: Some("b@x".into()),
            also: Vec::new(),
        }
    }

    #[test]
    fn pending_action_round_trips_and_retargets() {
        let mut actions = vec![flags("INBOX", 4), mv("INBOX", 5, "Trash"), del("Trash", 6)];
        let kinds: Vec<_> = actions.iter().map(PendingAction::kind).collect();
        assert_eq!(kinds, vec!["flags", "move", "delete"]);
        for action in &actions {
            assert_eq!(
                PendingAction::decode(&action.encode()).as_ref(),
                Some(action)
            );
        }
        assert!(actions[1].encode().contains(r#""type":"move""#));
        assert!(
            !actions[1].encode().contains("message_id_hdr"),
            "absent fields are not written"
        );
        assert_eq!(PendingAction::decode("{}"), None);
        assert_eq!(PendingAction::decode("garbage"), None);
        let sources: Vec<_> = actions.iter().map(|a| a.source()).collect();
        assert_eq!(sources, vec![("INBOX", 4), ("INBOX", 5), ("Trash", 6)]);
        let validities: Vec<_> = actions.iter().map(|a| a.uid_validity()).collect();
        assert_eq!(validities, vec![Some(3), Some(3), None]);
        let ids: Vec<_> = actions.iter().map(|a| a.message_id_hdr()).collect();
        assert_eq!(ids, vec![Some("a@x"), None, Some("b@x")]);
        for action in &mut actions {
            action.retarget("Archive", 77, Some(8));
            assert_eq!(action.source(), ("Archive", 77));
            assert_eq!(action.uid_validity(), Some(8));
        }
        actions[0].retarget("Archive", 0, None);
        assert_eq!(actions[0].source(), ("Archive", 0));
        assert_eq!(actions[0].uid_validity(), None);
        assert_eq!(actions[0].message_id_hdr(), Some("a@x"), "kept");
        assert!(matches!(&actions[1], PendingAction::Move { to, .. } if to == "Trash"));
    }

    #[test]
    fn payloads_without_validity_or_message_id_still_decode() {
        let old = r#"{"type":"move","from":"INBOX","uid":5,"to":"Trash","to_folder_id":2}"#;
        let action = PendingAction::decode(old).unwrap();
        assert_eq!(action.source(), ("INBOX", 5));
        assert_eq!(action.uid_validity(), None);
        assert_eq!(action.message_id_hdr(), None);
        let old = r#"{"type":"flags","folder":"INBOX","uid":4,
            "add":{"seen":true,"answered":false,"flagged":false,"deleted":false,"draft":false},
            "remove":{"seen":false,"answered":false,"flagged":false,"deleted":false,"draft":false}}"#;
        assert!(PendingAction::decode(old).is_some());
        let old = r#"{"type":"delete","folder":"Trash","uid":6}"#;
        assert_eq!(PendingAction::decode(old).unwrap().source(), ("Trash", 6));
    }

    #[test]
    fn in_flight_uids_filters_by_source_folder() {
        let ops = vec![
            op(1, &mv("INBOX", 5, "Trash")),
            op(2, &del("Trash", 6)),
            PendingOp {
                payload: "not json".into(),
                ..op(3, &del("INBOX", 1))
            },
            op(4, &flags("INBOX", 0)),
        ];
        assert_eq!(in_flight_uids(&ops, "INBOX"), [5].into());
        assert_eq!(in_flight_uids(&ops, "Trash"), [6].into());
        assert!(in_flight_uids(&ops, "Other").is_empty());

        // A Gmail delete keeps the copies it takes with it out of syncs too.
        let mut gmail = del("[Gmail]/All Mail", 4);
        if let PendingAction::Delete { also, .. } = &mut gmail {
            also.extend([("INBOX".to_string(), 7), ("Work".to_string(), 8)]);
        }
        let ops = vec![op(1, &gmail)];
        assert_eq!(in_flight_uids(&ops, "INBOX"), [7].into());
        assert_eq!(in_flight_uids(&ops, "Work"), [8].into());
        assert_eq!(PendingAction::decode(&gmail.encode()), Some(gmail.clone()));
        // ...and follows a rename of them.
        let mut renamed = gmail;
        assert!(renamed.follow_rename("Work", "Job", "/"));
        assert!(
            matches!(&renamed, PendingAction::Delete { also, .. } if also[1].0 == "Job"),
            "{renamed:?}"
        );
    }

    #[test]
    fn messages_with_pending_flags_ignores_moves_and_garbage() {
        let mut moved = op(2, &mv("INBOX", 5, "Trash"));
        moved.message_id = Some(20);
        let mut unknown = op(3, &flags("INBOX", 1));
        unknown.message_id = None;
        let ops = vec![
            op(1, &flags("INBOX", 0)),
            moved,
            unknown,
            PendingOp {
                payload: "not json".into(),
                ..op(4, &flags("INBOX", 1))
            },
        ];
        assert_eq!(messages_with_pending_flags(&ops), [1].into());
    }

    #[test]
    fn only_new_arrivals_in_a_synced_junk_teach_who_is_spam() {
        let synced = FolderSyncState {
            synced_at: Some(1),
            ..Default::default()
        };
        assert!(learns_junk_senders(system::JUNK, &synced, false));
        assert!(!learns_junk_senders(system::INBOX, &synced, false));
        assert!(!learns_junk_senders(system::JUNK, &synced, true), "reset");
        assert!(!learns_junk_senders(
            system::JUNK,
            &FolderSyncState::default(),
            false
        ));
    }

    #[test]
    fn new_arrivals_include_gmail_merges_above_the_old_uidnext() {
        assert!(is_new_arrival(true, None, 1, Some(100)), "new row");
        assert!(
            is_new_arrival(false, Some(9), 100, Some(100)),
            "other label first"
        );
        assert!(!is_new_arrival(false, Some(9), 99, Some(100)), "older mail");
        assert!(!is_new_arrival(false, Some(9), 100, None), "no checkpoint");
        assert!(
            !is_new_arrival(false, None, 100, Some(100)),
            "plain IMAP move"
        );
    }

    #[test]
    fn announce_rules() {
        let synced = FolderSyncState {
            synced_at: Some(5),
            ..Default::default()
        };
        assert!(should_announce(system::INBOX, &synced, false));
        assert!(!should_announce(system::INBOX, &synced, true));
        assert!(!should_announce(
            system::INBOX,
            &FolderSyncState::default(),
            false
        ));
        assert!(!should_announce(system::SENT, &synced, false));

        let mut message = NewRemoteMessage {
            sender: "Ann".into(),
            sender_email: "ann@x.test".into(),
            subject: "Hi".into(),
            unread: true,
            ..Default::default()
        };
        assert_eq!(
            notice_for_new(7, &message, true, true),
            Some(NewMailNotice {
                message_id: 7,
                sender: "Ann".into(),
                sender_email: "ann@x.test".into(),
                subject: "Hi".into()
            })
        );
        assert_eq!(notice_for_new(7, &message, false, true), None);
        assert_eq!(notice_for_new(7, &message, true, false), None);
        message.unread = false;
        assert_eq!(notice_for_new(7, &message, true, true), None);
    }

    const HEADER: &[u8] = b"From: \"Ann Example\" <ann@example.com>\r\n\
To: bob@example.org, \"Doe, John\" <john@example.org>\r\n\
Cc: carol@example.net\r\n\
Reply-To: replies@example.com\r\n\
Subject: Lunch?\r\n\
Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
Message-ID: <me@example.com>\r\n\
In-Reply-To: <parent@example.com>\r\n\
References: <root@example.com> <parent@example.com>\r\n\
Content-Type: multipart/mixed;\r\n boundary=\"x\"\r\n\r\n";

    #[test]
    fn new_remote_message_maps_headers_and_flags() {
        let header = RemoteHeader {
            uid: 3,
            flags: MessageFlags {
                seen: false,
                flagged: true,
                answered: true,
                ..Default::default()
            },
            size: 1234,
            gm_msgid: Some(99),
            header: HEADER.to_vec(),
            ..Default::default()
        };
        let parsed = parse_message(HEADER).unwrap();
        let message = new_remote_message(&header, &parsed);
        assert_eq!(message.sender, "Ann Example");
        assert_eq!(message.sender_email, "ann@example.com");
        assert_eq!(message.subject, "Lunch?");
        assert_eq!(
            message.to_addrs,
            "bob@example.org, \"Doe, John\" <john@example.org>"
        );
        assert_eq!(message.cc_addrs, "carol@example.net");
        assert_eq!(message.reply_to, "replies@example.com");
        assert_eq!(message.message_id_hdr.as_deref(), Some("me@example.com"));
        assert_eq!(message.in_reply_to.as_deref(), Some("parent@example.com"));
        assert_eq!(
            message.references_hdr,
            "root@example.com\nparent@example.com\n"
        );
        assert_eq!(message.thread_id.as_deref(), Some("root@example.com"));
        assert_eq!(message.date_ts, 1_700_000_000);
        assert_eq!(message.received_at, "2023-11-14 22:13");
        assert!(message.unread && message.starred && message.answered);
        assert!(message.has_attachment, "multipart/mixed sniff");
        assert_eq!(message.size, 1234);
        assert_eq!(message.gm_msgid, Some(99));
        assert!(message.preview.is_empty() && message.plain_text.is_empty());

        let gmail = RemoteHeader {
            gm_thrid: Some(42),
            has_attachments: Some(false),
            flags: MessageFlags {
                seen: true,
                ..Default::default()
            },
            ..header
        };
        let message = new_remote_message(&gmail, &parsed);
        assert_eq!(message.thread_id.as_deref(), Some("gm:42"));
        assert!(!message.has_attachment, "BODYSTRUCTURE wins over the sniff");
        assert!(!message.unread);
    }

    #[test]
    fn new_remote_message_tolerates_missing_headers() {
        let parsed = ParsedMessage {
            sender: Some(Address::new(None::<String>, "list@x.org")),
            ..Default::default()
        };
        let message = new_remote_message(&RemoteHeader::default(), &parsed);
        assert_eq!(message.sender, "list@x.org");
        assert_eq!(message.date_ts, 0);
        assert_eq!(message.received_at, "");
        assert_eq!(message.thread_id, None);
        assert!(!message.has_attachment);
        let empty = new_remote_message(&RemoteHeader::default(), &ParsedMessage::default());
        assert_eq!(
            (empty.sender.as_str(), empty.sender_email.as_str()),
            ("", "")
        );
    }

    #[test]
    fn multipart_mixed_sniff() {
        assert!(is_multipart_mixed(
            b"Content-Type: Multipart/Mixed; b=1\r\n"
        ));
        assert!(is_multipart_mixed(b"content-type:\n multipart/mixed\n"));
        assert!(!is_multipart_mixed(
            b"Content-Type: multipart/alternative\r\n"
        ));
        assert!(!is_multipart_mixed(b"X-Content-Type: multipart/mixed\r\n"));
        assert!(!is_multipart_mixed(b""));
    }

    #[test]
    fn received_at_and_civil_dates() {
        assert_eq!(received_at(0), "");
        assert_eq!(received_at(1), "1970-01-01 00:00");
        assert_eq!(received_at(951_782_400), "2000-02-29 00:00");
        assert_eq!(received_at(1_709_210_096), "2024-02-29 12:34");
        assert_eq!(received_at(-86_400), "1969-12-31 00:00");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-719_468), (0, 3, 1));
    }
}
