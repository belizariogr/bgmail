# crates/mail_sync/src/ — Source API

## Purpose

Source of the `mail_sync` crate: engine handle, worker/IDLE threads, pure
sync planner, body conversion, optimistic actions, events and commands.

## Ownership

- Owns: every module under `crates/mail_sync/src/`.
- Does not own: crate-level dependency/threading policy (parent
  `.dox/crates/mail_sync/AGENTS.md`).

## Local Contracts

- Every function/method is listed under **API Catalog** with purpose and
  behavior; update the entry with any signature/semantic change.
- `plan` and `body` stay pure (no I/O, no threads); `actions` only touch the
  given `Database`; network and threads live in `worker` / `engine`.
- `rusqlite::Result` is the error type of `actions` (storage's API).

## Work Guidance

- Prefer adding planner functions + table tests over logic inside `Worker`.
- End-to-end tests share the `Harness` in `tests.rs`.

## Verification

- `cargo test -p mail_sync`

## Child DOX Index

_(none — modules are files; their APIs are cataloged below.)_

## API Catalog

### `src/lib.rs`

- `#![forbid(unsafe_code)]`; modules `actions`, `body`, `plan` (pub), `engine`, `events`, `worker` (private), `tests` (`cfg(test)`). Re-exports `ActionOutcome`, `body_content`, `BodyContent`, `Engine`, `EngineOptions`, `STOP_TIMEOUT`, `AccountStatus`, `Command`, `NewMailNotice`, `SyncEvent`, `PendingAction`. No functions.

### `src/events.rs`

_(Types only, all `Clone + Debug + PartialEq + Eq`.)_

- **enum `AccountStatus`**: `Connecting`; `Syncing { folder: String, done: u32, total: u32 }` (folder = display name or storage path; header-fetch progress); `Idle { last_sync: i64 }` (unix s, 0 before the first full cycle); `Offline { error, retry_in_secs }`; `AuthFailed { error }` (the server's own words, without the kind: the app shows them); `Error { error }`.
- **struct `NewMailNotice`**: `message_id` (storage id), `sender`, `sender_email` (for muted senders), `subject`.
- **enum `SyncEvent`**: `Status { account_id, status }`, `MailboxChanged { account_id }`, `FoldersChanged { account_id }`, `FoldersSynced { account_id }` (background worker done with a pass or a folder), `NewMail { account_id, messages: Vec<NewMailNotice> }`, `BodyReady { message_id }`, `BodyFailed { message_id, error }`, `Sent { account_id, outbox_id }`, `SendFailed { account_id, outbox_id, error, permanent }`, `SentCopyFailed { account_id, outbox_id, error }` (delivered, but the engine gave up on the Sent copy; the row is gone).
- **enum `Command`** (`Copy`, `Hash`): `SyncNow`, `SyncFolder(folder_id)` (Inbox on the main worker; other folders handed to the background one, ahead of its pass; sent by the UI for an opened folder), `FetchBody(message_id)`, `ProcessQueue`, `Reconnect`, `Shutdown`.

### `src/engine.rs`

#### Types / constants

- **const `STOP_TIMEOUT`**: 1 s — max wait for threads in `stop_account` / `shutdown`.
- **struct `EngineOptions`** (`Clone`, `Eq`): `poll_interval` (5 min), `idle_timeout` (9 min: under Gmail's and routers' drops of quiet connections; zero disables IDLE), `body_prefetch_inbox` (30), `body_prefetch` (10, other folders), `max_body_size` (10 MiB, Inbox; larger bodies only on demand), `max_body_size_other` (512 KiB, every other folder: their prefetch runs behind the Inbox on the same link), `retry_base` (1 s), `retry_max` (5 min), `self_sent_checks` (3 s, 10 s), `send_retry_delays: Vec<Duration>` (outbox back-off by failure count; 1 m, 5 m, 15 m, 1 h, last repeats).
- **struct `Engine`**: db path, event sender, options, `Mutex<HashMap<account_id, AccountWorker>>`, `account_locks: Mutex<HashMap<account_id, Arc<Mutex<()>>>>` (lives as long as the engine).
- Private **struct `AccountWorker`**: command `Sender`, `CancelToken`, worker `JoinHandle`.

#### Functions / methods

- **`EngineOptions::default`** — the defaults above.
- **`Engine::new`** (pub) — `pub fn new(db_path: PathBuf, events: async_channel::Sender<SyncEvent>, options: EngineOptions) -> Self`: no threads yet.
- **`Engine::accounts`** (private) — poison-tolerant lock of the worker map.
- **`Engine::account_lock`** (pub(crate)) — `fn account_lock(&self, account_id: i64) -> Arc<Mutex<()>>`: get-or-create the account's handover lock (same `Arc` for every call with that id).
- **`Engine::start_account`** (pub) — `pub fn start_account(&self, account_id: i64, connector: Arc<dyn MailConnector>)`: stops a running worker for the id (≤ `STOP_TIMEOUT`, stragglers detached), creates channel + token, spawns `bgmail-sync-{id}` running `run_worker` (`Role::Main`) with the account lock and a fresh `PurgeGate` (starts with `SyncNow`; starts its background worker itself). A detached predecessor keeps the lock until its blocking call returns, so the two never replay ops / send concurrently.
- **`Engine::stop_account`** (pub) — `pub fn stop_account(&self, account_id: i64) -> bool`: removes and stops the worker via `stop_workers`; `false` if not running.
- **`Engine::send`** (pub) — `pub fn send(&self, account_id: i64, command: Command) -> bool`: `false` for unknown accounts or a dead channel.
- **`Engine::sync_all`** (pub) — `SyncNow` to every worker.
- **`Engine::is_running`** (pub) — `pub fn is_running(&self, account_id: i64) -> bool`: registered and thread not finished.
- **`Engine::shutdown`** (pub) — drains the map and stops all workers with one shared deadline.
- **`Drop for Engine`** (`drop`) — `shutdown()`.
- **`stop_workers`** (private) — `fn stop_workers(workers: Vec<AccountWorker>)`: cancels every token and sends `Shutdown` first, then `join_until(now + STOP_TIMEOUT)` each.
- **`join_until`** (private) — `fn join_until(thread: JoinHandle<()>, deadline: Instant) -> bool`: polls `is_finished` every 2 ms; joins (`true`) or detaches at the deadline (`false`).
- Tests: `default_options_match_the_design`, `account_locks_are_shared_per_account`, `join_until_detaches_stuck_threads`.

### `src/plan.rs`

#### Types

- **struct `FolderUpsert`**: `path`, `display_name` (empty for system), `remote_name`, `role` (`FolderRole::as_str`), `reset` (existing local folder at `path` pointed at another mailbox).
- **struct `FolderPlan`**: `upserts` (new/changed only), `deletes` (folder ids).
- **struct `LocalFolderState`**: `sync: FolderSyncState`, `uids` with stored locations.
- **struct `FolderSyncPlan`**: `reset`, `removed`, `to_fetch` (newest first), `flags_check`, `flags_changed_since`.
- **enum `PendingAction`** (serde, internally tagged `"type"`, lowercase): `Flags { folder, uid, add: MessageFlags, remove: MessageFlags, uid_validity, message_id_hdr }`, `Move { from, uid, to, to_folder_id, uid_validity, message_id_hdr }`, `Delete { folder, uid, uid_validity, message_id_hdr, also }` — folder names are server names; `uid_validity: Option<u32>` (source folder's UIDVALIDITY when `uid` was recorded) and `message_id_hdr: Option<String>` are `#[serde(default, skip_serializing_if = "Option::is_none")]` (older payloads decode); `uid == 0` = unresolved (find by Message-ID). `Delete::also: Vec<(String, u32)>` (`serde(default)`, skipped when empty): the other copies a Gmail delete takes with it (its labels), kept out of syncs while it waits and followed by `follow_rename`.

#### Functions / methods

- **`folder_path_for`** (pub) — `pub fn folder_path_for(remote: &RemoteFolder, used_system_paths: &mut HashSet<&'static str>) -> Option<(String, String)>`: non-selectable / `Flagged` / `Important` → `None`; Inbox/Sent/Drafts/Trash/Junk/Archive/All → system path (`All` → `sys:archive`) with empty display when the path was still free (records it); a taken path → user folder, except `All` → `None`; other roles → `(user_folder_path(name), name)` with `name = user_display_name`.
- **`user_display_name`** (private) — segments split by the delimiter, each `decode_imap_utf7`, a leading `INBOX` segment dropped when nested, joined with `/`.
- **`FolderPlan::is_empty`** (pub) — no upserts and no deletes.
- **`plan_folders`** (pub) — `pub fn plan_folders(remote: &[RemoteFolder], local: &[Folder]) -> FolderPlan`: offers folders with a SPECIAL-USE attribute before name-only matches (so `[Gmail]/Rascunhos` gets `sys:drafts` over a label `Rascunhos`) with `All`-role folders last among those (so `\Archive` wins, and `\All` beats a label named Archive), then by depth without a leading `INBOX` (so `Sent` beats `Old/Sent`), maps via `folder_path_for`, skips duplicate user paths, emits upserts only when display/remote name/role differ from the local row (`reset` when the remote name changed), deletes local folders with a `remote_name` whose path was not planned; local-only folders untouched.
- **`sync_rank`** (private) — inbox 0, sent 1, drafts 2, archive 3, user 4, junk 5, trash 6.
- **`sync_order`** (pub) — `pub fn sync_order(folders: &[Folder]) -> Vec<Folder>`: server-backed folders sorted by `(sync_rank, id)`.
- **`folder_unchanged`** (pub) — `(local, remote, window, in_flight) -> bool`: synced before, same UIDVALIDITY, UIDNEXT (both present) and EXISTS, same HIGHESTMODSEQ with CONDSTORE only, nothing in flight in the folder, stored UIDs ≥ min(EXISTS, window). Then the sync stops at its SELECT (empty plan). Test `a_folder_is_unchanged_only_when_every_count_matches`.
- **`plan_folder`** (pub) — `pub fn plan_folder(local: &LocalFolderState, remote: &FolderStatus, remote_uids: &[u32], window: u32, in_flight: &HashSet<u32>) -> FolderSyncPlan`: `reset` when stored UIDVALIDITY differs (then nothing local is known); `removed` = known − server (sorted); `to_fetch` = newest `window` server UIDs − known − in-flight, descending; `flags_check` = known ∩ server − in-flight; empty when both modseqs are equal or on reset; `flags_changed_since = Some(local)` only when local < server modseq (a lower server modseq re-reads everything).
- **`PendingAction::kind`** (pub) — `"flags"` / `"move"` / `"delete"` (`pending_ops.kind`).
- **`PendingAction::encode`** (pub) — JSON payload.
- **`PendingAction::decode`** (pub) — `Option<Self>`; `None` for anything else.
- **`PendingAction::source`** (pub) — `(folder, uid)` acted on (`Move` → `from`; `uid` 0 = unresolved).
- **`PendingAction::uid_validity`** (pub) — recorded UIDVALIDITY of the source folder.
- **`PendingAction::message_id_hdr`** (pub) — recorded Message-ID header.
- **`PendingAction::also`** (pub) — a Delete's `also` copies; empty for the rest.
- **`PendingAction::retarget`** (pub) — `(folder, new_uid, new_validity: Option<u32>)`: rewrites the source and its UIDVALIDITY (`Move` keeps `to`; Message-ID kept); `0` / `None` = unresolved.
- **`in_flight_uids`** (pub) — `pub fn in_flight_uids(ops: &[PendingOp], folder_remote_name: &str) -> HashSet<u32>`: sources of decodable ops in that folder, and a `Delete`'s `also` copies (unresolved `uid` 0 excluded).
- **`messages_with_pending_flags`** (pub) — `pub fn messages_with_pending_flags(ops: &[PendingOp]) -> HashSet<i64>`: storage ids of messages with a decodable queued `Flags` op (sync must not overwrite their flags).
- **`should_announce`** (pub) — `pub fn should_announce(folder_path: &str, before: &FolderSyncState, reset: bool) -> bool`: `sys:inbox`, already synced once, no reset.
- **`learns_junk_senders`** (pub) — same signature: `sys:junk`, already synced once, no reset; the senders of its new arrivals get muted.
- **`is_new_arrival`** (pub) — `pub fn is_new_arrival(created: bool, gm_msgid: Option<u64>, uid: u32, uid_next_before: Option<u32>) -> bool`: a new row, or a Gmail merge whose UID is at or above the folder's previous UIDNEXT (the message was first met under another label).
- **`notice_for_new`** (pub) — `pub fn notice_for_new(message_id: i64, message: &NewRemoteMessage, arrived: bool, announce: bool) -> Option<NewMailNotice>`: only when arrived ∧ announce ∧ unread.
- **`new_remote_message`** (pub) — `pub fn new_remote_message(header: &RemoteHeader, parsed: &ParsedMessage) -> NewRemoteMessage`: sender = From (else Sender) label/email; subject; to/cc/reply-to via `format_address_list`; ids without brackets; references space-joined; `thread_id` = `gm:<X-GM-THRID>` else `thread_key`; `date_ts` (0 when missing) + `received_at`; flags → unread/starred/answered; `has_attachment` = BODYSTRUCTURE hint else `is_multipart_mixed`; size; `gm_msgid`; preview/plain text empty.
- **`is_multipart_mixed`** (private) — unfolds header lines, true when a `Content-Type:` line starts with `multipart/mixed` (case-insensitive).
- **`received_at`** (pub) — `pub fn received_at(date_ts: i64) -> String`: UTC `YYYY-MM-DD HH:MM`; empty for 0.
- **`civil_from_days`** (private) — days since epoch → `(year, month, day)` (Hinnant), negative days supported.
- Tests: `folder_path_for_maps_roles_and_user_folders` (table), `first_folder_of_a_role_wins_and_all_mail_needs_free_archive`, `user_display_name_without_delimiter`, `plan_folders_creates_updates_resets_and_deletes`, `plan_folders_prefers_archive_role_over_all_mail_regardless_of_order`, `plan_folders_is_empty_when_in_sync`, `sync_order_follows_roles`, `plan_folder_table` (first sync, window, window with known, expunge+modseq, equal modseq, lower modseq, UIDVALIDITY reset, in-flight), `pending_action_round_trips_and_retargets`, `payloads_without_validity_or_message_id_still_decode`, `in_flight_uids_filters_by_source_folder` (incl. a Gmail delete's `also` copies and their rename), `messages_with_pending_flags_ignores_moves_and_garbage`, `announce_rules`, `new_remote_message_maps_headers_and_flags`, `new_remote_message_tolerates_missing_headers`, `multipart_mixed_sniff`, `received_at_and_civil_dates`; helpers `remote`, `local`, `status`, `state`, `op`, `flags`, `mv`, `del`.

### `src/body.rs`

- **const `MAX_INLINE_BYTES`**: 5 MiB of images inlined per body. **const `PREVIEW_CHARS`**: 200.
- **struct `BodyContent`**: `content`, `format` (`"html"`/`"text"`), `plain_text` (`\n` endings), `preview`, `attachments: Vec<storage::NewAttachment>`.
- **`body_content_within`** (pub) — `pub fn body_content_within(raw: &[u8], limit: usize) -> Option<BodyContent>`: `None` for a body over `limit`, attachments apart, else as `body_content`.
- **`body_content`** (pub) — `pub fn body_content(raw: &[u8]) -> BodyContent`: an image whose `cid:` stayed in the stored body (over the embedding budget) is listed as an attachment; `parse_message`; HTML preferred (with `cid:` images inlined via `inline_images` + `inline_cid_images` when the HTML mentions `cid:`), plain text from the text part or `html_to_text`; text-only → content = text (`\n`); nothing parseable → empty text. Attachments mapped from `AttachmentInfo` (part index, filename, mime, size, content id, inline).
- **`contacts`** (private module): `contacts_in`, `record_message`, `backfill`: fills the contact catalog from synced mail. `contacts_in(own, ..)`: the sender with their name, or for the user's own mail (`own` = `is_own_address`, aliases included) its To/Cc minus own addresses. `record_message(db, account, folder_path, message)`: nothing for Junk; the user's own mail outside Drafts and Trash (mail that went out) → `record_written_to`, the rest → `record_contacts`. `backfill` runs once per account (meta `contacts_backfilled_v2_{id}`; v2 added the written-to) with the same rules (`ContactSource::unsent`), each address once per kind (`Seen`: written, received, named).
- **`repair_stale_previews`** (pub) — `pub fn repair_stale_previews(db: &Database, account_id: i64) -> rusqlite::Result<()>`: re-derives plain text and preview of downloaded messages whose preview still looks like markup; run off the UI thread when a worker starts. Once per account (`previews_repaired_<id>`), as the query also takes text that merely has `&` and `;`.
- **`preview_text`** (pub) — `pub fn preview_text(plain: &str, max_chars: usize) -> String`: whitespace collapsed, first `max_chars` chars.
- **`inline_cid_images`** (pub) — `pub fn inline_cid_images(html: &str, images: &[(String, String, Vec<u8>)], max_bytes: usize) -> String`: replaces `cid:` URLs that follow `=` (optionally quoted) or `url(` with `data:<mime>;base64,…` for matching (case-insensitive, `%XX`-decoded) content ids while the byte budget lasts; everything else verbatim.
- **`percent_decode`** (private) — `%XX` decoding, invalid escapes kept.
- **`base64_encode`** (private) — RFC 4648 with padding.
- Tests: `html_preferred_with_text_part_as_plain`, `html_only_inlines_cid_images_and_derives_plain_text`, `text_only_and_attachments`, `unparseable_body_is_empty_text`, `preview_collapses_and_truncates`, `inline_cid_images_variants_and_budget`, `percent_decode_handles_escapes`, `base64_matches_rfc4648_vectors`.

### `src/actions.rs`

All take the UI's `&storage::Database`, return `rusqlite::Result<ActionOutcome>`; unknown messages → `ActionOutcome::default()`; `local` accounts only change locally. Server ops are queued **before** the local write and record the source folder's UIDVALIDITY (`folder_sync_state`) and the message's Message-ID. Rewrites/cancels of queued ops are compare-and-swap; losing a race restarts the whole decision.

- **const `CAS_ROUNDS`** (private): 8 rounds before `with_cas_retry` gives up retrying.
- **struct `ActionOutcome`** (pub, `Copy`, `Default`): `changed` (reload the list), `needs_sync` (send `Command::ProcessQueue`). Private const `LOCAL` = changed only.
- Private **struct `QueuedMove`**: op `id`, `kind`, `payload` as read (CAS key) + decoded `action`.
- **`context`** (private) — `(MessageDetail, Account)` or `None`.
- **`is_local`** (private) — provider `local`.
- **`pending_moves`** (private) — `QueuedMove`s (Move ops) of the message, oldest first.
- **`unresolved_folder`** (private) — `(db, account_id, message) -> Option<String>`: server name of the message's first primary folder, for a message with neither a location nor a queued move (a move without COPYUID, until a sync re-attaches it); ops go there with UID 0 and `resolve_uid` finds it by Message-ID. `None` without a Message-ID.
- **`flags_target`** (private) — `(db, account_id, message: &MessageDetail)` → `(folder, uid, uid_validity)`: first location with a server name (validity from its folder checkpoint), else the source of the last queued move (in-flight message), else `unresolved_folder` with UID 0, else `None`.
- **`enqueue_flags`** (private) — `(db, account_id, message: &MessageDetail, add, remove) -> bool`: queues `Flags` at `flags_target` with the message's Message-ID, read and enqueue in one transaction (`Database::atomically`) so a move finishing in between can't leave the op on the expunged source; whether queued.
- **`flag_change`** (private) — `(mask, set) -> (add, remove)`.
- **`set_read`** (pub) — `pub fn set_read(db, message_id, read: bool)`: no-op when already in that state; queues `\Seen` add/remove for one location; `set_message_unread`.
- **`set_starred`** (pub) — `pub fn set_starred(db, message_id, starred: bool)`: same with `\Flagged`; `toggle_message_starred` (membership follows).
- **`primary_folders`** (private) — csv paths except `sys:flagged`.
- **`with_cas_retry`** (private) — runs a round closure (`Ok(None)` = lost a CAS race) up to `CAS_ROUNDS` times; if the last round still loses, returns `changed + needs_sync`.
- **`move_to_folder`** (pub) — `pub fn move_to_folder(db, message_id, target_path: &str)`: `with_cas_retry(move_to_folder_round)`, then `junk::learn_from_move(.., undo = false)` (filters moving to Junk mute too).
- **`move_to_folder_round`** (private) — no-op for forbidden targets (`sys:sent`/`drafts`/`flagged`) or when already only there; local → `move_message_to_folder`. Server accounts: target must be an account folder with `remote_name` (else no-op); queued moves of the message are re-pointed at the target with `update_op_if_unchanged` (a move whose source is the target is cancelled with `complete_op_if_unchanged` and its location re-attached unless unresolved); any CAS loss → `None`; each location outside the target gets a queued `Move` (with validity + Message-ID) and `detach_location`, except `role = all` locations when the target is not Trash/Junk and another location moves; finally the local primary-folder move.
- **`archive`** (pub): `archive_keeping_labels` (private) for a labeled message of an All Mail account, else `move_to_folder`. **`archive`** / **`junk`** (pub) — `move_to_folder` to `sys:archive` / `sys:junk` (Gmail All Mail is mapped to `sys:archive`).
- **`trash`** (pub) — in Trash → `delete_permanently`; else `move_to_folder(sys:trash)`.
- **`restore_from_trash`** (pub) — only from Trash: `move_to_folder(sys:inbox)`.
- **`delete_permanently`** (pub) — from any folder (Thunderbird's Shift+Delete), not only the Trash. A message in Drafts (outside the Trash) goes through `drafts::discard_draft` (its queued save and server copies with it); else `with_cas_retry(delete_permanently_round)`.
- **`delete_permanently_round`** (private) — server accounts: location-less (in flight) → queued moves rewritten (CAS) into `Delete` at their source, keeping validity/Message-ID (a retried round finds deletes, not moves: idempotent); `Delete` per location — on Gmail (`folders_are_labels`) only the one `gmail_delete_location` picks; then `delete_message`. `changed` = row deleted. The queue only ever holds `Delete`s, so a selection's deletes batch; Gmail's way through the Trash is the worker's (`delete_for_good`).
- **`gmail_delete_location(db, account_id, locations)`** (private) — `(chosen, also)`: the one location a Gmail message is deleted from — Trash or Spam (deleted in place), else All Mail (so a selection's deletes share a folder and batch), else the first — and the other copies as `Delete::also`; deleting at every label would act on copies the first delete already took.
- Tests (fixture `fixture(provider)` with INBOX/Archive (Gmail: `[Gmail]/All Mail`, role `all`)/Trash/Junk/Work, every server folder at UIDVALIDITY 7, + local-only folder; helpers `message`, `ops`, `csv`, `seen`): `set_read_queues_one_flags_op`, `set_starred_queues_flagged_and_updates_membership`, `local_accounts_change_locally_only`, `move_detaches_source_and_queues_move`, `moving_an_in_flight_message_retargets_its_moves`, `gmail_keeps_all_mail_unless_trashing`, `archive_only_message_moves_out_of_all_mail`, `trash_junk_restore_and_delete`, `gmail_deletes_in_its_trash_when_the_message_is_there`, `delete_permanently_outside_the_trash_deletes_where_the_message_is`, `gmail_deletes_from_one_location`, `a_message_in_flight_is_deleted_where_its_move_starts` (IMAP and Gmail; a second call queues nothing), `deleting_a_folder_queues_one_op_and_needs_a_trash_up_front_unless_gmail` (one `FolderAction::Delete` op; without a Trash IMAP queues nothing, Gmail still queues), `deleting_a_draft_for_good_discards_it`, `move_retries_when_the_worker_changed_the_queued_op`, `stale_op_rewrite_restarts_the_round`, `helpers`.

### `src/worker.rs`

#### Constants / types

- **const `HEADER_BATCH`** 100, **`FLAG_BATCH`** 500, **`MAX_OP_ATTEMPTS`** 3, **`MAX_SEND_ATTEMPTS`** 3 (permanent rejections before `failed`), **`MAX_APPEND_DEFERRALS`** 5 (Sent-copy APPEND failures before giving the copy up), **`SEND_LEASE`** 10 min (stale `sending` → `maybe_sent`) (pub(crate)); private `MAX_WAIT` 1 h (longest single wait), `SLEEP_STEP` 20 ms, `HANDOVER_RETRY` 2 s (retry while another worker holds the account lock), `RETARGET_ROUNDS` 4.
- **struct `Backoff`** (pub(crate)): `base`, `max`, `attempt`.
- **enum `Abort`** (pub(crate)): `Remote(RemoteError)`, `Db(rusqlite::Error)`, `Shutdown`; `From` both errors.
- **enum `Role`** (pub(crate)): `Main` (queue, outbox, folder list, Inbox, bodies, searches; the only one emitting `Status`) / `Background` (every other server folder).
- **struct `PurgeGate`** (pub(crate), `Default`: no sync recorded): `queue_runs`, `main_synced`, `background_synced` atomics. **`queue_ran`** bumps the replay counter; **`run`** reads it; **`synced(role, run)`** records that `role` synced its folders from `run` and returns whether both did since the queue last ran (the second to finish purges).
- **struct `WorkerSetup`** (pub(crate)): `role`, account id, db path, connector, events, options, cancel token, command receiver, `poke` sender (for IDLE), `account_lock: Arc<Mutex<()>>` (from `Engine::account_lock`), `purge_gate: Arc<PurgeGate>` (new per `start_account`, shared with the background worker).
- Private **struct `Background`**: the main worker's handle (command `Sender`, `JoinHandle`).
- **struct `IdleSetup`** (pub(crate)): connector, token, poke, inbox folder id + server name, timeout, shared `unsupported` flag, shared `nudge` (the worker's `idle_nudge`), own `Backoff`.
- Private **struct `Worker`**: setup fields + `remote`, coalescing `queue`, `backoff`, `retry_at`, `auth_failed`, `next_poll`, `last_sync`, `window`, IDLE `JoinHandle`, `idle_unsupported`, `background: Option<Background>` (main), `folder_in_progress` / `synced_in_pass` / `serving_request` (background), `shutdown`, `account_lock`, `purge_gate`, `outbox_wake: Option<Instant>` (earliest backed-off outbox row).

#### Free functions

- **`unix_now`** — unix seconds (0 before epoch).
- **`Backoff::new`** / **`next_delay`** (`base·2^attempt`, capped, attempt grows) / **`reset`**.
- **`is_connection_error`** — Auth, Network, Tls, Cancelled.
- **`emit`** — `try_send`, ignoring full/closed channels.
- **`enqueue_command`** — `(queue, command) -> bool`: coalescing rules (Shutdown → `true`, not queued; `FetchBody` after earlier body requests, deduped; `SyncNow` drops queued `SyncFolder`/`ProcessQueue`, deduped; those two skipped when `SyncNow` queued; `Reconnect` deduped).
- **`idle_pause`** — waits out the IDLE thread's next back-off delay in ≤20 ms steps; a set `nudge` (taken) ends it early and resets the back-off; `false` when cancelled.
- **`run_worker`** — opens the database (error → `Status Error`, exit); main role: `repair_stale_previews` + `contacts::backfill`; runs `Worker`.
- **`run_idle`** — loop: connect (Auth → exit; other errors → back-off sleep, retry), then `idle(inbox, timeout, cancel)` (back-off waits through `idle_pause`): `Changed` → send `SyncFolder(inbox)` (closed channel → exit), `Timeout` → again, `Stopped` → exit, `Unsupported` → set flag, logout, exit, Auth → exit, other errors → back-off and reconnect.

#### `Worker` methods (private)

- **`new`**; **`emit`** / **`status`** (background: only logs `Error`/`Offline`, emits nothing) / **`mailbox_changed`** / **`idle_status`** (`Idle { last_sync }`) — event helpers.
- **`run`** — refuses missing/`local` accounts (`Status Error`); main queues `SyncNow` (the background waits for the main one's); loop: `drain_channel`, pop or `wait`, `execute`, until shutdown/cancel; then `finish`.
- **`drain_channel`** — non-blocking receive through `accept`; disconnect/`Shutdown` → shutdown.
- **`accept`** — `enqueue_command`, except on the main worker a `SyncFolder` of a background folder, handed over at once (`delegate`).
- **`wait`** — `recv_timeout` until the retry deadline (offline / handover), `next_poll` (main, online) or `MAX_WAIT` (auth failed; background without a retry), or earlier `outbox_wake` / `inbox_checks` (not while auth failed); retry/poll expiry yields `SyncNow` (poll: main only), `outbox_wake` expiry `ProcessQueue`, a due inbox check `SyncFolder(inbox)`.
- **`execute`** — background → `execute_in_background`. `SyncNow` (clears auth failure) / `Reconnect` (**`reconnect_now`**: clears back-off, retry and auth failure, drops the connection; sets `idle_nudge`; `cycle_command = Reconnect` for the cycle) → `full_cycle` and re-arm the poll timer; a `SyncNow` on a connection open before it → `once_more_if_dropped`; `SyncFolder` / `ProcessQueue` ignored while auth failed; `FetchBody` → `fetch_body_command` (+ `Idle` if it had to connect); errors → `on_remote_error` / `Status Error` / shutdown.
- **`on_remote_error`** — cancelled → shutdown; drops connection; Auth → `AuthFailed { error: message }` (no retry); other connection errors → `Offline` + `retry_at = now + backoff`; else `Status Error`.
- **`disconnect`** — drops the remote (logout unless cancelled when asked).
- **`finish`** — logout, cancel the token (stops IDLE and background), `Shutdown` to the background worker, wait ≤500 ms (shared) for both threads.
- **`ensure_connected`** — `Connecting` + `connector.connect`; resets back-off/retry on success.
- **`rm`** — the live remote or a Network error.
- **`check_interrupts`** — cancel/`Shutdown` → `Abort::Shutdown`; drains the channel and serves queued `FetchBody` immediately.
- **`load_window`** — `sync_window` from `AccountConfig` (default 2000).
- **`full_cycle`** — `load_window`, `process_queue`, `process_outbox`, `sync_folder_list`, `delegate(cycle_command)` (`SyncNow`, or `Reconnect` during a `Reconnect`), then the Inbox (every folder in `sync_order` when not delegated) through `sync_folder_or_skip`, `purge_orphans` (not delegated, or `PurgeGate::synced(Main)`), `Idle`, `ensure_idle_thread`.
- **`folder_cycle`** — connect, queue; a background folder → `delegate(SyncFolder)` + `Idle`; else `sync_folder` (refreshes `last_sync`), `Idle`.
- **`queue_cycle`** — only when ops or due outbox rows (`due_outgoing(now)`) exist: connect, queue, outbox, `refresh_sent_if_stale`, `Idle`.
- **`refresh_sent_if_stale`** — after a send: `SyncFolder(sent)` to the background (synced here without one).
- **`is_background_folder`** — `(folder_id) -> bool`: an IMAP account's own server folder other than `sys:inbox`.
- **`delegate`** — main only: sends to the background worker, spawning it (again) when missing or gone; `false` (POP3, cancelled, spawn failed) → the caller does the work.
- **`spawn_background`** — `bgmail-folders-{id}` (16 MiB stack) running `run_worker` as `Role::Background` with clones of connector, events, options, token, account lock and purge gate.
- **`once_more_if_dropped`** — `(was_open, result, again)`: a connection error on a connection open before the command (dropped while unused: sleep, NAT, server timeout) → disconnect and run `again` once on a fresh one before reading as offline; anything else → `result`.
- **`execute_in_background`** — `SyncNow`/`Reconnect` (clears auth failure; `Reconnect` first `reconnect_now`) → `background_cycle`; `SyncFolder` (not while auth failed) → `background_folder`; both through `once_more_if_dropped`; others ignored. Ok → `FoldersSynced`; remote errors → `on_remote_error` (silent back-off / auth wait); DB errors logged.
- **`background_cycle`** — connect, `load_window`, gate `run`, clears `synced_in_pass`; headers first: **`background_headers`** with `bodies_later` set (every non-Inbox folder in `sync_order` not yet in `synced_in_pass`, `between_batches` before each, `sync_folder_or_skip` without its bodies); then `prefetch_bodies` of each non-Inbox server folder (`between_batches` before each; non-connection errors skipped); `purge_orphans` when `PurgeGate::synced(Background)` (+ `MailboxChanged`); back-off reset.
- **`background_folder`** — `(folder_id)`: clears `bodies_later` around **`background_folder_now`** (a folder the user opened gets its bodies at once, even mid header pass): a background folder → connect, `load_window`, mark synced in the pass, `sync_folder_or_skip`.
- **`serve_requested_folders`** — background, not nested: each queued `SyncFolder` → `background_folder`; one for the folder in progress stays queued until that folder ends, then syncs it again (its sync was planned before the request, e.g. a Sent copy just filed).
- **`send_waiting_mail`** — main: a queued `ProcessQueue` with due outbox rows → `process_outbox` + `refresh_sent_if_stale` (IMAP only).
- **`between_batches`** — `check_interrupts`, then `send_waiting_mail` (main) / `serve_requested_folders` (background); called before each header/flag/body batch and each folder of a background pass.
- **`try_account_lock`** (assoc. fn) — `fn try_account_lock(lock: &Mutex<()>) -> Option<MutexGuard<'_, ()>>`: `try_lock`, poison tolerated; `None` while another worker of the account holds it.
- **`retry_after_handover`** — `retry_at = min(retry_at, now + HANDOVER_RETRY)`.
- **`process_queue`** — nothing queued → `Ok(false)`; else `PurgeGate::queue_ran` around **`replay_queue`**: under the account lock (busy → skipped + `retry_after_handover`). Snapshot of op ids; each op re-read (`pending_op`) before running: undecodable → dropped; `resolve_uid` (non-connection SELECT errors → `op_failed`); not found → `op_target_missing`; `store_flags` / `move_messages` / `delete_messages` on the resolved UID; success → `op_done`; connection errors abort; others → `op_failed`. Returns whether local state changed.
- **`resolve_uid`** — `(validities cache, op, action) -> Option<u32>`: SELECTs the source folder once per pass; recorded UID when its UIDVALIDITY matches; else a stored location of the message in that folder whose checkpoint matches the server; else `find_uid_by_message_id` (op's header, else the stored message's; a non-connection error is remembered); else (legacy payload without validity) the recorded UID while the folder checkpoint matches; else the remembered search error (→ `op_failed`, not "gone"); else `None`.
- **`op_target_missing`** — `Flags`: `op_failed` ("message not found"); `Move`/`Delete`: CAS-complete, resync source (and Move target, and a Delete's `also` folders). Returns `true`.
- **`op_failed`** — `fail_op`; at `MAX_OP_ATTEMPTS` CAS-completes (a UI rewrite keeps the op), `restore_source` for Move/Delete, `mark_for_resync(source)` and each `also` folder. Returns whether dropped.
- **`restore_source`** — `(op, action, resolved_uid)`: **`restore_copy(op, folder, uid)`** for the source and for each of a Delete's `also` copies (a Gmail delete's labels). Per copy: message row exists → `attach_location(source folder, uid)`; row deleted → `fetch_headers(folder, [uid])` + `record_remote_message` (ignores the sync window; non-connection errors ignored).
- **`op_done`** — non-Move: CAS-complete. Move: attach the COPYUID location (validity = target checkpoint) **before** CAS-completing; success → `retarget_later_ops` to the landed location (`uid` 0 / `None` without COPYUID); CAS lost → `reconcile_move`.
- **`reconcile_move`** — UI changed the op while the move ran: rewritten Move to where it landed → complete it, keep location, re-point later ops; other rewrite (another target / Delete) → detach the landed location (list shows the rewrite's target via `move_message_to_folder` when no location remains) and re-point the op and later ones to the landed location; cancelled → re-point later ops, detach landed + stale source locations, enqueue a compensating `Move` landed → source (Message-ID, validity) and queue `ProcessQueue`.
- **`retarget_later_ops`** — `(after_op, message_id, from, landed: (folder, uid, validity))`: later ops of the message whose source folder is `from` are re-pointed with `update_op_if_unchanged`; re-read and repeated (≤ `RETARGET_ROUNDS`) when a CAS lost.
- **`mark_for_resync`** — clears the folder's stored modseq and queues `SyncFolder`.
- **`send_retry_delay`** — `(n) -> i64` seconds: `send_retry_delays[n]`, last entry repeating, 0 when empty.
- **`process_outbox`** — under the account lock (busy → skipped + retry). `expire_outgoing_leases(now − SEND_LEASE)` (each id → `SendFailed { permanent: true }`); `due_outgoing(now)`: `append_pending` → `retry_sent_copy`; legacy rows with attempts ≥ 3 → `failed` + `SendFailed { permanent: true }`; `claim_outgoing` (lost → skip); lazily connected sender (connect errors → `SendError::from`, transient); `send` → `sent` / `send_failed` (stop on connection-level transient or uncertain; cancelled → `Abort::Shutdown` after releasing the claim). Ends with `schedule_outbox_wake`.
- **`sent`** — `append_pending` (or delete when the server files the copy), `Sent` event, `check_inbox_after_self_send`, `mark_answered`, `retry_sent_copy`.
- **`check_inbox_after_self_send`** — IMAP, a recipient equal (ASCII case-insensitive) to the envelope sender: queues an Inbox check at each of `options.self_sent_checks` (3 s, 10 s) after the send (Gmail's IDLE announced such mail ~25 s late when measured).
- **`send_failed`** — `Transient` → `defer_outgoing(now + delay(deferrals))`; `Permanent` → `fail_outgoing(now + delay(attempts), MAX_SEND_ATTEMPTS)`; `Uncertain` → `mark_outgoing_maybe_sent`. Emits `SendFailed { permanent }` (`true` for `failed` / `maybe_sent`). Returns whether the rest of the outbox should wait.
- **`schedule_outbox_wake`** — `outbox_wake` from `Database::next_outgoing_due`.
- **`sent_folder`** — server name of `sys:sent`.
- **`retry_sent_copy`** — lists folders when Sent is unknown (no Sent → row deleted); APPEND with `\Seen`; success → row deleted; failure → `defer_outgoing` with back-off, or deleted after `MAX_APPEND_DEFERRALS`; connection errors abort, others → `Status Error`. Never resends.
- **`sync_folder_list`** — `list_folders` + `plan_folders`; applies upserts (reset → `clear_folder_locations` + default checkpoint) and deletes; `FoldersChanged` (+ `MailboxChanged` when mail was lost).
- **`sync_folder_or_skip`** — `sync_folder_unless_waiting`; non-connection errors → `Status Error` (logged on the background) and continue.
- **`sync_folder`** — sets `folder_in_progress` around **`sync_folder_now`**: `Syncing` progress, stored checkpoint and UIDs (read before the server's), `select`; `folder_unchanged` → empty `FolderSyncPlan` (no UID list, no flag fetch), else `uids` and `plan_folder` with in-flight UIDs (ops re-read after the list); reset/removed applied; header batches (`record_remote_message`; merges get `apply_remote_flags` unless the message has a pending `Flags` op; notices via `should_announce` + `is_new_arrival` + `notice_for_new`; UIDs at or over the previous UIDNEXT: in Junk (`learns_junk_senders`) and no copy already in Junk here (`junk::copy_in_junk`, read before storing) → `junk::learn_from_spam_filter`, in the Inbox (announcing) → `junk::learn_from_server` after storing; Junk UIDs removed → `junk::learn_from_server` for their `Message-ID`s) each followed by `Syncing` + `MailboxChanged`; flag batches skipping freshly in-flight UIDs and messages with pending `Flags` ops; checkpoint (UIDVALIDITY, UIDNEXT, modseq, EXISTS, now); a first sync (no `synced_at` before) → `MailboxChanged` even when empty (the UI stops showing the folder as downloading); `announce_new_mail`; `prefetch_bodies` unless `bodies_later`.
- **`prefetch_bodies`** — `folder_messages_without_body(limit, size cap)`, both from the Inbox or the other-folders options (`body_prefetch_inbox`/`max_body_size` or `body_prefetch`/`max_body_size_other`); each downloaded → `BodyReady`; non-connection errors skipped; `MailboxChanged` if any stored.
- **`download_body`** — `fetch_body` → `body_content` → `store_body`.
- **`fetch_body_command`** — `try_fetch_body`; `BodyReady` / `BodyFailed`; `Err` only for connection errors or shutdown.
- **`try_fetch_body`** — missing/foreign message → NotFound; body present → done; auth failed → Auth; first server location (none → NotFound); connect; `download_body`.
- **`ensure_idle_thread`** — unless disabled/unsupported/alive: no IDLE capability → mark unsupported; spawns `bgmail-idle-{id}` running `run_idle` on the `sys:inbox` server folder.

#### Tests

`backoff_doubles_up_to_the_cap_and_resets`, `mail_without_a_location_waits_for_both_workers_after_the_queue`, `connection_errors`, `enqueue_command_coalesces`, `idle_pause_ends_early_on_a_nudge_or_when_cancelled`, `emit_never_blocks_on_a_full_or_closed_channel`, `unix_now_is_recent`, `run_idle_pokes_on_change_and_stops_on_cancel`, `run_idle_flags_unsupported_and_exits_on_auth`, `run_idle_reconnects_after_network_errors_and_exits_when_worker_is_gone`; helper `idle_setup`.

### `src/tests.rs` (`cfg(test)`, end-to-end)

- Helpers: `seen`, `unread`, `mail(subject, id)` (Message-ID `<subject-id@example.com>`, date ordered by `id`), `date`, `test_options` (1 h poll, IDLE off, no prefetch, 10–40 ms back-off, zero send back-off), `idle_options`, `wait_for_idle_call`, `new_mail`, `strings`, `db_path` (for "UI" connections opened inside `FakeRemote::on_next_call` hooks); **struct `Harness`** (temp DB + account + `FakeRemote` with INBOX/Sent/Drafts/Archive/Trash/Junk + `FakeConnector` + `Engine` + event receiver) (+ `pop3` flag) with `new`, `imap`, `start`, `started`, `drain`, `wait_for`, `wait_status`, `wait_idle`, `wait_synced` (`Idle` + `FoldersSynced`, either order; POP3: `Idle`), `run(command)`, `run_in_background(command)` (waits `FoldersSynced`), `sync`, `folder_id`, `subjects`, `id_of`, `message_count`, `server_subjects`; free helpers `hold_next_call(server, prefix)` (blocks the next matching call until released) and `deliver_many`.
- Tests: `initial_sync_maps_folders_and_fills_lists_incrementally`, `archive_role_wins_over_all_mail`, `gmail_without_archive_folder_maps_all_mail` (gm_msgid dedupe, Starred/[Gmail] skipped), `incremental_sync_announces_only_new_unread_inbox_mail`, `flags_sync_in_both_directions` (incl. modseq skip), `server_expunge_removes_the_local_message`, `uid_validity_reset_refetches_without_duplicates_or_notices`, `move_with_uidplus_attaches_the_new_uid` / `move_without_uidplus_reattaches_by_message_id` (shared `move_round_trip`), `queued_move_is_not_undone_by_a_folder_sync`, `trash_then_delete_permanently`, `delete_permanently_from_the_inbox_skips_the_trash` (no server move), `gmail_deletes_for_good_through_its_trash` (one batched move to Trash, then delete there), `gmail_deletes_spam_in_place`, `a_refused_gmail_delete_restores_all_its_copies` (dropped after `MAX_OP_ATTEMPTS`: Inbox and All Mail copies both back), `op_failing_three_times_is_dropped_and_the_folder_resynced`, `offline_queue_is_replayed_after_reconnect`, `auth_failure_stops_retrying_until_reconnect`, `outbox_is_sent_and_filed_in_sent`, `send_failures_retry_then_become_permanent` (+ user retry), `bodies_prefetch_newest_small_ones_and_fetch_others_on_demand`, `cid_images_are_inlined_into_stored_html`, `idle_wakeup_brings_new_mail`, `stop_account_returns_quickly_while_idle_is_blocked`, `servers_without_idle_fall_back_to_polling`, `sync_window_caps_downloaded_headers`, `local_accounts_are_not_synced`, `engine_handles_many_accounts_and_shuts_down`, `shutdown_command_and_unopenable_database`; review fixes: `queued_ops_follow_the_message_across_a_uid_validity_change`, `legacy_payloads_without_validity_are_rechecked`, `move_without_uidplus_keeps_later_flag_edits`, `sync_keeps_local_flags_while_a_flag_op_is_pending`, `trash_then_restore_while_the_move_runs_converges_to_inbox`, `retargeting_a_move_while_it_runs_converges_to_the_new_target`, `dropped_ops_outside_the_window_restore_the_local_copy`, `transient_send_failures_back_off_without_using_attempts`, `uncertain_sends_are_never_resent_automatically`, `a_previous_worker_holding_the_account_lock_blocks_sending`, `rows_claimed_by_a_dead_worker_become_maybe_sent`, `failed_sent_copy_is_retried_without_resending`, `move_without_copyuid_resyncs_the_target_right_away`, `flag_edit_after_a_move_without_copyuid_reaches_the_server`, `flag_edit_during_a_header_fetch_is_not_overwritten`, `move_after_a_move_without_copyuid_reaches_the_server`, `delete_after_a_move_without_copyuid_reaches_the_server`, `failed_message_id_search_is_not_a_missing_message`, `expired_send_lease_tells_the_ui`, `giving_up_on_the_sent_copy_tells_the_ui`; background worker: `the_inbox_and_sending_never_wait_for_a_large_folder`, `a_folder_the_user_opens_goes_ahead_of_the_background_pass`, `mail_is_sent_between_batches_of_a_large_inbox`, `a_folder_asked_for_while_it_syncs_is_synced_again_after`, `a_failure_of_the_background_connection_is_retried_without_a_word`, `the_background_pass_lists_every_folder_before_downloading_bodies`, `a_folder_opened_during_the_header_pass_gets_its_bodies_at_once`, `an_empty_folder_says_its_mail_changed_on_its_first_sync_only`, `a_sync_on_a_dropped_connection_signs_in_again_at_once`, `mail_sent_to_oneself_is_looked_for_in_the_inbox_without_idle`, `reconnecting_starts_the_background_connection_afresh_too`, `a_folder_that_has_not_changed_is_not_listed_again`; helpers `moved_without_copyuid`, `imap_without_uidplus`, `eventually`.

### Folder changes

- **`plan::FolderAction`** / **`FOLDER_OP_KIND`**: queued create, rename and delete of a folder, in `pending_ops` beside the message ops and in the same order. **`plan::folder_prefix_of`**: the prefix of new folders, read from the list (`NAMESPACE` is unusable: the `imap` crate's parser takes its answer for a broken connection); shared namespaces (`shared`, `#public`, `Other Users`…) don't count against it.
- **`actions::create_folder`** / **`rename_folder`** / **`delete_folder`** (pub), **`folder_leaf`** (pub), **`apply_folder_rename`** (crate): local change now, server with the queue; system folders are refused. New names use the stored delimiter and prefix, so what is queued after them reaches the right folder. A rename carries the subfolders along. Delete sends the mail to the Trash on every account, Gmail labels included (user decision); without a Trash it is refused up front (`no_destination`), except on Gmail, where the worker refuses (`NoTrash`) only if some mail must move.
- **`worker::run_folder_op`** / **`create_remote_folder`** / **`delete_remote_folder`**: run the op; a refusal is final, reported with `SyncEvent::FolderActionFailed`. Delete moves everything on the server to the Trash first, even what was never downloaded. On Gmail (one copy per message) only what would be left in no folder moves: `fetch_labels`, and **`shows_elsewhere(labels, deleting)`** (free fn) keeps what is also in the Inbox, Sent, Drafts, Starred (as Gmail keeps it) or a label not being deleted, names compared decoded (`decode_imap_utf7`) whichever form Gmail sends (Important is no place; a UID the answer leaves out stays); All Mail is marked for a full resync (**`resync_all_mail`**, `mark_for_resync`) before the first move, so a retry that finds nothing left still resyncs it, and again once done when mail moved; the Trash is synced. Without a Trash, every target is checked first (**`trash_bound`**) and the delete refused (`NoTrash`) before any label goes. **`is_gmail`**: `capabilities().gmail` or `folders_are_labels`. Tests `a_deleted_gmail_label_sends_to_the_trash_only_what_shows_nowhere_else`, `a_gmail_label_goes_without_a_trash_only_if_its_mail_shows_elsewhere` (a sublabel stays with a refused parent), `after_a_gmail_label_goes_all_mail_is_synced_from_scratch`, `all_mail_is_synced_from_scratch_even_when_the_label_goes_on_a_retry`, `a_gmail_message_shows_elsewhere_only_in_a_place_that_stays`. **`save_folder_naming`**: stores delimiters and prefix on each folder list.
- **`actions::user_folder`**, **`sibling_display_name`**, **`sibling_remote_name`** (private), **`rename_collides`** (pub): the folder at a path if it is the user's; the display and server names of a renamed level, keeping all before it; whether a rename would land it or one under it on another folder.
- **`worker::unless_already_done`** / the checks in **`create_remote_folder`**: a retry after a connection dropped ahead of the server's answer is no refusal. **`empty_into_trash(folder, trash, deleting, moved)`**: moves what **`trash_bound(folder, deleting)`** names (all of it; on Gmail, `deleting` set, only what shows nowhere else; nothing once the folder is gone) to the Trash, re-reading until nothing is left to move; sets `moved` once anything moved. **`delete_remote_folder`** takes the subfolders too, deepest first; refuses a folder holding a system folder.
- **`events::FolderRefusal`** (pub): why the engine itself stopped a folder change, for the UI to say in its language. **`actions::holds_system_folder`** (pub): a system folder lives under it, so it is neither renamed nor deleted. A folder op only runs at the head of the queue: what came first may name the folder, and what came after may need it. **`worker::empty_into_trash`** moves in batches of `EMPTY_FOLDER_BATCH`, serving body requests between them.
- **A rename takes effect here only once the server has it** (`worker::follow_remote_rename`, `SyncEvent::FolderRenamed`): until then every op, sync and body fetch uses the name the server still has; a refusal changes nothing. **`plan::name_after_rename`** / **`PendingAction::follow_rename`** / **`FolderAction::follow_rename`**: what is still queued follows it; a queued rename of the moved folder itself puts its new name beside where the folder now is (a creation that got another name than guessed). **`apply_folder_rename`** rewrites the server names with `name_after_rename`. **`actions::folders_are_labels`** (pub): Gmail whichever way it signs in; the worker also goes by the server's capabilities. **`worker::sync_folder_unless_waiting`**: a new folder the server doesn't have yet because its creation is queued is no error. **`worker::rename_remote_folder`** / **`create_remote_folder`**: verify on the server's list, so a retry after a lost answer is no refusal (a `\Noselect` level of that name is not: `CREATE` is still sent); a new name takes its delimiter and prefix from that list.

### `src/drafts.rs`

- **const `DRAFT_OP_KIND`** (`"draft"`), **struct `StaleDraft`** (server copy to delete: folder, uid, uid_validity, Message-ID), **struct `DraftAction { version: Option<String>, stale }`**: payload of the single draft op of a message; `version` is the Message-ID to append (`None` = only delete what is there).
- **`save_draft(db, account_id, existing, raw) -> (id, ActionOutcome)`** (pub): stores the version in `sys:drafts` and queues (or restarts) its op in one transaction. Local accounts queue nothing.
- **`discard_draft(db, message_id)`** (pub): deletes the row and queues the deletion of every server copy.
- **`server_copies`**, **`queue_version`** (private): the copies a version makes stale; the merge into the op already queued.

### Additions in `src/worker.rs`

- **`run_draft_op(op)`** / **`push_draft(op, action)`**: APPENDs the version (`\Draft \Seen`), locates its UID, completes the op and attaches the location atomically, then deletes the stale copies. A version replaced while it was appended becomes stale at once.
- **`drafts_folder()`**: the server's Drafts, created when missing. **`delete_draft_copy(copy)`**: deletes one copy; on Gmail through the Trash (`delete_through_trash`), else it stays in All Mail.
- **`gmail_trash_for_delete(folder)`**: the Trash a queued `Delete` in `folder` must go through: Gmail (`is_gmail`) outside its Trash and Spam; `None` elsewhere or without a Trash on record. `replay_queue` then runs the batch with **`delete_through_trash(remote, folder, uids, trash, headers)`** (free fn): one `move_messages` of them all, then one `delete_messages` in the Trash, by the UIDs the move reports or else found by Message-ID.

### `\Answered`

- **`actions::set_answered(db, message_id)`** (pub): marks it here and queues the flag, once. **`Worker::mark_answered(raw)`**: after a send, for the message of its `In-Reply-To` (forwards carry none).

### `src/worker/pop.rs`

- **struct `PopPlan { download, delete, forget }`**, **`plan_pop(listed, known, keep)`** (pure): new ids newest first, requested deletions (all known ones when mail isn't kept there), ids gone from the server.
- **`Worker::pop_cycle()`**: outbox → list → deletions → download → `QUIT`; serves `ProcessQueue` between messages. Each message is stored whole with its unique id in one transaction. Over a limit: `reject_pop_message`, it stays on the server. The first cycle announces nothing (the Inbox's `uid_validity` marks it).
- **`store_pop_message`**, **`store_sent_copy(row)`**, **`put_whole_message`**, **`local_message(raw, flags, limit)`**.

### Undoing a move (`src/actions.rs`)

- **`undo_move(db, id, previous)`** (pub), **`undo_move_round`**: back to the `primary_folders` (now pub) it had; `junk::learn_from_move(.., undo = true)` after it. Moves still queued are cancelled (CAS) and their locations attached again: nothing to sync. Otherwise the server moves it back; Sent and Drafts included, unlike `move_to_folder`.
- **`rejoin_inbox`**: undoes Gmail's archive of a message with labels: All Mail → Inbox, labels untouched.
- `Worker::queue_cycle` also schedules the outbox wake when nothing is due yet (held and scheduled mail).

### Batches of queued ops

- `Worker::process_queue` runs consecutive ops that ask the same (`PendingAction::asks_the_same`: same folder, flags or target) as one command, up to `MAX_OP_BATCH` (500); **`ops_like(batch, next, validity)`** gathers them (known UIDs of the current UIDVALIDITY only). A refused batch is tried again op by op. Fewer new UIDs than asked for count as none: which is whose can't be told.

### `src/worker/search.rs`

- **`Command::Search(text)`** (replaces the one queued, goes after the bodies; `Command` is `Clone`, no longer `Copy`), **`SyncEvent::SearchFound { account_id, text, message_ids }`**: always answered, with what was found until it couldn't go on.
- **`Worker::search_command(text)`**: nothing on POP3, with a refused sign-in or while waiting to reconnect. **`search_folders`**: on Gmail with All Mail synced (**`gmail_all_mail`**: `capabilities().gmail`, the `all`-role server folder, stored `uid_next`) only All Mail, one round trip (every label's mail is there; Spam/Trash left out, as Gmail's own search does); else every server folder in sync order; stops when another search is queued, skips a refused folder. **`search_folder`**: known messages (newest 500) and the headers of the newest 50 not here, which stay. UIDs at or over the stored `uid_next` are left to the sync (it announces them), those with queued ops out. Folders never synced or renumbered are skipped. Tests `a_search_brings_the_mail_that_was_not_downloaded`, `a_gmail_search_asks_all_mail_alone_once_it_is_synced`, `a_search_leaves_out_what_is_renumbered_and_goes_on_past_a_refusal`.
- `check_interrupts` serves searches too; **`serve_bodies`** is its part for bodies.

### Filters (`src/filters.rs`, `src/worker/filtering.rs`)

- **`apply_filter(db, &filter, message_id) -> ActionOutcome`** (pub): read, star, then the move, through `actions`.
- **`Worker::run_filters(&mut notices)`**: what arrived in the Inbox (`to_filter`, kept across a lost connection), IMAP and POP3, never the first sync. With words asked, the body is downloaded for what the other conditions match. What was moved or read is no longer announced.
- **`Worker::announce_new_mail(notices)`**: nothing when empty; else `junk::expire_junk_mutes` (logged on failure), then `NewMail` (IMAP and POP3) without the notices of muted senders (`sender_muted`; a failed lookup still announces).
- **`Worker::is_recent(created, id)`**: new in the Inbox, not moved to it: created there, or stored (All Mail) since the Inbox last synced (`newest_at_inbox_sync`).

### Junk and senders' alerts (`src/junk.rs`)

- Best effort: failures are logged (`eprintln!`), never fail the move or sync.
- **`JUNK_MUTE_SECS`** (pub, 30 days, Gmail's spam retention), **`expire_junk_mutes(db)`** (pub; at app start and in `announce_new_mail`).
- **`is_own_address(account, email)`** (pub, re-exported): the account's address or an alias (`mail_core::same_email`).
- **`mute_sender(db, email, source)`**: `mute_sender_from_junk` at `unix_now`, never for any account's own addresses (`list_accounts`; mutes hold for every account).
- **`wrote_to(db, email)`**: `Database::wrote_to` (`false` on error). **`learn_from_spam_filter(db, email, source)`**: `mute_sender` unless `wrote_to`. **`copy_in_junk(db, account_id, header)`**: some message of the account with that `Message-ID` is in Junk here; `sync_folder` checks it before storing a new Junk UID (`spam_filtered`), so BGMail's own move found again (no COPYUID) teaches nothing.
- **`in_junk(db, id)`**, **`learn_from_move(db, id, was_in_junk, undo)`**: after a move (`move_to_folder`, `undo = false`) or its undo (`undo_move`, `true`): into Junk → `mute_sender` with the message as source; out of Junk, not to Trash → `unmute_sender_from_junk` ("Not spam"). An undo teaches nothing: out of Junk (Trash included) only `forget_junk_source` (that mail); back into Junk, no mute.
- **`learn_from_server(db, account_id, header)`**: run on an Inbox arrival and on mail leaving Junk on the server (`Worker::headers_at` before `remove_locations`, best effort), so either sync order works: for each source of that account with that `Message-ID` (`junk_sources_with_header`), when no copy is in Junk and a copy in the Inbox has an id ≥ the source's (the same row moved, or stored after it) → `unmute_sender_from_junk`. A copy still in Junk, or one in the Inbox before the spam, lifts nothing.
- **`as_rest_of_conversation(db, id, action) -> R`** (pub, re-exported): runs `action` on a message that only follows the row reported; if it moved into Junk, `forget_junk_source(id)`, so its sender isn't muted.
