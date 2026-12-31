# crates/bgmail/src/ — Source API

## Purpose

Source for the `bgmail` binary: app entry, views, mail HTML, locale, config, and OS helpers.

## Ownership

- Owns: All modules under `crates/bgmail/src/`.
- Does not own: crate-level dependency/feature policy (parent `.dox/crates/bgmail/AGENTS.md`).

## Local Contracts

- Every function/method in this tree is listed under **API Catalog** with purpose
  and behavior. Update the matching entry when changing signatures or semantics.
- Prefer rustdoc on public items; DOX purpose/behavior should stay aligned with
  rustdoc.
- Visibility in entries (`pub` / `private`) reflects the source item.
- **Data layer:** only `store/` touches the database (`storage::Database`). Views
  read `MailStore::state()` while rendering and never query; event handlers call
  `MailStore` queries/commands, and refreshes follow events (user actions, sync
  engine events). `root::tests::drawing_reads_no_database` enforces it. Background
  work opens its own connection on `MailStore::path()`.
- **Main-thread budget:** work that may take more than a few ms (sync reloads,
  large reader builds, Blitz warm-up, signature encoding) runs on the background
  executor; the UI thread only swaps in the result.

## Work Guidance

- After adding/removing/renaming a function, update this catalog in the same
  change.
- Do not weaken parent DOX contracts from root/`crates/`/`bgmail/`.

## Verification

- `cargo test -p bgmail`
- Workspace `fmt` / `clippy -D warnings` as required by root `AGENTS.md`.

## Child DOX Index

| Scope | Doc | Owns |
|---|---|---|
| `crates/bgmail/src/store/` | [`.dox/crates/bgmail/src/store/AGENTS.md`](store/AGENTS.md) | The mail data layer: `MailStore`, its snapshot and the row loaders |

## API Catalog

_Every function/method is documented below (`store/` in its child doc)._

### `src/account_setup.rs`

GPUI-free logic of Settings ▸ Accounts: the "Add account" form, account
health, and localized mapping of protocol errors and provider notes. All
network calls are injected as closures so the job bodies are unit-tested.

#### Types / constants

- **enum `SignInWith { Google, Microsoft }`** (pub(crate)): `id()` (in `AuthKind::OAuth2`), `name()` (brand), `from_id(id)`, `of(email, imap_host)` (by the preset, else by the server: a company's domain), `not_configured()` (the note without a client).
- **enum `AccountService { Google, Microsoft, ICloud, Yahoo, Other }`** (pub(crate)): picked from a list before the rest of the form (a company's domain can be at any of them). `ALL` (list order), `of(config)` (a stored account's, by its OAuth provider, else its incoming server's domain; `Other` when unknown), `name(language)`, `hint()`, `sign_in()` (Google and Microsoft), `tells_address()` (Google only: the form hides the address and takes the token's; Microsoft's form asks, as a work account's UPN may not be its mailbox; test `only_google_tells_the_address_by_signing_in`), `preset()` (private), `config(email)` (its servers whatever the domain; `None` for `Other`), `note(email)` (`Other` goes by the address). Tests `a_stored_account_tells_its_service`, `a_service_decides_the_servers_whatever_the_domain`, `a_service_says_what_it_is_for`.
- **const `SECURITY_OPTIONS`** (pub(crate)): `[Tls, StartTls, None]` (picker order).
- **struct `ManualFields`** (pub(crate)): typed IMAP/SMTP host, port (text), security, and username.
- **enum `FormError`** (pub(crate)): `InvalidEmail`, `PasswordRequired`, `HostRequired`, `InvalidPort`, `AlreadyAdded`.
- **enum `ConnectPlan`** (pub(crate)): `Ready(AccountConfig)` or `Discover { email, username }` (no server typed).
- **enum `SetupFailure`** (pub(crate)): `Form`, `Remote(RemoteError)`, `DifferentAccount`, `SignInUnavailable`, `SaveFailed(String)`.
- **struct `FailureMessage`** (pub(crate)): `key: Key` + optional raw `detail`.
- **struct `ConnectOutcome`** (pub(crate)): config `tried` (if any) + `result`.
- **enum `AccountHealth`** (pub(crate)): `Local`, `UpToDate`, `Syncing`, `Offline`, `SignInFailed`, `PasswordMissing`, `SignInUnavailable`, `Error`.
- **enum `ProviderBadge`** (pub(crate)): `Local`, `Imap`, `Gmail`.

#### Functions / methods

- **`ManualFields::from_config(config)`**: fields prefilled from a preset/discovered config (ports as text).
- **`ManualFields::is_blank()`**: no IMAP and no SMTP host typed (Connect must discover).
- **`FormError::key()`**: localized message key per error.
- **`is_valid_email(email)`**: loose shape check — one `@`, non-empty local part, domain (dotless allowed: `localhost`, intranet hosts) with non-empty labels not starting/ending in `-`, no whitespace/control chars.
- **`parse_port(text)`**: trimmed `1..=65535`, else `None`.
- **`port_after_security_change(current, old, new, imap)`**: new conventional port when the field is empty or holds `old`'s default (IMAP or SMTP table); `None` keeps a custom port.
- **`is_duplicate(email, existing)`**: case-insensitive, trimmed match against stored addresses.
- **`plan_password_connect(email, password, manual, existing)`**: validates in order (e-mail → duplicate → password non-empty → both hosts → both ports); username defaults to the e-mail; blank servers → `Discover`, else `Ready` with `AuthKind::Password` and the default sync window.
- **`with_password_auth(config, email, username)`**: a discovered/preset config as a password account (Gmail app-password path reuses preset servers).
- **`is_google_address(email)`**: the preset's `oauth == Some("google")` (gmail.com, googlemail.com).
- **`preset_note(email)`**: the provider's `PresetNote`, if any.
- **`note_key(note)`**: `AppPasswordRequired` / `ProtonBridge` / `EnableImapFirst` → localized keys.
- **`oauth_account_email(typed, from_tokens)`**: the typed address when valid, else Google's reported one when valid.
- **`oauth_config(with, email)`**: the provider's preset servers (`smtp.office365.com` for a work account), username = address, `AuthKind::OAuth2`.
- **`same_account(expected, from_tokens)`**: re-sign-in check (case-insensitive; absent e-mail accepted).
- **`error_key(kind, oauth, user_cancelled)`**: Auth → wrong password / app-password hint (Google: access denied); Network → can't reach server; Tls → certificate; Cancelled → cancelled/timed out, or `None` when the user cancelled; Protocol/NotFound/Unsupported/Other → unexpected answer.
- **`shows_error_detail(kind)`**: raw server text is shown except for Auth and Cancelled.
- **`SetupFailure::from(FormError | RemoteError)`**: conversions for `?`.
- **`SetupFailure::message(oauth, user_cancelled)`**: `FailureMessage` (Remote via `error_key` + detail rule; Different account; Google not configured; Save failed + DB error text); `None` for a user cancellation.
- **`run_password_connect(plan, discover, test)`**: `Discover` → `discover` + `with_password_auth` (nothing found → `HostRequired`); then `test`; returns the tried config and the verdict.
- **`run_oauth_sign_in(typed, existing, authorize, test)`**: authorize → pick the address (`InvalidEmail` if none) → refuse duplicates → `google_config` → `test(config, refresh_token)`; returns config + refresh token.
- **`run_oauth_reauth(expected_login, authorize)`**: authorize → `DifferentAccount` unless `same_account` → refresh token.
- **enum `SetupStage`**: `Connecting` (a password being tried), `SignedIn` (browser done), `Syncing { done, total }`; **`first_sync_stage(health, inbox_synced, status)`**: the stage of an added account; `None` once its Inbox was synced, or its first header batch is in (`Syncing { done > 0 }`: newest first, a screenful; Gmail/Thunderbird show the Inbox as its first page arrives), or its health is no longer `Syncing`. Test `a_new_account_locks_the_screen_until_its_newest_mail_is_there`.
- **`AccountHealth::is_stalled()`**: mail isn't coming (a problem or offline).
- **`AccountHealth::needs_sign_in()`**: `SignInFailed` or `PasswordMissing` — only new credentials help; the user is asked (`sign_in_alert`).
- **`AccountHealth::signed_in()`**: `UpToDate` or `Syncing` — the sign-in is known to work, so Settings ▸ Accounts offers no "Sign in again" / "Update password" (user request); offline or failing it does (a password changed elsewhere may be why). Test `account_health_folds_provider_status_and_start_error` covers every state.
- **`AccountHealth::key()`** / **`is_problem()`**: status text key (`Error` reuses `StatusSyncError`) / whether it needs attention (sign-in failed, password missing, Google unavailable, error).
- **`account_health(provider, uses_oauth, status, start_error)`**: local provider → `Local`; start error wins (MissingSecret → `SignInFailed` for OAuth else `PasswordMissing`; OAuthUnavailable → `SignInUnavailable`; NotRemote → `Error`); then status (none/Connecting/Syncing → `Syncing`, Idle → `UpToDate`, Offline, AuthFailed → `SignInFailed`, Error).
- **`ProviderBadge::for_provider(provider)`** / **`label(language)`**: `gmail`/`local`/other → badge; "Local" is localized, "IMAP"/"Gmail" are names.
- **`security_label(security, language)`**: "TLS", "STARTTLS", localized "None".
- Tests: e-mail shapes, port bounds, security/port switching, duplicates, form → config (trim, username override), discovery plan, validation order + keys, manual round trip, password-auth conversion, Gmail detection/config, Google address choice, re-sign-in match, preset notes, error mapping + detail rule, failure messages, the three job bodies with fake network closures, health folding, badges and security labels.

### `src/actions.rs`

#### Types / constants

- **actions `Quit`, `ToggleCommandPalette`, `ComposeNew`, `OpenSettings`, `CheckForUpdates` (macOS app menu: manual update check + Settings ▸ General), `ToggleSidebar`, `MessageDelete`, `MessageDeletePermanent`, `MessageRestore`, `MessageArchive`, `MessageMarkJunk`, `MessageToggleFlag`, `ComposeSend`, `ComposeAttach`, `ComposeDiscard`, `ComposeClose`, `FindInMessage`, `MessagePrint`, `MessageReply`, `MessageReplyAll`, `MessageForward`, `MessageToggleRead`, `GetNewMail`, `SelectNextMessage`, `SelectPreviousMessage`**: GPUI action types declared via the `actions!` macro under the `bgmail` namespace. Each is a zero-sized dispatch token wired to menus, key bindings, and `cx.on_action` handlers in `main.rs`.
- `SelectNextMessage` / `SelectPreviousMessage` / `SelectNextUnread` / `OpenMoveMenu` are handled by the message list and the reader's body (`RootView::on_message_key_actions`; key contexts `MessageList` / `MessageReader`), not globally.
- **struct `MoveMessageToFolder`**: Parameterized action carrying a folder storage path (`path: SharedString`). Dispatched when the user picks a move target from menus or the command palette.

#### Functions / methods

_(No functions — only action types.)_

### `src/app_menus.rs`

#### Types / constants

- **`MenuSurface`** (pub, L25)
  - Signature: `pub enum MenuSurface { Main, Compose }`
  - Purpose: Identifies which window's command set should drive the global menu bar.
  - Behavior: `Main` reflects the mail reader (File, Edit, View, Message menus). `Compose` replaces those with compose-specific File/Edit menus while a compose window is key.

- **`ActiveMenuSurface`** (pub, L32)
  - Signature: `pub struct ActiveMenuSurface(pub MenuSurface)`
  - Purpose: GPUI global that records the menu layout last installed by a sync function.
  - Behavior: Stored via `cx.set_global` when `sync_main_menus` or `sync_compose_menus` runs. Read by `active_menu_surface`, defaulting to `Main` when unset.

#### Functions / methods

##### Context: `module`

- **`app_menu`** (private, L36)
  - Signature: `fn app_menu() -> Menu`
  - Purpose: Builds the application menu (macOS app menu / first menu slot).
  - Behavior: Returns a menu named "BGMail" with About (no-op), "Check for Updates…" (`CheckForUpdates`), Services OS submenu, separator, and Quit bound to `Quit`.

- **`edit_menu`** (private, L49)
  - Signature: `fn edit_menu() -> Menu`
  - Purpose: Builds the standard Edit menu shared by main and compose surfaces.
  - Behavior: Wires Undo, Redo, Cut, Copy, Paste, and Select All to GPUI OS actions (`OsAction::*`) with `NoAction` placeholders.

- **`build_menus`** (pub, L65)
  - Signature: `pub fn build_menus(ctx: &CommandContext, language: Language) -> Vec<Menu>`
  - Purpose: Builds the full menu tree for the main mail window.
  - Behavior: Assembles App, File (compose + settings), Edit, View (sidebar toggle + command palette), Mailbox (Get New Mail → `GetNewMail`, always) and Message menus. Message starts with Reply / Reply All / Forward / Mark as Read|Unread (label from `ctx.message_unread()`), a separator, then the delete group (separator after it when non-empty), archive/junk/flag/print and Move To. Message actions are added only when `commands::command_enabled` allows them; move-to-folder items come from `ctx.move_targets()`, which applies the same rule. Flag label switches between flag/unflag based on `ctx.message_starred()`. Move targets appear in a submenu when non-empty.

- **`build_compose_menus`** (pub, L158)
  - Signature: `pub fn build_compose_menus(language: Language) -> Vec<Menu>`
  - Purpose: Builds menus while a compose window is key.
  - Behavior: Returns App, a File menu (Send, Attach, Close, Discard), and Edit. Omits View and Message menus entirely.

- **`active_menu_surface`** (pub, L177)
  - Signature: `pub fn active_menu_surface(cx: &App) -> MenuSurface`
  - Purpose: Reads which menu surface is currently active.
  - Behavior: Returns the inner `MenuSurface` from the `ActiveMenuSurface` global, or `MenuSurface::Main` if the global is missing.

- **`push_if_enabled`** (private, L183)
  - Signature: `fn push_if_enabled<A: gpui::Action>(items: &mut Vec<MenuItem>, label: &'static str, action: A, id: CommandId, ctx: &CommandContext)`
  - Purpose: Conditionally appends a localized action item to a menu list.
  - Behavior: Calls `commands::command_listed(&id, ctx, false)` (no Delete permanently outside the Trash); when true, pushes `MenuItem::action(label, action)`.

- **`sync_main_menus`** (pub, L196)
  - Signature: `pub fn sync_main_menus(cx: &mut App, ctx: &CommandContext, language: Language)`
  - Purpose: Refreshes the global menu bar for the main mail window.
  - Behavior: Sets `ActiveMenuSurface(Main)` and installs `build_menus(ctx, language)` through `install_menus`.

- **`sync_compose_menus`** (pub, L202)
  - Signature: `pub fn sync_compose_menus(cx: &mut App, language: Language)`
  - Purpose: Refreshes the global menu bar for the compose window.
  - Behavior: Sets `ActiveMenuSurface(Compose)` and installs `build_compose_menus(language)` through `install_menus`.

- **`install_menus(cx, menus)`** (private) / **struct `InstalledMenus(Vec<Menu>)`** (GPUI global): hands `menus` to the OS only when they differ from the last installed set. Rebuilding the native menu bar costs milliseconds on macOS and every selection change or sync reload asks for menus; most of those are identical.
- **`same_menus`** / **`same_items`** (private): structural equality of menu trees (names, labels, separators, submenus, OS actions; actions compared with `Action::partial_eq`).
- **`copy_menus`** / **`copy_item`** (private): a deep copy of a menu tree to keep in `InstalledMenus` (`Menu` isn't `Clone`; actions via `boxed_clone`).
- **`installed_menus_are(cx, menus)`** (`#[cfg(test)]`): whether the last menu bar handed over is `menus` (root tests of when menus sync).
- Tests: **`the_menu_bar_is_reinstalled_only_when_it_changes`**, **`install_menus_remembers_the_menu_bar_it_handed_over`** (the global keeps the last menu bar handed over; an identical one leaves it).

- **`sync_menus`** (pub, L208)
  - Signature: `pub fn sync_menus(cx: &mut App, ctx: &CommandContext, language: Language)`
  - Purpose: Convenience alias to refresh main-window menus from a command context.
  - Behavior: Delegates to `sync_main_menus`.

- **`menu_has_action_label`** (private, L214)
  - Signature: `fn menu_has_action_label(menu: &Menu, label: &str) -> bool` (`#[cfg(test)]`)
  - Purpose: Test helper that checks whether a menu tree contains an action with an exact label.
  - Behavior: Recursively walks `MenuItem::Action` and `MenuItem::Submenu` entries, comparing action names to `label`.

- **`ctx_with_inbox_message`** (private, L229)
  - Signature: `fn ctx_with_inbox_message() -> CommandContext` (tests)
  - Purpose: Builds a `CommandContext` with a selected inbox message and folder metadata.
  - Behavior: Constructs a synthetic `MessageDetail` in INBOX and a single-folder map so message-menu tests have enabled delete/move actions.

- **`message_menu_includes_delete_when_message_selected`** (private, L261)
  - Signature: `fn message_menu_includes_delete_when_message_selected()` (test)
  - Purpose: Asserts delete appears in the Message menu when a message is selected.
  - Behavior: Builds menus from `ctx_with_inbox_message()` and checks the localized delete label via `menu_has_action_label`.

- **`message_menu_omits_delete_without_selection`** (private, L274)
  - Signature: `fn message_menu_omits_delete_without_selection()` (test)
  - Purpose: Asserts delete is omitted when nothing is selected.
  - Behavior: Builds menus from `CommandContext::default()` and expects delete label absent.

- **`file_menu_always_includes_compose`** (private, L287)
  - Signature: `fn file_menu_always_includes_compose()` (test)
  - Purpose: Asserts compose is always available from File.
  - Behavior: Finds the File menu and checks for the localized compose window title action.

- **`compose_menus_include_send_attach_close_and_discard`** (private, L300)
  - Signature: `fn compose_menus_include_send_attach_close_and_discard()` (test)
  - Purpose: Validates compose surface File menu contents and absence of reader-only menus.
  - Behavior: Checks Send, Attach, Close, and Discard labels exist; asserts Message and View menus are not present.

### `src/command_palette.rs`

#### Types / constants

- **struct `CommandPaletteState`**: Mutable state for the in-window command palette overlay (open flag, query, selection index, search input entity).

#### Functions / methods

##### Context: `CommandPaletteState`

- **`filtered_entries`** (pub, L17)
  - Signature: `pub fn filtered_entries(&self, language: Language, ctx: &CommandContext) -> Vec<CommandEntry>`
  - Purpose: Returns palette commands filtered by the current query.
  - Behavior: Calls `palette_commands` then keeps entries whose label matches `self.query` via `command_matches_query`.

- **`clamp_selection`** (pub, L28)
  - Signature: `pub fn clamp_selection(&mut self, count: usize)`
  - Purpose: Keeps `selected_ix` within `[0, count-1]`.
  - Behavior: Resets to 0 when count is zero; clamps down when index exceeds last entry.

- **`on_query_change`** (pub, L36)
  - Signature: `pub fn on_query_change(&mut self, query: String)`
  - Purpose: Updates the filter query and resets selection.
  - Behavior: Stores query and sets `selected_ix` to 0 so filtering starts from the top.

- **`move_selection`** (pub, L41)
  - Signature: `pub fn move_selection(&mut self, delta: isize, entry_count: usize) -> bool`
  - Purpose: Moves highlight up/down by `delta`.
  - Behavior: Returns false when there are no entries or selection unchanged; otherwise clamps and returns true.

- **`selected_command`** (pub, L55)
  - Signature: `pub fn selected_command<'a>(&self, entries: &'a [CommandEntry]) -> Option<&'a CommandId>`
  - Purpose: Returns the command id at the current selection index.
  - Behavior: Indexes into `entries` at `selected_ix`; None when out of range.
##### Context: `module (tests)`

- **`selection_clamps_to_last_entry`** (private, L65)
  - Signature: `fn selection_clamps_to_last_entry()`
  - Purpose: Test: selection clamps when entry count shrinks.
  - Behavior: Sets index past end, clamps to 3 entries, expects index 2.

### `src/command_palette_overlay.rs`

#### Types / constants

- _(None at module top-level.)_

#### Functions / methods

- **`render_command_palette`** (pub(crate), L17)
  - Signature: `pub(crate) fn render_command_palette(cx: &mut Context<RootView>, entries: Vec<CommandEntry>, selected_ix: usize, input: Entity<TextInput>) -> gpui::AnyElement`
  - Purpose: Builds the dimmed in-window command palette overlay.
  - Behavior: Renders a semi-transparent backdrop (click/Escape dismisses), centered panel with search input and scrollable command list. List items highlight selection and execute on click. Key events delegate to `RootView::handle_command_palette_key`. Panel clicks stop propagation so backdrop dismiss does not fire.

- **`palette_module_exports_in_window_renderer`** (private, L99)
  - Signature: `fn palette_module_exports_in_window_renderer()`
  - Purpose: Test: overlay stays an in-window RootView helper.
  - Behavior: Source guard asserting module doc and `pub(crate) fn render_command_palette` exist.

### `src/commands.rs`

#### Types / constants

- **enum `CommandId`**: Identifies a command in menus and the palette (compose, settings, message actions incl. `MessagePrint` (enabled with a selected message, even in Trash), `MessageToggleSenderAlerts` ("Mute notifications from …" / "Notify me about mail from …" by `CommandContext::sender_muted`, needs an address not of the account's own (`sender_is_own`); row menu sender block and palette, `Bell` icon), move-to-folder with path).
- **struct `CommandContext`**: Snapshot of UI state (selected message, detail, folders) used to decide command availability and labels.
- **struct `CommandEntry`**: One palette row: `id` plus localized `label`.

#### Functions / methods

##### Context: `CommandContext`

- **`message_in_trash`** (pub, L35)
  - Signature: `pub fn message_in_trash(&self) -> bool`
  - Purpose: Whether the selected message is in Trash.
  - Behavior: True when `message_detail.folders_csv` contains the system trash path.

- **`message_in_junk`** (pub, L41)
  - Signature: `pub fn message_in_junk(&self) -> bool`
  - Purpose: Whether the selected message is in Junk.
  - Behavior: True when folders CSV contains the system junk path.

- **`message_archivable`** (pub)
  - Signature: `pub fn message_archivable(&self) -> bool`
  - Purpose: Whether archiving would change anything: not in Archive, or still in Inbox (Gmail keeps Inbox mail in All Mail, which maps to Archive).

- **`message_starred`** (pub, L53)
  - Signature: `pub fn message_starred(&self) -> bool`
  - Purpose: Whether the selected message is flagged/starred.
  - Behavior: Reads `starred` from `message_detail` when present.

- **`move_targets`** (pub, L59)
  - Signature: `pub fn move_targets(&self, language: Language) -> Vec<(SharedString, SharedString)>` (localized labels; skips the folders the message is in, except Archive)
  - Purpose: Eligible move destinations for the selected message.
  - Behavior: Empty unless `command_enabled(MoveToFolder)` allows moving (not in the Trash or Sent). Otherwise returns `(display_name, path)` pairs for folders in the message's account, excluding forbidden manual-move destinations (sent, drafts, flagged, etc.).

##### Context: `module`

- **`message_has_folder`** (`storage`, imported)
  - Signature: `fn message_has_folder(csv: &str, folder_path: &str) -> bool`
  - Purpose: Checks whether a comma-separated folder list contains a path.
  - Behavior: Splits on commas, ignores empty segments, compares paths exactly.
- **`folder_display_name`** (pub, L92)
  - Signature: `pub fn folder_display_name(folder: &Folder, language: Language) -> String`
  - Purpose: Localized display name for a storage folder.
  - Behavior: Uses `folder.display_name` when set; otherwise maps system paths to localized mailbox names via `MailboxKind`, falling back to the raw path.
- **`system_folder_label`** (private, L99)
  - Signature: `fn system_folder_label(path: &str, language: Language) -> String`
  - Purpose: Maps a system folder path to a localized label.
  - Behavior: Matches known system paths to `MailboxKind` display names; unknown paths pass through unchanged.
- **`label_for`** (private, L113)
  - Signature: `fn label_for(id: &CommandId, language: Language, ctx: &CommandContext) -> SharedString`
  - Purpose: Localized label for a command id.
  - Behavior: Uses locale keys for standard commands; flag toggles between Flag/Unflag based on starred state; move commands use folder display names.
- **`command_enabled`** (pub, L141)
  - Signature: `pub fn command_enabled(id: &CommandId, ctx: &CommandContext) -> bool`
  - Purpose: Whether a command can run in the current context.
  - Behavior: Always enables compose/settings/sidebar. Message commands require a selection and apply folder-state rules (e.g. delete disabled in trash, restore only in trash, archive disabled when already archived or in trash). `MessageDeletePermanent` runs from any folder whenever a message or a selection is there (Thunderbird's Shift+Delete).
- **`command_listed(id, ctx, shift)`** (pub): whether a menu lists `id`: `command_enabled`, except that outside the Trash `MessageDeletePermanent` replaces `MessageDelete` only while `shift` is held (user decision); in the Trash it is the only delete. Used by `row_menu_groups`, `palette_commands` and `app_menus::push_if_enabled` (the last two with `shift = false`). Test: `deleting_for_good_skips_the_trash_from_any_folder`.
- **`row_menu_groups`** (pub)
  - Signature: `pub fn row_menu_groups(language: Language, ctx: &CommandContext, shift: bool) -> Vec<Vec<CommandEntry>>`
  - Purpose: Actions of a list row's right-click menu, by block, in Gmail's order (reply all/reply/forward; archive/restore/delete/delete permanently/read/star; move/junk; find from sender; print).
  - Behavior: Lists only what `command_listed(.., shift)` allows (`render_row_menu` passes `window.modifiers().shift` and redraws on `on_modifiers_changed`, so holding Shift turns Delete into Delete permanently); Move (`MoveToFolder` with an empty path, labeled `ToolbarMove`) needs a non-empty `move_targets`; empty blocks are dropped.
- **`CommandContext::move_targets`** leaves out `list_folder`, the folder the list shows, in one account or in all (`RootView::list_folder`; `None` in a search).
- **`split_move_targets`** (pub)
  - Purpose: Splits move targets into the folders and the fixed block, in the order Junk, Trash, Archive.
- **`row_menu_icon_dot`** (pub)
  - Purpose: Mark as unread carries the dot of unread mail on its icon, as its toolbar button; Mark as read doesn't.
- **`list_title`** (private, `root`): the list's title: "Search" during a search, else the mailbox it shows.
- **`search_scope`** (module): `folder_slug` (a folder's name in lowercase, without accents or special characters, dashes for spaces: "Minha Pasta!" → `minha-pasta`; levels stay apart: `thinksoft/pendencias`), `typed_slugs` (`.` works as the delimiter too), `split_scope` (`slug: text`, the colon followed by a space or nothing), `scope_prefix` (what the folder menu types).
- **`folders_of_slug`** / **`search_scope`** / **`search_results`** (private, `root`): a search limited to a folder: the slug stands for that folder in every account, in both languages of the app; a word naming no folder is plain text (`re: hello`), and a scope without text lists the whole folder. `list_folder` gives the scope's folder when it is one.
- **`FolderMenu`** / **`open_folder_menu`** / **`render_folder_menu`** (private, `root`): right-click on a sidebar mailbox: Search in this folder (`search_for`, also behind `find_from_sender`), New folder, and for non-system folders New subfolder, Rename and Delete; a unified mailbox only offers Search.
- **`FolderDialog`** / **`open_folder_dialog`** / **`submit_folder_dialog`** / **`render_folder_dialog`** / **`folder_name_problem`** (private, `root`): the name of a new or renamed folder: only its own level, never its parent's; an empty name, one with `/` or one the account has is refused in place. What is open follows a rename of it or of its parent (`follow_folder_rename`, on `SyncEvent::FolderRenamed` for server accounts). Enter confirms, Escape cancels.
- **`attach_update_dialog(updater, window, cx)`** (pub(crate), `root`): creates the `UpdateDialog` (from `main`), observed for redraws. **`close_menus_under_dialog`** (private): menus are deferred (drawn above everything), so the row/reader/attachment/filter/move/shield/folder menus close while the update dialog is up. **`quit_then`** / **`quit_pending`** (private fields): what runs as BGMail quits, and a quit on its way behind held mail. **`queue_before_quit(before_quit)`** (pub(crate)): sets it, or with a quit pending chains it after the earlier one. **`take_before_quit()`** (pub(crate)). **`may_quit`** returns `false` at once while a quit is pending (it quits once the mail is out), and drops `quit_then` when a draft keeps BGMail open. Test: `a_quit_asked_while_held_mail_goes_out_joins_it`. **`open_update_dialog(cx)`** (private): it, while up; drawn last over the content and over the first-run setup. **`dialog_open(cx)`** (private): the folder or update dialog is up — the palette, commands, the find bar, the search field (`focus_search_input`) and the reader's menus stay shut behind it.
- **`confirm_delete_folder`** / **`delete_folder`** (private, `root`): asks, saying the mail goes to the Trash (on Gmail, `FolderDeleteGmailToTrash`: except what is also in the Inbox, another folder or starred, which stays), then deletes; if it was open, the unified Inbox takes over.
- **`sidebar_ordered`** (pub(crate), `store::adapter`) / **`folder_tree_position`** (private, `root`): a folder's subfolders (levels of its display name, joined with `/`) come right after it, indented by `SUBFOLDER_INDENT` per level and showing only their own name; a level with no folder of its own stays in the name.
- **`sidebar_shows_selected`** (private, `root`): whether the sidebar marks a mailbox as selected; none is during a search, whose results come from every folder.
- **`search_result_key`** (private, `root`): orders search results (`reload_message_list`): starred ones outside the Trash first, then by the first of their folders in sidebar order, all accounts together, newest first within each; Flagged doesn't count as a folder.
- **`shortcut`** (pub)
  - Signature: `pub fn shortcut(id: &CommandId) -> Option<(&'static str, &'static str)>`
  - Purpose: (macOS, other) chords shown beside a menu action, the same as its toolbar button; Delete permanently shows `LIST_DELETE_PERMANENT_MAC`/`_OTHER`; `None` for Restore and Move.
- **`row_menu_icon`** (pub)
  - Signature: `pub fn row_menu_icon(id: &CommandId, ctx: &CommandContext) -> Option<IconName>`
  - Purpose: Icon of a menu action, the same as its toolbar button; Restore and Print use their own, and the star is filled when the target has one.
- **`palette_commands`** (pub, L163)
  - Signature: `pub fn palette_commands(language: Language, ctx: &CommandContext) -> Vec<CommandEntry>`
  - Purpose: Builds the filtered command palette list.
  - Behavior: Starts with global commands; adds message actions and move targets when a message is selected; filters through `command_enabled` and attaches localized labels.
- **`command_matches_query`** (pub, L194)
  - Signature: `pub fn command_matches_query(label: &str, query: &str) -> bool`
  - Purpose: Case-insensitive substring filter for the palette.
  - Behavior: Empty or whitespace-only queries match everything; otherwise compares ASCII-lowercased label against query.
##### Context: `module (tests)`

- **`ctx_with_message`** (private, L208)
  - Signature: `fn ctx_with_message()`
  - Purpose: Builds a test `CommandContext` with inbox or trash message.
  - Behavior: Constructs message detail and folder map for unit tests.

- **`delete_disabled_in_trash_restore_enabled`** (private, L257)
  - Signature: `fn delete_disabled_in_trash_restore_enabled()`
  - Purpose: Test: trash enables restore/permanent delete, disables normal delete.
  - Behavior: Uses trash context and asserts enabled/disabled flags.

- **`inbox_message_can_delete_not_restore`** (private, L265)
  - Signature: `fn inbox_message_can_delete_not_restore()`
  - Purpose: Test: inbox message allows delete, not restore.
  - Behavior: Asserts delete enabled and restore disabled for inbox message.

- **`palette_never_lists_command_palette_action`** (private, L272)
  - Signature: `fn palette_never_lists_command_palette_action()`
  - Purpose: Test: palette does not list itself.
  - Behavior: Ensures no palette entry mentions command palette in EN/PT.

- **`palette_without_message_omits_message_actions`** (private, L283)
  - Signature: `fn palette_without_message_omits_message_actions()`
  - Purpose: Test: no message commands without selection.
  - Behavior: Default context omits delete/archive/move entries but includes compose.

- **`palette_with_message_includes_move_targets`** (private, L296)
  - Signature: `fn palette_with_message_includes_move_targets()`
  - Purpose: Test: selection adds move-to-folder entries.
  - Behavior: Inbox message context includes at least one `MoveToFolder` command.

- **`flag_label_reflects_starred_state`** (private, L305)
  - Signature: `fn flag_label_reflects_starred_state()`
  - Purpose: Test: flag label becomes Unflag when starred.
  - Behavior: Starred message yields Unflag label for toggle-flag command.

- **`command_filter_is_case_insensitive`** (private, L312)
  - Signature: `fn command_filter_is_case_insensitive()`
  - Purpose: Test: query matching is case-insensitive.
  - Behavior: ARCH matches Archive Message; junk does not.

- **`move_targets_exclude_sent_drafts_and_flagged`** (private, L318)
  - Signature: `fn move_targets_exclude_sent_drafts_and_flagged()`
  - Purpose: Test: forbidden folders excluded from move list.
  - Behavior: Sent, drafts, and flagged paths absent; user folder present.

### `src/compose.rs`

Real compose window (new message, reply, reply all, forward). GPUI-free
logic (validation, draft building, attachment reading/merging, titles,
focus choice) lives in module functions so it is unit-tested without a
window.

#### Types / constants

- **`COMPOSE_DEFAULT_WIDTH`** / **`COMPOSE_DEFAULT_HEIGHT`** (pub, L32/L34)
  - Purpose: Default compose window size (790×720): the floor of the first open, which is as wide as `toolbar_width` in the app's language (815–897 in the app).
  - Behavior: Used by `Config::default` and `default_compose_size`; clamped upward by `clamp_compose_size`.

- **`COMPOSE_MIN_WIDTH`** / **`COMPOSE_MIN_HEIGHT`** (pub, L36/L38)
  - Purpose: Minimum compose window size (480×400).
  - Behavior: Enforced by `clamp_compose_size` and the window's `window_min_size`.

- **`COMPOSE_POSITION_UNSET`** (pub, L42)
  - Purpose: Sentinel coordinate (-1) stored when the window was never placed.
  - Behavior: Negative x/y make `open_bounds` center the window.

- **`ATTACHMENT_LIMIT_BYTES`** (pub, L46)
  - Purpose: Total attachment cap per message (25 MB = 26 214 400 bytes).
  - Behavior: Checked from file metadata before reading (`read_attachments`) and again on merge (`merge_attachments`); `build_draft` checks attachments and the body's images together.

- **`BODY_IMAGE_LIMIT_BYTES`** (pub) — 5 MB, largest image file put in the body (the compose `FormatBar`'s limit).

- **`KEY_CONTEXT`** (private, L49) — `"ComposeView"`, key context of the compose root (scopes the send shortcut).

- **`SEND_MAC`** / **`SEND_OTHER`** (pub, L51/L53)
  - Purpose: Send shortcut (`cmd-enter` / `ctrl-enter`).
  - Behavior: Bound to `ComposeSend` in `KEY_CONTEXT` by `ensure_key_bindings`.

- **`FIELD_LABEL_WIDTH`** (private, L56) — 72 px label column of every header row.

- **`BODY_MIN_LINES`** (private, L58) — 12-row minimum body height (big click target).

- **`ComposeAccount`** (pub, L91)
  - Signature: `pub struct ComposeAccount { id: i64, name, email, can_send: bool, signature_new: Option<i64>, signature_reply: Option<i64> }`
  - Purpose: An account offered in the From picker (built by `RootView::compose_accounts`).
  - Behavior: `can_send == false` for local/demo accounts (listed, marked "Can't send", rejected on Send).

- **`ComposeInit`** (pub, L101)
  - Signature: `pub struct ComposeInit { account_id: Option<i64>, draft: mail_core::Draft, replaces_outgoing: Option<i64>, quoted_original: Option<QuotedOriginal>, signature: Option<SignatureSlot>, quote_in_editor: bool }`
  - Purpose: Prefill for reply / reply all / forward (built by `RootView::reply_to_selected`, `signature: Some(Reply)`, `quote_in_editor` when the editor holds the original: a forward, or a reply whose quote couldn't be kept out), a `mailto:` (`Some(NewMail)`) and for editing an unsent message (`compose_init_from_outgoing`, which sets `replaces_outgoing` to its outbox row id and `signature: None`: its text has its signature).

- **`AddressField`** (private enum, L109) — `To | Cc | Bcc`, the address-list fields.

- **`ComposeFocus`** (private enum, L117) — `To | Body`, initial keyboard focus.

- **`ComposeFields`** (private, L124) — snapshot of to/cc/bcc/subject/body text for validation, the body's HTML (images as `cid:` of `image_content_id`), its `images` and the `cid_salt` that named them.

- **`ReplyHeaders`** (private, L134) — `in_reply_to` + `references` carried from the init draft.

- **`ComposeErrors`** (private, L142)
  - Purpose: Per-field address errors (inline under To/Cc/Bcc) plus a banner message.
  - `field(f)` returns the field's error; `field_mut(f)` its slot; `has_field_errors()` is true when any of to/cc/bcc is set.

- **`AttachmentBatch`** (private, L173) — result of a background read: `files`, `too_large` (cap hit), `failed` (unreadable names).

- **`ComposeKeysBound`** (private global, L183) — marker so the send bindings are registered once per app.

- **`ComposeView`** (pub, L188)
  - Purpose: GPUI entity of the compose window.
  - Behavior: Owns `TextInput` entities for To/Cc/Bcc/Subject, a `TextArea` body (inside a scroll container tracked via `body_scroll`), the From index + picker state, Cc/Bcc visibility, attachments (+ count of background loads), reply headers, `ComposeErrors`, `sending`/`edited` flags, weak `RootView`, its own `AnyWindowHandle`, last reported bounds, last title, cached white-background pref and the `Changed` subscriptions.

#### Functions / methods

##### Context: `module`

- **`open_bounds`** (pub)
  - Signature: `pub fn open_bounds(origin: Point<Pixels>, window_size: Size<Pixels>, ui_scale: f32, toolbar: Pixels, main: Option<Rc<dyn PlatformDisplay>>, cx: &App) -> Bounds<Pixels>`
  - Behavior: `main` is the main window's display (`Window::display`), else the primary one (Wayland names none). Never placed (`compose_position_is_unset`): centered on `main` at `default_compose_size(ui_scale, toolbar)`, fitted to `main` (the stored size is then only an older default). Placed: the stored origin and size, widened to that default width (a size saved by an older version, a wider language or zoom), fitted to `display_of(origin, …)` and moved back onto it by `keep_on_display`. `RootView::open_compose_with` passes `toolbar_width` measured with `text_width` and `window.display(cx)`. Tests `a_never_placed_compose_window_opens_at_the_default_size`, `a_placed_compose_window_fits_the_display_it_is_on`, `a_widened_compose_window_stays_on_its_display`.
- **`display_of(origin, displays, main)`** (pub): the display whose bounds hold `origin`, else `main` (a monitor since unplugged), else `None`.
- **`keep_on_display(bounds, display)`** (pub): moves `bounds` left/up by what passes the display's right/bottom edge, then right/down to its left/top edge; the size is unchanged.
- **`default_compose_size(ui_scale, toolbar)`** (pub): `max(COMPOSE_DEFAULT_WIDTH, toolbar)` × the default height, times the UI zoom (a non-positive or non-finite scale counts as 1).
- **`toolbar_text(language)`** (pub): the toolbar's translated text with the size it is drawn at: Send's (`ui_text_size(-1)`, `Button`'s); the font menu's label has the fixed `format_bar::FAMILY_LABEL_WIDTH`.
- **`toolbar_width(language, measure)`** (pub): `COMPOSE_TOOLBAR_CHROME` (icons, gaps and padding, 732 in the app in every language, plus `FAMILY_LABEL_WIDTH` and 16 of slack) plus `toolbar_text` measured. Test `the_toolbar_needs_its_chrome_and_its_translated_texts`.
- **`text_width(window, text, size)`** (pub): `WindowTextSystem::layout_line` width in `COMPOSE_FONT` (Helvetica, the window's font), so fallbacks and shaping (CJK, Arabic, Devanagari) count as drawn. Test `text_width_measures_the_text_as_drawn`.
- **`fit_compose_size(wanted, screen)`** (pub): within the screen less `COMPOSE_SCREEN_MARGIN` (40), then `clamp_compose_size`. Tests `a_first_compose_window_fits_its_toolbar_and_the_screen`, `a_never_placed_compose_window_opens_at_the_default_size`.
- **`clamp_compose_size`** (pub, L77) — max of each dimension with the minimums.

- **`compose_position_is_unset`** (pub, L85) — true when x or y is negative.

- **`compose_body_colors`** (private, L961)
  - Signature: `fn compose_body_colors(white_background: bool) -> (Option<Hsla>, Option<Hsla>)`
  - Behavior: White-background pref → `(white, black)` (dark text on white, mirroring the reader); otherwise `(None, None)` (theme colors).

- **`ensure_key_bindings`** (private, L1039)
  - Behavior: First call binds `SEND_MAC`/`SEND_OTHER` → `ComposeSend` in `KEY_CONTEXT` and sets `ComposeKeysBound`; later calls are no-ops.

- **`set_input`** (private, L1051) — `TextInput::set_content` on an entity (no `Changed` event).

- **`window_title`** (pub, L1056) — localized "New Message" (`Key::ComposeWindowTitle`), used by root for the initial title.

- **`title_for_subject`** (private, L1062) — trimmed subject, or `window_title` when blank.

- **`account_index`** (private, L1073)
  - Behavior: Position of `id` in `accounts`; else first `can_send` account; else 0.

- **`account_label`** (private, L1080) — `Name <email>`, or the bare email when the name is blank.

- **`initial_focus`** (private, L1091)
  - Behavior: `Body` when the init draft has `in_reply_to` or recipients (replies: caret before the quote); `To` for blank messages and forwards.

- **`invalid_address_message`** (private, L1101) — localized `"Invalid address: a, b"`.

- **`parse_field`** (private, L1110) — `mail_core::parse_address_list`; invalid tokens become `(vec![], Some(message))`.

- **`build_draft`** (private, L1120)
  - Signature: `fn build_draft(from: Option<&ComposeAccount>, fields: &ComposeFields, reply: &ReplyHeaders, attachments: &[OutgoingAttachment], language: Language) -> Result<Draft, ComposeErrors>`
  - Behavior: Errors in order: invalid tokens per field; no recipients at all (`ComposeNoRecipients` banner); missing or local From account (`ComposeLocalAccount` banner); body over `MAX_BODY_BYTES`; attachments + body images over `ATTACHMENT_LIMIT_BYTES` (`ComposeAttachTooLarge`). On success: `from = Address(name, email)`, trimmed subject, `reply_text` as `text`, `message_html`, reply headers, a copy of the attachments and the body's images as `OutgoingInlineImage`s (only with HTML).

- **`image_content_id(image, salt)`** (private) — `ii_<salt hex>_<image id>@bgmail`, the Content-ID an image of the body goes out with (Gmail's `ii_` names), unique to the message through the salt (`root::unique_token` at send; RFC 2045).

- **`attachments_total`** (private, L1162) — sum of attachment byte lengths.

- **`attachment_name`** (private, L1167) — file name of a path (lossy), or the whole path when it has none.

- **`read_attachments`** (private, L1176)
  - Signature: `fn read_attachments(paths: &[PathBuf], used: usize, cap: usize) -> AttachmentBatch`
  - Behavior: Blocking (run via `background_spawn`). Non-files/unreadable → `failed`; files that would exceed `cap` (metadata size, re-checked after reading) → skipped with `too_large`; others read with `mail_core::guess_mime_type`.

- **`merge_attachments`** (private, L1212) — appends files while the total stays within `cap`; returns whether any was rejected.

- **struct `QuotedOriginal`** / **`reply_html`** / **`reply_text`** / **`toggle_quote`** / **`build_quote_view`** / **`render_quote`** (private, `compose`): what a reply quotes, the HTML and plain-text versions sent, and the quote below the editor. `render_guard` is the guard the formatted quote is marked in (`quote_mark`, a `RenderMark` per window; the quote view's `Rendered` reaches it through `_quote_subscription`, as in the reader; **`drop_quote_view`** forgets view, build, mark and subscription together); `None` when it already crashed the app, so the quote shows as text, as does what `try_parse` refuses.
- **struct `QuoteToggleColors`** / **`quote_toggle_colors`** (private, `compose`): colors of the `⋯` button, from the light theme over a white page.
- **`default_mail_app`**: `status()` / `set_default()` (pub, per OS), enums `Status`, `Outcome`, `Error`; on Linux `status_with` / `set_default_with` / `status_from_query` / `application_dirs`.
- **`instance`**: `mailto_argument` / `lock_profile` / `hand_over` / `listen`, `ProfileLock`, `ACTIVATE` (pub); `lock_at` (file lock at `instance.lock`; I/O failure = `Unavailable`, which starts anyway), `hand_over_through` (retries while the running process starts), `forward_through`, `serve`, `read_message`, `new_token`, `write_private`, `instance_file` (private): one process per profile; a later launch hands over its `mailto:` link, or `ACTIVATE` to show the window, and exits. Test `only_one_process_holds_the_profile` waits (up to 5 s) for a released lock to come back: a process another test starts shares it between fork and exec.
- **`refresh_default_app`** / **`make_default_app`** / **`render_default_mail_app`** / **`default_app_message`** (private, `settings`): the Settings row.
- **`message_html`** / **`body_selection_color`** / **`body_link_color`** / **`body_scrollbar_colors`** (private, `compose`): what is sent, and the body's page colors (links on a white page take the light theme's `text_accent`). The formatting bar is `format_bar::FormatBar` (below), held as `format_bar`; its `ImageFailed` goes to the banner.
- **`has_edits`** (`pub(crate)`, `compose`): whether replacing the content would lose typed text.
- **`quotable_text`** (pub, `mail_html`): a plain-text original for a reply's quote.
- **`DocumentColors::dark_page`** (pub, `mail_html`): colors for `html_view` to keep text readable on a dark page.
- **`quotable_html`** (pub, `mail_html`): the original's sanitized body for a reply's quote, without `cid:` images.
- **struct `BulkSelection`** (`commands`) and **`bulk_move_targets`** (private): what commands know about a multiple selection; folders all its accounts share.
- **`delete_forever_confirm(language, count)`** (pub, `locale`): question before a bulk permanent deletion.
- **`attachment_error_message`** (private, L1232) — banner text combining `ComposeAttachTooLarge` and `ComposeAttachReadFailed: names`; `None` when nothing failed.

##### Context: `ComposeView`

- **`new`** (pub, L234)
  - Signature: `pub fn new(accounts: Vec<ComposeAccount>, contacts: Vec<Contact>, signatures: Vec<SignatureEntry>, root: WeakEntity<RootView>, white_background: bool, init: Option<ComposeInit>, window: &mut Window, cx: &mut Context<Self>) -> Self`
  - Behavior: Ensures key bindings, creates the editors (To placeholder `ComposeFieldPlaceholder`, body placeholder `ComposeBodyPlaceholder`, `min_lines(BODY_MIN_LINES)`, `track_scroll`), subscribes to `Changed` (address fields clear their error; all mark edited), picks the From account and calls `apply_init`.

- **`apply_init`** (pub(crate), L305)
  - Behavior: Closes the format bar's dropdown and cancels an image still being picked or read (`FormatBar::cancel_image`: it was for the content going away). Replaces every field from `init` (blank when `None`): From via `account_index(init.account_id)`, `replaces_outgoing`, To/Cc/Bcc via `format_address_list`, subject, body signed by `sign_body` (caret at start), attachments, reply headers; the signature slot (blank → `NewMail`; `init.signature`; `None` → the signature doesn't follow the account) and `forward`; shows Cc/Bcc when prefilled; clears errors, menus and `edited`; focuses per `initial_focus`. Root calls it when a reply is opened while the window is already open.

- **`sign_body`** (private) — the body as `signatures::body_with_signature` of the text (above the original when `quote_in_editor`) with the From account's signature for this slot (when it follows the account), as a document; the signature's range (empty where one goes) becomes the editor's tracked range and its id the tracked tag; a message whose signature doesn't follow the account (an edited unsent one) gets the one it already has back as saved (`find_signature`; formatting and images included) and tracks it, and returns its images so `apply_init` drops their copies from the attachments (one per image, same name, type and bytes: another copy is the user's own). Not an edit.
- **`account_signature`** / **`signature_entry`** (private) — the signature the From account puts in this message; a saved one by id, only with something in it (an empty one signs nothing).
- **`use_signature`** (private) — replaces the tracked range with signature `id`'s document (`None` or an empty one empties it); into an empty range with the room of `signature_insertion`; the tracked range follows where the document landed and the tag is its id; the caret stays (`caret_after_replace`). One undoable step, not an edit (it loses nothing typed).
- **`signature_in_body`** (private) — `signatures::signature_in_body` of the body and its tracked tag: read from the text, so undo can't leave it stale. A signature still as it was put in (`inserted_signatures`: the text each had when inserted in this body) counts as `Saved` even if the settings changed it since. The picker checks it; From changes use `needs_signature_change`.
- **`set_signatures`** (pub(crate)) — replaces the saved signatures offered; the body keeps its copy. **`update_signature`** (pub(crate)) — takes one edited signature's saved form (added when new).
- **`toggle_signature_menu`** / **`pick_signature`** / **`manage_signatures`** (private) — the toolbar's signature menu; picking uses it, counts as an edit when the body changed (the user's choice), and focuses the body; "Manage signatures…" opens Settings ▸ Signatures (deferred, through root).
- **`render_signature_picker`** (private) — Gmail's "Insert signature": `IconName::Signature` button left of Attach, a `ContextMenu` above it (No signature ✓ when the body holds nothing, each saved one ✓ when the body holds it as saved, Manage signatures…).

- **`set_white_background`** (pub(crate), L340) — updates the cached pref and notifies on change.

- **`mark_edited`** (private, L347) — sets `edited` and notifies.

- **`on_address_changed`** (private, L353) — clears that field's inline error, marks edited.

- **`toggle_cc_bcc`** (private, L359) — flips Cc/Bcc row visibility.

- **`toggle_from_menu`** / **`close_from_menu`** (private, L364/L369) — open/close the From picker (never opens without accounts); closing also closes the signature menu and the format bar's dropdown.

- **`select_from_account`** (private, L375) — sets the From index (when in range), clears the banner, closes the picker; a new account swaps the body's signature for its own (`use_signature`) when the signature follows the account and `needs_signature_change`, as in Gmail. Not an edit, unless the signature replaced was edited (that loses typing; undo brings it back).

- **`selected_account`** (private, L383) — the chosen `ComposeAccount`, if any.

- **`fields(cx, cid_salt)`** (private, L387) — snapshots the editors into `ComposeFields`, the body's images named with `cid_salt`.

- **`can_send_now`** (private, L397) — no attachment loads pending and not already sending.

- **`send_message`** (pub(crate), L405)
  - Signature: `pub(crate) fn send_message(&mut self, cx: &mut Context<Self>)`
  - Behavior: No-op unless `can_send_now`. Runs `build_draft`; on errors stores them (showing Cc/Bcc when they hold one). On success sets `sending` and, in a spawned task (the menu action reaches here while `RootView` is leased), calls `RootView::send_draft(account_id, draft, replaces_outgoing)`, then `finish_send`; when sent, notifies `on_compose_window_closed` and removes the window via the stored handle.

- **`finish_send`** (private, L454) — clears `sending`; on `Err` shows the message in the banner; returns whether it was sent.

- **`attach_file`** (pub(crate), L465) — `prompt_for_paths` (files, multiple) then `attach_paths` with the selection.

- **`attach_paths`** (private, L482)
  - Behavior: Increments pending loads (Send disabled), runs `read_attachments` on `background_spawn` with the bytes already attached, then `finish_attachments`. Also used by drag-and-drop (`ExternalPaths`).

- **`finish_attachments`** (private, L503) — decrements pending loads, merges under the cap, marks edited when files were added, shows `attachment_error_message` in the banner.

- **`remove_attachment`** (private, L520) — removes the chip at `index` and marks edited.

- **`dismiss_error`** (private, L527) — hides the banner.

- **`discard_draft`** (pub(crate), L534)
  - Behavior: Closes immediately when nothing was edited; otherwise `window.prompt(Warning, ComposeDiscardConfirm, ComposeDiscardDetail, [Discard, Cancel])` and closes only on Discard.

- **`close_window`** (pub(crate), L559) — deferred: notifies `RootView::on_compose_window_closed`, then removes the window.

- **`sync_menus_if_active`** (private, L571) — `app_menus::sync_compose_menus` while the window is active.

- **`sync_title`** (private, L578) — sets the platform title to `title_for_subject` when it changed (follows subject edits and language).

- **`render_toolbar`** (private, L586) — Discard (trash), the `FormatBar`, "Loading attachments…" while reads run (no "Draft saved": drafts save silently, as in Thunderbird), the signature picker, Attach, Send (dimmed and inert unless `can_send_now`).

- **`render_header`** (private, L640) — From picker row, To row (+ Cc/Bcc toggle), optional Cc/Bcc rows, Subject row, each with its inline error.

- **`render_from_picker`** (private, L698) — chosen account label + "Can't send" (warning color) for local accounts + chevron; renders the menu when open.

- **`render_from_menu`** (private, L742) — `ui::ContextMenu` of accounts (local ones with a "Can't send" hint), `deferred(anchored())` under the From value.

- **`cc_bcc_toggle`** (private, L768) — compact Cc/Bcc toggle that keeps the To row height.

- **`field_row`** (private, L793)
  - Signature: `fn field_row(&self, label: &'static str, value: AnyElement, trailing: Option<AnyElement>, error: Option<&str>, border: Hsla) -> impl IntoElement`
  - Behavior: Fixed label column, value at `ui_text_size(-1)`, optional trailing control, error line (`Color::Error`) aligned with the value, bottom border.

- **`render_attachments`** (private, L837) — chip per attachment: `attachments::file_family` icon, name, `attachments::human_size`, remove button with tooltip.

- **`render_error_banner`** (private, L906) — error icon + message + dismiss, above the toolbar; `None` without a banner.

- **`render_body`** (private, L938) — scrollable (`track_scroll`) body with the white-background colors; mouse-down anywhere in it focuses the text area.

##### Context: `Render for ComposeView`

- **`render`** (private, L970)
  - Behavior: Defers `root.sync_compose_window_bounds` when bounds changed; syncs menus and title; root has `key_context("ComposeView")`, actions `ComposeSend`/`ComposeAttach`/`ComposeDiscard`/`ComposeClose`, file drop target (`drag_over` highlight + `on_drop::<ExternalPaths>` → `attach_paths`); lays out header, chips, body, banner, toolbar, plus a full-window click catcher while the From picker, the signature menu or a format dropdown is open.

##### Tests (`#[cfg(test)]`)

- `compose_body_uses_white_background_when_reader_pref_is_on`, `clamp_compose_size_*`, `compose_position_unset_detects_negative_coordinates`, `window_title_is_localized`, `title_follows_subject_or_falls_back`, `send_shortcuts_parse` — window/geometry/title contracts.
- `account_index_prefers_requested_then_sending_account`, `account_label_shows_name_and_email`, `initial_focus_is_body_for_replies_and_to_otherwise` — From choice and focus.
- `build_draft_maps_fields_and_reply_headers`, `build_draft_reports_invalid_tokens_per_field`, `build_draft_requires_a_recipient_and_a_sending_account`, `compose_errors_field_mut_targets_the_field`, `invalid_address_message_is_localized` — validation contract.
- `read_attachments_reads_files_and_reports_failures`, `merge_attachments_enforces_cap`, `attachment_name_uses_file_name`, `attachment_error_message_combines_parts`, `attachment_limit_is_25_mb` — attachments contract.
- Signatures (helpers `signed_database`, `composing_signed`, `body_text`): `a_new_message_is_signed_and_takes_the_signature_of_its_from` (signed after a blank line, not an edit; From swaps it, caret kept; picker removes and re-adds), `changing_from_on_an_untouched_message_leaves_it_untouched`, `after_undoing_a_change_of_from_the_next_one_still_signs_right`, `the_signature_menu_picks_removes_and_leads_to_the_settings` (menus exclusive, pick focuses the body, an empty one signs nothing, Manage opens Settings ▸ Signatures), `the_signatures_offered_follow_the_settings` (`update_signature`, `set_signatures`), `a_re_edited_reply_is_signed_above_its_quote`, `an_unsent_message_gets_its_signature_back_with_its_logo`, `a_reply_is_signed_above_its_quote_and_sends_the_images` (`cid:` before `gmail_quote`, Content-ID salted per message, image sent, left out of the plain text), `a_forward_is_signed_above_the_forwarded_message`, `an_edited_unsent_message_keeps_its_own_signature`.

### `src/format_bar.rs`

The formatting toolbar of a rich editor (moved out of `compose`), shared by the
compose window and the signature editor.

- **const `MAX_IMAGE_WIDTH`** (pub) — 600 CSS px, widest an image goes in at.
- **const `MAX_IMAGE_PIXELS`** (pub) — 40 megapixels, most an image put in the text may have (a small file can hold a huge picture).
- **`family_label`** (pub(crate)) — menu name of a `FontFamily` (localized generic families; font names as they are).
- **enum `FormatMenu`** (private) — `Font | Size | Color | Align`, the open dropdown.
- **enum `ImageError`** (pub) — `TooLarge(limit)`, `Unsupported`, `TooManyPixels`, `Unreadable(detail)`; **`message(language)`** localized (`FormatImageTooLarge` + `human_size`, `FormatImageUnsupported`, `FormatImageTooManyPixels`, `FormatImageUnreadable: detail`).
- **`read_inline_image`** (pub) — `fn read_inline_image(path: &Path, max_bytes: usize) -> Result<InlineImage, ImageError>`: size from metadata first, then reads and calls `inline_image` with the file name.
- **`inline_image`** (pub) — `fn inline_image(name: String, data: Vec<u8>, max_bytes: usize) -> Result<InlineImage, ImageError>`: PNG, JPEG or GIF only (every mail client shows them; Outlook doesn't show WebP), by content (`image::guess_format`), dimensions from the header (over `MAX_IMAGE_PIXELS` refused), swapped when the EXIF orientation turns it sideways (`turns_sideways`, private: a phone's portrait photo), then `shown_size`.
- **`shown_size`** (private) — `width`×`height` narrowed to `MAX_IMAGE_WIDTH`, proportions kept.
- **enum `FormatBarEvent`** (pub) — `ImageFailed(String)` (localized).
- **struct `FormatBar`** (pub) — `editor: Entity<TextArea>`, `menu`, `max_image_bytes`, the image task, an observation of the editor (re-renders with its caret).
  - **`new(editor, max_image_bytes, cx)`** (pub); **`menu_open`** / **`close_menu`** (pub): for the owner's click catcher; **`cancel_image`** (pub): drops an image still being picked or read; **`image_pending`** / **`start_image_for_tests`** (test).
  - **`pick_image`** (private): ignored while one is picking (`picking_image`, cleared however it ends: picked, failed or cancelled); file picker (one file), `read_inline_image` on the background executor, then **`finish_image`** (private): `TextArea::insert_image` and focus, or `ImageFailed`.
  - **`format_body`** / **`toggle_format_menu`** (private): run a formatting command on the editor and keep typing there; open/close a dropdown.
  - **`render_bar`** (private): undo, redo, font, size, B/I/U, color, align, numbered/bullet lists, indent less/more, Insert image (`IconName::Image`), one row that wraps. The font menu's label is `FAMILY_LABEL_WIDTH` (84) wide whatever the font, a longer name ending in "…" (test `the_font_menu_is_as_wide_for_every_font`). **`render_style_button`**, **`render_menu_button`** (with a debug selector of its id), **`format_dropdown(content, cx)`** (`ui::hung_from_button`, above its button: the bars sit under their text), **`format_menu_of`**, **`render_font_picker`**, **`render_size_picker`**, **`render_align_picker`**, **`render_color_picker`** (private): its parts.
- Tests: `every_font_has_a_distinct_label`, `an_image_goes_in_at_its_size_up_to_a_mail_width`, `an_image_mail_clients_cant_show_or_too_big_is_refused`, `a_phone_photo_goes_in_the_way_it_shows` (helper `turned_jpeg`: EXIF Orientation 6), `a_small_file_with_a_huge_picture_is_refused`, `a_picked_file_is_read_with_its_name`, `a_read_image_goes_in_and_a_refused_one_is_reported` (`finish_image`), `one_dropdown_at_a_time_and_its_owner_can_close_it`, `image_errors_read_as_sentences`.

### `src/signatures.rs`

Which signature a message gets and where it goes (GPUI-free). Decided from
Gmail: per account one for new mail and one for replies/forwards; inserted
in the editor after what is written and before the quote, without the `-- `
line ("Insert this signature before quoted text in replies and remove the
'--' line").

- **struct `SignatureEntry { id, name, document: RichDocument }`** (pub); **`from_row`** (pub): a storage row read back (`read_document`).
- **`document_json`** / **`read_document`** (pub): a document's stored JSON; one that doesn't validate reads as its text; one that doesn't parse (a newer version, damage) keeps its `text` field when it can be read, else empty (a damaged signature never blocks a message).
- **enum `SignatureSlot`** (pub) — `NewMail | Reply` (replies and forwards).
- **`account_signature(account, slot)`** (pub) — the `ComposeAccount`'s choice.
- **`signature_offset(text, quote_in_editor)`** (pub) — end of the text (the quote isn't in the editor), or where the original starts when the editor holds it (`original_start`, else after the leading line breaks).
- **`find_signature(text, quote_in_editor, signatures)`** (pub) — the signature a body already has (an edited unsent message): the saved one whose plain text (images left out, as it went out) is the last block of what was written (whole lines, right above the original or at the end; the longest of several); its range and id. Words of the message are never taken for one.
- **`original_start(text)`** (pub) — the line where a held original starts: the forward header BGMail writes (`Key::ForwardHeader`, any language; `forward_start`) or the attribution line right above the `>` block the text ends with (`quote_start`); `None` without one.
- **`holds_original(text, is_reply)`** (pub) — whether a re-opened message holds its original: the forward header, or for a reply (it has In-Reply-To) the quote it ends with; the shape of a new message's own text doesn't count. `root` sets `quote_in_editor` from it.
- **enum `SignatureInBody`** (pub) — `Nothing`, `Saved(id)` (a saved signature as saved), `Edited`. **`signature_in_body(text, tracked, tag, signatures)`** (pub): what the tracked range holds — with a tag, that signature if its text is still as saved, else `Edited`; without one, the first saved signature with that text (empty signatures never match). **`needs_signature_change(held, wanted)`** (pub): whether the body must change to have `wanted`.
- **`signature_insertion(text, at, signature)`** (pub) — the document to insert at `at` (a blank line before it and a line to type on at the start; a blank line after it when text follows) and the signature's range in it.
- **`body_with_signature(text, quote_in_editor, signature)`** (pub; the offset is taken on the normalized text, so `\r\n` can't push it past the end) — the body document and the signature's range; without one (or an empty one), the text and the empty range where one goes.
- **`caret_after_replace(caret, replaced, inserted_len)`** (pub) — the caret stays before, moves with the text after, goes to the start from inside.
- **`new_signature_name(template, existing)`** (pub) — `template` with `{n}` numbered after the existing ones, skipping a taken name.
- Tests: `new_mail_and_replies_take_their_own_signature`, `the_signature_follows_a_blank_line_with_a_line_above_to_type_on`, `a_forward_is_signed_above_the_forwarded_message`, `without_a_signature_the_place_for_one_is_kept`, `a_signature_added_later_gets_the_same_room`, `a_signature_brings_its_images`, `the_caret_stays_out_of_a_replaced_signature`, `a_new_signature_is_numbered_after_the_others`, `the_signature_in_the_body_is_read_from_its_text` (twins told apart by the tag), `a_reply_holding_its_quote_is_signed_above_it`, `a_re_edited_reply_or_forward_is_signed_above_its_original`, `a_body_with_windows_line_endings_is_signed_inside_it`, `a_signature_from_a_newer_version_keeps_its_text`, `the_signature_an_unsent_message_has_is_found_above_its_original` (never words of the message).

### `src/sign_in_page.rs`

- **`sign_in_page(signed_in, provider, language)`** (pub(crate)): names the provider's brand; the self-contained HTML a browser sign-in ends on (logo and IBM Plex Sans as `data:`, `lang`/`dir`), laid out as the homepage; the mark's stroke is set in CSS (`var()` in an SVG attribute isn't read everywhere). **`css_variables(appearance)`** (private): `BrandColors` and the theme's `danger`.
- **`css_variables(colors)`** (private): theme colors as CSS custom properties.
- Tests: `the_page_speaks_the_language_of_the_app`, `the_page_has_the_logo_and_loads_nothing`, `both_themes_give_the_page_its_colors`.

### `src/signature_settings.rs`

Settings ▸ Signatures (Gmail's signature settings).

- **const `SAVE_DELAY`** (private) — 400 ms after the last edit before it saves.
- **const `SIGNATURE_IMAGE_LIMIT_BYTES`** (pub) — 1 MB per image: a signature goes out with every message.
- **const `EDITOR_MIN_LINES`** (private) — 5.
- **struct `SignaturesPage`** (pub(crate)) — the saved signatures, the selected one, its name `TextInput`, its `TextArea` + `FormatBar` (in a scroll box), the last image error, the pending save, the open defaults dropdown. Created by `SettingsView` on first show.
  - **`new`** (pub(crate)): editors, subscriptions (name/editor edits → `schedule_save`; `ImageFailed` → message, `on_release` → `save_on_release`), the database path (`RootView::database_path`); selects the first signature.
  - **`save_on_release`** (private): edits still waiting when the page goes are saved through `RootView::save_signature_now` while the main view is there (written at once; a compose window learns of it), else (quitting) written synchronously on a connection of its own.
  - **`reload`** (private): `RootView::signatures`.
  - **`select`** (private): nothing for the row already shown (its undo stays); else saves the shown one, cancels an image still being picked for it, then loads `id`'s name and document (not edits).
  - **`create`** (private): saves, `RootView::create_signature` named `new_signature_name(Key::SignatureDefaultName)`, selects it and selects its name to type over.
  - **`confirm_delete`** / **`delete`** (private): `window.prompt` (`SignatureDeleteConfirm`, `SignatureDeleteDetail`), then `RootView::delete_signature` (pending edits dropped), selecting the first left.
  - **`schedule_save`** / **`save_now`** / **`edited_signature`** (private): debounced save through `RootView::save_signature`; a blank name keeps the old one.
  - **`toggle_defaults_menu`** / **`close_menus`** (pub(crate); `close_menus` also from `SettingsView` when the section changes) / **`set_default`** (private): the defaults dropdowns; setting one keeps the account's other choice (`RootView::set_account_signatures`). **`defaults_menu_open`** (test).
  - **`render_list`**, **`render_editor`** (name field via `settings::input_box`, editor box with the bar under the text, error, Delete), **`render_defaults`** (accounts that can send: name, address, two pickers), **`render_default_picker`** (private). `Render`: hint, list, New signature, editor, defaults, and a click catcher while a dropdown is open.
- Tests (helper `page`): `a_new_signature_is_named_and_saves_its_edits` (debounced save, blank name kept, switching saves at once), `edits_still_waiting_are_saved_when_the_page_goes`, `at_quit_edits_still_waiting_go_straight_to_the_database`, `the_latest_edit_of_a_signature_is_the_one_written`, `clicking_the_signature_shown_keeps_its_undo`, `an_image_still_being_picked_stays_with_its_signature`, `its_dropdowns_close_together`, `each_account_picks_its_signatures_and_deleting_one_clears_them`; `settings.rs` `leaving_the_signatures_section_closes_its_dropdowns`.


### `src/config.rs`

#### Types / constants

- **`Config`** (pub, L22)
  - Signature: `pub struct Config { window_x, window_y, window_width, window_height, maximized, max_x, max_y, max_width, max_height, sidebar_width, list_width, load_remote_images, reader_white_background, compose_white_background, collapsed_accounts, compose_x, compose_y, compose_width, compose_height, …, auto_update }`
  - Purpose: Serializable persisted layout and privacy settings (logical pixels).
  - Behavior: Loaded from `~/.config/BGMail/config.json`. `#[serde(default)]` fills missing fields from `Default`. Tracks main-window geometry (restored and maximized frames), column widths, remote-image opt-in, reader/compose white-background prefs, collapsed sidebar account indices, compose-window bounds, and `auto_update` (automatic update checks; default on, also for configs that predate it).

#### Functions / methods

##### Context: `Default for Config`

- **`default`** (private, L71)
  - Signature: `fn default() -> Self`
  - Purpose: Supplies built-in defaults matching the app's initial layout.
  - Behavior: Sets main window 1100×720 at origin, sidebar 200px, list 360px, privacy flags off, empty collapsed list, and compose bounds centered-unset with default compose size from `compose` constants.

##### Context: `module`

- **`home_dir`** (private, L100)
  - Signature: `fn home_dir() -> Option<PathBuf>`
  - Purpose: Resolves the user's home directory without extra dependencies.
  - Behavior: Reads `HOME` (Linux/macOS) or falls back to `USERPROFILE` (Windows).

- **`config_path`** (pub, L108)
  - Signature: `pub fn config_path() -> Option<PathBuf>`
  - Purpose: Returns the fixed cross-platform config file path.
  - Behavior: Joins home with `.config/BGMail/config.json`; returns `None` when home cannot be determined.

- **`load`** (pub, L113)
  - Signature: `pub fn load() -> Config`
  - Purpose: Loads settings from disk with safe fallback.
  - Behavior: Reads via `config_path` and `load_from`; returns `Config::default()` when path or parse fails.

- **`load_from`** (private, L125)
  - Signature: `fn load_from(path: PathBuf) -> Config`
  - Purpose: Parses one config file path.
  - Behavior: Reads UTF-8 text, deserializes JSON to `Config`, or returns defaults on any failure.

- **`save_to`** (private, L133)
  - Signature: `fn save_to(path: &Path, config: &Config) -> std::io::Result<()>`
  - Purpose: Writes pretty JSON, creating parent directories.
  - Behavior: `create_dir_all` on parent, serializes with `serde_json::to_string_pretty`, then writes the file.

- **`config_path_uses_fixed_dot_config_location`** (private, L147)
  - Signature: `fn config_path_uses_fixed_dot_config_location()` (test)
  - Purpose: Asserts config lives under `.config/BGMail/config.json`.
  - Behavior: When `config_path()` is `Some`, checks suffix and `.config` segment.

- **`json_round_trips`** (private, L155)
  - Signature: `fn json_round_trips()` (test)
  - Purpose: Verifies full struct serde round-trip.
  - Behavior: Serializes a populated `Config` and deserializes back with equality.

- **`remote_images_are_blocked_by_default`** (private, L183)
  - Signature: `fn remote_images_are_blocked_by_default()` (test)
  - Purpose: Ensures privacy default for remote images.
  - Behavior: Default config and partial JSON without the field keep `load_remote_images == false`.

- **`collapsed_accounts_default_empty_and_round_trip`** (private, L192)
  - Signature: `fn collapsed_accounts_default_empty_and_round_trip()` (test)
  - Purpose: Validates collapsed-account persistence field.
  - Behavior: Default is empty; partial JSON preserves stored indices.

- **`compose_white_background_defaults_off`** (private, L199)
  - Signature: `fn compose_white_background_defaults_off()` (test)
  - Purpose: Ensures compose white background defaults off.
  - Behavior: Default and partial JSON keep the flag false.

- **`reader_white_background_defaults_off`** (private, L206)
  - Signature: `fn reader_white_background_defaults_off()` (test)
  - Purpose: Ensures reader white background defaults off.
  - Behavior: Default and partial JSON keep the flag false.

- **`missing_fields_fall_back_to_defaults`** (private, L213)
  - Signature: `fn missing_fields_fall_back_to_defaults()` (test)
  - Purpose: Confirms `#[serde(default)]` partial load behavior.
  - Behavior: JSON with only `sidebar_width` keeps that value and fills other fields from defaults.

- **`compose_bounds_default_to_centered_open_size`** (private, L221)
  - Signature: `fn compose_bounds_default_to_centered_open_size()` (test)
  - Purpose: Validates default compose geometry sentinels.
  - Behavior: Default has negative compose x/y and default width/height constants.

- **`missing_compose_fields_fall_back_to_defaults`** (private, L230)
  - Signature: `fn missing_compose_fields_fall_back_to_defaults()` (test)
  - Purpose: Ensures compose fields default when absent from JSON.
  - Behavior: Partial JSON yields default compose width and x.

- **`invalid_json_loads_defaults`** (private, L237)
  - Signature: `fn invalid_json_loads_defaults()` (test)
  - Purpose: Ensures corrupt files do not crash loading.
  - Behavior: Writes invalid text to a temp file and expects `Config::default()` from `load_from`.

- **`save_then_load_round_trips_on_disk`** (private, L245)
  - Signature: `fn save_then_load_round_trips_on_disk()` (test)
  - Purpose: End-to-end disk persistence test.
  - Behavior: Saves a non-default config to a temp path and reloads with equality.

- **`unique_temp_path`** (private, L273)
  - Signature: `fn unique_temp_path() -> PathBuf` (test helper)
  - Purpose: Generates a unique temp JSON path per test run.
  - Behavior: Combines system temp dir, process id, and nanosecond timestamp.


### `src/crash_guard.rs`

Guards against crash loops (a message that kills the renderer every time the reader reopens it at startup), not every way the process ends: a closed window, logout or task-manager kill must not cost a message its formatting. A message is on disk only while it is built and first painted; once rendered it is safe, and only a UI-thread panic while it shows blames it again. Aborts after that (stack overflow, out of memory while scrolling or resizing) blame nothing: they can't loop, since a start doesn't repeat them.

#### Types / constants

- **struct `Mark`** (private): one live render: marker path, token, message id, `rendered`.
- **static `MARKS`** / **`NEXT_TOKEN`** (private): every live `RenderMark`; tokens tell apart two renders of the same message (reply windows quoting it).
- **struct `CrashGuard`** (pub, Clone, PartialEq): a marker file path: the reader's (`reader-render.guard`) or reply quotes' (`quote-render.guard`) beside the mail database. The file lists one message id per line.
- **struct `RenderMark`** (pub): one formatted render, from before parsing until its view goes (`Drop` removes it and rewrites the marker).

#### Functions / methods

- **`marks()`** (private): locks `MARKS`, reading through poisoning.
- **`write_marker(path, marks, keep)`** (private): writes the ids of `path`'s marks passing `keep`, or removes the file when none does (best effort).
- **`install_panic_hook()`** (pub): called first in `main`, on the thread that becomes GPUI's UI thread; a panic there writes back every live mark, rendered or not (`write_back_all`), then runs the previous hook. Other threads' panics (sync, network) blame no message. **`install_panic_hook_for(which)`** (private): the same for the markers whose path passes `which` (tests).
- **`write_back_all(which)`** (private): `try_lock`, never blocking inside a panic; poisoned locks still read.
- **`CrashGuard::beside(db_path)`** / **`beside_for_quotes(db_path)`**: the reader's / quotes' guard for that database.
- **`CrashGuard::take_unfinished()`**: the ids left by a run that ended while rendering them; clears the file.
- **`CrashGuard::begin(id) -> RenderMark`**: registers a render of `id` and writes the marker.
- **`CrashGuard::finish_all()`**: app quitting on its own (app-level `on_app_quit` in `main`, which outlives the views): forgets the guard's marks and removes the file; marks dropped later don't bring it back.
- **`RenderMark::rendered()`**: first paint finished with nothing left to load (`HtmlViewEvent::Rendered`): the mark leaves the file, other marks of the same file stay.
- **`RenderMark::id()`** (test only): the message marked.
- Tests: a render cut short is reported once; a finished render leaves nothing on disk; a mark that goes clears only its message; a quote that rendered doesn't clear another still building; reader and quotes keep separate files; quitting clears marks views still hold; a UI-thread panic writes back what shows, another thread's doesn't.

### `src/print.rs`

#### Types / constants

- **const `STALE_AFTER`** (private): 10 minutes; older print pages are deleted on the next print.

#### Functions / methods

- **`print_dir()`** (pub): `handoff_dir("print")`. **`handoff_dir(name)`** (pub(crate)): where files for other programs go: on Linux/BSD `$XDG_CACHE_HOME` or `~/.cache` + `BGMail/<name>` (the shared temp directory could hold another user's directory of that name), elsewhere and without a home `<temp dir>/bgmail-<name>`. **`user_cache_dir(xdg, home)`** (private): the pure choice, testable.
- **`nonce()`** (pub): 16 hex digits from the process's random hasher keys, the clock, a counter and the pid (CSP nonce and file name).
- **`write_print_page(dir, html, nonce)`** (pub): Creates the private directory, removes stale pages, writes `message-<nonce>.html` as a new private file; returns its path.
- **`remove_stale_pages(dir, now, age)`** (pub): Deletes `message-*.html` older than `age`; returns how many.
- **`create_private_dir(dir)`** / **`create_private_file(path)`** (pub(crate); also used by `attachments`): Unix modes 0700 / 0600 (create-new); elsewhere plain creation (Windows' temp dir is per user).
- Tests: nonces differ; pages are private, never overwritten; only stale pages are removed.

### `src/brand_logos.rs`

The reader's brand logos, found off the UI thread (`protocols::bimi`).
- **enum `Finding`** (`NotReady`, `None`, `Logo { domain, svg }`); **struct `Request { message_id, domain }`** (private).
- **struct `BrandLogos`** (pub(crate)): per message the domain shown (`shown`), `pending`, `awaiting_body`, `images` per domain (`ui::SvgLogo`), and the worker's request sender.
  - **`new(db_path)`**; **`logo(message_id)`**: the `SvgLogo` to show, once found.
  - **`needs_request(message_id)`**: not settled, pending, nor waiting for its body (cheap: asked on every reader render).
  - **`body_ready(message_id)`**: a message waiting for its body may be asked about again (`SyncEvent::BodyReady`).
  - **`request(message_id, sender_email, start)`**: no domain → settled with none; else starts the worker on first use (`start` gets the result receiver) and sends the request.
  - **`receive(message_id, finding)`**: records it; `true` when a logo now shows. `NotReady` waits for the body.
- **`sender_domain`** / **`is_fresh`** (logo kept `LOGO_KEPT` 7 days, none `NONE_KEPT` 1 day) / **`unix_now`** (private).
- **`spawn_worker(db_path, results)`** (private): one thread `bgmail-brand-logos` with its own `Database` and a `BrandChecker` built on first need; answers in order; ends when the sender drops. Without its database (it can't open) it answers every request `Finding::None`, so none is asked about again and again. Test: `without_its_cache_every_message_is_answered_none` (the tests keep the answers' receiver, as the app does, and point the cache under the test binary, a file, so it fails to open on every OS).
- **`check(db, checker, request)`** (private): a fresh cached none → `None` with no network; no raw body → `NotReady`; the message's authenticated domain must equal the sender's; a fresh cached logo is reused, else `BrandChecker::logo` refreshes the cache (a failed fetch keeps the stale finding).
- Tests: sender domains, freshness, ask once / show what was found, body-less retry only after `body_ready`, domainless sender, cached absence needs no resolver.

### `src/auto_update_ui.rs`

Drives the `auto_update` crate from the app. Constants: `FIRST_CHECK_DELAY` 10 s, `CHECK_INTERVAL` 12 h (Thunderbird/Firefox `app.update.interval`).

- **struct `AutoUpdater { status, enabled, relaunch, postponed, accepted }`** (pub(crate)), held by the private global `GlobalAutoUpdater`. `postponed`: the version the user put off with "Later" (its dialog stays down until the next start); `accepted`: the user chose "Update now", so the dialog follows the install through (password, progress, error) and BGMail restarts once installed; Settings' Install leaves it off (Settings asks for the password itself).
- **enum `Prompt { Restart, Install, Password, Installing, Failed }`** (pub(crate)) — what the update dialog (`update_dialog`) asks.
- **`prompt(status, postponed, accepted)`** (pub(crate)) — `Updated` → `Restart` (also once accepted: it stays up should a draft keep BGMail from quitting); `ReadyToInstall` → `Install` (each unless that version was postponed); `NeedsPassword` → `Password`, `Installing` / `Errored` → `Installing` / `Failed` only after "Update now"; else `None` (checks, downloads, `Available` stay quiet).
- **`restarts_after_install(accepted, status)`** (private) — an install ending in `Updated` restarts BGMail only after "Update now".
- **`waiting_version(status)`** (private) — the version of a `ReadyToInstall` / `NeedsPassword` / `Updated` update.
- **struct `GitHub`** (private) — `ReleaseSource` over `protocols::release` (`latest_release(REPO)`, or `latest_release_at($BGMAIL_UPDATE_API)` for staging/test releases); errors as `RemoteError::message`.
- **`updates_dir`** (private) — `~/.config/BGMail/updates` (temp dir fallback).
- **`init(enabled, cx)`** (pub(crate)) — creates the entity (its `on_app_quit` calls `auto_update::on_quit(status, relaunch)`), sets the global; when `automatic_checks_allowed`, waits `FIRST_CHECK_DELAY` then checks every `CHECK_INTERVAL` while `enabled`. Called from `main` before any window.
- **`set_enabled(enabled, cx)`**, **`check_now(cx)`** (pub(crate)) — the Settings switch (turned on, an automatic check runs at once: **`checks_when_set(was, enabled, allowed)`**, test `turning_the_checks_on_checks_at_once`); a manual check (Settings button, macOS menu).
- **`restart(cx)`** (pub(crate)) — `schedule_quit_then` marking `relaunch`: a draft can still cancel the quit (and the relaunch); held mail going out first keeps it (`RootView::quit_then`).
- **`should_check(status)`** (pub(crate)) — not while busy, nor once found (`ReadyToInstall`, `NeedsPassword`, `Updated`).
- **`AutoUpdater::get(cx)`**, **`status()`** (pub(crate)); **`for_tests(status, accepted)`** (test only): no checks scheduled; **`set_status_for_tests(status, cx)`** (test only).
- **`AutoUpdater::prompt()`** (pub(crate)) — `prompt` over its own state.
- **`AutoUpdater::accept(password, cx)`** (pub(crate)) — "Update now" / "Restart now": `Updated` → a deferred `restart` (deferred: quitting updates the updater); `ReadyToInstall` / `NeedsPassword` → `install(password)`, then `accepted`.
- **`AutoUpdater::postpone(cx)`** (pub(crate)) — "Later" (or closing a failure, hiding an install): `postponed` = the waiting version if any, `accepted` off (a hidden install doesn't restart BGMail).
- **`AutoUpdater::check(manual, cx)`** (pub(crate)) — turns `accepted` off (a new check isn't an earlier "Update now"), `Checking`, then `auto_update::detect` + `auto_update::check` (GitHub, `System`) on the background executor; every reported status goes over an `async_channel` to a foreground task that stores it and notifies.
- **`AutoUpdater::install(password, cx)`** (pub(crate)) — from `ReadyToInstall` (password ignored) or `NeedsPassword`; turns `accepted` off (from Settings, unless `accept` turns it back on); `Installing`, then `install_with_root` with `elevation_for(Os::current(), password, UpdatesAdminPrompt)` in the background; stores the result, and defers `restart` when `restarts_after_install`.
- **enum `Indicator { Restart, Install, Available, Failed }`** (pub(crate)) — `label()` → `StatusUpdate*` key.
- **`indicator(status)`** (pub(crate)) — `Updated` → Restart; `ReadyToInstall`/`NeedsPassword` → Install; `Available`; `Errored` → Failed; else none (checks and downloads stay quiet).
- **`status_text(status, language)`** (pub(crate)) — Settings text (`{version}` filled; download percent) + optional error detail; `None` for `Idle`; Windows `Updated { apply_on_quit }` says it installs on restart/quit.
- Tests: `should_check`, `indicator`, `status_text`, `prompt` (`the_dialog_asks_for_an_update_waiting_on_the_user`, `later_puts_off_that_version_only`, `update_now_follows_the_install_through`), `waiting_version`, `only_update_now_restarts_once_installed`; gpui: `restart_now_quits_into_the_new_version`, `later_and_hiding_close_the_dialog`.

### `src/sign_in_alert.rs`

GPUI-free logic of telling the user an account lost its sign-in, as Thunderbird does (its
"Login to server … failed" prompt with Retry / Enter New Password, and the OAuth window
opening again after `invalid_grant`). Passing refusals (`[UNAVAILABLE]`, `[INUSE]`, 5xx from
the token endpoint, network) are already `Offline` and never ask. A real refusal is checked
once more after `RECHECK_DELAY` (5 s) before anything is said (user request: a moment's
refusal shouldn't open a window); missing credentials ask at once. Asking opens Settings ▸
Accounts on the account's reconnect panel (user decision: a plain dialog was too bare; the
panel shows the account's servers and the server's reply).

- **const `RECHECK_DELAY`** (pub(crate)): 5 s.
- **struct `SignInAlerts`** (pub(crate), `Default`): sets `rechecking` (refused once), `refused` (refused after the check, until a sign-in works) and `asked` (its panel already opened for this refusal).
  - **`on_status(id, status) -> bool`**: `AuthFailed` → first one goes to `rechecking` and returns `true` (the caller tries again in `RECHECK_DELAY`); one while rechecking or already refused → `refused`. `Syncing`/`Idle` → `forget`. `Connecting` → clears `asked` (tried again: a new refusal asks again). `Offline`/`Error` → nothing.
  - **`rechecking(id)`**: a first refusal waiting for its check (shown as connecting).
  - **`needs_user(id, health, start_failed)`**: `health.needs_sign_in()` and refused after the check or nothing stored (`start_failed`).
  - **`should_ask(id, health, start_failed)`**: `needs_user` and not `asked` yet.
  - **`asked(id)`** (the panel opened) / **`forget(id)`** (signed in or removed).
- **`read_secret(read, wait) -> Option<Vec<u8>>`** (pub(crate), async): `read()` starts a keychain read; an `Err` (keychain locked at login, prompt dismissed) is logged and read once more after `wait()`; "nothing stored" is believed at once. Test `a_keychain_that_does_not_answer_is_asked_once_more` (helpers `now`, `read_with`).
- **`texts(email, oauth_provider, missing, language) -> (title, body)`** (pub(crate)): `SignInAlertTitle` with `{account}`; body `SignInAlertOAuth` (with `{provider}`: `SignInWith::name`, else the id), `SignInAlertOAuthMissing`, `SignInAlertPassword` or `SignInAlertPasswordMissing`.
- Tests: `a_refusal_is_checked_once_before_it_is_believed`, `a_passing_refusal_says_nothing`, `asked_once_per_attempt`, `offline_or_an_error_changes_nothing`, `missing_credentials_ask_at_once`, `forgetting_an_account_clears_it`, `the_panel_says_who_refused_and_what_to_do` (every language fills both placeholders).

### `src/update_dialog.rs`

The modal dialog that puts an update in front of the user over the main window (and over the first-run setup), since the status bar label is easy to miss; Thunderbird's "Update Now / Later" prompt.

- **enum `Answer { Now, Later }`** (private).
- **`answer_for_key(prompt, key)`** (private) — Enter → `Now` (`Later` on `Failed`: closes; nothing while `Installing`), Escape → `Later` (hides an install).
- **`texts(prompt, language)`** (private) — title, text (`{version}` filled; the error itself for `Failed`) and main button key (`UpdatesRestart`, `UpdateDialogNow`, `UpdateDialogClose`; none while installing).
- **struct `UpdateDialog { updater, focus, password, shown, restore_focus }`** (pub(crate)); **`new(updater, window, cx)`** observes the updater in the window and calls `closed` once its prompt is `None` (answered, or moved on elsewhere, e.g. installed from Settings).
- **`closed(window, cx)`** (private) — drops `shown` and the password field (the next prompt starts afresh, takes the keyboard) and, if the dialog had the keyboard, gives it back to `restore_focus` (else `window.blur()`: the window refocuses its list).
- **`is_open(cx)`** (pub(crate)) — `AutoUpdater::prompt` is `Some`: `RootView::dialog_open` then blocks commands, the palette and the find bar.
- **`answer(answer, window, cx)`** (private) — `Now` → `AutoUpdater::accept` with the typed password (field cleared; an empty field does nothing); `Later` → `postpone`, then `closed`.
- **`sync(prompt, window, cx)`** (private) — keeps a masked password field while `Password`; a prompt that came up or changed kind takes the keyboard (the field, else the dialog's focus handle); coming up, it remembers what had the keyboard (`restore_focus`).
- **`render`** — scrim (`background` at 60%) that occludes and traps Tab (`FocusNext`/`FocusPrevious`); a 420 px card: title, text, password field + "Wrong password…" (`Color::Error`), buttons: What's new (left), Later, main (filled); `Installing`: Close (hides it); `Failed`: Open download page + Close.
- **`password_for_tests(cx)`**, **`has_keyboard_for_tests(window)`** (test only).
- Tests: `enter_updates_and_escape_puts_off`, `every_prompt_has_its_words`; in `root`: `the_update_dialog_is_modal_until_put_off`, `the_update_dialog_takes_the_password_as_typed`.

### `src/attachments.rs`

Reader attachment chips' presentation and the file side of Open / Save As… /
Save to Downloads. Sender-supplied names are always sanitized; writers never
overwrite (a ` (n)` suffix is added while a name is taken).

#### Types / constants

- **const `STALE_AFTER`** (private): 24 h; opened attachments older than this are deleted on the next open.
- **const `MAX_STEM_CHARS`** (private): 120; longer stems are cut (extension kept).
- **const `FALLBACK_NAME`** (private): `"attachment"`, used when nothing usable is left of a name.
- **const `MAX_DEDUPE`** (private): 1000 ` (n)` candidates before giving up.
- **enum `FileFamily`** (pub): `Image`, `Pdf`, `Archive`, `Audio`, `Video`, `Text`, `Other`.

#### Functions / methods

- **`FileFamily::icon(self)`** (pub): chip icon — `FileImage`, `FilePdf`, `FileArchive`, `FileAudio`, `FileVideo`, `FileText`, `File`.
- **`file_family(mime_type, filename)`** (pub): family from the (case-insensitive) MIME top/sub type (`image/*`, `audio/*`, `video/*`, `text/*`, `application/pdf`, archive and word-processor types); generic types fall back to `family_from_extension`.
- **`family_from_extension(filename)`** (private): family from the lowercase extension; unknown → `Other`.
- **`human_size(bytes, language)`** (pub): `"N B"` under 1 KB, else KB/MB/GB/TB base 1024 with one decimal under 10 (`"1.2 MB"`, `"15 KB"`); Portuguese uses a decimal comma.
- **`sanitize_filename(name)`** (pub): last `/`- or `\`-separated segment only; control chars and `: * ? " < > |` → `_`; trims surrounding whitespace and dots (no hidden dotfiles); empty → `"attachment"`; stem cut to `MAX_STEM_CHARS`; Windows device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1-9`, `LPT1-9`) get a `_` prefix. A device name is recognized before the first dot (`NUL.tar.gz`), and gets a leading `_`.
- **`split_extension(name)`** (private): `(stem, ext)`; a leading dot or an "extension" over 16 chars is not an extension.
- **`numbered_name(name, n)`** (private): `name` for 0, else `stem (n).ext`.
- **`extract(raw, part_index)`** (pub): decoded bytes via `mail_core::attachment_content`; `NotFound` error when the part is missing.
- **`open_dir()`** (pub): `print::handoff_dir("attachments")`.
- **`runs_code(filename)`** (pub): whether the sanitized name's last extension is in the list of types that execute on some OS; `RootView::open_attachment` refuses those with `Key::StatusAttachmentRunsCode` (user decision), Save stays.
- **`downloads_dir()`** (pub) / **`downloads_dir_in(home)`** (private): `~/Downloads` when it exists, else home (`HOME`/`USERPROFILE`), else the temp dir.
- **`write_unique(dir, filename, data, private)`** (pub): creates `dir` (private → 0700 via `print::create_private_dir`), then create-new files `sanitize_filename(filename)`, `… (1)`, … until one is free (private → 0600); writes `data`, returns the path. Races are safe (create-new, `AlreadyExists` → next name).
- **`write_for_open(filename, data)`** (pub): creates the private `open_dir()` (failing if it isn't ours), removes stale files in it, then private `write_unique` there.
- **`remove_stale_files(dir, now, age)`** (pub): deletes regular files older than `age`; returns how many (best effort).
- Tests: families, sizes (EN/PT), sanitizing (traversal, Windows paths, control/reserved chars, dotfiles, device names, long names), numbering, unique/private writes (Unix modes), stale removal, Downloads fallback, part extraction from a raw MIME message, `write_for_open`.

### `src/data.rs`

#### Types / constants

- **`EMBEDDED_IMAGE_BYTES`** (private, L17)
  - Signature: `const EMBEDDED_IMAGE_BYTES: &[u8]`
  - Purpose: Raw PNG bytes baked into the binary for the first sample message.
  - Behavior: Loaded via `include_bytes!` from `assets/tweezers.png`; encoded to a `data:` URI so the reader renders it without file access.

- **`EMBEDDED_IMAGE_WIDTH`** (private, L22)
  - Signature: `const EMBEDDED_IMAGE_WIDTH: u32 = 700`
  - Purpose: Display width (px) for the embedded sample image.
  - Behavior: Matches asset intrinsic width; referenced in generated HTML `width` attributes and layout tests.

- **`EMBEDDED_IMAGE_HEIGHT`** (private, L23)
  - Signature: `const EMBEDDED_IMAGE_HEIGHT: u32 = 200`
  - Purpose: Display height (px) for the embedded sample image.
  - Behavior: Matches asset intrinsic height; referenced in generated HTML `height` attributes.

- **`MailboxKind`** (pub, L27)
  - Signature: `pub enum MailboxKind { Inbox, Drafts, Sent, Junk, Trash, Archive, Custom }`
  - Purpose: Semantic kind of a mailbox for icons and localized naming.
  - Behavior: Standard kinds map to locale keys; `Custom` carries its label on `Mailbox::label` instead.

- **`GlobalMailbox`** (pub, L66)
  - Signature: `pub enum GlobalMailbox { Inbox, Flagged, Drafts, Sent }`
  - Purpose: Unified sidebar mailbox aggregating the same logical folder across accounts (mock-only).
  - Behavior: Display order defined by `ALL`; each variant has a dedicated locale key.

- **`GlobalMailbox::ALL`** (pub, L75)
  - Signature: `pub const ALL: [GlobalMailbox; 4]`
  - Purpose: Ordered list of global mailboxes for sidebar rendering.
  - Behavior: `[Inbox, Flagged, Drafts, Sent]`.

- **`Mailbox`** (pub, L101)
  - Signature: `pub struct Mailbox { kind, unread, label }`
  - Purpose: One mailbox row within an account in mock data.
  - Behavior: Standard mailboxes use kind-derived names; custom folders set `label` and `kind: Custom`.

- **`Account`** (pub, L140)
  - Signature: `pub struct Account { name, email, mailboxes }`
  - Purpose: Mock connected e-mail account with nested mailboxes.
  - Behavior: Used by sidebar, settings, and compose mock selectors.

- **`MessageBody`** (pub, L149)
  - Signature: `pub enum MessageBody { Html(SharedString), Text(SharedString) }`
  - Purpose: Reader content variant for HTML or plain-text bodies.
  - Behavior: Carries full body string; both are rendered by the reader (`mail_html` wraps text in `<pre>`).

- **`Message`** (pub, L156)
  - Signature: `pub struct Message { sender, sender_email, subject, preview, body, time, unread, starred, has_attachment }`
  - Purpose: Mock list/detail message model for the visual prototype.
  - Behavior: Populates message list and seeds storage via `db_seed`.

- **`BASE64_ALPHABET`** (private, L535)
  - Signature: `const BASE64_ALPHABET: &[u8; 64]`
  - Purpose: RFC 4648 base64 alphabet for the inline encoder.
  - Behavior: Used by `base64_encode` when building embedded image data URIs.

#### Functions / methods

##### Context: `MailboxKind`

- **`name_key`** (private, L42)
  - Signature: `fn name_key(self) -> Option<Key>`
  - Purpose: Locale key for standard mailbox names.
  - Behavior: Returns `Some(Key::…)` for built-in kinds and `None` for `Custom`.

- **`display_name`** (pub, L56)
  - Signature: `pub fn display_name(self, language: Language) -> &'static str`
  - Purpose: Localized name for a standard mailbox kind.
  - Behavior: Translates via `name_key`; returns empty string for `Custom` (see `Mailbox::display_name`).

##### Context: `GlobalMailbox`

- **`name_key`** (private, L83)
  - Signature: `fn name_key(self) -> Key`
  - Purpose: Locale key for a global mailbox label.
  - Behavior: Maps each variant to its corresponding `Key` (Inbox reuses mailbox inbox key).

- **`display_name`** (pub, L93)
  - Signature: `pub fn display_name(self, language: Language) -> &'static str`
  - Purpose: Localized label for a global mailbox.
  - Behavior: Resolves `name_key().tr(language)`.

##### Context: `Mailbox`

- **`new`** (private, L110)
  - Signature: `fn new(kind: MailboxKind, unread: usize) -> Self`
  - Purpose: Constructs a standard mailbox with no custom label.
  - Behavior: Sets `label: None` and stores kind plus unread count.

- **`custom`** (private, L119)
  - Signature: `fn custom(name: impl Into<SharedString>, unread: usize) -> Self`
  - Purpose: Constructs a user-created folder mailbox.
  - Behavior: Sets `kind: Custom` and stores explicit `label`.

- **`display_name`** (pub, L130)
  - Signature: `pub fn display_name(&self, language: Language) -> SharedString`
  - Purpose: Sidebar/settings display name for any mailbox.
  - Behavior: Returns custom label when present; otherwise localized kind name.

##### Context: `module`

- **`default_mailboxes`** (private, L169)
  - Signature: `fn default_mailboxes(inbox_unread: usize) -> Vec<Mailbox>`
  - Purpose: Standard six-mailbox set for mock accounts.
  - Behavior: Inbox (with given unread), Drafts, Sent, Junk (3 unread), Trash, Archive.

- **`sample_accounts`** (pub, L182)
  - Signature: `pub fn sample_accounts() -> Vec<Account>`
  - Purpose: Multi-account mock data exercising sidebar overflow and custom folders.
  - Behavior: Returns five accounts with varied unread counts; Work account adds six custom folders including a long-name truncation case.

- **`sample_messages`** (pub, L230)
  - Signature: `pub fn sample_messages() -> Vec<Message>`
  - Purpose: Mock inbox message list with diverse metadata and bodies.
  - Behavior: Builds 18 messages from static tuples; first message uses rich HTML with embedded `data:` image; others cycle through `sample_email_bodies()`.

- **`html_body`** (private, L450)
  - Signature: `fn html_body(subject: &str, preview: &str, sender: &str, image_src: &str) -> SharedString`
  - Purpose: Generates rich HTML exercising reader features.
  - Behavior: Includes headings, lists, blockquote, code block, inline/remote images, normal and ~2000-character links for status-bar overflow tests.

- **`sample_email_bodies`** (pub, L515)
  - Signature: `pub fn sample_email_bodies() -> Vec<MessageBody>`
  - Purpose: Catalog of reusable HTML/text fixtures from `assets/emails/`.
  - Behavior: Returns 14 `include_str!` bodies (mostly HTML, one plain text) for mocks and tests.

- **`base64_encode`** (private, L540)
  - Signature: `fn base64_encode(input: &[u8]) -> String`
  - Purpose: Minimal dependency-free base64 encoder with padding.
  - Behavior: Encodes 3-byte chunks using `BASE64_ALPHABET`; emits `=` padding as needed.

- **`embedded_image_data_uri`** (private, L564)
  - Signature: `fn embedded_image_data_uri() -> String`
  - Purpose: Self-contained PNG data URI for the first sample message.
  - Behavior: Prefixes `data:image/png;base64,` with base64 of `EMBEDDED_IMAGE_BYTES`.

- **`accounts_have_default_mailboxes`** (private, L576)
  - Signature: `fn accounts_have_default_mailboxes()` (test)
  - Purpose: Validates every sample account has six standard mailboxes in order.
  - Behavior: Asserts five accounts, each with at least six mailboxes matching expected kinds.

- **`work_account_has_custom_folders`** (private, L597)
  - Signature: `fn work_account_has_custom_folders()` (test)
  - Purpose: Ensures Work account custom folder seeding.
  - Behavior: Expects 12 mailboxes total and six `Custom` folders; first custom named "Clients".

- **`global_mailboxes_are_localized`** (private, L616)
  - Signature: `fn global_mailboxes_are_localized()` (test)
  - Purpose: Checks global mailbox translations and inbox label reuse.
  - Behavior: Compares English/Portuguese Flagged labels; Inbox matches `MailboxKind::Inbox` label.

- **`custom_folder_name_is_not_localized`** (private, L633)
  - Signature: `fn custom_folder_name_is_not_localized()` (test)
  - Purpose: Ensures custom folder labels are language-independent.
  - Behavior: Same display name in English and Portuguese for a custom folder.

- **`sample_messages_are_populated`** (private, L642)
  - Signature: `fn sample_messages_are_populated()` (test)
  - Purpose: Sanity-checks mock message list diversity.
  - Behavior: Non-empty list with at least one unread and one attachment flag.

- **`sample_email_bodies_has_at_least_ten_varied_contents`** (private, L650)
  - Signature: `fn sample_email_bodies_has_at_least_ten_varied_contents()` (test)
  - Purpose: Guards fixture catalog size.
  - Behavior: Asserts at least ten bodies in `sample_email_bodies()`.

- **`sample_email_bodies_are_all_non_empty`** (private, L660)
  - Signature: `fn sample_email_bodies_are_all_non_empty()` (test)
  - Purpose: Ensures no empty fixture files.
  - Behavior: Trims each HTML/text body and rejects empty strings.

- **`sample_email_bodies_mix_html_and_text`** (private, L670)
  - Signature: `fn sample_email_bodies_mix_html_and_text()` (test)
  - Purpose: Confirms fixture catalog includes both formats.
  - Behavior: Asserts at least one Html and one Text variant in the catalog.

- **`sample_messages_include_html_and_text_bodies`** (private, L677)
  - Signature: `fn sample_messages_include_html_and_text_bodies()` (test)
  - Purpose: Confirms assembled messages use both body kinds.
  - Behavior: Scans `sample_messages()` for Html and Text bodies.

- **`first_message_embeds_the_image_as_a_data_uri`** (private, L688)
  - Signature: `fn first_message_embeds_the_image_as_a_data_uri()` (test)
  - Purpose: Validates inline image embedding in the first HTML message.
  - Behavior: Expects `data:image/png;base64,` substring and explicit width/height attributes.

- **`base64_encodes_known_vectors`** (private, L705)
  - Signature: `fn base64_encodes_known_vectors()` (test)
  - Purpose: RFC 4648 vector coverage for the inline encoder.
  - Behavior: Checks empty input and classic padding cases (`f`, `fo`, `foo`, etc.).

- **`embedded_image_data_uri_is_well_formed`** (private, L716)
  - Signature: `fn embedded_image_data_uri_is_well_formed()` (test)
  - Purpose: Ensures data URI prefix and non-empty payload.
  - Behavior: Starts with PNG data-URI scheme and has content beyond the prefix.

- **`embedded_image_is_a_decodable_raster`** (private, L723)
  - Signature: `fn embedded_image_is_a_decodable_raster()` (test)
  - Purpose: Guards against non-raster bytes in the embedded asset.
  - Behavior: Asserts PNG or JPEG magic bytes at start of `EMBEDDED_IMAGE_BYTES`.

- **`embedded_image_is_wider_than_a_typical_reading_pane`** (private, L737)
  - Signature: `fn embedded_image_is_wider_than_a_typical_reading_pane()` (test)
  - Purpose: Ensures horizontal scrollbar exercise in the reader.
  - Behavior: Requires `EMBEDDED_IMAGE_WIDTH >= 640`.

- **`unread_count_matches_first_account`** (private, L744)
  - Signature: `fn unread_count_matches_first_account()` (test)
  - Purpose: Spot-checks Personal account inbox unread mock count.
  - Behavior: Expects 5000 unread on first account's inbox.

- **`mailbox_names_are_localized`** (private, L750)
  - Signature: `fn mailbox_names_are_localized()` (test)
  - Purpose: Verifies inbox localization in English and Portuguese.
  - Behavior: Expects "Inbox" and "Caixa de entrada" for `MailboxKind::Inbox`.


### `src/db_seed.rs`

#### Types / constants

_(None at module top level — conversion helpers only.)_

#### Functions / methods

- **`sample_dir_messages(dir)`** (pub): Development (`BGMAIL_SAMPLE_DIR`): every `*.html` in `dir`, sorted, as extra unread inbox messages of the default account after the samples; subject from `<title>` (`html_title`) else the file stem, sender = file stem.
- **`html_title(html)`** (private): Text of `<title>` with whitespace collapsed; `None` when missing/empty.

##### Context: `module`

- **`seed_accounts`** (pub, L12)
  - Signature: `pub fn seed_accounts() -> Vec<SeedAccount>`
  - Purpose: Builds account and folder seed records for initial SQLite population.
  - Behavior: Maps `data::sample_accounts()` into `SeedAccount` values, converting each mailbox via `seed_mailbox`.

- **`seed_mailbox`** (private, L23)
  - Signature: `fn seed_mailbox(mailbox: &Mailbox) -> SeedMailbox`
  - Purpose: Converts one mock mailbox into a storage seed record.
  - Behavior: Standard kinds map to `system::*` paths via `seed_system`; custom folders set `custom_name` from `mailbox.label` and leave `system_path` unset.

- **`seed_system`** (private, L39)
  - Signature: `fn seed_system(path: &'static str, unread: usize) -> SeedMailbox`
  - Purpose: Builds a seed record for a known system folder path.
  - Behavior: Sets `system_path: Some(path)`, no custom name, and copies unread count.

- **`seed_messages`** (pub, L48)
  - Signature: `pub fn seed_messages() -> Vec<SeedMessage>`
  - Purpose: Builds message seed records from mock sample messages.
  - Behavior: Assigns all messages to the first sample account email (fallback `you@gmail.com`), preserving sample order as `sort_order`.

- **`seed_message`** (private, L61)
  - Signature: `fn seed_message(account_email: &str, sort_order: i64, message: &Message) -> SeedMessage`
  - Purpose: Converts one mock `Message` into a storage seed row.
  - Behavior: Copies HTML/text raw content and format; derives `plain_text` via `plain_text_from_raw`; uses mock preview or `preview_from_plain` when preview empty; copies metadata flags and leaves `extra_folders` empty.

- **`global_folder_path`** (pub, L92)
  - Signature: `pub fn global_folder_path(global: GlobalMailbox) -> &'static str`
  - Purpose: Maps unified sidebar mailboxes to storage system folder paths.
  - Behavior: Returns `system::INBOX`, `FLAGGED`, `DRAFTS`, or `SENT` for the corresponding `GlobalMailbox` variant.

- **`folder_kind_from_path`** (pub, L102)
  - Signature: `pub fn folder_kind_from_path(path: &str) -> MailboxKind`
  - Purpose: Maps stored folder paths back to UI mailbox kinds for icons and localization.
  - Behavior: Matches known system paths; any other path becomes `MailboxKind::Custom`.

- **`folder_display_name`** (pub, L115)
  - Signature: `pub fn folder_display_name(path: &str, display_name: &str, language: crate::locale::Language) -> gpui::SharedString`
  - Purpose: Resolves sidebar folder row labels from storage metadata.
  - Behavior: Returns non-empty `display_name` when provided; otherwise localized name from `folder_kind_from_path(path)`.

- **`message_body_from_detail`** (pub, L127)
  - Signature: `pub fn message_body_from_detail(detail: &storage::MessageDetail) -> MessageBody`
  - Purpose: Converts stored message detail into the UI reader body enum.
  - Behavior: Wraps `raw_content` as `MessageBody::Html` when `raw_format == "html"`, otherwise `MessageBody::Text`.

- **`seed_messages_match_sample_count`** (private, L140)
  - Signature: `fn seed_messages_match_sample_count()` (test)
  - Purpose: Ensures seed message count tracks mock catalog size.
  - Behavior: Asserts `seed_messages().len()` equals `sample_messages().len()`.

- **`seed_accounts_include_custom_folders`** (private, L145)
  - Signature: `fn seed_accounts_include_custom_folders()` (test)
  - Purpose: Verifies custom folders survive account seeding.
  - Behavior: Finds Work account and asserts a mailbox with custom name "Clients" exists.

- **`plain_text_is_derived_from_html_bodies`** (private, L155)
  - Signature: `fn plain_text_is_derived_from_html_bodies()` (test)
  - Purpose: Sanity-checks HTML-to-plain derivation used during seeding.
  - Behavior: Strips tags from sample HTML and retains visible text content.


### `src/dates.rs`

Message dates in the local zone (chrono `clock`); the formatting core takes explicit `NaiveDateTime`s so tests don't depend on the machine's zone.
- **`local(unix)`** (private): local wall-clock time; `None` for `<= 0`/out of range.
- **`format_list_date(time, now, language)`** (pub): today → `HH:MM`; 1 day → "Yesterday"/"Ontem"; 2–6 days → weekday; older/future → short date (`Mar 4` / `04/03`, other years `3/4/24` / `04/03/24`).
- **`format_quote_date(time, language)`** / **`quote_date(unix, fallback, language)`** (pub): reply attribution date as Gmail writes it (`Mon, Nov 2, 2026 at 9:05 AM` / `seg., 2 de nov. de 2026 às 09:05`).
- **`format_full_date(time, language)`** (pub): reader date (`Oct 31, 2026 at 14:07` / `31/10/2026 14:07`).
- **`short_date`**, **`weekday`** (private): helpers above (weekday index clamped to Sunday).
- **`list_date(unix, fallback, language)`** / **`full_date(...)`** (pub): local formatting, or `fallback` (legacy `received_at` text of local/demo rows) when the time is unknown.
- **`clock_time(unix)`** (pub): local `HH:MM` (empty when unknown) — status bar "Updated at".
- **`now_unix()`** (pub): current unix seconds (Date header of sent mail).
- Tests: today/yesterday/weekday/short/future dates per language, full dates, fallbacks, live formatting, clock time, weekday clamp.

### `src/locale.rs`

The catalog: **enum `Key`** (pub, every translatable string) and **enum `Language`** (pub, twelve languages, English default). The texts are in `src/locale/{en,pt_br,es,fr,de,it,ru,zh_cn,ja,ko,ar,hi}.rs`, each with **`text(key)`** (an exhaustive `match`: a missing translation doesn't compile) and **`DATES`** (`dates::DateText`). English is what the others are translated from.

- **`Language::ALL`** (pub): selector order. **`code`** / **`from_code`** (pub): saved form (`"zh-CN"`), default for an unknown one. **`from_system_tag(tag)`** (pub): by the first part of the tag (`pt_PT.UTF-8` → Portuguese). **`label`** (pub): endonym.
- **`Language::dates`** (pub(crate)), **`is_rtl`** (pub, Arabic), **`decimal_comma`** (pub), **`size_units`** (pub, byte to terabyte), **`colon`** (private, French puts a space before it), **`plural(forms, count)`** (private): the form of `one|few|many` that goes with `count` (Russian three, Arabic six in CLDR's order zero to other, Chinese/Japanese/Korean one, French and Hindi singular for 0).
- **`Key::tr(language)`** (pub). **`Key::with(language, value)`** (pub): `label: value`. **`Key::count(language, n)`** (private): plural form with `{n}`.
- Placeholders: `{}` in order, or named (`{n}`, `{total}`, `{folder}`, `{date}`, `{sender}`, `{time}`, `{version}`); the same ones in every language and form.
- **`message_count`**, **`messages_selected`**, **`delete_forever_confirm`**, **`moved_notice`**, **`new_messages`**, **`status_counts`**, **`status_search_counts`** (noun goes with the total), **`status_unread`**, **`status_unsent`**, **`status_scheduled`**, **`reply_attribution`** (ends in `:`, which `signatures` looks for), **`status_updated_at`**, **`status_zoom(language, zoom)`**, **`zoom_percent(zoom)`** (pub).
- **`GlobalLanguage`** (private global), **`ActiveLanguage`** (pub trait, `cx.language()`), **`init`**, **`set_language`** (refreshes every window); both set `App::set_right_to_left`.
- Tests: every key has text; placeholders equal the English ones in every form; each language counts its own way; attributions end with a colon and forward headers differ; saved codes round-trip; system tags; counts and formatted strings.

### `src/mail_html.rs`

#### Types / constants

- **struct `RenderedEmail`** (pub): Full themed HTML document for `html_view` plus `blocked_images` (remote `<img>` withheld) for the privacy shield.
- **struct `DocumentColors`** (pub): Page `background`, `text`, `accent`; `is_dark()` (background lightness < 0.5) selects the dark scheme.
- **struct `PrintHeader`** (pub): Subject, sender and date (with localized labels) printed above a message.
- **const `PRINT_COLORS`** (private): Light page colors used for printing whatever the theme.
- **const `DISALLOWED_ELEMENTS`** (private): Selector of elements stripped with their content (scripts, frames, media, form controls, `base`/`meta`/`link`, scripting surfaces, scriptable SVG parts).
- **const `URL_ATTRIBUTES`** (private): Attributes vetted for dangerous URL schemes.
- **const `RESOURCE_ATTRIBUTES`** (private): Attributes that fetch on render; blocked for remoteness when loading is off.

#### Functions / methods

- **`DocumentColors::is_dark`** (pub): `background.l < 0.5`.
- **`plain_text`** (pub): Readable text of an HTML body for the plain-text fallback: one linear scan (no tree), drops tags/comments, skips `script`/`style`/`head`/`title` content, blank lines around paragraph blocks and line breaks at line blocks, tabs between cells, decoded entities, collapsed whitespace except in `<pre>`.
- **`find_ascii_ci`** (private): Byte index of the first ASCII-case-insensitive occurrence of an ASCII needle (no lower-cased copy of the haystack; used to skip `script`/`style`/`head`/`title` content in linear time).
- **`decode_entities`** (private): Named basics, `&nbsp;`, decimal/hex references (`;` looked for in the next 12 bytes, never cutting a multi-byte character); unknown entities kept.
- **`is_openable_link`** (pub): Whether a clicked link may be opened outside the app: `http(s)://` and `mailto:` only (case-insensitive, trimmed).
- **`email_document`** (pub)
  - Signature: `pub fn email_document(colors: DocumentColors, body: &MessageBody, load_remote: bool) -> RenderedEmail`
  - Purpose: Builds the reader document for a body.
  - Behavior: HTML bodies are sanitized keeping remote sources only with `load_remote` (else blocked and counted); document CSS: 16px body text (Chromium's default), plain text in the body font; plain text is escaped into `<pre class="plain" dir="auto">`. Wraps the result in a document with `document_css` that starts with the body's own doctype (`leading_doctype`, so legacy mail keeps its quirks mode), else `<!DOCTYPE html>`.
- **`without_foreign_content`** (private): removes `svg` and `math` in passes before anything else reads the HTML (user decision), since the parser and a browser disagree on where they end; dropped if it doesn't settle.
- **`decoded_attribute`** / **`is_inline_raster`** (private): an attribute value with its references decoded, as a browser reads it, which `neutralize_attributes` judges (`href` of SVG `image`/`feimage` only stays as a `data:` raster). **`email_document`** drops a doctype holding `<`.
- **`leading_doctype`** (private): The doctype an HTML body starts with, after a BOM, whitespace, `<?…?>` declarations and comments; `None` without one.
- **`print_document`** (pub)
  - Signature: `pub fn print_document(header: &PrintHeader, body: &MessageBody, nonce: &str, load_remote: bool) -> String`
  - Purpose: Standalone page for printing a message in the system browser.
  - Behavior: `email_document` with `PRINT_COLORS`, plus in `<head>` (first) a Content-Security-Policy (`default-src 'none'; img-src data:` (plus `http: https:` with `load_remote`)`; style-src 'unsafe-inline'; script-src 'nonce-…'`), the subject as title, header styles and a nonce'd script calling `print()` on load; the escaped header opens `<body>`. Remote content stays blocked by the sanitizer and, as defense in depth, by the CSP.
- **`document_css`** (private): Theme stylesheet (color scheme, page colors/padding/font, links in accent, a former `<button>` (`data-rm-button`) as a box the message's rules can still hide, blocked-image placeholder, code/pre/blockquote/hr styles).
- **`css_color`** (pub(crate)) / **`css_color_alpha`** / **`channel`** (private): Theme colors → CSS `rgb()`/`rgba()`; channel clamps and rounds to 0–255.
- **`sanitize_html`** (private, test-only): `sanitize_html_inner` without the remote-image report.
- **`reads_as_safe(html)`** (pub): tokenizes `html` with `html5ever`, followed by what closes a page, entering raw text as the tree builder does. `false` on a start tag in `DISALLOWED_ELEMENTS`, `svg`, `math`, an `on*` attribute or a dangerous URL. `email_document` then shows `plain_text` (`RenderedEmail::refused`, `ReaderNotice::Unrenderable`) and `quotable_html` returns empty.
- **`sanitize_html_inner`** (private)
  - Signature: `fn sanitize_html_inner(html: &str, load_remote: bool, shown: &HashSet<String>) -> (String, bool, usize)`
  - Purpose: Streaming `lol_html` sanitizer; returns (html, has remote `<img>`, blocked count).
  - Behavior: Drops `DISALLOWED_ELEMENTS` with content, neutralizes attributes on every element, and (remote loading off) blanks CSS `url(...)`. Rewrite failures drop the body.
- **`strip_css_urls`** / **`find_url_open`** (private): Empty every CSS `url(...)` (case-insensitive `url(` detection); applied by `sanitize_html_inner` only to `style` attributes and `<style>` text (buffered across chunks) when remote content is blocked.
- **`neutralize_attributes`** (private): Removes `on*`, `contenteditable`, dangerous-scheme URLs, scripted `style`, and (unless allowed) remote resource attributes / `srcset`; a blocked remote `<img src>` is kept as `data-rm-blocked-src`; returns the blocked state of the image, or of a remote `background` attribute, which the reader offers to load like one.
- **`is_dangerous_url`** / **`is_remote_url`** / **`style_has_script_vector`** (private): URL scheme and CSS vector checks.
- **`escape_html`** (private): Escapes `& < > " '`.
- Tests: HTML escaping, plain text (structure, entities, broken markup, multi-byte characters at entity/tag cuts, case-insensitive skipped blocks), openable links, colors, document wrapping (HTML verbatim, plain text escaped, color scheme), disallowed elements, SVG scriptable parts, event handlers, dangerous schemes, legacy style vectors, safe markup kept, remote detection and blocking (attributes, `href` kept, CSS urls), remote image policy (`load_remote`, `shown`), documents always blocking remote images.

### `src/mail_service.rs`

Bridge between the UI and `mail_sync::Engine` (plain Rust; the event loop lives in `RootView`).
- **enum `StartError { NotRemote, MissingSecret, OAuthUnavailable(provider) }`** — why an account couldn't start.
- **`credential_for(config, secret)`** (pub): keychain bytes → `protocols::Credential` (password, or OAuth refresh token + provider from `oauth_provider`); empty/non-UTF-8 → `MissingSecret`.
- **`connector_for(config_json, secret)`** (pub): `AccountConfig` JSON + secret → `Arc<dyn MailConnector>` (`ImapSmtpConnector`, default `ConnectOptions`); local `{}` → `NotRemote`.
- **enum `OverallStatus { None, Syncing, UpToDate(ts), Offline(msg), AuthFailed(id), Error(msg) }`** and **`overall_status(statuses)`** (pub): folds per-account statuses, most urgent first (auth → error → offline → syncing → up to date, newest `last_sync`).
- **type `BlockingJob = Box<dyn FnOnce() + Send>`**: worker start/stop work that may wait up to `mail_sync::STOP_TIMEOUT`; callers run it off the UI thread (`cx.background_spawn`).
- **struct `MailService`** (engine held in an `Arc` shared with its jobs): `new(db_path) -> (Self, Receiver<SyncEvent>)` (unbounded channel, default `EngineOptions`); `engine()`; `start_account(id, connector) -> BlockingJob` (status `Connecting` now; the job (re)starts the worker); `stop_account(id) -> BlockingJob` (forgets the status now; the job stops the threads); `set_status(id, status)` (ignored for accounts not running); `set_status_for_tests(id, status)` (test only: kept whether or not a worker runs); `status(id)`; `overall()`; `process_queue(id)` (`Command::ProcessQueue`).
- **`job(id, work)`** (private): wraps `work(&Engine)` in a `BlockingJob` tagged with a new generation; jobs run one at a time (`job_serial`) and a job whose generation is no longer the account's newest is skipped (last request wins, no two jobs race on one worker slot).
- **`lock(mutex)`** (private): poison-tolerant `Mutex::lock`.
- Tests: password credential, missing/invalid secret, unknown OAuth provider, local accounts, status folding order, statuses only for running accounts, only the newest job per account runs.

### `src/notifications.rs`

Desktop notifications for new mail through `notify-rust` (D-Bus / macOS `UNUserNotificationCenter` via the `preview-macos-un` feature / WinRT behind one API), always shown off the UI thread; clicks come back through a channel. macOS: the default `NSUserNotification` path posted as Finder (`mac-notification-sys` falls back to `com.apple.Finder` without `set_application`) and never asked permission, so nothing showed; the UN path posts as the bundle (`io.github.belizariogr.bgmail`) after the system's permission prompt.
- **type `NoticeClicks`** (pub): `async_channel::Sender<Option<i64>>` — the message a clicked notification was about, `None` for a summary.
- **struct `Notice { summary, body, message_id }`**: `message_id` is what a click opens (`None` for a summary).
- **`notices_for(account, messages, language)`** (pub): one notice per message (sender or account name; subject or "(no subject)"/"(sem assunto)"; its id) up to 3; a burst becomes one "N new messages" summary with no message.
- **`notify_new_mail(account, messages, language, clicks)`** (pub): one thread per notice, each running `show`.
- **`request_permission()`** (pub): macOS only, inside an app bundle (`can_post`): `notify_rust::request_auth_blocking` on a `bgmail-notify-auth` thread (the system prompts the first time only; denial/errors logged). Called by `main` once the window is up when notifications are on, and by `RootView::set_notifications_enabled(true)`.
- **`can_post()`** (private): macOS → `notify_rust::check_bundle()` is Ok (a bare binary, `cargo run`/tests, has no bundle id and the framework fails or aborts); elsewhere true.
- **`opens(response)`** (private): only the default action (a click on the body) opens; buttons, replies and closes don't.
- **const `WINDOW_APP_ID`** = `io.github.belizariogr.bgmail` (packager `identifier`; the NSIS shortcut's AppUserModelID).
- **`shortcut_candidates(programs_dirs)`** (private): `BGMail.lnk` and `BGMail\BGMail.lnk` under each Start Menu `Programs` folder.
- **`windows_app_id()`** (private, Windows only): `Some(WINDOW_APP_ID)` when an installer shortcut exists under `%APPDATA%` / `%PROGRAMDATA%` Start Menu, else `None` (unpackaged runs keep notify-rust's PowerShell id: Windows drops toasts from an unregistered id).
- **`linux_icon(exe)`** (private): `file://` URI of `<exe prefix>/share/icons/hicolor/128x128/apps/bgmail.png` when it exists (bundles outside the icon theme path), else the theme name `bgmail`.
- **`show(notice, open_label, clicks)`** (private): nothing unless `can_post`; `notify_rust::Notification` with app name "BGMail"; on Windows also `.app_id(windows_app_id())` when registered; on Linux/BSD also `.icon(linux_icon(current_exe))`, the `desktop-entry` hint `BGMail` and, with `clicks`, a `"default"` action labelled `Key::NotificationOpen` (freedesktop servers report a body click only then; on Windows/macOS actions would be buttons). With `clicks` it then blocks in `wait_for_response` until the notice is clicked or closed and sends a click's `message_id` (errors logged).
- Tests: empty, per-message notices with fallbacks and ids, burst summary, only a body click opens, shortcut candidates + app id value, icon lookup, `outside_an_app_bundle_macos_is_neither_asked_nor_posted_to`.

### `src/main.rs`

- `windows_subsystem = "windows"` in release builds: no console window on
  Windows (debug builds keep it). Child processes there need
  `CREATE_NO_WINDOW`, or each opens a console of its own.

#### Types / constants

- **struct `MainWindow`**: GPUI global holding the `WindowHandle<RootView>` for routing app-wide shortcuts and deferred menu actions.
- **struct `NotificationClicks`**: GPUI global holding the `notifications::NoticeClicks` sender; `main` reads its receiver and, per click, activates the main window and calls `RootView::notification_clicked`.
- **struct `CommandPaletteShortcut`**: GPUI global keeping the keystroke interceptor subscription alive for the app lifetime.

#### Functions / methods

##### Context: `module`

- **`is_command_palette_keystroke`** (private, L56)
  - Signature: `fn is_command_palette_keystroke(keystroke: &Keystroke) -> bool`
  - Purpose: Detects the Ctrl+K / Cmd+K command-palette shortcut.
  - Behavior: Matches key P (case-insensitive) without Shift when Control or platform (Cmd) modifier is held.

- **`toggle_command_palette`** (private, L62)
  - Signature: `fn toggle_command_palette(cx: &mut App)`
  - Purpose: Defers palette toggle to the main RootView.
  - Behavior: Reads `MainWindow` global and schedules `RootView::toggle_command_palette` on the next frame.

- **`schedule_quit`** (pub(crate)) — `schedule_quit_then` with nothing to run.
- **type `BeforeQuit`** (pub(crate)) — `Box<dyn FnOnce(&mut App)>`.
- **`schedule_quit_then(cx, before_quit)`** (pub(crate)) — quits unless `RootView::may_quit` refuses (a draft); `before_quit` runs only when quitting (no main window yet: at once). It is handed to the view (`queue_before_quit`) for the check and taken back (`take_before_quit`) to run: held mail going out first quits later with it; a draft drops it. Deferred because the dispatching window is busy.
- `run`: `auto_update_ui::init(settings.auto_update)` after the Quit action; the main view observes the updater (status bar) and gets the update dialog (`attach_update_dialog`); `CheckForUpdates` → `check_now` + Settings.
- **`schedule_menu_command`** (private, L71)
  - Signature: `fn schedule_menu_command(id: CommandId, cx: &mut App)`
  - Purpose: Defers a menu command to RootView if enabled.
  - Behavior: Builds command context, checks `command_enabled`, then calls `execute_command` when allowed.

- **`schedule_compose_action`** (private, L83)
  - Signature: `fn schedule_compose_action(cx: &mut App, action: impl FnOnce(...) + 'static)`
  - Purpose: Defers an action on the compose window.
  - Behavior: Routes closure through `RootView::with_compose_window` when compose is open.

- **`schedule_compose_close`** (private, L95)
  - Signature: `fn schedule_compose_close(cx: &mut App)`
  - Purpose: Defers closing the focused auxiliary window.
  - Behavior: Calls `RootView::close_focused_auxiliary_window` (compose or settings).

- **`schedule_find_in_message`** (private)
  - Signature: `fn schedule_find_in_message(cx: &mut App)`
  - Purpose: Opens the reader's find bar in the main window.
  - Behavior: Defers `RootView::open_find_bar`. Registered globally so Cmd/Ctrl+F works even when nothing in the main window is focused.

- **`register_global_menu_actions`** (private, L105)
  - Signature: `fn register_global_menu_actions(cx: &mut App)`
  - Purpose: Registers app-wide action handlers for macOS menu bar.
  - Behavior: Maps each GPUI action to deferred menu/compose handlers so items stay enabled when focus is in a compose/settings window. `MessageReply`/`MessageReplyAll`/`MessageForward`/`MessageToggleRead` → the matching `CommandId`, `GetNewMail` → `CommandId::SyncNow` (via `schedule_menu_command`, which checks `command_enabled`).

- **`app_menus`** (private, L161)
  - Signature: `fn app_menus() -> Vec<Menu>`
  - Purpose: Builds initial macOS application menus at startup.
  - Behavior: Uses default command context and language; full menus refresh from RootView as state changes.

- **`register_command_palette_shortcuts`** (private, L168)
  - Signature: `fn register_command_palette_shortcuts(cx: &mut App)`
  - Purpose: Wires command palette toggle action and keystroke interceptor.
  - Behavior: Registers `ToggleCommandPalette` handler and intercepts Ctrl/Cmd+K globally, stopping propagation.

- **`main`** (private, L181)
  - Signature: `fn main()`
  - Purpose: Application entry point.
  - Behavior: Startup milestones, `crash_guard::install_panic_hook`, `html_view::warm_up()` on the background executor (Blitz's first document — font collection, UA stylesheet — costs ~100 ms; warmed off the UI thread the first message builds in < 1 ms), an app-level `on_app_quit` that `finish_all`s `RootView::render_guards`, theme/locale init, window open with persisted bounds (main window `app_id` `root::MAIN_WINDOW_APP_ID` = Wayland app_id / X11 WM_CLASS, matching the packaged `BGMail.desktop`), Windows cloaked maximize sequence, persistence hooks and globals.

- **`command_palette_shortcut_matches_ctrl_p_and_cmd_p`** (private, L391)
  - Signature: `fn command_palette_shortcut_matches_ctrl_p_and_cmd_p()`
  - Purpose: Test: palette shortcut detection.
  - Behavior: Asserts Ctrl/Cmd+K (also uppercase) match; plain K, Ctrl+Shift+K and Ctrl+Shift+P do not.

### `src/store/`

The mail data layer (`MailStore`, `MailState`, `store::adapter`): cataloged in
[`.dox/crates/bgmail/src/store/AGENTS.md`](store/AGENTS.md).

### `src/root.rs`

#### Types / constants

- **const `SIDEBAR_MIN_WIDTH`**: Minimum sidebar column width (150px).
- **const `LIST_MIN_WIDTH`**: Minimum message-list column width (210px, user decision: 60% of the former 350px).
- **const `READER_MIN_WIDTH`**: Minimum reading-pane width (550px).
- **const `WINDOW_MIN_WIDTH` / `WINDOW_MIN_HEIGHT`**: Minimum main window size (950×480px); exported for startup clamping.
- **const `MAIN_WINDOW_APP_ID` / `SETTINGS_WINDOW_APP_ID` / `COMPOSE_WINDOW_APP_ID`** = `com.bgmail.main` / `.settings` / `.newmail`: Wayland app_id / X11 WM_CLASS of each window; the main one matches the packaged desktop entry's `StartupWMClass`.
- **const `NARROW_BREAKPOINT`**: Window width (1200px) below which sidebar auto-collapses and floats when reopened.
- **const `RESIZE_HANDLE_WIDTH`**: Hit width of column resize dividers (6px).
- **const `FOLD_ANIM_MS`**: Fixed sidebar account fold animation duration (90ms).
- **const `SIDEBAR_ROW_HEIGHT`**: Fixed sidebar row height for fold math (32px).
- **const `CHEVRON_BOX` / `CHEVRON_ICON`**: Chevron container and glyph sizes for account disclosure.
- **const `ITEM_INDENT` / `ITEM_PADDING`**: Sidebar tree indentation and inner row padding.
- **const `DRAG_THRESHOLD`**: Pixels before toolbar mouse-down becomes window drag (2px).
- **const `SEARCH_FIELD_WIDTH` / `SEARCH_ICON_WIDTH`**: Expanded and collapsed search control widths.
- **`SearchGrowth`** / **`search_growth_room`** / **`sync_search_growth`** (private): with the focus or text in it the search field grows by up to `SEARCH_FIELD_GROWTH` (100 px) into the half of the toolbar's spare room on its side of the centered buttons, without changing which action groups show or moving them (the toolbar lays out a slot of the resting width, and the field grows from it to the left), animating over `SEARCH_GROW_DURATION`; having neither shrinks it back, and a change of target starts from the current width.
- **const `SEARCH_DEBOUNCE_MS`**: Delay before search query reloads the message list (150ms).
- **const `READER_LIGHT_TEXT`**: Near-black body text when reader uses forced white background.
- **enum `ResizeHandle`**: Which column divider is being dragged (`Sidebar` or `List`).
- **struct `ResizeDrag`**: GPUI drag payload wrapping `ResizeHandle`.
- **enum `Selection`**: Sidebar selection — unified `Global` mailbox or account `Mailbox` with folder path.
- **struct `FoldAnim`**: In-flight account fold animation token and direction.
- **struct `ReaderSignature`**: Memo key for the reader document (message id, page colors (incl. the white-background preference), "show formatted anyway", and whether remote content loads).
- **struct `AttachmentMenu`**: Open attachment chip menu: window position and the `AttachmentRow` it acts on.
- **const `TOOLBAR_FIXED_OVERHEAD`** (140px, compose + get-mail) / **`ACTIONS_1/2/3_WIDTH`** (92 / 193 / 322px): toolbar budget used by `visible_action_groups`.
- **struct `ReaderMenu`**: Open reader context menu: window position, `HitInfo`, whether text was selected.
- **struct `FindBar`**: Open find bar: query `TextInput`, match count, current match, input observation.
- **enum `ReaderNotice`**: Why a message is shown as plain text: `Unrenderable` (`RenderError`), `Crashed` (crash guard).
- **enum `ListFilter`** (`matches`, `label`, `OPTIONS`, **`flag()`**: the `storage::ListFlag` the rows are read with, `None` for All): rows shown by the filter button.
- **`clicked_selection`** / **`selection_range`** (private): rows selected after a click (Shift range from the anchor, Ctrl/Cmd toggle, plain single) and the inclusive range between two rows, in list order.
- **`row_edges`** / **`RowEdges`** / **`RowFill`** (private, pure): how a list row joins its neighbours, from their fills (`None`, `Hover`, `Selected`): a run of selected rows is one block rounded only at its outer corners (as in macOS Mail), other rows keep every corner; a hovered row drops the lines around it exactly like a selected one; the separator (`RowSeparator::Plain` in `border_variant`, `Selected` in `border_selected` between selected rows) is dropped wherever a filled row meets another fill or an empty row, and never drawn under the last row (`next` is `None`). It is drawn under the text only: from `ROW_SEPARATOR_INSET` (past the unread dot) to `ROW_SEPARATOR_END`.
- **`row_actions_room`** (private): width the subject of a hovered row gives up for its action buttons.
- **`star_icon`** / **`star_color`** (private): toolbar star look: filled and `Color::Warning` (as in the list) when the message is starred.
- **const `SYNC_RELOAD_DELAY`** (250 ms): how long a burst of engine events settles before one reload.
- **enum `SyncReload`** (`Idle`, `Waiting`, `Reading`, `ReadingThenAgain`): the background reload's state; an event while reading marks `ReadingThenAgain` so it reads once more after.
- **const `BACKGROUND_BUILD_BYTES`** (32 KB): reader bodies at least this large are built off the UI thread (measured: ~110 KB bodies took 11–16 ms on it).
- **const `PREPARING_PLACEHOLDER_DELAY`** (150 ms): a background build shows the "Preparing" placeholder only after this; until then the previous message stays (no flash).
- **struct `RootView`**: Main application view state (layout, selection, reader `HtmlView`, search, palette, auxiliary windows, persistence). List state: `list_scroll: UniformListScrollHandle`, `list_focus`, `attachments` (chips of the selected message), `attachment_menu`.

#### Functions / methods

- **`folders_to_sync(selection, folders)`** (private): `(account, folder id)` of the server folders behind an opened mailbox (a global one: every account's folder of that path), sorted; never the Inbox (IDLE keeps it current) nor Starred or local folders. Test `opening_a_mailbox_syncs_its_server_folders_but_the_inbox`.
- **`server_folders_of(selection, folders)`** (private): the server folders (`remote_name` set) an opened mailbox lists, Inbox included; one account's, or every account's for a global mailbox. Test `a_mailbox_lists_the_server_folders_behind_it_inbox_included`.
- **`folder_downloading(unsynced, status)`** (private): a never-synced folder is downloading while its account's worker is `Connecting`, `Syncing` or `Idle` (the background pass goes on after the Inbox); offline, failed or not running → not. Test `a_folder_downloads_only_while_its_account_is_at_work`.
- **`RootView::folder_downloading(folder)`** / **`mailbox_downloading()`** (private): the above from `store.state().unsynced_folders` and the account's status; the second for any folder behind `selected_mailbox`.
- **`query_lists(query, account_id, folders_csv)`** (private): whether a folder query lists a message filed there (Starred leaving out the Trash); `false` for searches. Test `a_folder_query_tells_what_it_lists`.
- **`mail_list_query`** (private, L179)
  - Signature: `fn mail_list_query(selection: &Selection, search: &str) -> MailListQuery`
  - Purpose: Builds SQLite list query for current sidebar selection or active search.
  - Behavior: Non-empty search returns `Search`; otherwise maps global or account folder selection to the appropriate query variant.
- **`mailbox_icon`** (private, L248)
  - Signature: `fn mailbox_icon(kind: MailboxKind) -> IconName`
  - Purpose: Icon for a mailbox kind in the sidebar.
  - Behavior: Maps each MailboxKind to a semantic IconName.
- **`global_mailbox_icon`** (private, L260)
  - Signature: `fn global_mailbox_icon(kind: GlobalMailbox) -> IconName`
  - Purpose: Icon for unified global mailboxes.
  - Behavior: Maps inbox/flagged/drafts/sent global mailboxes to icons.
- **`chevron_svg`** (private, L272)
  - Signature: `fn chevron_svg(color: Hsla, angle: f32) -> Svg`
  - Purpose: Rotatable chevron SVG for account disclosure.
  - Behavior: Renders right-pointing chevron rotated by `angle` radians (0= collapsed, π/2= expanded).
- **`adjacent_index`** (private)
  - Signature: `fn adjacent_index(current: Option<usize>, len: usize, step: isize) -> Option<usize>`
  - Purpose: Keyboard row movement.
  - Behavior: `None` for an empty list; no current → first (down) / last (up); else clamped `current + step`.
- **`ui_accounts`** (private, L461)
  - Signature: `fn ui_accounts(accounts: &[storage::Account]) -> Vec<data::Account>`
  - Purpose: Adapts storage accounts for legacy compose/settings UI types.
  - Behavior: Maps name/email fields; leaves mailboxes empty.
- **`can_open_command_palette`** (pub(crate), L3911)
  - Signature: `pub(crate) fn can_open_command_palette(main_window_active: bool) -> bool`
  - Purpose: Gate for opening the command palette.
  - Behavior: Returns `main_window_active` — palette only opens when main window is key.
##### Context: `RootView`

- **`new`** (pub, L473)
  - Signature: `pub fn new(settings: Config) -> Self`
  - Purpose: Constructs RootView with default database path.
  - Behavior: Delegates to `new_with_database` using `storage::database_path()`.

- **`new_with_database`** (private)
  - Signature: `fn new_with_database(settings: Config, db_path: impl AsRef<Path>, seed: bool) -> Self`
  - Purpose: Constructs RootView with explicit DB path (tests, `BGMAIL_DB`).
  - Behavior: `MailStore::open` (snapshot + the global Inbox rows), restores layout from settings, groups conversations, selection on the global Inbox.

- **`reload_message_list`** (private)
  - Signature: `fn reload_message_list(&mut self)`
  - Purpose: Re-reads the list (and the counts, which change with it) on the UI thread.
  - Behavior: `store.refresh_counts()`, then `reload_list_rows`. Used after user actions that change mail; sync events go through `schedule_reload` instead.
- **`reload_list_rows()`** (private): `read_list_rows` + `show_current_rows` without the counts, for what changes which mail the list shows but not the mail (`select_mailbox`, `set_list_filter`, `set_conversation_view`, a search's (debounced) keys and `clear_search`, `SearchFound`): no counts query per search key, and a background reload in flight stays current.
- **`show_current_rows(rows)`** (private): `show_list_rows` for rows read for the list as it is now (here, or by a current sync snapshot of the same query in `finish_sync_reload`). A background list read in flight is marked `superseded` (its rows are no newer); if it owed a restore, nothing is selected and the list shows the mailbox (not a search's results, whose end restores it), `restore_selection` runs now, on these rows.
- **`show_list_rows(rows: ListRows)`** (private): sets `list_more` (`rows.has_more()`), `list_total` and `list_newest` (`rows.newest`), `fill_message_list`, selects every row read under `all_selected` that stands for a message up to its `upto` (a conversation answered since stays; test `a_conversation_answered_after_select_all_stays_selected`), then moves the keyboard focus to the nearest row still listed when its row left.
- **`read_list_rows()`** (private): the window of the selected mailbox (`store.list_rows(list_request)`), or the search results sorted by `search_result_key`.
- **`list_query()`** (private): the mailbox query of the list; `None` while a search shows.
- **`list_request()`** (private): `list_query` as a `store::ListRequest`: `list_limit` rows, the filter's flag, keeping `conversations.messages_of(selected_ids)`.
- **`list_request_restoring(restore)`** (private): `list_request()`, keeping also the mailbox's remembered rows (`RememberedSelection::ids`) when `restore`: a read that brings the selection back (`select_mailbox`, a re-read in `read_list_in_background` or `finish_sync_reload` still owing it) lists them wherever new mail pushed them. Test `a_restoring_read_keeps_what_the_mailbox_had_selected`.
- **`list_shows(&request)`** (private): whether `list_request()` asks for the same rows (`same_rows`: query, limit, filter) and `request.keep` holds everything it keeps now: choosing a row marks no mail changed, so rows read before a selection came back (one listed only by being kept) would drop it.
- **consts `LIST_WINDOW`** (100 rows held at first), **`LIST_GROWTH_SCREENS`** (3), **`LIST_GROWTH_MIN_SCREEN`** (10) / fields **`list_limit`** (rows of the mailbox the list holds), **`list_more`** (the mailbox has rows past them), **`list_total`** (its size, as filtered, when the list holds part of it: the status bar's count), **`list_newest`** (the newest message stored when the rows were read: where Select All stops); set by `show_list_rows` and at startup.
- **field `all_selected: Option<AllSelected>`** (**struct `AllSelected { upto, count }`**: `list_newest`, the newest message stored when the rows were read, and `mailbox_message_count()` at Select All: mail stored since the last list read never showed and isn't taken, test `select_all_stops_at_the_mail_the_list_read`) / **`select_all(cx)`** (`SelectAllMessages`): selects every row; when `list_more`, the whole mailbox as it was (Thunderbird's Select All): rows read on come selected, mail stored since (ids above `upto`) doesn't (test `mail_come_after_select_all_isnt_part_of_it`), **`selected_count()`** is `count` while the list shows that mailbox (`all_selected_query()`; during a search, the rows selected: test `a_search_counts_the_rows_selected_not_the_mailbox`), and actions on the selection go through **`run_on_mailbox(query, upto, held, action)`** (`run_bulk_action_on` with `message_ids(query, filter)` up to `upto`, plus the messages of the selected rows `held` up to `upto` (a row listed whatever the filter, as the open message read since, shows selected and is counted: test `select_all_under_a_filter_reaches_the_rows_kept_outside_it`), undoable; in conversation view the mailbox's rows are read where the action runs and **`mailbox_action_targets(messages, filter)`** (test `a_whole_mailbox_acts_through_its_conversation_rows`) picks the newest of each conversation, which acts as itself (and so does each row held) while the rest go through `mail_sync::as_rest_of_conversation`, as `run_on_conversations` does). Not while a mailbox moved to is still reading its rows (**`mailbox_rows_coming()`**: `pending_list` restoring and not superseded; also read by `sync_reload_request`, `finish_sync_reload` and `remember_selection`): the rows shown are the previous mailbox's (test `select_all_before_a_mailbox_shows_takes_only_the_rows_shown`). Taking the whole mailbox re-syncs the menu bar, built by `set_selection` before it: a unified mailbox's Move To offers only folders every account has (test `select_all_of_a_unified_mailbox_moves_only_where_every_account_can`). **`all_selected_query()`**: the mailbox and `upto` then. An action reads the mailbox as it is when it runs (Gmail's "all conversations in this folder"): mail moved into it since with an id up to `upto` (an old message another device moved there) is acted on too; only mail stored after the list was read, never shown, is left out. Not taken when `list_newest` is unknown, nor while an account is being removed (`store.hidden_accounts()` non-empty: the mailbox's ids and count still hold its mail; test `select_all_leaves_an_account_being_removed`): only the rows held are selected then. Cleared by `clear_message_selection`, `select_only`, `set_list_filter` (the rows stay selected as rows: test `another_filter_ends_select_all`) `prune_multi_selection` once fewer than two rows are left (test `select_all_down_to_one_row_ends`), `remove_account`, and `apply_action_keeping_selection` under a filter (the action may change what the filter narrows by, so the mailbox it lists is no longer what was taken; the rows held stay selected, as Gmail's "all conversations selected" ends after a bulk action: tests `select_all_under_a_filter_ends_after_an_action`, `select_all_outlives_an_action_without_a_filter`).
- **`grow_list_near_end(visible, cx)`** (private, from the list's `uniform_list` processor): with `list_more`, no read pending and the visible end within a screen (`visible.len()`, at least `LIST_GROWTH_MIN_SCREEN`) of the rows held, raises `list_limit` by three screens and reads that window with `read_list_in_background(.., restore: false)`.
- **`fill_message_list(rows)`** (private): drops hidden accounts' rows and those the list filter excludes (the open message stays), groups conversations, prunes the multi-selection, and reloads or clears the selected detail.

- **`clear_message_selection`** (private, L605)
  - Signature: `fn clear_message_selection(&mut self)`
  - Purpose: Clears selected message and reader state.
  - Behavior: Resets selected id, detail, attachment chips + their menu, and reader signature.

- **`reload_selected_detail`** (private, L611)
  - Signature: `fn reload_selected_detail(&mut self)`
  - Purpose: Reloads full body for selected message.
  - Behavior: Fetches MessageDetail from DB when an id is selected, reloads `attachments` (`visible_attachments`) and drops an attachment menu that belongs to another message.

- **`on_message_selection_changed`** (private, L617)
  - Signature: `fn on_message_selection_changed(&mut self, cx: &mut Context<Self>)`
  - Purpose: Handles message selection side effects.
  - Behavior: Reloads detail, syncs menus, notifies GPUI.

- **`command_context`** (pub(crate), L624)
  - Signature: `pub(crate) fn command_context(&self) -> CommandContext`
  - Purpose: Snapshot for menus and palette.
  - Behavior: Packages selected message id, detail clone, and folders map.

- **`sync_app_menus`** (pub(crate), L633)
  - Signature: `pub(crate) fn sync_app_menus(&self, cx: &mut Context<Self>)`
  - Purpose: Refreshes global menu bar from current state.
  - Behavior: Skips when compose window is active; otherwise syncs main menus with command context.

- **`on_compose_window_closed`** (pub(crate), L643)
  - Signature: `pub(crate) fn on_compose_window_closed(&mut self, cx: &mut Context<Self>)`
  - Purpose: Cleanup when compose window closes.
  - Behavior: Clears compose handle and restores main menu surface.

- **`on_settings_window_closed`** (pub(crate), L650)
  - Signature: `pub(crate) fn on_settings_window_closed(&mut self, cx: &mut Context<Self>)`
  - Purpose: Cleanup when settings window closes.
  - Behavior: Clears settings handle, then `ask_sign_in` (closing a reconnect panel puts it off, as "Later" does: the next account waiting comes up), and notifies.

- **`close_focused_auxiliary_window`** (pub(crate), L657)
  - Signature: `pub(crate) fn close_focused_auxiliary_window(&mut self, cx: &mut Context<Self>)`
  - Purpose: Closes focused compose or settings window.
  - Behavior: Closes the settings window; a compose window goes through `request_close`, which saves its draft.

- **`may_quit`** (pub(crate))
  - Signature: `pub(crate) fn may_quit(&mut self, cx: &mut Context<Self>) -> bool`
  - Purpose: Whether the app may quit now.
  - Behavior: Saves every message being written (`keep_compose`); one that can't be kept is activated and asked about, and it returns `false`: the user quits again after answering. Called from `on_window_should_close` of the main window and `schedule_quit`/`schedule_quit_then` (`main.rs`: Quit action, caption close button; deferred because the dispatching window is busy).

- **`close_settings_window`** (pub(crate), L672)
  - Signature: `pub(crate) fn close_settings_window(&mut self, cx: &mut Context<Self>)`
  - Purpose: Closes settings window if open.
  - Behavior: Used by global shortcut fallback.

- **`compose_window_open_and_active`** (private, L680)
  - Signature: `fn compose_window_open_and_active(&self, cx: &mut Context<Self>) -> bool`
  - Purpose: Whether compose window exists and is active.
  - Behavior: Checks compose handle active state.

- **`with_compose_window`** (pub(crate), L686)
  - Signature: `pub(crate) fn with_compose_window<R>(&self, cx, f) -> Option<R>`
  - Purpose: Runs closure on compose view if open.
  - Behavior: Updates compose entity and returns closure result or None.

- **`move_selection`** (private)
  - Signature: `fn move_selection(&mut self, step: isize, cx) -> bool`
  - Purpose: Keyboard navigation (`SelectNextMessage` / `SelectPreviousMessage`).
  - Behavior: `select_adjacent_message`, then `reveal_selected_message` and `on_message_selection_changed` (opens it: fetches a missing body, marks read after `MARK_READ_DELAY`); false when nothing moved.

- **`select_adjacent_message`** (private)
  - Signature: `fn select_adjacent_message(&mut self, step: isize) -> bool`
  - Purpose: Pure core of `move_selection`.
  - Behavior: Moves `selected_message_id` by `adjacent_index` (clamped, no wrap; no selection → first row going down, last going up) and invalidates the reader signature.

- **`reveal_selected_message`** (private)
  - Signature: `fn reveal_selected_message(&self)`
  - Purpose: Keeps the selected row visible.
  - Behavior: `UniformListScrollHandle::scroll_to_item(ix, Top)` (only scrolls when the row is out of view). Also called by `run_message_action` for the row that replaced a removed message.

- **`attachment_raw`** (private)
  - Signature: `fn attachment_raw(&mut self, attachment, failure: Key, cx) -> Option<Vec<u8>>`
  - Purpose: Raw RFC 822 source holding an attachment.
  - Behavior: `db.message_raw(message_id)`; a missing body shows `failure` in the status bar.

- **`open_attachment`** (pub(crate))
  - Signature: `pub(crate) fn open_attachment(&mut self, attachment: AttachmentRow, cx)`
  - Purpose: Chip menu ▸ Open.
  - Behavior: Closes the menu; on a background task `attachments::extract` + `attachments::write_for_open` (private temp dir), then `cx.open_with_system`; failures → "Could not open the attachment: …" status note.

- **`save_attachment_as`** (pub(crate))
  - Signature: `pub(crate) fn save_attachment_as(&mut self, attachment: AttachmentRow, cx)`
  - Purpose: Chip menu ▸ Save As….
  - Behavior: `cx.prompt_for_new_path(downloads_dir, sanitized name)`; on a chosen path extracts and writes (overwrite confirmed by the dialog) on a background task; result via `report_attachment_saved`. Cancel does nothing.

- **`save_attachment_to_downloads`** (pub(crate))
  - Signature: `pub(crate) fn save_attachment_to_downloads(&mut self, attachment: AttachmentRow, cx)`
  - Purpose: Chip menu ▸ Save to Downloads.
  - Behavior: Background extract + `attachments::write_unique(downloads_dir, name, data, false)` (never overwrites); result via `report_attachment_saved`.

- **`report_attachment_saved`** (private)
  - Signature: `fn report_attachment_saved(&mut self, result: io::Result<PathBuf>, cx)`
  - Purpose: Status note after a save.
  - Behavior: "Attachment saved: <path>" or "Could not save the attachment: <error>".

- **`ensure_command_palette`** (private, L705)
  - Signature: `fn ensure_command_palette(&mut self, cx: &mut Context<Self>)`
  - Purpose: Lazily creates command palette state.
  - Behavior: Creates TextInput, wires query observer to sync filter, stores CommandPaletteState.

- **`sync_command_palette_query`** (private, L729)
  - Signature: `fn sync_command_palette_query(&mut self, cx: &mut Context<Self>)`
  - Purpose: Syncs palette filter from input entity.
  - Behavior: Reads input content, calls on_query_change when changed, notifies.

- **`toggle_command_palette`** (pub(crate), L744)
  - Signature: `pub(crate) fn toggle_command_palette(&mut self, window: &Window, cx: &mut Context<Self>)`
  - Purpose: Public palette toggle entry.
  - Behavior: Delegates to internal toggle.

- **`toggle_command_palette_internal`** (private, L753)
  - Signature: `fn toggle_command_palette_internal(&mut self, window: &Window, cx: &mut Context<Self>)`
  - Purpose: Opens or closes the palette.
  - Behavior: Closes if open; otherwise requires active main window, clears query/selection, marks focus pending.

- **`dismiss_command_palette`** (pub(crate), L775)
  - Signature: `pub(crate) fn dismiss_command_palette(&mut self, cx: &mut Context<Self>)`
  - Purpose: Closes palette overlay.
  - Behavior: Sets open=false, clears focus pending, notifies.

- **`close_command_palette`** (pub(crate), L783)
  - Signature: `pub(crate) fn close_command_palette(&mut self, cx: &mut Context<Self>)`
  - Purpose: Alias for dismiss_command_palette.
  - Behavior: Calls dismiss_command_palette.

- **`command_palette_render_args`** (private, L788)
  - Signature: `fn command_palette_render_args(&self, cx: &App) -> Option<(...)>`
  - Purpose: Snapshot for palette overlay render.
  - Behavior: When open, returns filtered entries, clamped selection index, and input entity.

- **`execute_command`** (pub(crate), L805)
  - Signature: `pub(crate) fn execute_command(&mut self, id: &CommandId, window, cx)`
  - Purpose: Runs a command by id.
  - Behavior: Dispatches to compose/settings/sidebar/message handlers, then closes palette.

- **`remote_allowed_for`** (private): Whether a message loads remote content: `load_remote_images` or loaded from the shield this session (`remote_allowed`).
- **`load_remote_for_selected`** (private): Shield click: adds the selected message to `remote_allowed` (re-renders through the `ReaderSignature`).
- **`set_load_remote_images`** (private): "Always load remote images" (Settings ▸ Privacy): persists and refreshes windows.
- **`request_brand_logo(cx)`** (private): asks `brand_logos` about the message the reader shows unless settled; on first use starts the task that takes the worker's findings (`receive`, notifies when a logo shows).
- **`open_from_notification(message_id, cx) -> bool`** (pub(crate)): whether the message ended up selected; what a clicked notification opens (nothing during onboarding): the unified Inbox (search ended, via `select_mailbox` unless already there; a background read that starts is superseded by `reload_list_rows` + `mailbox_shown`, so the message is looked for among the Inbox's rows, not the previous mailbox's), then the message if given and listed — not listed, the counts and the rows are read again with `ListFilter::All`, the message kept among them (it may be older than the rows the list holds); still missing (no longer in the Inbox), only the Inbox shows. Test `a_notification_opens_a_message_past_the_rows_the_list_holds`. Already the open message: not reloaded (no reader flash). Revealed in the list.
- **`notification_clicked(message_id, window, cx)`** (pub(crate)): what `main` calls per notification click: `open_from_notification`, then `focus_message_list` so Delete and the list keys act on that message whatever had the focus — only when the message was selected (otherwise Delete would take another one) and no dialog is open (`dialog_open`). The menus close (`close_menus_under_dialog`, the zoom popover too: they were about what was shown before; the window is notified to draw again even with the message already open, and the app menus resync after a row menu; test `a_notification_click_takes_a_row_menu_off_the_screen`) and the keyboard is judged where they would have given it back (`focus_under_menus`): `keyboard_on_mail` → the list; otherwise that focus is restored. Tests `a_notification_click_closes_the_menus_and_takes_the_keyboard`, `a_notification_click_gives_the_keyboard_to_its_message`, `a_notification_of_a_message_gone_leaves_the_keyboard_alone`, `a_notification_click_leaves_the_keyboard_to_a_dialog`.
- **`set_notifications_enabled`** (pub(crate)): Settings ▸ Notifications switch: sets `notifications_enabled`, persists via `request_save`, notifies.
- **`set_auto_update`** (pub(crate)): Settings ▸ General ▸ Updates switch: sets `auto_update`, tells `auto_update_ui::set_enabled`, persists, notifies.

- **`print_message`** (pub(crate))
  - Signature: `pub(crate) fn print_message(&mut self, cx: &mut Context<Self>)`
  - Purpose: Prints the selected message through the system browser.
  - Behavior: Builds the `PrintHeader` (sender with address, `received_at`), the print page (`mail_html::print_document` with a fresh `print::nonce`, remote images when allowed for the message), writes it with `print::write_print_page` and opens it with `cx.open_with_system` (errors logged). A message with only its headers isn't printed: it requests the body and notes `StatusPrintNeedsBody`.

- **`delete_message_to_trash`** (pub(crate), L830)
  - Signature: `pub(crate) fn delete_message_to_trash(&mut self, cx: &mut Context<Self>)`
  - Purpose: Moves selected message to trash.
  - Behavior: No-op without selection; `run_message_action(mail_actions::trash)` (next row selected and revealed).


- **`restore_message`** (pub(crate), L848)
  - Signature: `pub(crate) fn restore_message(&mut self, cx: &mut Context<Self>)`
  - Purpose: Restores message from trash.
  - Behavior: DB restore then refresh.

- **`archive_message`** (pub(crate), L856)
  - Signature: `pub(crate) fn archive_message(&mut self, cx: &mut Context<Self>)`
  - Purpose: Archives selected message.
  - Behavior: DB archive then refresh.

- **`mark_message_junk`** (pub(crate), L864)
  - Signature: `pub(crate) fn mark_message_junk(&mut self, cx: &mut Context<Self>)`
  - Purpose: Marks selected message as junk.
  - Behavior: DB junk move then refresh.

- **`toggle_message_flag`** (pub(crate), L872)
  - Signature: `pub(crate) fn toggle_message_flag(&mut self, cx: &mut Context<Self>)`
  - Purpose: Toggles starred/flagged state.
  - Behavior: DB toggle then refresh.

- **`move_message_to_folder`** (pub(crate), L880)
  - Signature: `pub(crate) fn move_message_to_folder(&mut self, folder_path: &str, cx: &mut Context<Self>)`
  - Purpose: Moves message to folder path.
  - Behavior: DB move then refresh.

- **`handle_command_palette_key`** (pub(crate), L888)
  - Signature: `pub(crate) fn handle_command_palette_key(&mut self, event, window, cx) -> bool`
  - Purpose: Keyboard handling while palette open.
  - Behavior: Handles Escape, Up/Down (move selection), Enter (execute); returns whether event was consumed.

- **`render_guards`** (pub(crate)): the reader's and quotes' `CrashGuard`s, which `main` clears in an app-level `on_app_quit` (on Linux the window and this view are gone before quit hooks run, so a view-level hook can't).
- **`set_reader_guard`** (private): drops `reader_mark`, then `begin`s one for the message, if any (nothing to do for an empty reader).
- **`persist_now`** (pub(crate), L953)
  - Signature: `pub(crate) fn persist_now(&self)`
  - Purpose: Immediate synchronous settings save.
  - Behavior: No-op until persist_ready; writes current_config via save_config (to the `config_file` field, the profile's `config_path` outside tests).

- **`enable_persistence`** (pub(crate), L960)
  - Signature: `pub(crate) fn enable_persistence(&mut self)`
  - Purpose: Arms debounced persistence after startup.
  - Behavior: Sets persist_ready true (~700ms after window open).

- **`mark_content_ready`** (pub(crate), L968)
  - Signature: `pub(crate) fn mark_content_ready(&mut self, cx: &mut Context<Self>)`
  - Purpose: Reveals UI after Windows layout settles.
  - Behavior: Sets content_ready and notifies (Windows cloaked open path).

- **`current_config`** (private, L976)
  - Signature: `fn current_config(&self) -> Config`
  - Purpose: Builds Config from live layout state.
  - Behavior: Snapshots window/column bounds, maximize state, compose window geometry, and preferences.

- **`sync_compose_window_bounds`** (pub(crate), L1006)
  - Signature: `pub(crate) fn sync_compose_window_bounds(&mut self, origin, window_size, cx)`
  - Purpose: Tracks compose window move/resize.
  - Behavior: Updates stored compose origin/size and schedules debounced save.

- **`request_save`** (private, L1026)
  - Signature: `fn request_save(&mut self, cx: &mut Context<Self>)`
  - Purpose: Debounced settings persistence.
  - Behavior: Increments save token, spawns timer; latest token wins, writes on background thread.

- **`ensure_list_focus`** (private)
  - Signature: `fn ensure_list_focus(&mut self, cx) -> FocusHandle`
  - Purpose: Focus handle of the message list (key context `MessageList`).
  - Behavior: Created on first use. `render` focuses what `misplaced_focus` returns; clicking a row focuses it.
- **`misplaced_focus(window, cx) -> Option<FocusHandle>`** (private; `render` calls it after `sync_reader`, so it judges this frame's page): where the keyboard goes when no key could reach it (`None` with the palette open or nothing to fix): the list when nothing is focused (startup, after the search field blurs); the body area (`reader_area_focus`) when the reader's `HtmlView` holds the focus but isn't drawn (j or Delete from it onto a body still downloading), the list if no message is left; back to the `HtmlView` once its page is drawn again, so its arrows scroll. Test `the_body_keeps_the_keyboard_while_its_page_is_not_drawn` (each branch).
- **`ensure_reader_area_focus(cx)`** (private): focus handle of the reader's body area (field `reader_area_focus`), created on first use.
- **`command_palette_is_open()`** (pub(crate)): whether the palette is open (it keeps the keyboard).
- **`menu_open()`** (private): whether any menu or popover is open over the mail view (the unsent panel; row, reader, reader zoom, attachment, filter, move, shield, folder menus). Most don't take the focus, so the reader's message keys and a notification click's focus change wait while one is open.
- **`reader_page_drawn()`** (private): whether the reader draws a page: a message in it, `reader_view` set, its body downloaded and no preparing placeholder.
- **`focus_under_menus(window, cx)`** (private): where the keyboard is beneath a menu holding it — the row menu's or the zoom popover's focus-to-return — else the window's focus.
- **`keyboard_on_mail(focused, cx)`** (private): whether, with no menu or panel open (`menu_open`), `focused` is nowhere or on the mail view itself (`list_focus`, the body area, the reader `HtmlView`, the search field, the find bar's input) — not on what opens over it (dialogs, prompts drawn in the window on Linux, the palette, menus).
- **`focus_message_list(window, cx)`** (private): focuses `ensure_list_focus`; used by a row click (`click_message_row`, `select_message_row`) and `notification_clicked`.

- **`ensure_scrollbar_states`** (private, L1047)
  - Signature: `fn ensure_scrollbar_states(&mut self, cx: &mut Context<Self>)`
  - Purpose: Lazily creates scrollbar state entities.
  - Behavior: Creates list and sidebar ScrollbarState entities on first render.

- **`ensure_search_input`** (private, L1054)
  - Signature: `fn ensure_search_input(&mut self, language, window, cx)`
  - Purpose: Lazily creates toolbar search TextInput.
  - Behavior: Creates input with placeholder, blur/change handlers for debounced search sync.

- **`sync_search_if_needed`** (private, L1090)
  - Signature: `fn sync_search_if_needed(&mut self, cx: &mut Context<Self>)`
  - Purpose: Applies search query changes from render.
  - Behavior: When query differs from last applied, reloads list, adjusts mailbox selection, syncs selection scroll.

- **`next_search_debounce_token`** (private, L1112)
  - Signature: `fn next_search_debounce_token(&mut self) -> u64`
  - Purpose: Allocates next search debounce token.
  - Behavior: Increments search_debounce_seq.

- **`search_debounce_token_current`** (private, L1117)
  - Signature: `fn search_debounce_token_current(&self, token: u64) -> bool`
  - Purpose: Checks debounce token still current.
  - Behavior: Compares token to latest search_debounce_seq.

- **`schedule_search_sync`** (private, L1121)
  - Signature: `fn schedule_search_sync(&mut self, cx: &mut Context<Self>)`
  - Purpose: Schedules debounced search list reload.
  - Behavior: Spawns timer; stale tokens ignored; notifies on fire.

- **`search_query`** (private, L1139)
  - Signature: `fn search_query(&self, cx: &App) -> String`
  - Purpose: Current search field text.
  - Behavior: Reads search input entity or empty string.

- **`search_is_active`** (private, L1147)
  - Signature: `fn search_is_active(&self, _cx: &App) -> bool`
  - Purpose: Whether search filter is applied.
  - Behavior: True when last applied query is non-empty.

- **`show_search_expanded`** (private, L1153)
  - Signature: `fn show_search_expanded(&self) -> bool`
  - Purpose: Whether toolbar shows expanded search.
  - Behavior: True when not compact or force-expanded flag set.

- **`prepare_search_focus`** (private, L1158)
  - Signature: `fn prepare_search_focus(&mut self)`
  - Purpose: Expands compact search before focus.
  - Behavior: Sets search_force_expanded when compact.

- **`show_search_clear_in_field`** (private, L1164)
  - Signature: `fn show_search_clear_in_field(&self, cx: &App) -> bool`
  - Purpose: Whether clear button shows in search field.
  - Behavior: Delegates to query-based helper with live query.

- **`show_search_clear_in_field_for_query`** (private, L1168)
  - Signature: `fn show_search_clear_in_field_for_query(&self, query: &str) -> bool`
  - Purpose: Clear button visibility rules.
  - Behavior: Always when force-expanded compact; otherwise only when query non-empty on wide toolbar.

- **`clear_search`** (private, L1177)
  - Signature: `fn clear_search(&mut self, cx: &mut Context<Self>)`
  - Purpose: Clears search and restores pre-search mailbox.
  - Behavior: Clears input, resets force-expanded, restores mailbox if searching, reloads list.

- **`sync_search_selection`** (private, L1205)
  - Signature: `fn sync_search_selection(&mut self)`
  - Purpose: Keeps selection valid after search/filter.
  - Behavior: Selects first message if current missing; scrolls list to top on query change.

- **`focus_search_input`** (private, L1222)
  - Signature: `fn focus_search_input(&mut self, window, cx)`
  - Purpose: Focuses toolbar search field.
  - Behavior: Ensures input exists, prepares expand, focuses handle.

- **`search_input_focused`** (private, L1235)
  - Signature: `fn search_input_focused(&self, window, cx) -> bool`
  - Purpose: Whether search input has focus.
  - Behavior: Checks focus handle on search entity.

- **`blur_search_if_focused`** (private, L1242)
  - Signature: `fn blur_search_if_focused(&mut self, window, cx)`
  - Purpose: Blurs search when focused.
  - Behavior: Clears focus on search input entity.

- **`should_collapse_search_after_blur`** (private, L1249)
  - Signature: `fn should_collapse_search_after_blur(&self, query: &str) -> bool`
  - Purpose: Whether compact search should collapse on blur.
  - Behavior: True when compact, force-expanded, and query empty.

- **`on_search_blur`** (private, L1254)
  - Signature: `fn on_search_blur(&mut self, cx: &mut Context<Self>)`
  - Purpose: Handles search field blur.
  - Behavior: Collapses force-expanded compact search when appropriate.

- **`on_main_window_activated`** (pub(crate), L1264)
  - Signature: `pub(crate) fn on_main_window_activated(&mut self, cx: &mut Context<Self>)`
  - Purpose: Reacts to the main window becoming active.
  - Behavior: Refreshes the custom caption layout; sends each account's `activation_command` (its server Inbox's id from the snapshot); notifies.
- **`activation_command(status, inbox, now)`** (private): `SyncFolder(inbox)` when the account is `Idle` and its last check is `STALE_INBOX_SECS` (60 s) old or more (IDLE may have missed mail or died while asleep; Apple Mail and the Gmail app check when brought forward); `Reconnect` when `Offline` with `retry_in_secs` ≥ 60 (the network may be back; a reconnect restarts the back-off, so focus can't retry more than about once a minute); otherwise (syncing, refused sign-in, error, no server Inbox) nothing. Test `coming_to_the_front_checks_an_inbox_not_checked_for_a_minute`.

- **`step_match`** (private)
  - Signature: `fn step_match(current: usize, count: usize, step: isize) -> usize`
  - Purpose: Next/previous find match index, wrapping; 0 without matches.

- **`reader_selection_color`** (private)
  - Signature: `fn reader_selection_color(accent: Hsla, page: Hsla) -> [u8; 4]` (opaque accent blend over light pages: translucent fills lower the window's alpha, letting a dark desktop show through; translucent over dark pages)
  - Purpose: Reader selection highlight: the accent at 35% opacity as RGBA (readable over dark and light text).

- **`on_reader_event`** (private)
  - Signature: `fn on_reader_event(&mut self, view: Entity<HtmlView>, event: &HtmlViewEvent, cx)`
  - Purpose: Handles reader events.
  - Behavior: `LinkHovered` → status bar `hovered_link`; `LinkActivated` → `cx.open_url` when `is_openable_link`; `ZoomChanged` → `remember_reader_zoom` for `reader_document_id`; `ContextMenu` → opens `ReaderMenu` (records whether text is selected); `Rendered` → `reader_mark.rendered()`, ignored while another message builds (`reader_preparing`: the view still shows the previous one).

- **`open_find_bar`** (pub(crate))
  - Signature: `pub(crate) fn open_find_bar(&mut self, window, cx)`
  - Purpose: Opens (or focuses) the find bar while a message is shown.
  - Behavior: Creates the query input on first open (its changes re-run the search, deferred) and focuses it.

- **`close_find_bar`** (private): Drops the bar, clears the reader's find highlight (`find("")`) and focuses the reader.
- **`run_find`** (private): Searches the reader for the query, resets to the first match and selects it. While a message builds (`reader_preparing`) it finds nothing: the view still holds the previous page, and `install_reader` searches the new one (test `the_find_bar_skips_the_page_kept_while_building`).
- **`step_find`** (private): Moves to the next/previous match (`step_match`) and selects it (the reader scrolls it into view); does nothing while a message builds.

- **`sync_reader`** (private)
  - Signature: `fn sync_reader(&mut self, window: &mut Window, cx: &mut Context<Self>)`
  - Purpose: Keeps the reader document in sync with the selected message and theme.
  - Behavior: Without a selection clears the signature and `reader_document` (the page the view holds is off screen). Otherwise computes page colors (forced white page when `reader_white_background`), skips work when the `ReaderSignature` is unchanged, picks plain text only after a crash (`mail_html::plain_text`), builds the sanitized themed document (`mail_html::email_document`, remote content per `remote_allowed_for`, with `Resources::allow_remote` to match), parses it with `HtmlDocument::try_parse` (falling back to plain text, `Unrenderable`, when too deep; dark appearance for dark pages, `reader_selection_color`), records the blocked image count (0 for plain text) and the notice, marks formatted HTML renders in the `CrashGuard` (`reader_mark`) from before parsing until the reader view reports `Rendered` (then only in memory while it shows, for the panic hook), closes the context menu, sets it on the reader `HtmlView` (created and subscribed with `on_reader_event` on first use) and re-runs an open find.

- **`set_reader_white_background`** (private, L1658)
  - Signature: `fn set_reader_white_background(&mut self, value: bool, cx: &mut Context<Self>)`
  - Purpose: Toggles reader white background pref.
  - Behavior: Persists and refreshes windows (the reader signature includes the page colors).

- **`set_compose_white_background`** (private, L1668)
  - Signature: `fn set_compose_white_background(&mut self, value: bool, cx: &mut Context<Self>)`
  - Purpose: Toggles compose white background pref.
  - Behavior: Persists and updates open compose view if any.

- **`open_settings`** (pub(crate), L1683)
  - Signature: `pub(crate) fn open_settings(&mut self, _window, cx: &mut Context<Self>)`
  - Purpose: Opens or focuses settings window.
  - Behavior: Creates SettingsView window with persisted bounds or activates existing.

- **`open_compose`** (pub(crate), L1729)
  - Signature: `pub(crate) fn open_compose(&mut self, _window, cx: &mut Context<Self>)`
  - Purpose: Opens or focuses compose window.
  - Behavior: Creates ComposeView window or activates existing; syncs compose menus.

- **`open_compose_with`** (pub(crate))
  - Signature: `pub(crate) fn open_compose_with(&mut self, init: Option<ComposeInit>, _window, cx: &mut Context<Self>)`
  - Guard: a message being written is never replaced by `init`: another window opens.
  - Purpose: Opens the compose window, optionally prefilled (reply / reply all / forward).
  - Behavior: New windows carry `app_id: COMPOSE_WINDOW_APP_ID`. When a compose window is open, refreshes its contacts, accounts and signatures, hands a `Some(init)` to it via `ComposeView::apply_init` and activates it. Otherwise opens a window with persisted bounds, the localized title and `ComposeView::new(self.compose_accounts(), contacts, self.signatures(), root, compose_white_background, init, window, cx)`; `on_window_should_close` notifies `on_compose_window_closed`.

- **`select_mailbox`** (private, L1780)
  - Signature: `fn select_mailbox(&mut self, selection: Selection, cx: &mut Context<Self>)`
  - Purpose: Selects sidebar mailbox with UI update.
  - Behavior: Ends a search (or remembers the selection), clears the message selection and applies the new one, then `sync_opened_mailbox`. `list_limit` becomes what the mailbox held when left (`RememberedSelection::limit`, at least `LIST_WINDOW`), and the request also keeps the remembered rows, so they come back wherever they are. A large store (`store.lists_read_in_background()`) reads the rows off the UI thread (`read_list_in_background(request, restore: true)`): the sidebar moves at once and the previous rows stay until the new ones come. Otherwise `store.list_rows` + `show_current_rows` + `mailbox_shown` (a search: `reload_list_rows`). Notifies.
- **`sync_opened_mailbox()`** (private): `Command::SyncFolder` for each of `folders_to_sync(selected_mailbox)`: the engine's background worker syncs it ahead of the other folders (Thunderbird checks a folder when opened).
- **`mailbox_shown(cx)`** (private): once the rows of the mailbox moved to are in: `restore_selection`, `start_read_wait`, `sync_app_menus`.
- **struct `PendingList { token, restore, superseded }`** / fields `pending_list`, `list_read_token`: the background list read in flight.
- **`read_list_in_background(request, restore, cx)`** (private): replaces any read in flight; one it replaces that was superseded while owing a restore gets its `start_read_wait` + `sync_app_menus` now, as its own end no longer comes (test `a_replaced_superseded_read_still_starts_the_read_wait`). Unless it is a mailbox switch (`restore`), it waits (in `SYNC_RELOAD_DELAY` steps) while `store.has_local_work()` (a switch reads at once and shows its rows even during local work: the bulk action's reload brings them up to date), then reads with `store.list_reader(request)` on the background executor. A read superseded by `reload_list_rows` (before or while it reads) skips the SQL, or drops what it read, and only runs `start_read_wait` + `sync_app_menus` if it owed a restore (the selection came back in place). Otherwise, when the rows come: nothing if replaced (another token); if the list no longer `list_shows` those rows without having read others (a folder renamed on the server) it reads the current request (`list_request_restoring(restore)`) in the background, owing the same restore (none: `reload_list_rows`); it reads that request again if `store.list_is_current` is false, and falls back to `reload_list_rows` on an error. Otherwise it shows them (`show_list_rows`), then `mailbox_shown` when `restore` and nothing is selected (a row the user chose meanwhile stays chosen).
- Tests: `a_large_store_lists_a_mailbox_off_the_ui_thread`, `only_current_rows_of_the_mailbox_shown_come_in`, `a_row_chosen_while_the_rows_come_stays_chosen`, `a_notification_in_a_large_store_opens_its_message`, `a_list_read_here_meanwhile_still_restores_the_mailbox`, `a_list_holds_the_newest_rows_and_reads_on_near_their_end`, `scrolling_to_the_end_of_the_rows_reads_more` (through the drawn list), `select_all_takes_the_whole_mailbox`, `the_next_unread_can_be_past_the_rows_held`, `a_mailbox_shows_while_a_bulk_action_runs`, `a_conversation_acts_past_the_rows_the_list_holds`, `a_lone_row_acts_on_its_conversation_past_the_list`, `a_notification_opens_a_message_past_the_rows_the_list_holds`, `coming_back_reads_as_far_as_the_selection`, `the_selection_stays_listed_through_a_filter` (helper `engine_adds_many`), `a_background_read_follows_the_query_the_list_moved_to`, `a_mailbox_left_before_its_rows_come_keeps_its_selection`, `a_search_meanwhile_leaves_the_mailbox_selection_for_after` (helpers `as_large_store`, `list_as_read_here`).

- **`apply_mailbox_selection`** (private, L1798)
  - Signature: `fn apply_mailbox_selection(&mut self, selection: Selection)`
  - Purpose: Core mailbox selection without notify.
  - Behavior: Sets selected_mailbox; dismisses floating sidebar in narrow layout.

- **`note_scroll`** (private, L1807)
  - Signature: `fn note_scroll(states, cx: &mut Context<Self>)`
  - Purpose: Marks scrollbars active after scroll.
  - Behavior: Calls note_scroll on states and schedules fade-out re-render.

- **`toggle_sidebar`** (pub(crate), L1829)
  - Signature: `pub(crate) fn toggle_sidebar(&mut self)`
  - Purpose: Shows/hides accounts sidebar.
  - Behavior: Flips show_sidebar flag.

- **`is_account_collapsed`** (private, L1834)
  - Signature: `fn is_account_collapsed(&self, account_idx: usize) -> bool`
  - Purpose: Whether account mailbox list is collapsed.
  - Behavior: Checks collapsed_accounts set.

- **`toggle_account`** (private, L1841)
  - Signature: `fn toggle_account(&mut self, account_idx: usize) -> FoldAnim`
  - Purpose: Toggles account expand/collapse with animation.
  - Behavior: Updates collapsed set, assigns fold token, returns FoldAnim for timer.

- **`clear_fold`** (private, L1860)
  - Signature: `fn clear_fold(&mut self, account_idx: usize, token: u64) -> bool`
  - Purpose: Finalizes fold animation.
  - Behavior: Removes fold_anim if token matches; returns whether state changed.

- **`account_list_visible`** (private, L1875)
  - Signature: `fn account_list_visible(&self, account_idx: usize) -> bool`
  - Purpose: Whether account rows should render.
  - Behavior: Visible when expanded or mid-collapse animation.

- **`sidebar_docked`** (private, L1886)
  - Signature: `fn sidebar_docked(&self) -> bool`
  - Purpose: Whether sidebar occupies a layout column.
  - Behavior: True when sidebar shown and not narrow floating mode.

- **`reader_segment_width`** (private, L1892)
  - Signature: `fn reader_segment_width(&self) -> Pixels`
  - Purpose: Toolbar width for reader segment.
  - Behavior: Window width minus sidebar and list columns (and handles).

- **`search_is_compact`** (private, L1913)
  - Signature: `fn search_is_compact(&self) -> bool`
  - Purpose: Whether search collapses to icon.
  - Behavior: True when reader segment narrower than SEARCH_COLLAPSE_WIDTH.

- **`visible_action_groups`** (private, L1920)
  - Signature: `fn visible_action_groups(&self) -> usize`
  - Purpose: Count of toolbar action groups that fit.
  - Behavior: 0–3 based on reader segment width thresholds.

- **`render_list_controls`** (private, L1941)
  - Signature: `fn render_list_controls(&self, show_count: bool, cx) -> impl IntoElement`
  - Purpose: Message list header controls.
  - Behavior: Mailbox title, optional count, filter/more buttons; used in toolbar or list header.

- **`sync_layout`** (private, L2007)
  - Widths: effective `sidebar_width`/`list_width` are derived from `preferred_*` each time, which only a divider drag (`resize`) changes and `current_config` saves; a smaller window or a zoom never costs the chosen width.
  - Signature: `fn sync_layout(&mut self, total: Pixels)`
  - Purpose: Reconciles column widths to window size.
  - Behavior: Tracks narrow breakpoint, auto sidebar collapse/restore, clamps columns to minimums preserving reader floor.

- **`resize`** (private, L2046)
  - Signature: `fn resize(&mut self, handle: ResizeHandle, x: Pixels, total: Pixels)`
  - Purpose: Applies column divider drag.
  - Behavior: Sets sidebar or list width from cursor x, clamped so reader keeps READER_MIN_WIDTH.

- **`render_toolbar`** (private, L2067)
  - Signature: `fn render_toolbar(&mut self, window, cx) -> impl IntoElement`
  - Purpose: Renders unified top toolbar.
  - Behavior: Window drag region, list controls when docked, compose + Get mail (`IconName::Refresh` → `sync_now`), centered action groups and search, sidebar/settings toggles. Groups: reply / reply all / forward (→ `reply_to_selected(ReplyKind::…)`), trash / archive / junk, flag / mark read|unread (`IconName::Mail`, label from the unread state) / move. Each message button is `.disabled` unless `commands::command_enabled` allows its command; tooltips show the shortcuts.

- **`render_search_control`** (private, L2321)
  - Signature: `fn render_search_control(&self, compact_search, search_bg, language, cx) -> AnyElement`
  - Purpose: Renders compact or expanded search UI.
  - Behavior: Icon button or TextInput with clear affordance based on layout state. In a light theme the expanded field has a 1 px `border_input` border (its fill barely differs from the toolbar).

- **`render_search_clear_button`** (private, L2377)
  - Signature: `fn render_search_clear_button(language, cx) -> impl IntoElement`
  - Purpose: Clear button inside search field.
  - Behavior: Small icon button calling clear_search.

- **`icon_button_with_tooltip`** (private, L2401)
  - Signature: `fn icon_button_with_tooltip(id, label, shortcut, button) -> impl IntoElement`
  - Purpose: IconButton wrapped with tooltip div.
  - Behavior: Adds localized label and optional shortcut display.

- **`render_toolbar_separator`** (private, L2419)
  - Signature: `fn render_toolbar_separator(color: Hsla) -> impl IntoElement`
  - Purpose: Vertical toolbar divider.
  - Behavior: 1px × 20px colored bar.

- **`render_sidebar`** (private, L2425)
  - Signature: `fn render_sidebar(&self, floating: bool, cx) -> impl IntoElement`
  - Purpose: Renders accounts/folders sidebar.
  - Behavior: Global section, account groups with fold animations, scrollbars; floating adds shadow/overlay styling. Drawn through the sidebar `Pane` (never straight from `render`).
- **enum `PaneKind`** (`Sidebar`, `MessageList`) / **struct `Pane { root, kind, _root_changed, renders (test) }`**: a column drawn as a view of its own. **`Pane::new(root, kind, cx)`** observes `root` (every `RootView` notify re-renders it). **`Render for Pane`** draws `root.render_sidebar(root.narrow, …)` or `root.render_message_list(…)` inside `root.update` (nothing once the root is gone). Cached by GPUI, a frame where only the reader changes (scrolling a message, a page building) reuses the columns' layout, hitboxes and paint. Measured on a scrolled message: draw work −39%, layout 96 → 16 samples. Focus, activation, resize, drag and theme changes refresh the whole window.
- **`cached_pane(kind, cx) -> AnyView`** (private): the column's `Pane` (made on first use into `sidebar_pane` / `list_pane`) as `AnyView::cached`, with the column's size as its style (`w(sidebar_width | list_width)`, `h_full`, `flex_shrink_0`), so a resize re-renders it. `render` uses it for the docked and the floating sidebar and for the list.
- Test: `the_columns_are_reused_while_only_the_reader_changes` (fails without the cache).

- **`render_resize_handle`** (private, L2468)
  - Signature: `fn render_resize_handle(&self, kind: ResizeHandle, _cx) -> impl IntoElement`
  - Purpose: Draggable column resize strip.
  - Behavior: Hit target on column edge; drag handled at row level.

- **`global_unread`** (private, L2492)
  - Signature: `fn global_unread(&self, global: GlobalMailbox) -> usize`
  - Purpose: Aggregated unread for global mailbox.
  - Behavior: Sums inbox unreads or counts flagged/starred depending on mailbox.

- **`render_global_section`** (private, L2500)
  - Signature: `fn render_global_section(&self, cx) -> impl IntoElement`
  - Purpose: Unified mailboxes at sidebar top.
  - Behavior: Inbox/Flagged/Drafts/Sent rows with icons, selection, unread badges.

- **`render_account`** (private, L2541)
  - Signature: `fn render_account(&self, account_idx, account, cx) -> impl IntoElement`
  - Purpose: Renders one account group in sidebar.
  - Behavior: Header with chevron toggle, animated mailbox rows, folder selection. A folder still downloading (`folder_downloading`) shows a muted `IconName::Refresh` where its unread badge goes (static: no animation frames).

- **`render_account_chevron`** (private, L2698)
  - Signature: `fn render_account_chevron(&self, account_idx, color) -> AnyElement`
  - Purpose: Animated disclosure chevron.
  - Behavior: Rotates between collapsed/expanded based on fold animation state.

- **`render_count_badge`** (private, L2731)
  - Signature: `fn render_count_badge(&self, count, selected, cx) -> impl IntoElement`
  - Purpose: Unread/count pill on sidebar rows.
  - Behavior: Shows count when non-zero with selected/unselected styling.

- **`render_message_list`** (private, L2766)
  - Signature: `fn render_message_list(&mut self, cx) -> impl IntoElement`
  - Purpose: Renders the virtualized message list column.
  - Behavior: Optional list header when sidebar undocked; GPUI `uniform_list` over `list_messages` (only visible rows are built; uniform row height measured from the first row) tracked by `list_scroll: UniformListScrollHandle`, with an 8 px gap above and below the rows (`MESSAGE_LIST_INSET_Y`, the rows' `px_2` side inset), scrolling with them; `uniform_list` applies padding twice, so it is given half; the existing `ui::Scrollbar` reads its `base_handle`. A click below the rows keeps the selection (single or multiple), and the column still takes focus; an empty list says why: filtering/searching → no results (`FilterNoResults` / `StatusSearchingServers` / `SearchNoResults`); else a mailbox still downloading (`mailbox_downloading`) → `Key::ListDownloading` ("Downloading messages…", as Thunderbird and Gmail show a folder whose mail hasn't arrived); else nothing. The column tracks `list_focus`, sets key context `MessageList` and handles `on_message_key_actions` plus the extend / select-all / row-menu actions.
- **`on_message_key_actions(element, cx)`** (private, associated): adds the handlers of the message keys acting on the list itself (`SelectNextMessage`, `SelectPreviousMessage`, `SelectNextUnread`, `OpenMoveMenu`) to `element`; shared by the list column and the reader's body area.

- **`render_message_row`** (private, L2847)
  - Signature: `fn render_message_row(&self, message, edges: RowEdges, selection, cx) -> impl IntoElement`
  - Purpose: Single message list row.
  - Behavior: Inset by `px_2` from the column; corners (`rounded_t_lg`/`rounded_b_lg`) and the inset separator line from `edges`, which `render_message_list` computes from the neighbours' selection. Sender, subject preview, date, unread/flag/attachment indicators; click calls `select_message_row`. Hover group `MESSAGE_ROW_GROUP` reveals `render_message_row_actions`.
- **`row_fill`** (private): a row's `RowFill`: selected first, then hovered (`hovered_row`) or the open row menu's target. The hover fill comes from this state, not `.hover()`, so it always matches the neighbours' separators.
- **`click_message_row`** / **`set_selection`** / **`apply_selection`** / **`prune_multi_selection`** / **`selected_ids`** / **`row_is_selected`** / **`list_ids`** / **`extended_selection`** / **`extend_selection`** / **`set_list_filter`** (private): multiple selection and filter state. `apply_selection` returns whether a single message resulted, which `set_selection` then opens. `click_message_row` stops when the click leaves the selection as it was (reloading would rebuild and flash the reader).
- **`run_bulk_action_on(ids, action, undoable, cx)`** (private): `run_bulk_action` with the ids picked by `ids(db)` on the action's own connection (a whole folder: `Database::message_ids`), off the UI thread; an error opening or picking is reported like the action's.
- **`apply_action_to_selection`** / **`run_bulk_action`** / **`act_on_message`** (private): runs an action on every selected row (rows leave the list at once, nothing left selected) / off the UI thread on its own connection (bracketed by `store.begin_local_work()`/`end_local_work()`, so a sync reload read before or during it isn't shown), then wakes workers, reloads and reports the first error / on one message plus its worker notification.
- **`run_on_conversations(rows, action)`** (private): `run_bulk_action_on` (undoable) on every message of the rows' conversations: those listed, plus, when the list groups conversations (`lists_conversations`), the rest of each row's thread in the mailbox as the list's filter narrows it (`Database::conversation_ids`, read on the action's connection; not while `mailbox_rows_coming()`, when the rows shown are the previous mailbox's), as the list holds only a window (test `a_conversation_acts_past_the_rows_the_list_holds`), minus mail stored since the rows were read (ids above `list_newest`, which never showed: test `a_conversation_action_leaves_mail_stored_since_the_list_was_read`); messages other than the rows run through `mail_sync::as_rest_of_conversation`, so reporting a conversation as spam mutes only the row's sender (Gmail reports the conversation). Used by `apply_action_to_selection`, `apply_action_keeping_selection` and `run_action_on_message`.
- **`delete_selection`** / **`delete_message`** / **`open_row_after_delete`** (private) and **`row_after_removal`** (private, pure): every delete (toolbar, key, menu, palette, row button, confirmed permanent deletion) goes through these. Deleting the open message or a multiple selection opens, and so marks read, the first kept row after the first removed one, or the row before it; deleting another row leaves the selection alone; a message still selected afterwards (action failed, still in search results) stays open.
- **`render_selection_stack`** / **`reader_detail`** / **`reload_multi_preview`** / **`fetch_multi_preview_body`** / **`sheet_corners`** (private): reader for a multiple selection: the previewed message (never marked read) on a sheet, tilted sheets behind it, floating actions.
- **`select_only`** (private): one row selected, multiple selection, its preview and `all_selected` ended. **`bulk_selection`** / **`apply_action_keeping_selection`** / **`confirm_delete_selection`** (private): summary of a multiple selection for the commands, bulk star/read keeping the selection (under Select All with a filter on, ending it after the action), and the confirmed permanent deletion.
- **`clipped_text`** (pub(crate)): what shows of a plain-text body: up to the last line within `MAX_SHOWN_TEXT_BYTES` (2 MiB), `None` if it all fits. `ReaderNotice::Clipped` says so; the quote uses it too.
- **`ReaderJob`** (`runs_in_background`: large bodies of either format; `build`: `has_too_many_tags` first, then sanitize and parse) / **`BuiltReader`** / **`install_reader`** (private): a reader document's inputs, buildable on any thread, its result, and handing it to the view at that message's zoom. **`show_placeholder_later(token, cx)`** (private): after `PREPARING_PLACEHOLDER_DELAY`, sets `reader_placeholder` if a background build still runs and `reader_placeholder_token` is still `token`: the wait counts from the first build that kept the page, and a background build replacing one still keeping it doesn't restart it, so arrowing through large messages never keeps an older page for good (tests `the_placeholder_waits_for_slow_builds_only`, `a_build_replacing_a_pending_one_keeps_its_deadline`); the reader draws "Preparing" only when `reader_preparing && reader_placeholder`, so fast background builds swap pages with no flash. A build that starts with no page on screen (`reader_document` is `None`: nothing was open) sets `reader_placeholder` at once, and so does one replacing a build whose placeholder already shows (the page it replaced is off screen), so an older message's page never shows under the new header (tests `a_page_no_longer_shown_is_not_kept_while_the_next_builds`, `a_page_the_placeholder_replaced_is_not_kept_for_the_next_build`). **`reader_page_is_stale()`** (private): `reader_preparing && !reader_placeholder`; the reader then covers the previous page with an occluding overlay and captures `html_view` Copy / Select All, so its links and text don't act under the new header (test `the_page_kept_while_building_takes_no_copy`).
- Performance tests (`root::tests`): **`drawing_reads_no_database`** (rendering the main window with a message open makes zero `MailStore` database accesses), **`the_placeholder_waits_for_slow_builds_only`**, **`mail_the_engine_adds_shows_after_a_background_reload`**, **`an_event_during_a_background_read_reads_again`**, **`a_background_read_for_another_mailbox_is_not_shown`**, **`a_remote_rename_during_a_background_read_keeps_the_folder_open`**, **`a_background_read_older_than_a_change_is_read_again`**, **`a_background_read_older_than_a_bulk_action_is_read_again`**, **`navigating_the_list_keeps_a_background_read_current`** (helpers `first_inbox`, `engine_adds_mail`).
- **`is_actual_size`** / **`RootView::reader_zoom_of`** / **`remember_reader_zoom`** / **`set_reader_zoom`** / **`step_reader_zoom`** (private): the per-message page zoom: whether a zoom is 100%; a message's zoom (1 without an entry); recording one (100% drops the entry); setting the open message's (touches the view only when `reader_document` is that message, so a build in flight leaves the previous message alone); stepping it through `zoom_step`. `reader_document` is set from `BuiltReader::message` in `install_reader` and names who a `ZoomChanged` belongs to, since the selection moves first.
- **`reader_zoom_icon`** (private): the zoom button's magnifier: `ZoomOut` below 100%, else `ZoomIn`.
- **`ReaderZoomMenu`** / **`open_reader_zoom_menu`** / **`close_reader_zoom_menu`** / **`render_reader_zoom`** / **`render_reader_zoom_step`** / **`render_reader_zoom_menu`** (private): the zoom `IconButton` at the right end of the subject row, after the privacy shield's slot (only when not 100% or while its popover is open; tooltip `status_zoom`; overhangs the row so its icon lines up with the date) and its popover (holds the focus, returning it on close): `zoom_percent`, −/+ (dead at the end of the levels) and Reset, closed by Escape, a mouse-down outside, Reset, and by `sync_reader` when another message shows or the command palette or folder dialog opens.
- **`open_mailto`** (`pub(crate)`): prefilled compose from a `mailto:` link (signed as new mail), through `open_compose_with`.
- **`ask_delete_forever(count, window, cx)`** (private, free fn): the question before deleting for good, shared by `confirm_delete_forever` and `confirm_empty_folder`: `ui::prompt::DESTRUCTIVE` level (its action red in the themed dialog), `PromptButton::new(Delete Permanently)` and `PromptButton::cancel(Cancel)`; resolves to the answer's index (`None` when dropped).
- **`request_delete`** (`pub(crate)`) / **`confirm_delete_forever`** / **`delete_row_message`** (private): Delete from anywhere: to the Trash, or for good, confirmed, for what is already there. `request_delete(shift, ..)`: with `shift` (a Shift+click on the toolbar's delete button) it is Delete permanently from any folder. `confirm_delete_forever` serves Delete permanently everywhere (Shift+Delete, Shift+click on the row and selection-bar delete buttons, the row menu with Shift held): once confirmed it deletes, skipping the Trash, only what is still where the question saw it (`message_place` unchanged: a sync may move it meanwhile). Tests: `deleting_for_good_from_the_inbox_skips_the_trash`, `holding_shift_turns_the_menus_delete_into_delete_permanently`, `what_moves_while_the_question_is_open_is_not_deleted`, `clicking_the_red_button_deletes_for_good` (Linux: the themed dialog clicked; after Cancel, Enter reaches nothing and the message stays; Delete Permanently deletes). The confirmation counts what goes: a lone row whose conversation goes on past the rows held counts all of it (`conversation_past_the_list`), and under Select All the mailbox's total (`selected_count`).
- **`short_recipient`** / **`unique_recipients`** (private, `root`): the reader's recipients line, as in Gmail. Each name is muted and turns to the default text color under the pointer (`hovered_recipient`, set by **`hover_recipient`**, which a name left behind doesn't clear for the next; a GPUI hover style can't recolor text, laid out before the hover is known); its tooltip has the address.
- **`set_account_names`** (`pub(crate)`) / **`begin_names_edit`** / **`save_names`** (`settings`, private): editing an account's names.
- **`recipients`**: `RecipientInput` (`new`, `set_contacts`, `set_addresses`, `content`), event `RecipientsChanged`; private `matching_contacts`, `with_known_name`, `placeholder_for`, `sync_placeholder`, `split_typed`, `add_unique`, `card_label`, `on_typed`, `commit_typed`, `accept`, `remove`, `on_key_down`, `render_card`, `render_suggestions`.
- **`drag_counts`** / **`DragProgress`** / **`DraggedMessages`** (`can_drop_on`) / **`DragPreview`** / **`dragged_messages`** / **`move_messages_to_folder`** (private): dragging list rows onto folders. The card of several messages has only the count, so it centers vertically, clear of the pointer at the corner. A drag counts past `MESSAGE_DRAG_THRESHOLD` (50 px) or once the pointer leaves the list, and then for good.
- **`render_dropdown`** (`on_outside` receives the mouse-down) / **`render_filter_menu`** / **`render_move_menu`** (private): reader card stack for a multiple selection and the toolbar dropdowns.
- **`RowMenu`** / **`open_row_menu`** / **`render_row_menu`** (private): right-click menu of a list row. Opening changes neither the selection nor the read state; it holds a focus handle of its own, so the list's keys stay off while open, and Escape closes it; its backdrop occludes like the other menus (`render_dropdown`), and a right-click on another row moves the menu there (**`list_row_at`** finds the row from the list's geometry, skipping the `MESSAGE_LIST_INSET_Y` gap above and below the rows), while any other click only closes it; closing without an action returns the focus to what had it (`row_menu_focus_return`).
- **`shortcut_context`** (pub(crate)): what shortcuts act on: the row menu's target while it is open, otherwise the selection. With the menu open, `request_delete` and `execute_command` run on that target; commands not on messages close it and still run; `MoveToFolder` (menu bar) moves that target. `sync_app_menus` builds the menu bar from it too.
- **`sync_row_menu`** (private): run on each render; closes the menu when the window went inactive after having been active (it can open on a background window), it lost the focus, or its row left the list, and restores the earlier focus; with no folder left, only the folders close.
- **`command_context_of`** (private): `command_context` for an explicit target, so the row menu doesn't clone the selected body.
- **`row_menu_context`** (private): `CommandContext` of the menu: the multiple selection when the row is part of it, otherwise that row alone (from **`detail_of_row`**, a body-less `MessageDetail`, so no body is read or cloned per frame); `None` once the row left the list.
- **`run_row_menu_command`** (private): runs a menu action. Inside the selection: `execute_command`. Outside: acts on the row and keeps the selection, except Reply/Reply all/Forward/Print, which open the row first. Move shows the folders beside the menu (`choosing_folder`); Find from sender only searches, so it keeps the selection too.
- **`hover_row_menu_folders`** (private): the mouse entered or left the Move entry or the folders. Reaching Move opens them; on neither, they close after `ROW_MENU_FOLDERS_LINGER`, so crossing other entries on the way doesn't close them.
- **`render_row_menu_folders`** (private): the folders beside the menu, at `ui::submenu_anchor` of the Move entry.
- **`move_menu_items`** (private): what both Move menus (toolbar and row) list: the folders scrolling past `move_menu_visible_folders` (12, or what fits in the window), then Junk, Trash and Archive below a separator, always in view (`commands::split_move_targets`); each with the icon of its mailbox.
- **`reset_move_menu_scroll`** (private): run on each render; a Move menu opens at its top.
- **`render_menu_backdrop`** (private): a menu with a chosen corner at a position over a backdrop that takes the clicks outside it; `render_dropdown` adds the height cap the other menus use.
- **`toggle_sender_alerts(ctx)`** (private): `MessageToggleSenderAlerts`: mutes the sender, or (muted) always notifies them; says so in the status bar (a notice would hide a move's Undo). **`notify_senders()`** (pub(crate)): the snapshot's rules (`MailState::notify_senders`, no query while rendering). **`refresh_notify_senders(cx)`** (private): `store.refresh_senders()`, refreshing windows when they changed; after a sync reload, `run_action_on_one` and `run_bulk_action`. `MailStore::open` runs `mail_sync::expire_junk_mutes` before reading them. **`set_sender_rule(email, rule)`** (pub(crate)) → whether saved (`store.set_sender_rule` re-reads them); refreshes menus and windows. `command_context_of` fills `sender_muted` (binary search in the cache) and `sender_is_own` (`mail_sync::is_own_address` of any account).
- **`find_from_sender`** (private): puts the sender's address in the search field, applies the search right away, without the typing debounce, and focuses the field with the caret at the end.
- **`keep_row_menu_focus`** (private): after a menu action, the focus returns to the list rather than to what had it, which the action may have removed.
- **`move_from_row_menu`** (private): closes the menu and moves the selection or the row into the chosen folder, if `move_targets` still offers it.
- Row menu tests (`root::tests`): opening keeps the selection and read state; Escape, an outside click, losing the focus or foreground, and the row leaving the list close it; entries act on the row clicked or on the whole selection containing it; a shortcut behind it acts on its target; closing returns the focus.
- **`select_message_row`** (private)
  - Signature: `fn select_message_row(&mut self, id: i64, window, cx)`
  - Purpose: Selects and opens a list row (focuses the list first).
- **`render_message_row_actions`** (private)
  - Signature: `fn render_message_row_actions(&self, message_id: i64, bg: Hsla, cx) -> impl IntoElement`
  - Purpose: Reply and Delete buttons over the row's right edge, visible only while the row is hovered (`invisible` + `group_hover`).
  - Behavior: `bg` is opaque (row color blended on the list background). Reply selects/opens the row, then `reply_to_selected(Reply)`. Delete calls `delete_row_message` and is omitted when `showing_trash`.
- **`delete_row_message`** (private)
  - Signature: `fn delete_row_message(&mut self, id: i64, cx)`
  - Purpose: Trashes that row without changing the selection; no-op unless `row_can_be_trashed`, so it never deletes permanently.
- **`row_can_be_trashed`** (private)
  - Signature: `fn row_can_be_trashed(&self, id: i64) -> bool`
  - Behavior: True only when storage reports the message outside Trash.
- **`showing_trash`** (private)
  - Signature: `fn showing_trash(&self) -> bool`
  - Behavior: The selected mailbox is an account's Trash folder.
- **`run_action_on_message`** (private)
  - Signature: `fn run_action_on_message(&mut self, id: i64, cx, action)`
  - Purpose: Runs a message action on any message; failures become a localized status note. A row standing for several, or alone among the rows held while **`conversation_goes_on_past_the_list(id)`** (with `list_more` in conversation view, `store.conversation_ids` finds more of its thread in the mailbox), acts as its conversation (`run_on_conversations`); **`conversation_past_the_list(id)`** gives those ids (`None` when the row is all of it, and while `mailbox_rows_coming()`: the row is the previous mailbox's, test `a_row_of_the_previous_mailbox_stays_itself_while_rows_come`), leaving out mail stored after the rows were read (above `list_newest`) unless listed. `delete_message` treats such a row as a conversation too (it leaves the list now and the next row opens; test `deleting_a_lone_row_of_a_longer_conversation_opens_the_next`). `run_message_action` delegates here with the selected id. Resets the reader signature only for a selected row, so acting on another row keeps the reader and its scroll.
- **`apply_message_action`** (private)
  - Signature: `fn apply_message_action(&mut self, id: i64, action) -> rusqlite::Result<()>`
  - Keys: when the row left the list and it held `selection_focus` (selected or not), focus moves to the open message, the first of a multiple selection, or else the row that took its place. An anchor on a row that left follows the focus.
  - Behavior: Runs the action, wakes the account's queue when needed, reloads the list. A selected message that left the list leaves nothing open and marks nothing read (as in Gmail); `selection_focus` goes to the row that took its place, where the arrow keys carry on.
- **`palette_traps_tab`** (private)
  - Signature: `fn palette_traps_tab(&self) -> bool`
  - Purpose: While the palette is open, root's `capture_action` stops `ui::FocusNext`/`FocusPrevious` so Tab can't reach the fields behind it.

- **`render_attachments`** (private)
  - Signature: `fn render_attachments(&self, cx) -> Option<impl IntoElement>`
  - Purpose: Attachment chips under the reader header (after To/Cc).
  - Behavior: `None` without attachments; otherwise a wrapping row of bordered chips (family icon, single-line file name, muted `human_size`), max 280px wide; clicking a chip opens `AttachmentMenu` at the click.

- **`render_attachment_menu`** (private)
  - Signature: `fn render_attachment_menu(&self, cx) -> impl IntoElement`
  - Purpose: Chip menu (`ui::ContextMenu`): Open, separator, Save As…, Save to Downloads.
  - Behavior: Anchored at the click (snapped to the window); an occluding overlay closes it on any outside mouse-down; entries call `open_attachment` / `save_attachment_as` / `save_attachment_to_downloads`.

- **`render_privacy_shield`** (private, L2968)
  - Signature: `fn render_privacy_shield(&self, cx) -> impl IntoElement`
  - Purpose: Privacy shield on reader subject line.
  - Behavior: Red clickable shield with a "Blocked images: N · Click to load" tooltip while the message has blocked remote images (click: `load_remote_for_selected`); an empty slot of the same size otherwise (layout stability).

- **`render_reader_notice`** (private)
  - Signature: `fn render_reader_notice(&self, cx) -> impl IntoElement`
  - Purpose: Notice above a message shown as plain text (reason text); after a crash it ends with a "View normally" button.
- **`view_crashed_normally`** (private): forgets the crash of the message showing and rebuilds it formatted; the crash guard arms again, so a real cause falls back to plain text after the next crash.

- **`render_find_bar`** (private)
  - Signature: `fn render_find_bar(&self, cx) -> impl IntoElement`
  - Purpose: Find bar under the reader header.
  - Behavior: Search-styled query field, "n of m"/"No matches" status, previous/next (`ChevronUp`/`ChevronDown`) and close buttons; Enter = next, Shift+Enter = previous, Escape closes.

- **`render_reader_menu`** (private)
  - Signature: `fn render_reader_menu(&self, cx) -> impl IntoElement`
  - Purpose: Reader context menu (`ui::ContextMenu`) anchored at the click.
  - Behavior: Openable links → Open link / Copy link; a selection → Copy (with shortcut hint); always Select all. A full-window occluding layer closes it on any click.

- **`render_reader`** (private, L3100)
  - Signature: `fn render_reader(&mut self, cx) -> impl IntoElement`
  - Purpose: Renders reading pane.
  - Behavior: First `request_brand_logo`. Empty state, fixed header with subject, privacy shield, then one block of avatar (`ui::Avatar`, with `brand_logos.logo(id)` when verified) + sender name/address/date and the recipients line right under it (no gap, so the three lines are evenly spaced), attachments, and the body area hosting the reader `HtmlView` (white background when forced). The body area tracks `reader_area_focus`, carries `on_message_key_actions` and, while no menu is open (`menu_open`: most leave the focus in the body; test `the_bodys_keys_rest_while_a_menu_is_open`), key context `MessageReader`: a click in the body (to select text) takes the focus from the list, yet Delete, Shift+Delete and the letter keys still act on the open message, as in Thunderbird and Gmail. Test `the_open_message_keeps_its_keys_once_its_body_has_the_focus` (helper `count_deletes` counts the `MessageDelete` actions dispatched, the app's handler living in `main`).

- **`render_update_indicator(language, cx)`** (private): when `auto_update_ui::indicator` has something for the user, an accent `XSmall` label (`StatusUpdate*`); click → `auto_update_ui::restart` for `Restart`, else `open_settings` (General).
- **`render_status_bar`** (private, L3300)
  - Signature: `fn render_status_bar(&self, cx) -> impl IntoElement`
  - Purpose: Bottom status bar.
  - Behavior: Counts on the left (**`mailbox_message_count()`**: messages always, the mailbox's `list_total` when the list holds part of it, else what its rows stand for, conversations counted by their messages; test `the_mailbox_count_is_of_messages`); on the right the update indicator (`render_update_indicator`), "N unsent" (`status_unsent`, `Color::Warning`, click → `toggle_unsent_panel`) while `unsent` is non-empty, the sync text (`id "sync-status"`, click → `sync_now`: offline, the quickest "try again") and the unread count; the hovered link URL centered when present.
##### Context: `Render for RootView`

- **`render`** (private, L3697)
  - Signature: `fn render(&mut self, window, cx: &mut Context<Self>) -> impl IntoElement`
  - Purpose: Main RootView render.
  - Behavior: Full three-column layout, toolbar, deferred palette/search/reader sync, content_ready gate, window frame wrap.
##### Context: `module (tests)`

- **`test_view`** (private, L3921)
  - Signature: `fn test_view()`
  - Purpose: Creates temp DB and RootView for unit tests.
  - Behavior: TempDir + new_with_database with default config.

- **`sidebar_starts_visible`** (private, L3929)
  - Signature: `fn sidebar_starts_visible()`
  - Purpose: Test: sidebar visible by default.
  - Behavior: Asserts show_sidebar true on new view.

- **`command_palette_only_opens_when_main_window_is_focused`** (private, L3947)
  - Signature: `fn command_palette_only_opens_when_main_window_is_focused()`
  - Purpose: Test: can_open_command_palette gate.
  - Behavior: True when active, false when not.

- **`command_palette_starts_closed`** (private, L3976)
  - Signature: `fn command_palette_starts_closed()`
  - Purpose: Test: palette closed initially.
  - Behavior: command_palette none or open=false.

- **`toggle_sidebar_flips_visibility`** (private, L3985)
  - Signature: `fn toggle_sidebar_flips_visibility()`
  - Purpose: Test: toggle_sidebar inverts flag.
  - Behavior: Toggle twice restores visibility.

- **`selecting_in_narrow_layout_dismisses_floating_sidebar`** (private, L3994)
  - Signature: `fn selecting_in_narrow_layout_dismisses_floating_sidebar()`
  - Purpose: Test: narrow select hides sidebar.
  - Behavior: Narrow layout + select closes floating sidebar.

- **`selecting_in_wide_layout_keeps_sidebar_open`** (private, L4010)
  - Signature: `fn selecting_in_wide_layout_keeps_sidebar_open()`
  - Purpose: Test: wide select keeps sidebar.
  - Behavior: Wide layout selection leaves sidebar visible.

- **`mailbox_change_clears_reader_selection`** (private, L4031)
  - Signature: `fn mailbox_change_clears_reader_selection()`
  - Purpose: Test: mailbox change clears message.
  - Behavior: Selecting different mailbox clears selected message.

- **`default_selection_is_global_inbox`** (private, L4042)
  - Signature: `fn default_selection_is_global_inbox()`
  - Purpose: Test: initial selection is global inbox.
  - Behavior: selected_mailbox is Global(Inbox).

- **`global_inbox_has_unread`** (private, L4051)
  - Signature: `fn global_inbox_has_unread()`
  - Purpose: Test: seeded inbox has unread.
  - Behavior: global_unread(Inbox) > 0.

- **`global_flagged_counts_flagged_folder`** (private, L4057)
  - Signature: `fn global_flagged_counts_flagged_folder()`
  - Purpose: Test: flagged global counts starred.
  - Behavior: Uses DB count for flagged folder.

- **`global_drafts_and_sent_have_no_unread`** (private, L4065)
  - Signature: `fn global_drafts_and_sent_have_no_unread()`
  - Purpose: Test: drafts/sent unread zero.
  - Behavior: Both global_unread return 0.

- **`accounts_start_expanded`** (private, L4072)
  - Signature: `fn accounts_start_expanded()`
  - Purpose: Test: all accounts start expanded.
  - Behavior: No account in collapsed set initially.

- **`toggle_account_collapses_and_expands`** (private, L4080)
  - Signature: `fn toggle_account_collapses_and_expands()`
  - Purpose: Test: account toggle changes collapsed state.
  - Behavior: Toggle adds/removes from collapsed_accounts.

- **`toggle_account_hands_out_unique_tokens`** (private, L4093)
  - Signature: `fn toggle_account_hands_out_unique_tokens()`
  - Purpose: Test: fold tokens unique per toggle.
  - Behavior: Two toggles yield different FoldAnim tokens.

- **`collapsing_account_stays_visible_until_finalized`** (private, L4101)
  - Signature: `fn collapsing_account_stays_visible_until_finalized()`
  - Purpose: Test: collapse animation keeps rows visible.
  - Behavior: account_list_visible true during collapse anim.

- **`clear_fold_ignores_stale_token`** (private, L4113)
  - Signature: `fn clear_fold_ignores_stale_token()`
  - Purpose: Test: stale fold timer ignored.
  - Behavior: clear_fold with old token returns false.

- **`expanded_account_is_visible_without_animation`** (private, L4124)
  - Signature: `fn expanded_account_is_visible_without_animation()`
  - Purpose: Test: expanded account list visible.
  - Behavior: account_list_visible(0) true initially.

- **`narrow_window_auto_collapses_sidebar`** (private, L4130)
  - Signature: `fn narrow_window_auto_collapses_sidebar()`
  - Purpose: Test: narrow sync_layout hides sidebar.
  - Behavior: 800px width sets narrow and hides sidebar.

- **`resizing_while_narrow_recollapses_floating_sidebar`** (private, L4138)
  - Signature: `fn resizing_while_narrow_recollapses_floating_sidebar()`
  - Purpose: Test: resize in narrow re-collapses sidebar.
  - Behavior: Opening sidebar then sync_layout collapses again.

- **`floating_sidebar_stays_open_without_resize`** (private, L4150)
  - Signature: `fn floating_sidebar_stays_open_without_resize()`
  - Purpose: Test: sidebar stays open if no layout sync.
  - Behavior: Manual toggle without sync keeps open.

- **`widening_window_restores_sidebar`** (private, L4160)
  - Signature: `fn widening_window_restores_sidebar()`
  - Purpose: Test: leaving narrow restores sidebar.
  - Behavior: Wide sync_layout sets show_sidebar true.

- **`resize_respects_sidebar_minimum`** (private, L4170)
  - Signature: `fn resize_respects_sidebar_minimum()`
  - Purpose: Test: sidebar drag respects SIDEBAR_MIN_WIDTH.
  - Behavior: Drag below min clamps to minimum.

- **`resize_respects_list_minimum`** (private, L4178)
  - Signature: `fn resize_respects_list_minimum()`
  - Purpose: Test: list drag respects LIST_MIN_WIDTH.
  - Behavior: List divider drag clamped to minimum.

- **`resize_keeps_reader_minimum`** (private, L4191)
  - Signature: `fn resize_keeps_reader_minimum()`
  - Purpose: Test: reader width floor enforced.
  - Behavior: Extreme drags leave reader at READER_MIN_WIDTH.

- **`resize_locks_panels_once_reader_minimum_is_reached`** (private, L4206)
  - Signature: `fn resize_locks_panels_once_reader_minimum_is_reached()`
  - Purpose: Test: divider locks at reader minimum.
  - Behavior: Further drag does not shrink reader below floor.

- **`search_collapses_when_reader_segment_is_narrow`** (private, L4226)
  - Signature: `fn search_collapses_when_reader_segment_is_narrow()`
  - Purpose: Test: narrow reader segment compacts search.
  - Behavior: search_is_compact true on narrow layout.

- **`search_expands_on_wide_reader_segment`** (private, L4237)
  - Signature: `fn search_expands_on_wide_reader_segment()`
  - Purpose: Test: wide layout expands search.
  - Behavior: 1600px layout search_is_compact false.

- **`all_action_groups_show_on_wide_window`** (private, L4245)
  - Signature: `fn all_action_groups_show_on_wide_window()`
  - Purpose: Test: wide window shows 3 action groups.
  - Behavior: visible_action_groups equals 3.

- **`action_groups_drop_as_reader_segment_shrinks`** (private, L4252)
  - Signature: `fn action_groups_drop_as_reader_segment_shrinks()`
  - Purpose: Test: action groups drop with width.
  - Behavior: Shrinking reader segment reduces visible groups.

- **`action_groups_vanish_but_search_survives_when_tiny`** (private, L4269)
  - Signature: `fn action_groups_vanish_but_search_survives_when_tiny()`
  - Purpose: Test: tiny segment hides actions, keeps search.
  - Behavior: Minimum layout still allows search affordance.

- **`sync_layout_shrinks_columns_to_fit`** (private, L4281)
  - Signature: `fn sync_layout_shrinks_columns_to_fit()`
  - Purpose: Test: sync_layout reduces column widths.
  - Behavior: Small window clamps sidebar/list widths.

- **`search_force_expanded_overrides_compact_layout`** (private, L4293)
  - Signature: `fn search_force_expanded_overrides_compact_layout()`
  - Purpose: Test: force-expanded overrides compact.
  - Behavior: show_search_expanded true when flag set.

- **`search_debounce_token_invalidates_previous_timer`** (private, L4303)
  - Signature: `fn search_debounce_token_invalidates_previous_timer()`
  - Purpose: Test: debounce token invalidates stale timers.
  - Behavior: New token makes old token not current.

- **`search_clear_shows_in_expanded_field_only_with_text_on_wide_toolbar`** (private, L4314)
  - Signature: `fn search_clear_shows_in_expanded_field_only_with_text_on_wide_toolbar()`
  - Purpose: Test: clear button rules on wide toolbar.
  - Behavior: Clear visible only with non-empty query unless force-expanded.

- **`search_clear_always_shows_in_force_expanded_compact_field`** (private, L4322)
  - Signature: `fn search_clear_always_shows_in_force_expanded_compact_field()`
  - Purpose: Test: force-expanded shows clear even empty.
  - Behavior: Empty query still shows clear when force-expanded.

- **`search_collapses_after_blur_only_when_compact_expanded_and_empty`** (private, L4330)
  - Signature: `fn search_collapses_after_blur_only_when_compact_expanded_and_empty()`
  - Purpose: Test: blur collapse conditions.
  - Behavior: should_collapse_search_after_blur matches compact+empty rules.

- **`move_to_trash_updates_folder_membership`** (private, L4343)
  - Signature: `fn move_to_trash_updates_folder_membership()`
  - Purpose: Test: delete moves message to trash in DB.
  - Behavior: After delete_message_to_trash, detail shows trash folder.

- **`command_context_reflects_trash_state`** (private, L4358)
  - Signature: `fn command_context_reflects_trash_state()`
  - Purpose: Test: command_context trash detection.
  - Behavior: After trash move, message_in_trash true in context.

- **`a_click_below_the_last_row_keeps_the_selection`** (test): a real click in the empty space under the rows leaves the open message and a multiple selection as they were.

- **`sidebar_orders_system_folders_then_user_folders_alphabetically`** / **`adjacent_index_clamps_and_starts_from_the_ends`** / **`keyboard_selection_moves_through_the_list`** / **`attachments_follow_the_selected_message_body`** (tests): sidebar folder order and ranks; row-step clamping; arrow-key selection over the seeded list (no wrap); chips list only non-inline attachments, none for headers-only bodies, cleared with the selection.

#### Sync engine, accounts, reply/send (added with Stage 3)

- **`start_mail(cx)`** (pub(crate)): creates `MailService` once (engine on `db_path`), spawns the task awaiting `SyncEvent`s into `on_sync_event`, and starts every remote account. Called from `main` after the window exists (never blocks the first frame).
- **`start_account(account, cx)`** (private): skips `local` accounts; reads the secret with `cx.read_credentials` (key from `secret_key`) through `sign_in_alert::read_secret` (a keychain that fails to answer is read once more after `RECHECK_DELAY` before the password counts as missing), then `start_account_with_secret`.
- **`secret_key(config)`** (private): the account's keychain key in this profile (`MailStore::secret_key`: `Database::keychain_profile`, read once into `MailStore::keychain_profile`, so a later failed read loses nothing); `None` when the profile can't be read, and then nothing is read, stored or deleted: the key without it may be another profile's.
- **`start_account_with_secret(id, config_json, secret, cx)`** (private): returns when the id is no longer in `accounts` (removed while its keychain read was pending; a new worker would outlive it); builds the connector (`mail_service::connector_for`) and runs `MailService::start_account`'s job on `cx.background_spawn` (replacing a worker waits for the old one), or records a `StartError` (status bar / settings show it) and `ask_sign_in` (deferred: new credentials come from Settings, which it reads).
- **`on_sync_event(event, cx)`** (private): `Status` → `sign_in_alerts.on_status` (a first refusal → `recheck_sign_in`), then service status (ignored for accounts being removed); `FolderRenamed` → `follow_folder_rename`, then `store.refresh_accounts` (a background read in flight may list the old name: it is dropped rather than leaving the renamed folder as missing) and `store.refresh_counts` (badges are keyed by path), and redraws; `Sent`/`SendFailed` also `refresh_unsent`; `SentCopyFailed` → `StatusSentCopyFailed` note; `FoldersSynced` → nothing (each folder already sent `MailboxChanged`); `MailboxChanged`/`FoldersChanged`/`BodyReady`/`Sent` → `schedule_reload` (BodyReady also re-renders the open message); `NewMail` → desktop notifications when `notifications_enabled`, their clicks to the `NotificationClicks` global; `BodyFailed`/`Sent`/`SendFailed` → status notes.
- **`set_status_note(note, cx)`** (private): shows a note in the status bar for 6 s (token-guarded timer).
- **`schedule_reload(cx)`** (private): coalesces engine-event bursts (`SYNC_RELOAD_DELAY`), waits (in steps of it, reading nothing) while `store.has_local_work()`, then reads a `store::Snapshot` (accounts, folders, counts, unsent, the list's rows as **`sync_reload_request()`** asks: `list_request_restoring` with the restore a read of the mailbox moved to still owes, so rows shown before it come keep its remembered selection; test `a_sync_reload_keeps_what_a_mailbox_on_its_way_had_selected`) with `SnapshotReader::read` on the background executor; an event during the read reads again after (`SyncReload`).
- **`finish_sync_reload(snapshot, query, cx) -> bool`** (private): a snapshot that isn't `store.is_current` is dropped and `true` asks `schedule_reload` for another read; otherwise `store.apply`s it (a failed read falls back to `refresh_accounts` + `refresh_unsent`), leaves vanished mailboxes, shows the read rows (`show_current_rows`, superseding a read of the same mailbox in flight) only if the list still `list_shows` the request they were read for (else reads the list's rows again, the snapshot's counts kept: off the UI thread in a large store, keeping the `restore` a read in flight still owes (one superseded already restored), as that read may be older than the snapshot; after a failed read, `reload_message_list`), closes an empty unsent panel, refreshes senders and menus, notifies.
- **`reload_from_database()`** (pub(crate)): synchronous full reload (`refresh_accounts`, `leave_missing_mailboxes`, `reload_message_list`, `refresh_unsent`), for user actions and tests.
- **`leave_missing_mailboxes()`** (private): moves off a selected/searched mailbox that no longer exists once its account's folder changes are settled (`store.folders_settled`).
- **`refresh_unsent()`** (private): `store.refresh_unsent()` (reusing parsed subjects); closes the panel when empty.
- **`sync_now(cx)`** (pub(crate)): `get_mail_command(status)` for every account.
- **`get_mail_command(status)`** (private): `SyncNow` while the account works (`Connecting`/`Syncing`/`Idle`: no new sign-in, the worker reconnects once itself if the connection died); `Reconnect` when offline, failed or not running (clears back-off/auth failure, as Thunderbird's "Get Messages" retries at once). Test `get_mail_reconnects_only_an_account_that_is_not_working`.
- **`accounts()`**, **`account_status(id)`**, **`account_start_error(id)`** (pub(crate)): read access for the settings window.
- **Lost sign-in (`sign_in_alert`)** — field **`sign_in_alerts: SignInAlerts`**; the asking itself is Settings' reconnect panel (`SettingsOpen::Reconnect`).
  - **`account_health(account)`** (pub(crate)): `account_setup::account_health` from the account's provider, `uses_oauth`, status and start error; a first refusal being rechecked reads `Syncing`. Settings' `health` goes through it.
  - **`account_needs_sign_in(account)`** (private): `SignInAlerts::needs_user` — the sidebar header's red warning (tooltip: the health text; click `open_reconnect`, stopping the fold) and the status bar.
  - **`sign_in_to_ask()`** (private): the first account (sidebar order) that `should_ask`; none during the first-run setup.
  - **`recheck_sign_in(id, cx)`** (private): after `RECHECK_DELAY`, `Command::Reconnect` if still rechecking and still `AuthFailed` (the user's "Get mail" or new credentials win).
  - **`ask_sign_in(cx)`** (pub(crate)): from `on_sync_event` (`Status`), a failed `start_account_with_secret`, `on_settings_window_closed`, `remove_account` (deferred) and Settings' "Later": marks `sign_in_to_ask` as `asked` and opens its panel (`open_settings_on(Reconnect)`, on the main window's display). One account at a time: nothing while a settings window is on its way (`settings_window_opening`), and while the window shows another existing account's panel the next waits — also while that one tries its new password, so its panel shows how it went.
  - **`open_reconnect(id, window, cx)`** (private): the sidebar warning's / status bar's click; `asked` + the panel.
  - **`reconnect_account(id)`** (pub(crate)): `Command::Reconnect` (the panel's Try again).
  - **`sign_in_refusal(id)`** (pub(crate)): the `AuthFailed` text (the server's own words), shown in the panel.
  - **`sign_in_status(language)`** (private): `(id, "Sign-in failed: email")` of the first account that `account_needs_sign_in`; `render_status_bar` shows it in red with a warning, in place of the sync text (a status note still wins), and its click is `open_reconnect` instead of "Get mail".
- Tests: `a_lost_sign_in_opens_its_reconnect_panel_once_a_second_refusal_confirms_it`, `a_passing_refusal_is_tried_again_and_says_nothing`, `a_missing_password_asks_for_it_at_once`, `accounts_that_lost_their_sign_in_are_asked_about_one_at_a_time`, `closing_the_settings_window_brings_up_the_next_account`, `removing_the_account_shown_brings_up_the_next`, `the_sidebar_and_status_bar_open_the_reconnect_panel` (real clicks; the header doesn't fold), `removing_an_account_forgets_its_refusals` (helpers `sign_in_window`, `sign_in_window_of`, `send_status`, `reconnect_shown`). **`inbox_synced(id)`** (pub(crate)): from the snapshot (`store.refresh_inbox_synced` runs on the account's `Status` events). **`filters()`** (pub(crate)): the snapshot's filters.
- **`add_remote_account(name, sender_name, config, secret, cx)`** (pub(crate)): fails before creating anything when `secret_key` is `None` (`Key::AccountErrSecretNotKept`: the secret couldn't be kept; test `a_secret_that_cant_be_kept_is_refused`); else creates the account (`imap`/`gmail` provider), writes the secret to the keychain (`store_secret`), reloads and starts syncing with the in-memory secret (the new worker begins with a full sync).
- **`update_account_secret(id, secret, cx) -> Result<(), String>`** (pub(crate)): `Err(Key::AccountErrSecretNotKept)` (translated), changing nothing, when `secret_key` is `None`; else rewrites the keychain secret and restarts the account (worker restart off the UI thread via `start_account_with_secret`).
- **`store_secret(config, secret, cx)`** (private): `cx.write_credentials` on a background task (errors logged).
- **`remove_account(id, cx)`** (pub(crate)): never blocks the UI thread. Immediately: takes `MailService::stop_account`'s job, `sign_in_alerts.forget(id)`, `store.hide_account(id)` (hidden from accounts/folders/list/unsent), ends `all_selected`, fixes selection/mailbox, reloads. Background: runs the stop job, then `storage::Database::open(db_path)?.delete_account(id)` on its own connection. Then (deferred: Settings, which removes accounts, is being updated) `ask_sign_in`, as its reconnect panel may have been up. Afterwards: `store.unhide_account(id)`, on success deletes the keychain secret unless `store.secret_in_use`; a failure becomes a `StatusRemoveAccountFailed` note and the account comes back working (secret kept, worker restarted after the reload). Its unread mail leaves the badges and the status-bar total at once: `store::adapter::counts` sums only the accounts shown.
- **`toggle_unsent_panel(cx)`** (pub(crate)): opens/closes the unsent panel (only opens with rows).
- **`report_unsent_error(error, cx)`** (private): `UnsentActionFailed: {error}` status note.
- **`retry_unsent(id, cx)`** (pub(crate)): `storage::Database::retry_outgoing(id)`; when it changed the row, `MailService::process_queue(account)` + "Updating…" note; error → note; refreshes.
- **`edit_unsent(id, window, cx)`** (pub(crate)): reads the row with `outgoing` (ignored unless stopped), parses its raw (`parse_message`, default when unparseable), closes the panel and opens compose with `compose_init_from_outgoing`. The row is kept until the edited copy is queued (`send_draft` replaces it), so closing compose loses nothing.
- **`edit_unsent`** (pub(crate)): stops a row still being retried (`stop_outgoing`). **`retry_unsent`** (pub(crate)): refused with `Key::UnsentBeingEdited` while compose holds that row (`ComposeView::replaces_outgoing`). **`showing_sent`** / **`showing_trash`** (private): during a search, results come from every folder: `false` / whether the whole selection is in the Trash (`selection_all_in_trash`). **`discard_unsent(id, window, cx)`** (pub(crate)): refused with `Key::UnsentBusy` while being sent; `window.prompt` (Warning; `ComposeDiscardConfirm` / `UnsentDiscardDetail`, Discard / Cancel); Discard → `delete_outgoing(id)` (error → note), refreshes.
- **`render_unsent_panel(cx)`** (private): full-window occluder (mouse-down outside closes) with a scrollable elevated panel above the status bar's right edge: title, then per row the subject (or "(no subject)"), "To: recipients", `last_error` (`Color::Error`), the "May already have been sent" hint (`Color::Warning`) for `maybe_sent`, and Retry / Edit / Discard buttons.
- **`open_selected_message()`** (private): asks for the opened message's body (`Command::FetchBody`) when only headers are stored and, if it is unread, starts `MARK_READ_DELAY` (2.5 s, `pending_read`); opening another replaces the wait, reopening the same one keeps it, and the manual toggle cancels it.
- **`finish_pending_read`** (private): when the wait ends, marks the message read (`mail_sync::actions::set_read` + queue) if it is still the one open, with the unread rest of its conversation: those of the row and, when it goes on past the rows held, **`conversation_unread_past_the_list(row)`** (`store.conversation_ids` with `ListFlag::Unread`, within `conversation_past_the_list`; test `opening_a_conversation_reads_it_past_the_rows_held`). **`start_read_wait`** starts the wait for those too when the message and the rows held are all read (test `a_read_row_waits_for_its_unread_mail_past_the_rows_held`).
- **`after_action(account_id, outcome)`** (private): wakes the account's worker when an action queued server work.
- **`run_message_action(cx, action)`** (private): runs a `mail_sync::actions` function on the selected message (an error, e.g. "database is locked", becomes a `StatusActionFailed: {error}` status note), reloads the list; see `apply_message_action` for the selection.
- **`toggle_message_read(cx)`** (pub(crate)): read ↔ unread for the selected message (stays selected).
- Message actions `restore_message`, `archive_message`, `mark_message_junk`, `toggle_message_flag`, `move_message_to_folder` go through `run_message_action`, and `delete_message_to_trash` and the permanent deletion through `delete_selection` (local change now, server op queued).
- **`compose_accounts()`** (pub(crate)): `ComposeAccount`s (sending accounts first; local ones `can_send = false`), with each account's `signature_new` / `signature_reply`.
- **`signatures()`** (pub(crate)): `MailStore::signatures` (read the first time they are asked for — a message opening, the settings page; never at startup — and kept current by the store's signature commands; a failed read isn't kept) with edits still in `signature_writes` over their rows.
- **`create_signature(name)`** / **`delete_signature(id)`** / **`set_account_signatures(account_id, new_mail, replies)`** (pub(crate)): the signature catalog and each account's choice, through `MailStore` (delete also drops an edit still to be written); then **`after_signature_change(result, signatures_changed, cx)`** (private) rereads the accounts (`store.refresh_accounts`) and hands the accounts, and the signatures when they changed (not for a choice of default), to an open compose window (its body keeps its copy). **`database_path`** (pub(crate)): `store.path()`, for work on its own connection. **`save_signature(id, name, document)`** (pub(crate)): **`signature_edited`** (private) gives the edit a generation (`signature_latest`) and hands only that entry to the cache and an open compose window (`update_signature`); the write goes to `signature_writes` (latest per signature) and **`write_signatures_in_background`** (private): one writer task at a time (`signature_writer`), the JSON (images in base64, the heavy part) built on the background executor, the row written on the UI thread only if no newer edit of that signature came meanwhile. **`save_signature_now`** (pub(crate)): the same written before it returns (the settings page going away). **`flush_signature_writes`** (pub(crate)): writes what still waits, from `main`'s `on_app_quit`. **`signature_write_result`** (private): a failure is a status note (`SignatureSaveFailed: error`). `signatures()` gives an edit not written yet over its row. **`forget_signatures_for_tests`** (test).
- **`unique_token`** (pub(crate)): process-unique random-ish number (Message-IDs, image Content-IDs).
- **`run_mail_for_tests`** (pub(crate), test): a `MailService` with no workers, so accounts can start.
- **`settings_window_for_tests`** (pub(crate), test): the settings window handle. Tests: `a_failed_read_of_the_signatures_is_tried_again`, `editing_an_unsent_message_keeps_the_images_of_its_body`.
- **`reply_to_selected(kind, window, cx)`** (pub(crate)): parses the stored raw message (or `parsed_from_detail`), builds a `mail_core::prepare_reply` draft with localized quote labels (`locale::reply_attribution`, `Key::Quote*`, `Key::ForwardHeader`), carries attachments on forward, opens compose with it (`signature: Some(SignatureSlot::Reply)`, `quote_in_editor` when there is no quote to keep out of the editor: a forward, or an original with no usable body). A forward of a message with only headers asks for the body and shows `Key::StatusForwardNeedsBody` instead.
- **`send_draft(account_id, draft, replaces_outgoing, cx)`** (pub(crate)): refuses local accounts / no recipients (localized errors), builds the RFC 822 message (`new_message_id` + `unique_token`, `build_message`), then queues it, records the recipients as written to (`store.record_written_to`, lifting their Junk mutes and re-reading the senders) and wakes the worker. With `replaces_outgoing` (an edited unsent message) queueing is `replace_outgoing`, atomic with removing the original; when the original was retried meanwhile nothing is queued and `ComposeOriginalSending` is returned, so both can't go out.
- **`open_settings_on(target: SettingsOpen, window, cx)`** (private) / **`open_settings_section(section, window, cx)`** (pub(crate), `SettingsOpen::Section`): focuses the open settings window on the target (`SettingsView::open`), or opens a new one on `target.section()` (then `show_filter` / `show_reconnect`); the new window goes on `window`'s display, else on the main window's (`crate::MainWindow` global; read inside the deferred open, once that window is free), else the primary one; **deferred** (`cx.defer`) — the settings view reads `RootView` while rendering and GPUI renders a new window synchronously, which would re-enter the entity being updated (panic found in the GUI run); field **`settings_window_opening`** is set until it opens, so `ask_sign_in` doesn't open a second one in the same update. The settings window carries `app_id: WINDOW_APP_ID`.
- **`render_recipients(message, cx)`** (private): "To:"/"Cc:" lines under the sender (hidden when empty).
- **`sync_status_text(language)`** (private): status bar sync text: a recent note, else start errors, else "Searching servers…", else `StatusSearchIncomplete` while `search_incomplete()` (searching while any server folder is still downloading: its mail can't be found yet), else `OverallStatus` (Updating… / Updated at HH:MM / Offline / Sign-in failed: email — `Updating…` while that refusal is rechecked / Sync error).
- **`render_welcome(cx)`** (private): shown instead of list + reader while no account exists; "Add account…" opens Settings ▸ Accounts.
- Module helpers: **`parsed_from_detail(detail)`** (stored detail → minimal `ParsedMessage` for reply/forward of local/demo mail or a message whose body wasn't downloaded: From, Reply-To, To, Cc with invalid tokens skipped), **`forwarded_attachments(raw, parsed, shown, keep_inline)`** (non-inline parts as `OutgoingAttachment`s, plus those the reader lists, with their declared charset; every part with `keep_inline`, which editing an unsent message uses so the images of its body come back as attachments rather than be lost), **`unique_token()`** (pub(crate); random-seeded hash of a counter + time for Message-IDs and image Content-IDs) (`UnsentItem`, `unsent_item` and the unsent loader live in `store::state` / `store::adapter`), **`compose_init_from_outgoing(row, parsed)`** (`ComposeInit` for Edit: from/to/cc/subject/text/threading headers/attachments from the parsed raw, envelope recipients missing from To/Cc restored as Bcc, `replaces_outgoing = row.id`).
- Tests: `unsent_item_summarizes_the_row`, `compose_init_from_outgoing_restores_the_draft`, `removing_an_account_hides_it_until_reload_clears_it` (see the tests module).
- Tests (existing, still contracts): `find_steps_wrap_around`, `reader_selection_is_opaque_on_light_pages_only`, plus the layout/selection/action tests listed above.

### `src/settings.rs`

Settings window (General, Accounts, Signatures, Appearance, Notifications, Privacy).
Accounts and preferences live in `RootView`; this view reads them through a
weak handle and re-renders when the root notifies. Network work (discovery,
login tests, Google sign-in) runs on the background executor; decisions are
in `account_setup`.

#### Types / constants

- **consts `DISCOVERY_DELAY`** (600 ms debounce after the last e-mail keystroke), **`DISCOVERY_TIMEOUT`** (8 s per autoconfig request), **`OAUTH_TIMEOUT`** (5 min browser sign-in).
- **enum `SettingsSection`** (pub(crate)): General, Accounts, Signatures, Appearance, Notifications, Privacy; `ALL` in nav order. Signatures renders `signature_settings::SignaturesPage`, kept in `SettingsView::signatures_page` (created on first show).
- **struct `AccountForm`** (private): the inline "Add account" form — `TextInput`s (name, e-mail, masked password, IMAP/SMTP host+port, username), IMAP/SMTP `Security`, `show_manual`, `manual_edited` (user typed in a server field → discovery stops overwriting), `gmail_app_password` (Gmail over IMAP instead of Google sign-in), cached `google_client` (`oauth_provider("google")`), discovery `discovery_seq`/`looking_up`/task, `checking` + connect task, current `FailureMessage`, input subscriptions.
- **`AccountForm::service`** (private): the picked `AccountService`; with none the list shows instead of the fields. **`service_logo(service)`** (private): its logo in color, an `ui::SvgLogo` of `assets/serviceLogos/`; **`service_logo_element(service, window)`** (private): drawn at `SERVICE_LOGO_SIZE`. Test `every_service_has_a_logo_in_color`.
- **enum `OAuthTarget`** (private): `NewAccount` or `Account(id)` (re-sign-in).
- **struct `OAuthFlow`** (private): running sign-in — target, `CancelToken`, `user_cancelled`, finish + browser-opener tasks. Only one at a time (it owns a loopback port).
- **struct `SettingsView`** (pub(crate)): `section`, weak `root`, root observation, lazy `form`, `form_open`, inline `password_edit (account id, masked TextInput)`, `oauth`, per-account `account_messages`.

#### Functions / methods

##### Context: `SettingsSection`

- **`title_key`** (private): locale key of the section title.
- **`icon`** (private): nav icon (Settings/Account/Signature/Palette/Flag/Shield).

##### Context: `AccountForm`

- **`new(language, cx)`** (private): creates the inputs (password masked via `TextInput::set_masked`), subscribes to `TextInputEvent::Changed`: e-mail → `SettingsView::on_email_changed`; name/password → clear the message; server fields → `manual_edited = true` + clear the message. Defaults TLS/STARTTLS; reads the Google client once.
- **`text(input, cx)`** (private): content of an input as `String`.
- **`email(cx)`** (private): trimmed e-mail field.
- **`manual_fields(cx)`** (private): snapshot of the server fields as `account_setup::ManualFields`.
- **`set_manual(fields, cx)`** (private): writes fields into the inputs with `set_content` (no `Changed` event, so not counted as a user edit) and sets both securities.
- **`sign_in_with(cx)`** (private): who the picked service (for `Other`, the address or its server) signs in with, and whether this build has the client; then "Sign in with …" takes the place of the password field, unless the user chose an app password (Google only).

##### Context: `SettingsView`

- **`new(_accounts, root)`** (pub(crate)): General section, no form; the `data::Account` snapshot from the caller is ignored (the live list comes from `root`).
- **enum `SettingsOpen { Section(section), Filter(filter), Reconnect(account_id) }`** (pub(crate)): what the window opens to; **`section()`**.
- **`open(target, window, cx)`** (pub(crate)): `show_section` / `show_filter` / `show_reconnect` in a window already open.
- **Reconnect panel** — **struct `ReconnectPanel { account_id, password }`** (private; masked `TextInput`), field **`reconnect: Option<ReconnectPanel>`**.
  - **`show_reconnect(account_id, window, cx)`** (pub(crate)): Accounts, the panel (a new one only for another account), and for a password account its field focused (deferred, `defer_in`: the main view that asked is still being updated).
  - **`reconnect_with_password(cx)`** (private; Connect, Enter): `RootView::update_account_secret` with the typed password (empty ignored); the field clears only once it is kept (else the "not kept" message, what was typed stays).
  - **`reconnect_retry(id, cx)`** (private; Try again, only when something is stored): `RootView::reconnect_account`.
  - **`close_reconnect(cx)`** (private; Later / Close): drops the panel, then (deferred) `RootView::ask_sign_in`, bringing up the next account waiting.
  - **`reconnect_account()`** (pub(crate)): the account whose panel shows.
  - **`render_reconnect(account, password, window, cx)`** (private): at the top of Accounts, a card bordered by its state — lost: warning + `sign_in_alert::texts`; trying: "Connecting…"; signed in: a check and `SignInAlertConnected` with Close. Then the account's details (service logo, name, badge; user name; incoming `host:port · security`; SMTP; `SignInAlertServerReply` with `RootView::sign_in_refusal`, the only row that wraps) and the actions: password → "New password" field (Enter connects; `debug_selector` `reconnect-password-{id}`), Later · Try again · Connect; OAuth → "Sign in with {provider}" (`sign_in_again`), or the browser wait with Cancel.
  - Test `the_reconnect_panel_takes_the_new_password` (the password is kept and the account started: no message, no start error; helper `close_reconnect_for_tests`).
- **`show_section(section, cx)`** (pub(crate)): switches section; `Accounts` also opens the form (welcome-screen "Add account").
- **`switch_section(section, cx)`** (private): the nav's switch; leaving a section closes the Signatures page's dropdowns (their catcher only covers the page).
- **`close_window(window, cx)`** (pub(crate)): deferred — notifies `RootView::on_settings_window_closed`, removes the window.
- **`accounts(cx)`** / **`existing_emails(cx)`** (private): `RootView::accounts()` snapshot / their addresses (duplicate check).
- **`health(account, cx)`** (pub(crate)): `RootView::account_health` (`Error` without the main view). The row's "Sign in again" (OAuth) / "Update password" shows unless `signed_in` (or Cancel while signing in); test `the_buttons_of_the_accounts_line_up` checks none shows while signed in.
- **`choose_service(service, cx)`** (private): from the list to a service's form, or back with `None`; keeps what was typed about the person, refills the servers; ignored while a login is tried. Test `the_service_is_picked_before_the_rest_of_the_form`.
- **`on_email_changed(cx)`** (private): clears the message, bumps `discovery_seq`, drops a pending lookup. Unless `manual_edited`: the picked service's servers; for `Other`, invalid address → blank server fields; preset domain → fields from the preset immediately; otherwise blank fields and a task that waits `DISCOVERY_DELAY`, sets `looking_up`, runs `protocols::discover_config` on the background executor and fills the fields if the sequence is still current and the user hasn't edited them.
- **`set_security(imap, security, cx)`** (private): segmented-control click; the port follows `port_after_security_change`; marks the fields edited.
- **`connect(cx)`** (private): ignored while busy; `plan_password_connect` (errors → form message); otherwise `checking`, and a background job `run_password_connect(plan, discover_config, test_account(Credential::Password))`, then `finish_password_connect`.
- **`finish_password_connect(name, password, outcome, cx)`** (private): clears `checking`; shows the tried servers in the fields (unless edited); success → `add_account`; failure → message, and opens "Manual settings" for non-auth failures.
- **`add_account(name, config, secret, cx)`** (private): `RootView::add_remote_account`; success drops the form, closes it and calls `wait_for_first_sync`; an error becomes `SetupFailure::SaveFailed`.
- **`start_oauth(target, provider, job, finish, cx)`** (private): one sign-in: creates a `CancelToken` and a channel of `OAuthStep`; the background job gets an `authorize` closure (`protocols::authorize` sending `OpenBrowser(url)` and, as it serves `sign_in_page`, `SignedIn`); a foreground task opens the URL and sets `OAuthFlow::signed_in`; on completion takes `self.oauth` and calls `finish(this, result, user_cancelled)`.
- **`sign_in_with(with, cx)`** (private): needs the Google client (else `SignInUnavailable` message) and an empty or valid e-mail (ignored when the service was picked); job = `run_oauth_sign_in` with `test_account(Credential::OAuth)`; success → `add_account(name, config, refresh_token)`.
- **`setup_stage(cx)`** (pub(crate)): what the locked window waits for: `SignedIn` or `Connecting` until the account is added, then `first_sync_stage` of `first_sync`. **`wait_for_first_sync(id, cx)`** / **`leave_first_sync(cx)`** (pub(crate)) lock and unlock; `render` also clears `first_sync` when the stage ends. **`render_setup_stage(stage, cx)`** (private): spinner, text, progress bar (**`sync_progress`**), "Continue in the background". Tests `the_window_is_locked_while_a_new_account_is_set_up`, `progress_shows_once_the_server_said_how_much_there_is`.
- **`sign_in_again(account_id, cx)`** (private): OAuth accounts only; provider missing → row message; job = `run_oauth_reauth(username)`; success → `RootView::update_account_secret(id, refresh_token)` (its error through `show_unkept_secret`); failure → row message.
- **`cancel_oauth(cx)`** (private): marks `user_cancelled` and cancels the token (the finish handler then resets without an error).
- **`begin_password_edit(account_id, window, cx)`** (private): inline masked "New password" input, focused.
- **`save_password(cx)`** (private): non-empty → `RootView::update_account_secret` (stores in the keychain, reconnects; its error through `show_unkept_secret`); closes the editor.
- **`show_unkept_secret(account_id, kept)`** (private): an `Err` from `update_account_secret` becomes the row's `SetupFailure::SaveFailed` message.
- **`confirm_remove(account_id, window, cx)`** (private): `window.prompt` (Warning; local mail is deleted) with Remove / Cancel; Remove → `RootView::remove_account`, clears row state.
- **`render_nav(cx)`** (private): section list with icons; click switches section.
- **`render_updates(language, window, cx)`** (private): Settings ▸ General ▸ Updates: observes the updater on first render; switch bound to `RootView::auto_update`; "Check for updates" only when `should_check`; `status_text` (+ muted detail); a masked password field (focused) while `NeedsPassword`, "Wrong password…" in `Color::Error`; actions: Install (`AutoUpdater::install` with the typed password, field cleared), Restart now (`auto_update_ui::restart`), Open download page (`Available`/`Errored`), What's new (when a version is known; `RELEASES_URL`).
- **`render_content(window, cx)`** (private): section title + body. General: name/version/language/default app, then `render_updates`; Accounts: `render_accounts`; Appearance: theme + white reader/compose switches; Notifications: switch bound to `RootView::notifications_enabled` (`set_notifications_enabled`) + hint, then `render_notify_senders`; Privacy: always-load-remote-images switch.
- **`render_notify_senders(cx)`** (private): Settings ▸ Notifications lists from **`shown_notify_senders(senders)`** (free fn: the user's mutes, then the newest `SHOWN_JUNK_MUTES` (50) Junk mutes, how many more, the allowed): Muted senders ("from Junk" on automatic ones; bell → always notify, × → forget; "And N more from Junk") and Always notify (× → forget), each with its hint and "No senders" when empty.
- **`render_accounts(window, cx)`** (private): bordered list of `render_account_row`, then the form (created lazily) when `form_open` or no remote account exists, else an "Add account…" button.
- **`render_account_row(account, last, window, cx)`** (private): logo of its `AccountService` (the generic envelope when unknown or local), name + provider badge, e-mail, health text (error/warning/success/muted color; "Finish signing in…" while its sign-in runs). Actions: Cancel (sign-in running) / "Sign in again" (OAuth) / "Update password" (password, non-local) through `account_action`, then a pencil (names) and a trash can (remove; all, incl. local) with tooltips, as the filters. Always on the row's line: the page is at least `SETTINGS_MIN_WIDTH` wide. **`account_action(id, button, language)`** (private): as wide as the longest label of them all (hidden copies under the row's `("account-action", id)`, so their ids don't collide across rows), so the rows line up (test `the_buttons_of_the_accounts_line_up`). Inline password editor (Save / Cancel) and the row's failure message below.
- **`render_services(has_remote, cx)`** (private): the list of services, with Cancel when there is an account. **`cancel_add_account_button(cx)`** (private): shared with the form. **`card_colors(cx)`** (private): fill and border, the homepage's in the first-run setup.
- **`render_form(has_remote, window, cx)`** (private): `render_services` until one is picked; then its icon and name with "Choose another service", Name, Sender, E-mail (not when Google or Microsoft was picked: signing in tells it), the service's note; Google mode: "Sign in with Google" + "Use an app password instead"; otherwise (Gmail without client: the `BGMAIL_GOOGLE_CLIENT_ID/SECRET` explanation) Password (+ "Sign in with Google instead" for Gmail with a client). "Manual settings" disclosure with the "Looking up…" hint (hidden in Google mode). Message, then footer: while signing in "Finish signing in in your browser…" + Cancel; else Cancel (only when a remote account exists) and Connect ("Checking…" and no click while busy).
- **`render_manual(form, window, cx)`** (private): IMAP and SMTP blocks (host, port, security picker) and the user name.

##### Context: `Drop for SettingsView`

- **`drop`** (private): cancels a running sign-in so the loopback listener doesn't wait out its timeout after the window closes.

##### Context: `Render for SettingsView`

- **`render`** (private): registers the root observation on first render; nav (`SETTINGS_NAV_WIDTH`) + content that scrolls both ways by `scroll`, at least `SETTINGS_MIN_WIDTH` with the nav (the window's minimum at the normal zoom; zoomed, or in a tiling window manager, the page scrolls sideways), with `Scrollbar::page` and `Scrollbar::page_horizontal` (back to the top on another section); right to left, scrolled sideways to the page's right end, where the text starts, again on a resize or another section, and back to the left end on a switch to a left-to-right language (`rtl_start`; test `right_to_left_a_narrow_page_opens_at_its_start`); `ComposeClose` closes the window. Test `a_section_taller_than_the_window_has_a_scrollbar`.
- **`SETTINGS_MIN_SIZE`** (pub(crate)): the window's minimum (`SETTINGS_MIN_WIDTH`×420). **`open_size(ui_scale, screen)`** (pub(crate)): 860×600 times the zoom, within the screen less 40, never under the minimum; `RootView::open_settings_on` passes the main window's display. **`sideways_overflow(viewport_width)`** (private): how much wider than the window the page is. Test `the_window_is_as_big_as_the_zoom_needs_within_the_screen`.

##### Context: `module`

- **`settings_row(label, value)`** (private): muted label / value row.
- **`input_box(input, window, cx)`** (pub(crate)): bordered field box; border follows focus (also the signature name field).
- **`labeled_field(label, input, window, cx)`** (private): small muted caption above an `input_box`.
- **`security_picker(imap, selected, language, cx)`** (private): TLS / STARTTLS / None segmented buttons → `set_security`.
- **`badge_element(label, cx)`** (private): provider badge.
- **`note_element(text)`** (private): warning-icon note (provider requirement, Google setup).
- **`message_element(message, language)`** (private): localized error line + optional muted raw detail.

### `src/shortcuts.rs`

#### Types / constants

- **const `COMPOSE_MAC` / `COMPOSE_OTHER`**: GPUI binding strings for New Message (Cmd+N / Ctrl+N).
- **const `SETTINGS_MAC` / `SETTINGS_OTHER`**: Binding strings for Settings (Cmd+, / Ctrl+,).
- **const `TOGGLE_SIDEBAR_MAC` / `TOGGLE_SIDEBAR_OTHER`**: Binding strings for sidebar toggle.
- **const `COMMAND_PALETTE_MAC` / `COMMAND_PALETTE_OTHER`**: `cmd-k` / `ctrl-k`, the command palette (as in Zed).
- **const `DELETE_MESSAGE_MAC` / `DELETE_MESSAGE_OTHER`**: Binding strings for move-to-trash.
- **const `ARCHIVE_MAC` / `ARCHIVE_OTHER`**: Binding strings for archive.
- **const `MARK_JUNK_MAC` / `MARK_JUNK_OTHER`**: Binding strings for mark junk.
- **const `TOGGLE_FLAG_MAC` / `TOGGLE_FLAG_OTHER`**: Binding strings for flag/unflag.
- **const `COMPOSE_CLOSE_MAC` / `COMPOSE_CLOSE_OTHER`**: Binding strings for closing compose window.
- **const `FIND_MAC` / `FIND_OTHER`**: `cmd-f` / `ctrl-f`, open the reader's find bar.
- **const `PRINT_MAC` / `PRINT_OTHER`**: `cmd-p` / `ctrl-p`, print the selected message.
- **const `MESSAGE_LIST_CONTEXT`**: `"MessageList"`, key context of the focused message list.
- **const `MESSAGE_READER_CONTEXT`**: `"MessageReader"`, key context of the open message's body (around the reader `HtmlView`, not its find bar), where the message keys also apply.
- **const `REPLY_*` / `REPLY_ALL_*` / `FORWARD_*`**: `cmd-r`/`ctrl-r`, `cmd-shift-r`/`ctrl-shift-r`, `cmd-shift-f`/`ctrl-shift-f` (macOS Mail).
- **const `TOGGLE_READ_MAC` / `TOGGLE_READ_OTHER`**: `cmd-shift-u` / `ctrl-shift-m` (Ctrl+Shift+U is the IBus/GTK Unicode-entry key on Linux).
- **const `GET_MAIL_MAC` / `GET_MAIL_OTHER`**: `cmd-shift-n` / `ctrl-shift-n`.
- **const `LIST_DELETE_KEYS_MAC` / `LIST_DELETE_KEYS_OTHER`** + **`list_delete_keys()`**: `delete` plus `backspace` on macOS only (user decision: elsewhere Backspace never deletes a message) — bound in `MessageList` and `MessageReader` only.
- **const `GLOBAL_CHORDS`** (test-only): every global chord pair, for the collision test.

#### Functions / methods

- **`primary_binding`** (pub, L43)
  - Signature: `pub fn primary_binding<'a>(mac: &'a str, other: &'a str) -> &'a str`
  - Purpose: Returns the platform-appropriate binding string for tooltips.
  - Behavior: Returns `mac` on macOS and `other` elsewhere.
- **`format_binding`** (pub, L52)
  - Signature: `pub fn format_binding(source: &str) -> String`
  - Purpose: Formats a GPUI keystroke string for display.
  - Behavior: Parses `source` as a `Keystroke` and renders platform glyphs (e.g. `cmd-n` → `⌘N`). Falls back to the raw string on parse failure.
- **`bind_app_shortcuts`** (pub, L60)
  - Signature: `pub fn bind_app_shortcuts(cx: &mut App)`
  - Purpose: Registers global key bindings for menu-driven actions.
  - Behavior: Binds both macOS and Windows/Linux chords for each action (incl. reply/reply all/forward/toggle read/get new mail). Command palette bindings also register under the `TextInput` context so they work while typing in search fields. Plain keys are bound only where nothing is typed: `message_keys` under both `MESSAGE_LIST_CONTEXT` and `MESSAGE_READER_CONTEXT`; the arrows (`down`/`up` → next/previous message), `shift-down`/`shift-up`, select all and `LIST_ROW_MENU` under `MESSAGE_LIST_CONTEXT` only (in the reader the arrows scroll and Ctrl/Cmd+A selects its text).
- Tests: `the_delete_shortcut_leaves_text_fields_alone` (the global chord never fires in `TextInput`/`TextArea`), `gmails_letters_act_on_the_message_and_stay_letters_in_a_field` (letters act in `MessageList` and `MessageReader`, stay text in a field), `j_k_and_the_arrows_move_where_they_belong` (j/k from the list and the body, the arrows from the list only, none from a field).
- **`message_keys(context)`** (private): the keys acting on the selected message under `context`: each of `list_delete_keys` → `MessageDelete` and, with Shift, → `MessageDeletePermanent` (Shift+Delete; on macOS Shift+Backspace too), and `letter_keys`.
- **`letter_keys(context)`** (private): Gmail's `j k r a f c e s v z / ! #` and Thunderbird's `m` (read/unread) and `n` (next unread).

- **`format_binding_parses_compose_shortcut`** (private, L95)
  - Signature: `fn format_binding_parses_compose_shortcut()`
  - Purpose: Test: compose shortcut formats to a non-empty display string.
  - Behavior: Formats the platform compose binding and asserts it is non-empty (and contains N on macOS).

- **`settings_comma_binding_parses`** (private, L103)
  - Signature: `fn settings_comma_binding_parses()`
  - Purpose: Test: settings comma bindings parse as valid keystrokes.
  - Behavior: Asserts both macOS and non-macOS settings bindings parse successfully.

- **`global_chords_parse_and_never_collide`** / **`mail_shortcuts_mirror_macos_mail`** (tests): every global chord parses and is unique; the mail chords match macOS Mail and the list keys are unmodified keys.

- **`primary_binding_follows_platform`** (private, L109)
  - Signature: `fn primary_binding_follows_platform()`
  - Purpose: Test: `primary_binding` selects the correct platform string.
  - Behavior: Asserts macOS returns the Mac variant and other platforms return the other variant.

### `src/startup.rs`

#### Types / constants

- _(None at module top-level.)_

#### Functions / methods

- **`mark_start`** (pub, L13)
  - Signature: `pub fn mark_start()`
  - Purpose: Records the process start instant for startup timing.
  - Behavior: Stores `Instant::now()` in a `OnceLock`. Subsequent calls are ignored.
- **`elapsed`** (pub, L18)
  - Signature: `pub fn elapsed() -> Duration`
  - Purpose: Returns elapsed time since `mark_start`.
  - Behavior: Returns zero if `mark_start` was never called.
- **`format_elapsed`** (pub, L23)
  - Signature: `pub fn format_elapsed(duration: Duration) -> String`
  - Purpose: Formats a duration for human-readable log output.
  - Behavior: Renders milliseconds with one decimal place (e.g. `"42.0ms"`).
- **`log_milestone`** (pub, L28)
  - Signature: `pub fn log_milestone(label: &str)`
  - Purpose: Logs a named startup milestone in debug builds.
  - Behavior: Prints `[BGMail startup] {label}: {elapsed}` to stderr when `debug_assertions` is enabled.

- **`format_elapsed_shows_milliseconds`** (private, L40)
  - Signature: `fn format_elapsed_shows_milliseconds()`
  - Purpose: Test: `format_elapsed` uses millisecond formatting.
  - Behavior: Asserts `format_elapsed(42ms)` equals `"42.0ms"`.

- **`elapsed_grows_after_mark_start`** (private, L45)
  - Signature: `fn elapsed_grows_after_mark_start()`
  - Purpose: Test: elapsed time increases after `mark_start`.
  - Behavior: Calls `mark_start`, sleeps briefly, and asserts `elapsed()` does not decrease.

### `src/window_drag.rs`

#### Types / constants

- **`NSPoint`** (private, L200)
  - Signature: `struct NSPoint { x: f64, y: f64 }` (`#[cfg(target_os = "macos")]`)
  - Purpose: Local Foundation point struct for macOS window drag math.
  - Behavior: Used in `start_window_drag` frame calculations without pulling in `cocoa`.

- **`NSSize`** (private, L208)
  - Signature: `struct NSSize { width: f64, height: f64 }` (macOS)
  - Purpose: Local Foundation size struct for macOS restore geometry.
  - Behavior: Paired with `NSPoint` inside `NSRect`.

- **`NSRect`** (private, L216)
  - Signature: `struct NSRect { origin: NSPoint, size: NSSize }` (macOS)
  - Purpose: Local Foundation rect for explicit maximized-to-restored frame placement.
  - Behavior: Passed to `-[NSWindow setFrame:display:]`.

#### Functions / methods

##### Context: `module`

- **`window_layout_settled`** (pub, L20)
  - Signature: `pub fn window_layout_settled(expect_maximized: bool, is_maximized: bool, viewport: Size<Pixels>, actual: Size<Pixels>) -> bool`
  - Purpose: Decides when deferred UI (`RootView::content_ready`) may reveal the window.
  - Behavior: Requires GPUI viewport size to match platform window size; when a maximized open is expected, also waits until `is_maximized` is true.

- **`nudge_window_resize`** (pub, L37)
  - Signature: `pub fn nudge_window_resize(window: &Window)` (Windows)
  - Purpose: Re-syncs GPUI viewport after async maximize-on-open.
  - Behavior: Reads Win32 client rect and zoom state, then re-posts `WM_SIZE` with current dimensions so GPUI picks up the maximized client size without changing window state.

- **`nudge_window_resize`** (pub, L77)
  - Signature: `pub fn nudge_window_resize(_window: &Window)` (non-Windows)
  - Purpose: Portable no-op stub for the resize nudge API.
  - Behavior: Empty body on platforms that do not need WM_SIZE re-posting.

- **`set_window_cloaked`** (pub, L86)
  - Signature: `pub fn set_window_cloaked(window: &Window, cloaked: bool)` (Windows)
  - Purpose: Hides window visually during first paint without altering layout state.
  - Behavior: Sets DWM cloak attribute via `DwmSetWindowAttribute(DWMWA_CLOAK)` so compositor skips the window while it stays maximized/rendering off-screen.

- **`set_window_cloaked`** (pub, L120)
  - Signature: `pub fn set_window_cloaked(window: &Window, cloaked: bool)` (macOS)
  - Purpose: Hides window visually during first paint on macOS.
  - Behavior: Sets `NSWindow` alpha to 0 when cloaked and 1 when revealed; window keeps rendering while transparent.

- **`set_window_cloaked`** (pub, L150)
  - Signature: `pub fn set_window_cloaked(_window: &Window, _cloaked: bool)` (other platforms)
  - Purpose: Portable no-op for cloak API on Linux etc.
  - Behavior: Empty body.

- **`initial_window_bounds`** (pub, L161)
  - Signature: `pub fn initial_window_bounds(restored: Bounds<Pixels>, maximized: bool, maxed: Bounds<Pixels>) -> WindowBounds` (macOS)
  - Purpose: Chooses open bounds avoiding restore-then-maximize flicker on macOS.
  - Behavior: When maximized, opens windowed directly at saved maximized frame (`maxed`); otherwise uses `restored`.

- **`initial_window_bounds`** (pub, L174)
  - Signature: `pub fn initial_window_bounds(restored: Bounds<Pixels>, maximized: bool, _maxed: Bounds<Pixels>) -> WindowBounds` (non-macOS)
  - Purpose: Chooses open bounds for Windows/Linux maximize behavior.
  - Behavior: Returns `WindowBounds::Maximized(restored)` when maximized, else `WindowBounds::Windowed(restored)`.

- **`start_window_drag`** (pub, L191)
  - Signature: `pub fn start_window_drag(window: &Window, _maximized: bool, _restore_size: Size<Pixels>)` (non-macOS)
  - Purpose: Begins interactive window move from a custom drag region.
  - Behavior: Delegates to GPUI `window.start_window_move()`; OS restores maximized windows automatically when dragging.

- **`start_window_drag`** (pub, L230)
  - Signature: `pub fn start_window_drag(window: &Window, maximized: bool, restore_size: Size<Pixels>)` (macOS)
  - Purpose: AppKit-backed window drag when GPUI move is unavailable.
  - Behavior: When maximized with valid restore size, computes new frame keeping cursor relative position on title bar, applies `setFrame`, then calls `performWindowDragWithEvent:` on the current event.

- **`settled_requires_viewport_to_match_window`** (private, L305)
  - Signature: `fn settled_requires_viewport_to_match_window()` (test)
  - Purpose: Tests viewport/actual size matching requirement.
  - Behavior: Smaller viewport than actual returns false; equal sizes return true when maximize not expected.

- **`settled_waits_for_maximize_when_expected`** (private, L314)
  - Signature: `fn settled_waits_for_maximize_when_expected()` (test)
  - Purpose: Tests maximize wait logic in `window_layout_settled`.
  - Behavior: When `expect_maximized`, requires `is_maximized` even if sizes already match.


### `src/window_frame.rs`

#### Types / constants

- **`MAC_TRAFFIC_LIGHT_CLEARANCE`** (private, L19)
  - Signature: `const MAC_TRAFFIC_LIGHT_CLEARANCE: f32 = 90.0`
  - Purpose: Left toolbar inset reserving space for macOS traffic lights.
  - Behavior: Used by `toolbar_left_padding` on macOS only.

- **`DEFAULT_LEFT_PADDING`** (private, L20)
  - Signature: `const DEFAULT_LEFT_PADDING: f32 = 12.0`
  - Purpose: Baseline left toolbar padding on non-macOS platforms.
  - Behavior: Minimum left padding when no GNOME left-side caption buttons are cached.

- **`WIN_CAPTION_BUTTON_WIDTH`** (private, L22)
  - Signature: `const WIN_CAPTION_BUTTON_WIDTH: f32 = 46.0`
  - Purpose: Hit width of each Windows Fluent caption button.
  - Behavior: Three buttons reserved in `right_controls_reserved_width`.

- **`GTK_CAPTION_SLOT`** (private, L24)
  - Signature: `const GTK_CAPTION_SLOT: f32 = 36.0`
  - Purpose: Adwaita/GTK circular caption button slot width.
  - Behavior: Used in Linux CSD button layout and width calculations.

- **`GTK_CAPTION_GAP`** (private, L25)
  - Signature: `const GTK_CAPTION_GAP: f32 = 4.0`
  - Purpose: Spacing between Linux CSD caption buttons.
  - Behavior: Applied in `caption_side_width` and GTK-style control row gap.

- **`CLIENT_SIDE_SHADOW`** (private, L26)
  - Signature: `const CLIENT_SIDE_SHADOW: f32 = 10.0`
  - Purpose: CSD outer shadow/inset and resize hit margin in pixels.
  - Behavior: Drives client inset, resize edge detection, and shadow padding in `wrap_client_decorations`.

- **`CLIENT_SIDE_ROUNDING`** (private, L27)
  - Signature: `const CLIENT_SIDE_ROUNDING: f32 = 10.0`
  - Purpose: Corner radius for client-side decorated windows.
  - Behavior: Applied to outer/backdrop and inner content unless edge is tiled flush.

- **`CLIENT_SIDE_BORDER`** (private, L28)
  - Signature: `const CLIENT_SIDE_BORDER: f32 = 1.0`
  - Purpose: Border thickness for CSD inner frame.
  - Behavior: Drawn per non-tiled edge inside `wrap_client_decorations`.

- **`CaptionLayout`** (private, L32)
  - Signature: `struct CaptionLayout { left: Vec<CaptionKind>, right: Vec<CaptionKind> }`
  - Purpose: Which caption buttons appear on each titlebar side.
  - Behavior: Parsed from GNOME `button-layout`; cached in `CAPTION_LAYOUT`.

- **`CaptionKind`** (private, L38)
  - Signature: `enum CaptionKind { Minimize, Maximize, Close }`
  - Purpose: Logical caption button kinds for layout and rendering.
  - Behavior: Mapped from gsettings tokens and to UI buttons/actions.

- **`CAPTION_LAYOUT`** (private, L45)
  - Signature: `static CAPTION_LAYOUT: RwLock<Option<CaptionLayout>>`
  - Purpose: Process-wide cache of desktop button layout.
  - Behavior: Populated lazily by `cached_caption_layout` and refreshed via `refresh_caption_layout`.

- **`CaptionWindowControls`** (private, L413)
  - Signature: `struct CaptionWindowControls { buttons, maximized, gtk_style }`
  - Purpose: Renders a row of caption buttons for Windows or Linux CSD.
  - Behavior: Built by `windows()` or `linux()` factories; rendered via `RenderOnce`.

- **`CaptionButton`** (private, L468)
  - Signature: `struct CaptionButton { kind, gtk_style, index }`
  - Purpose: Single minimize/maximize/restore/close caption control.
  - Behavior: Maps to icons, GPUI `WindowControlArea`, and window actions.

- **`CaptionButtonKind`** (private, L475)
  - Signature: `enum CaptionButtonKind { Minimize, Restore, Maximize, Close }`
  - Purpose: Concrete button variant including restore state when maximized.
  - Behavior: Selected in `CaptionWindowControls::render` based on kind and `maximized`.

- **`CaptionAction`** (private, L574)
  - Signature: `enum CaptionAction { Minimize, Zoom, Close }`
  - Purpose: Window action triggered by a caption button click.
  - Behavior: Minimize/zoom/close map to GPUI window APIs and `cx.quit()` for close.

#### Functions / methods

##### Context: `module`

- **`main_titlebar_options`** (pub, L47)
  - Signature: `pub fn main_titlebar_options() -> TitlebarOptions`
  - Purpose: GPUI titlebar configuration for the transparent main toolbar strip.
  - Behavior: Sets title "BGMail", transparent appearance, and macOS traffic-light position when applicable.

- **`main_window_decorations`** (pub, L57)
  - Signature: `pub fn main_window_decorations() -> Option<WindowDecorations>`
  - Purpose: Requests client-side decorations on Linux/FreeBSD.
  - Behavior: Returns `Some(WindowDecorations::Client)` on Linux/FreeBSD; `None` elsewhere (native SSD/macOS traffic lights).

- **`traffic_light_position`** (private, L66)
  - Signature: `fn traffic_light_position() -> Option<gpui::Point<Pixels>>` (macOS)
  - Purpose: Positions native traffic lights for transparent titlebar.
  - Behavior: Returns point (12, 16) in pixels.

- **`traffic_light_position`** (private, L71)
  - Signature: `fn traffic_light_position() -> Option<gpui::Point<Pixels>>` (non-macOS)
  - Purpose: Stub when native traffic lights are absent.
  - Behavior: Returns `None`.

- **`toolbar_left_padding`** (pub, L75)
  - Signature: `pub fn toolbar_left_padding(cx: &App) -> Pixels`; **`toolbar_right_padding(cx)`** (pub): the traffic lights' room at the toolbar's end in a right-to-left language, else 0.
  - Purpose: Left inset for toolbar content clearing window controls.
  - Behavior: macOS uses traffic-light clearance; other platforms use default padding (Linux may add left caption width separately via `left_controls_reserved_width`).

- **`right_controls_reserved_width`** (pub, L84)
  - Signature: `pub fn right_controls_reserved_width() -> Pixels`
  - Purpose: Toolbar right inset reserving custom caption buttons.
  - Behavior: Windows reserves three rectangular buttons; Linux/FreeBSD uses cached right-side GTK layout width; zero elsewhere.

- **`left_controls_reserved_width`** (pub, L95)
  - Signature: `pub fn left_controls_reserved_width() -> Pixels`
  - Purpose: Toolbar left inset for GNOME-style left-side caption buttons.
  - Behavior: Non-zero on Linux/FreeBSD from cached left layout; zero on other platforms.

- **`caption_side_width`** (private, L103)
  - Signature: `fn caption_side_width(buttons: &[CaptionKind]) -> Pixels`
  - Purpose: Computes horizontal space for a caption button group.
  - Behavior: Zero when empty; otherwise `n * GTK_CAPTION_SLOT + (n-1) * GTK_CAPTION_GAP`.

- **`uses_custom_caption_buttons`** (private, L111)
  - Signature: `fn uses_custom_caption_buttons(window: &Window) -> bool`
  - Purpose: Whether this window draws custom caption controls.
  - Behavior: True on Windows always; on Linux/FreeBSD when decorations are client-side.

- **`refresh_caption_layout`** (pub, L123)
  - Signature: `pub fn refresh_caption_layout()`
  - Purpose: Re-reads GNOME button layout when the main window activates.
  - Behavior: No-op off Linux/FreeBSD; otherwise shells `gsettings` and updates `CAPTION_LAYOUT` cache.

- **`cached_caption_layout`** (private, L133)
  - Signature: `fn cached_caption_layout() -> CaptionLayout`
  - Purpose: Returns cached desktop caption layout, populating on first use.
  - Behavior: Reads RwLock cache or computes via `linux_caption_layout_from_desktop(None)` and stores result.

- **`linux_caption_layout_from_desktop`** (private, L148)
  - Signature: `fn linux_caption_layout_from_desktop(controls: Option<WindowControls>) -> CaptionLayout`
  - Purpose: Builds Linux CSD caption layout from gsettings and desktop heuristics.
  - Behavior: Parses `button-layout` when available; GNOME-like fallback close-only; KDE-style full trio otherwise; optional compositor capability filtering.

- **`filter_layout_by_controls`** (private, L174)
  - Signature: `fn filter_layout_by_controls(layout: &mut CaptionLayout, controls: WindowControls)`
  - Purpose: Removes caption buttons unsupported by the compositor.
  - Behavior: Retains minimize/maximize only when reported available; close always kept.

- **`parse_button_layout`** (private, L185)
  - Signature: `fn parse_button_layout(raw: &str) -> CaptionLayout`
  - Purpose: Parses GNOME `button-layout` string (`left:right`).
  - Behavior: Trims quotes; splits on `:`; parses comma-separated sides via `parse_button_side`.

- **`parse_button_side`** (private, L197)
  - Signature: `fn parse_button_side(side: &str) -> Vec<CaptionKind>`
  - Purpose: Parses one side of a button-layout string.
  - Behavior: Maps `minimize`, `maximize`, `close` tokens; ignores unknown tokens like `appmenu`.

- **`is_gnome_like_desktop`** (private, L208)
  - Signature: `fn is_gnome_like_desktop() -> bool`
  - Purpose: Detects GNOME/Unity/COSMIC desktops for layout defaults.
  - Behavior: Checks `XDG_CURRENT_DESKTOP` colon-separated parts case-insensitively.

- **`read_gnome_button_layout`** (private, L220)
  - Signature: `fn read_gnome_button_layout() -> Option<String>`
  - Purpose: Reads `org.gnome.desktop.wm.preferences button-layout` via gsettings.
  - Behavior: Returns trimmed stdout on success; `None` on failure or empty output.

- **`render_right_window_controls`** (pub, L237)
  - Signature: `pub fn render_right_window_controls(window: &mut Window) -> Option<AnyElement>`
  - Purpose: Builds right-side caption controls when needed.
  - Behavior: Returns `None` when custom captions unused; Windows full trio; Linux right-side layout from `linux_layout_for_window`.

- **`render_left_window_controls`** (pub, L252)
  - Signature: `pub fn render_left_window_controls(window: &mut Window) -> Option<AnyElement>`
  - Purpose: Builds left-side caption controls for GNOME layouts like `close:minimize,maximize`.
  - Behavior: Linux/FreeBSD client-decorated windows only; `None` when left layout empty.

- **`linux_layout_for_window`** (private, L266)
  - Signature: `fn linux_layout_for_window(window: &Window) -> CaptionLayout`
  - Purpose: Combines cached gsettings layout with live compositor restrictions.
  - Behavior: Starts from cache; when Wayland reports min/max unavailable, filters via `filter_layout_by_controls`.

- **`wrap_client_decorations`** (pub, L280)
  - Signature: `pub fn wrap_client_decorations(content: AnyElement, window: &mut Window, border_color: Hsla) -> AnyElement`
  - Purpose: Wraps main UI in Zed-style CSD chrome (shadow, border, resize handles).
  - Behavior: No-op for server-side decorations. For client decorations, sets client inset, draws resize hit canvas with cursor changes, handles edge resize on mouse down, and nests bordered/shadowed rounded content respecting tiling flags.

- **`resize_edge`** (private, L380)
  - Signature: `fn resize_edge(pos: Point<Pixels>, shadow_size: Pixels, size: Size<Pixels>) -> Option<ResizeEdge>`
  - Purpose: Hit-tests pointer position against CSD resize margins.
  - Behavior: Checks corners first within `shadow_size` band, then edges; returns `None` in interior.

- **`cursor_for_resize_edge`** (private, L403)
  - Signature: `fn cursor_for_resize_edge(edge: ResizeEdge) -> CursorStyle`
  - Purpose: Maps resize edge to GPUI cursor style.
  - Behavior: Vertical, horizontal, or diagonal resize cursors per edge enum.

- **`main_titlebar_keeps_macos_traffic_lights_only_on_macos`** (private, L638)
  - Signature: `fn main_titlebar_keeps_macos_traffic_lights_only_on_macos()` (test)
  - Purpose: Validates titlebar options per platform.
  - Behavior: Asserts transparent title and BGMail title; traffic-light position only on macOS.

- **`toolbar_padding_reserves_space_for_macos_traffic_lights_only`** (private, L652)
  - Signature: `fn toolbar_padding_reserves_space_for_macos_traffic_lights_only()` (test)
  - Purpose: Checks left padding platform behavior.
  - Behavior: macOS equals clearance constant; elsewhere at least default padding.

- **`main_window_requests_client_decorations_on_linux`** (private, L664)
  - Signature: `fn main_window_requests_client_decorations_on_linux()` (test)
  - Purpose: Ensures Linux/FreeBSD request client decorations.
  - Behavior: Compares `main_window_decorations()` to `Some(Client)` on those targets.

- **`right_controls_reserve_width_on_windows`** (private, L674)
  - Signature: `fn right_controls_reserve_width_on_windows()` (test)
  - Purpose: Validates reserved caption width on Windows/macOS.
  - Behavior: Windows equals three button widths; macOS zero.

- **`parse_button_layout_gnome_close_only`** (private, L685)
  - Signature: `fn parse_button_layout_gnome_close_only()` (test)
  - Purpose: Parses GNOME default close-only layout.
  - Behavior: `:close` yields empty left and single Close on right.

- **`parse_button_layout_full_right`** (private, L692)
  - Signature: `fn parse_button_layout_full_right()` (test)
  - Purpose: Parses standard right-side trio layout.
  - Behavior: Expects minimize, maximize, close on right with empty left.

- **`parse_button_layout_close_on_left`** (private, L706)
  - Signature: `fn parse_button_layout_close_on_left()` (test)
  - Purpose: Parses split left/right caption layout.
  - Behavior: Close on left; minimize and maximize on right.

- **`parse_button_layout_ignores_menu_and_appmenu`** (private, L716)
  - Signature: `fn parse_button_layout_ignores_menu_and_appmenu()` (test)
  - Purpose: Ensures unknown layout tokens are ignored.
  - Behavior: `appmenu:minimize,maximize,close` yields three right buttons and empty left.

- **`filter_layout_hides_unavailable_min_max`** (private, L723)
  - Signature: `fn filter_layout_hides_unavailable_min_max()` (test)
  - Purpose: Verifies compositor capability filtering.
  - Behavior: When min/max unavailable, only Close remains.

- **`caption_side_width_scales_with_button_count`** (private, L738)
  - Signature: `fn caption_side_width_scales_with_button_count()` (test)
  - Purpose: Ensures width grows with button count.
  - Behavior: Empty side zero; two buttons wider than one.

- **`caption_buttons_map_to_explicit_actions`** (private, L746)
  - Signature: `fn caption_buttons_map_to_explicit_actions()` (test)
  - Purpose: Validates caption button action mapping.
  - Behavior: Minimize→Minimize, maximize/restore→Zoom, close→Close.

- **`caption_buttons_map_to_native_control_areas`** (private, L754)
  - Signature: `fn caption_buttons_map_to_native_control_areas()` (test)
  - Purpose: Validates GPUI native control area mapping.
  - Behavior: Min→Min, max/restore→Max, close→Close.

- **`resize_edge_detects_corners_and_sides`** (private, L774)
  - Signature: `fn resize_edge_detects_corners_and_sides()` (test)
  - Purpose: Spot-checks resize hit testing.
  - Behavior: Corner maps to TopLeft; interior None; top edge detected mid-width.

##### Context: `CaptionWindowControls`

- **`windows`** (private, L421)
  - Signature: `fn windows(maximized: bool) -> Self`
  - Purpose: Factory for Windows Fluent caption strip.
  - Behavior: Fixed minimize/maximize/close order, rectangular style (`gtk_style: false`).

- **`linux`** (private, L433)
  - Signature: `fn linux(buttons: Vec<CaptionKind>, maximized: bool) -> Self`
  - Purpose: Factory for Linux Adwaita-style caption row.
  - Behavior: Uses provided button list and circular GTK styling.

##### Context: `RenderOnce for CaptionWindowControls`

- **`render`** (private, L443)
  - Signature: `fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement`
  - Purpose: Renders horizontal caption button row.
  - Behavior: Builds flex row; adds GTK gap/padding when `gtk_style`; chooses restore vs maximize icon when maximized; assigns stable ids per index.

##### Context: `CaptionButton`

- **`minimize`** (private, L483)
  - Signature: `fn minimize() -> Self`
  - Purpose: Builder for minimize caption button.
  - Behavior: Sets `CaptionButtonKind::Minimize`.

- **`restore`** (private, L491)
  - Signature: `fn restore() -> Self`
  - Purpose: Builder for restore (un-maximize) caption button.
  - Behavior: Sets `CaptionButtonKind::Restore`.

- **`maximize`** (private, L499)
  - Signature: `fn maximize() -> Self`
  - Purpose: Builder for maximize caption button.
  - Behavior: Sets `CaptionButtonKind::Maximize`.

- **`close`** (private, L507)
  - Signature: `fn close() -> Self`
  - Purpose: Builder for close caption button.
  - Behavior: Sets `CaptionButtonKind::Close`.

- **`with_style`** (private, L515)
  - Signature: `fn with_style(mut self, gtk_style: bool) -> Self`
  - Purpose: Selects GTK circular vs Windows rectangular styling.
  - Behavior: Sets `gtk_style` flag on builder.

- **`with_index`** (private, L520)
  - Signature: `fn with_index(mut self, index: usize) -> Self`
  - Purpose: Assigns stable index for element id disambiguation.
  - Behavior: Stores index used by `id()`.

- **`id`** (private, L525)
  - Signature: `fn id(self) -> SharedString`
  - Purpose: Stable GPUI element id for a caption button.
  - Behavior: Formats `"{kind}-{index}"` (minimize, restore, maximize, close).

- **`icon`** (private, L539)
  - Signature: `fn icon(self) -> IconName`
  - Purpose: Icon for the caption button kind.
  - Behavior: WindowMinimize/Restore/Maximize icons; Close uses Clear icon.

- **`action`** (private, L548)
  - Signature: `fn action(self) -> CaptionAction`
  - Purpose: Window action associated with the button.
  - Behavior: Minimize→Minimize; Restore/Maximize→Zoom; Close→Close.

- **`control_area`** (private, L556)
  - Signature: `fn control_area(self) -> WindowControlArea`
  - Purpose: Native window control hit region for the platform shell.
  - Behavior: Maps actions to Min/Max/Close `WindowControlArea` values.

- **`activate`** (private, L564)
  - Signature: `fn activate(self, window: &mut Window, cx: &mut App)`
  - Purpose: Executes caption button click behavior.
  - Behavior: Minimize calls `minimize_window`; Zoom calls `zoom_window`; Close calls `cx.quit()`.

##### Context: `RenderOnce for CaptionButton`

- **`render`** (private, L581)
  - Signature: `fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement`
  - Purpose: Draws one caption button with hover and native control area.
  - Behavior: Close button hovers error color; others use element hover. GTK style uses circular compact target; Windows style uses full-height rectangular strip. Registers `window_control_area` and click handler calling `activate`.

### `src/onboarding.rs`

First-run setup view; see the crate doc for its contract.

#### Types / constants

- **enum `OnboardingStep`** (pub(crate)): `Welcome`, `Theme`, `Account`, `Done`; `ALL` in order.
- **enum `FinishAction`** (private): `Close`, `ApplyDefaultApp`.
- **struct `OnboardingView`** (pub(crate)): current step, embedded form, whether an account exists, default-app state.

#### Functions / methods

- **`OnboardingStep::index()` / `next()` / `previous()`**: position and neighbors; `None` past either end.
- **`needs_onboarding(completed, account_count)`**: not finished and no account.
- **`finish_action(wants_default, status, attempted)`**: `ApplyDefaultApp` only when asked, not already default and not yet attempted.
- **`overshoot(t)`**: back-easing for the final check mark (passes 1.0, ends at 1.0).
- **`logo()`**: the app icon as a cached image.
- **`glow_svg(brand)`** / **`glow(appearance)`** (private): the homepage's two lights, drawn once per appearance through `ui::SvgLogo` (GPUI has no radial gradients, and its own SVG images swap red and blue). Test `the_glow_is_a_picture_of_the_brands_lights`.
- **`page(content, cx)`** (pub(crate)): the setup's page: `BrandColors`, IBM Plex Sans (added once per run in `OnboardingView::new`, marked by the `SetupFonts` global), the glow at its foot. **`brand_mark()`** (pub(crate)): icon and name for the title bar.
- **`highlighted(title)`** / **`gradient(text, range, brand)`** (private): the app's name in a title, or all of it, colored a step per character. Test `the_gradient_covers_the_apps_name_or_the_whole_title`.
- **`main_button(id, label, on_click, cx)`** (private): the homepage's big button, on the first and last steps in place of the footer's. Test `the_big_buttons_start_and_finish_the_setup`.
- **`OnboardingView` render**: the step in a column of `CONTENT_WIDTH`, centered, scrolling by `scroll` with a `Scrollbar::page` (back to the top on each step). Flex boxes all the way down: under a block the scrolling box ignores the column's maximum width (test `the_content_stays_in_a_centered_column`, in the main window).
- **`OnboardingView::new(root, cx)`**: starts on Welcome; observes `root` for accounts without reading it (runs during its render).
- **`on_accounts_changed(has_account, cx)`**: the first account moves the Account step to Done, once **`setting_up(cx)`** (the form's `setup_stage` on that step, when it alone is on screen) is over; other steps stay. Also runs as the form changes. Test `the_setup_waits_for_the_first_sync`.
- **`stalled(cx)`** (private): the health of the newest account (highest id: the one just added) when `is_stalled`; `render_done` then shows it with a warning mark (body `OnboardingDoneBodyProblem`).
- **`go_to(step, cx)`**: changes step; entering Done requests the default-app status once.
- **`request_default_status(cx)`**: queries the system off the UI thread.
- **`finish(cx)`**: follows `finish_action`; ignored while applying.
- **`close(cx)`**: `RootView::finish_onboarding`.
- **`apply_default_app(cx)`**: sets the default off the UI thread; closes unless the system returned a message, which stays on screen.
- **`render_welcome` / `render_theme` / `render_theme_card` / `render_account` / `render_done` / `render_footer`**: each screen and the Back/dots/primary footer; a theme card applies its theme on click. The welcome cards are as tall as the tallest (test `the_cards_of_the_welcome_step_are_equally_tall`).
- **`step_heading(title, body, title_size, cx)`**: centered title and sentence.
- **`feature_card(icon, title, body, cx)`**: one welcome highlight.
- **`step_dots(current, cx)`**: progress indicator.
- **`theme_preview(colors)`**: miniature main window in the given theme's colors.

#### Additions in other modules

- **`SettingsView::form_only(root)`**: the "Add account" form alone; `Render` then shows only the form, without its title.
- **`default_app_message(outcome, language)`** is pub(crate): shared with `onboarding`.
- **`Config::appearance()`**: the theme to start with, from `light_theme`.
- **`RootView::set_appearance(appearance, cx)`**: applies the theme and schedules saving it.
- **`RootView::onboarding_active()`**: whether the setup is on screen.
- **`RootView::finish_onboarding(cx)`**: ends the setup, drops its view and saves at once.
- **`RootView::render_onboarding(window, cx)`**: the setup under a draggable title bar with the window controls.
- **`RootView::window_drag_bar(bar, cx)`**: makes an element act as the title bar (shared with the toolbar).
- **`RootView::toggle_command_palette`**: does nothing during the setup or while the folder dialog is open.
- **struct `RememberedSelection { ids, anchor, focus, limit }`**: what a mailbox had selected and how many rows it held.
- **`RootView::remember_selection()`**: notes the current mailbox's selected rows and `list_limit`, or forgets them if none. While the mailbox's rows are still on their way (a background read owing a restore, not superseded) it keeps what the mailbox had: the rows showing are the previous mailbox's.
- **`RootView::restore_selection()`**: selects them again if still listed, without marking read; fetches a missing body and reveals the row.
- **`RootView::request_selected_body()`**: fetches the selected message's body when only headers are stored.
- **`Language::code()` / `from_code(code)`**: the saved form of a language; anything unknown is the default.
- **`Config::language()`**: the language to start with.
- **`RootView::set_language(language, cx)`**: applies the language, refreshes the menus and schedules saving it.
- **`settings::LanguagePicker::new(id, root, language)`** (component with its own open state): dropdown of languages for Settings and the first-run setup.
- **`app_zoom::step(current, steps)`**: the level `steps` away, stopping at both ends.
- **`app_zoom::sanitize(saved)`**: the nearest level to a config value; 1 if not finite.
- **`app_zoom::nearest(value)`** (private): index of the closest level.
- **`RootView::zoom_app(steps, window, cx)`**: steps the zoom (`0` = normal) in every open window, notes it in the status bar and saves it.
- **`schedule_app_zoom(steps, cx)`** (`main.rs`): defers `zoom_app` until no window is dispatching.
- **`window_frame::logical_window_size(window)`**: the window size in element coordinates.
- **`CommandContext::selection_movable()`**: false in Sent or when the selection has a sent-only message; Archive, Junk and Move require it.
- **`message_only_in_sent(folders_csv)`**: in Sent and not in the Inbox.
- **`RootView::showing_sent()`**: the list shows Sent (unified or an account's).
- **`DraggedMessages::is_click_on`** (private): letting go on the row it started from before the drag counts is a click (`on_drop` of the row). **`store.secret_in_use`** / **`forget_removed_account_mailboxes`** (private): removal keeps a secret another account uses (or when that can't be read) / moves off the removed account's mailboxes, the one a search returns to included.
- **`RootView::selection_drag`** / **`dragged_messages(message, selection)`**: the selection's summary, read once per list render / what a row drags; `None` when it can't be moved. Under **`all_selected_spans_accounts()`** (Select All of a unified mailbox with several accounts: rows past those held may be any account's) the drag has no account, and `bulk_selection` lists every account, so moves go only to folders all of them have (test `select_all_of_a_unified_mailbox_moves_only_where_every_account_can`).

### `src/html_import.rs`

HTML (a draft of another client, a signature) into the editor's `RichDocument`.

- **`rich_from_html(html, image: Fn(&str) -> Option<InlineImage>)`** (pub): tokenizes with html5ever, never builds a DOM; keeps bold, italic, underline, strike, colors, size, family, alignment, lists, indentation, links and the images `image` answers; scripts and styles are dropped, tables become lines.
- **struct `Importer`** / **`Sink`**: the state behind `process_token`; `is_block`, `is_void`, `end_line`, `fresh_line`, `line_break`, `ends_with_text` decide the lines; `apply_css`, `add_indent`, `css_align`, `css_size`, `css_family` read `style`.
- **`can_link(href)`** (pub): `http`, `https` and `mailto` only. **`drop_automatic_link`** / **`same_target`**: an address linked to itself is left to the automatic links.

### `src/drafts.rs`

- **struct `SavedBody { body, quoted, attachments }`**, **`saved_body(raw, parsed)`** (pub): a saved message for the editor: formatting, the quote of a reply apart (sanitized again), and the files, including body images the editor couldn't place.
- **`image_of(src, images)`** (private): `cid:` and base64 `data:` sources within `BODY_IMAGE_LIMIT_BYTES`. **`saved_draft(parsed, sender)`** (pub): recipients, subject and thread headers.

### Drafts in `src/compose.rs`

- **`keeps_draft()`**: an account exists and it isn't an unsent message being edited (that one lives in the outbox). **`schedule_autosave`**: 3 s (`AUTOSAVE_DELAY`) after the last edit. **`draft_to_save() -> Option<DraftToSave>`**: what changed since the last save; **`DraftToSave::build() -> BuiltDraft`** makes the raw message (heavy, off the UI thread for autosave). **`draft_stored(id)`**, **`draft_id()`**.
- **`closing() -> Closing { Free, Saves(Box<DraftToSave>), Loses }`**: what closing does. **`request_close`**: saves and closes; only `Loses` asks. **`confirm_discard`**: asks, then deletes the draft for good. **`draft_of`**, **`addresses_of`**, **`outgoing_images`**: shared by sending and saving.

### Drafts and several compose windows in `src/root.rs`

- **`compose_windows`**: every open one. **`each_compose_window(f)`**, **`focus_compose_window(test)`**, **`active_compose_window()`**, **`with_compose_window`** (the active one, else the last).
- **`keep_compose(view) -> bool`**: saves or asks before a window goes; **`store_draft(existing, built, closing)`**: `mail_sync::drafts::save_draft`, pushed to the server at most every `DRAFT_PUSH_INTERVAL` (30 s) while writing, at once when closing. **`forget_draft(id)`** after sending or discarding. **`wake_account(id)`**: `ProcessQueue`.
- **`edit_draft(id)`**: opens a draft (or focuses the window that has it). **`reader_shows_draft`**, **`render_draft_notice`** (Edit bar over the reader), **`notice_bar`**. Double click on a row of Drafts opens it.

### Signature files and row titles

- **`signature_settings::read_signature_file(path)`** (private): HTML (or `.txt` as it is) up to 8 MiB, with embedded pictures and those beside the file; never a path out of its folder. **`SignaturesPage::import`** / **`imported`**: "Import HTML file…", replacing the signature shown.
- **`root::row_title(message, own_email, language)`** (private): the sender, or "To: …" for mail the user wrote (Sent, Drafts) that isn't in the Inbox too. The row shows the reply icon when `answered`.

### POP3 in the account form

- **`account_setup::ServerSide`**, **`PROTOCOL_OPTIONS`**, **`server_after_protocol_change(host, port, security, new)`**: swaps conventional names and ports only. **`provider_of(config)`**: `pop3`, `gmail` (Google sign-in) or `imap`. `ProviderBadge::Pop3`.
- **`SettingsView::set_protocol`**, **`settings::protocol_picker`**: IMAP / POP3 in the manual settings, with the "Keep messages on the server" switch.

### `src/undo.rs`

- **struct `MovedMessage { id, account_id, before, after }`**, **`target()`**: where it went. **`moved_message(id, before, after)`**: `None` if only Flagged changed or the message is gone.
- **enum `UndoStep { Moved(Vec<MovedMessage>), Queued(outbox_id) }`**; **struct `UndoHistory`**: `push` (20 steps), `pop`, `is_empty`, `forget_queued(id)`; the notice: `show(text, can_undo) -> seq`, `notice`, `hide(Some(seq) | None)`.

### Undo in `src/root.rs`

- Every action run through `run_action_on_message` / `run_bulk_action(.., undoable, ..)` compares the folders before and after; **`record_moves`** offers the undo. **`show_notice(text, can_undo, time)`**, **`render_notice`**: the bar at the bottom of the window.
- **`undo_last(window)`** (`CommandId::Undo`, Ctrl/Cmd+Z outside text fields): moves back, or stops a held message and opens it (`edit_unsent`); too late is said.
- **`send_draft(.., send_at, ..)`**: held `undo_send_secs` (Settings ▸ General, 0–30, default 5) or until `send_at`. **`offer_undo_send`**, **`set_undo_send_secs`**.
- **`held_mail_is_out()`**: quitting within the undo time sends what is held and quits by itself within `QUIT_SEND_WAIT` (10 s), running `quit_then` (e.g. the relaunch into an update) as it does. Meanwhile `quit_pending` holds: another quit joins this one instead of cutting the sending short. Scheduled mail stays for the next launch.
- `UnsentItem::scheduled_at`: scheduled mail is in the same panel ("Outbox"), with Send now.

### `src/schedule.rs`

- **`suggestions(now)`**: Gmail's three. **`month_weeks(month, first)`**, **`parse_time(text)`** ("8", "8:30", "14h05", "2:30 pm").
- **struct `SchedulePicker`** (entity; emits **`ScheduleEvent::{Picked(unix), Cancelled}`**): `new`, `turn_month`, `picked`, `confirm`, `render_day`.
- Compose: `send_message_at(send_at)`, `toggle_schedule_menu`, `open_schedule_picker`, `schedule_send`, `render_schedule_button` (arrow beside Send).
- `dates::{now_local, unix_of, first_weekday, weekday_initials, month_title}`; `locale::{moved_notice, status_scheduled}`; `SettingsView::render_undo_send`.

### Mailbox menu: read and empty

- **`FolderMenu::query()`**, `has_unread`, `has_messages` (read on opening with `store.has_messages`, which stops at the first message). **`mark_all_read(query)`**: `run_bulk_action_on` the folder's unread ids (`message_ids(query, Unread)`, read off the UI thread); **`confirm_empty_folder(query)`**: Trash and Junk only, asks with the count (`store.message_count`) through `ask_delete_forever`, then lets go of what is going (the whole selection if the list shows that folder or the reader shows a message of it, else the multiple selection's rows of it, by `query_lists`) and deletes its ids for good (`run_bulk_action_on`).

### `src/source_view.rs`

- **struct `SourceView`** (window entity; Copy, Save): `new(raw, subject)`. **`source_lines(raw)`**: lines for showing, cut at 998 characters. **`eml_name(subject)`**.

### Reader extras in `src/root.rs`

- **`reload_unsubscribe`**, **`render_unsubscribe`**, **`confirm_unsubscribe`**, **`unsubscribe(id, account, way)`**, **`finish_unsubscribe`**: Gmail's link beside the sender; always asks first, saying how (request, message from the account, or the sender's page).
- **`remote_allowed_for(&detail)`**: the setting, this session's choice or the sender's. **`set_image_sender`** (a failed save shows `StatusActionFailed`), **`image_senders`** (listed in Settings ▸ Privacy), **`render_shield_menu`**.
- **`selected_source`**, **`save_message`** (`MessageSave`, Ctrl/Cmd+S), **`view_source`** (`MessageViewSource`, Ctrl/Cmd+U).

### Links, pictures and checks in the editor

- `format_bar`: **`open_link(window)`** (text and address of the link at the caret or of the selection), **`apply_link`**, **`render_link_button`**, **`link_target(typed)`**: `https://` and `mailto:` completed, other schemes refused. **`images_loading()`**, **`paste_image`**, **`insert_image_files(paths)`**, **`load_images`**, **`put_image`**; **`pasted_image(data, max)`** (other kinds become PNG), **`is_inline_image_file(path)`**, **`size_at_width(image, width)`**, **`render_image_size`** (Small, Medium, Best fit; with an image selected).
- `compose`: **`ready_to_send`** (no image still being read), **`drop_on_body`** (pictures in the text, the rest attached), **`remove_quote`**, **`questions_before_sending`**, **`ask_before_sending`**, **`hand_off(draft, send_at)`**.
- `send_check`: **enum `SendQuestion { NoSubject, NoAttachment(word) }`** (`ask(window)`), **`send_questions(subject, written, has_files)`**, **`attachment_word(text)`** (words of every UI language; not in web addresses). Neither the quote nor the signature counts.
- `main::writing_text(contexts)`: the palette's Ctrl/Cmd+K interceptor leaves the chord to a `TextArea`.

### Conversations

- **`conversations::Conversations`**: `group(&mut messages)` (leaves the newest of each thread, any-of flags), `row_of(id)`, `is_several(row)`, `count(row)`, `messages_of(rows)`, `unread_of(row)`, `set_read(row)`, `senders(row)` (oldest first, first names).
- `root`: `list_messages` holds rows and `selected_message_id` is always a row; **`open_in_conversation`** says which message of it the reader shows (**`open_message_id()`**). **`lists_conversations`** (conversation view, not in searches nor Drafts), **`group_conversations`** (when `lists_conversations`; a newer message takes the row and what is read stays), **`reload_open_conversation`**, **`open_conversation_message(id)`**, **`delete_from_conversation(id)`**, **`render_conversation`** (strip over the reader's header), **`set_conversation_view`** (Settings ▸ General, `Config::conversation_view`, on by default), **`selected_row_flags`**, **`unread_of_selected`**.
- Actions on a row act on its messages of the listed folder: **`run_action_on_message`** (conversation in the background) / **`run_action_on_one`**. What is open becomes read with its whole conversation. **`reload_message_list`** keeps the keys' row when its own leaves.

### Searching the servers (`src/root.rs`)

- **struct `ServerSearch { query, text, waiting, found }`**. **`schedule_server_search`** asks once the search is unchanged for `SERVER_SEARCH_DELAY` (1 s); **`search_servers`** sends `Command::Search` to the running accounts (text of at least 3 bytes, without the folder scope); `search_results` adds what they find, within the scope; **`searching_servers()`** shows in the status bar and in an empty list; so does **`search_incomplete()`** once the servers answered. Test `the_servers_are_asked_once_the_search_settles` (incl. the incomplete note).
- **`index_recipients(path)`**: runs `Database::index_recipients` to the end in the background, from `start_mail`.

### `src/filter_settings.rs`

- **`FiltersPage`** (Settings ▸ Filters): `edit(filter)` (opens the form), `edited`, `save` (needs a condition and an action), `cancel`, `delete`, `apply`, `set_account` (drops a folder of another account), `set_folder`, `toggle(FilterSwitch)`, `toggle_menu(FilterMenu)`, `close_menu`, `folders`, `accounts`, `account_name`, `folder_name`, `summary`, `choices` (a dropdown's menu), `render_row`, `render_form`.
- `settings`: **`dropdown(id, current, menu, cx, toggle)`** (shared with Signatures; the menu stays in the window: `ui::hung_from_button`, test `a_dropdown_by_the_edge_of_the_window_is_not_cut`), `SettingsView::show_filter(filter)`, `filters_page`.
- `root`: `filters`, `save_filter`, `delete_filter`, `after_filter_change`, **`apply_filter_to_inbox`** (background, undoable; the Inbox's ids read on the action's connection), **`filter_folders(account, language)`**, **`filter_like`** (`CommandId::MessageFilterLike`: a new filter by the sender), `open_settings_on(SettingsOpen::Filter(filter))`.

### Sending as another address

- `root::own_addresses(account)`: its own address, then its aliases (named after the account when they have no name). `compose_accounts` lists one `ComposeAccount` for each; `compose::account_index(accounts, id, email)` finds it again.
- `settings::NamesEdit`: names and "Also send as" of an account; `save_names` refuses what is no address. `set_account_names(id, name, sender, aliases)` reaches open compose windows.

### Refresh tokens

- **`root::keep_refresh_tokens(account_id, config_json, rotated, cx)`**: stores each token the provider gives in place of the old one, while the account is there. `mail_service::connector_for(config_json, secret, on_refresh_token)`.

### Keyboard in the list and the palette

- `shortcuts::letter_keys()`: Gmail's `j k r a f c e s v z / ! #` and Thunderbird's `m` (read/unread) and `n` (next unread), in `MESSAGE_LIST_CONTEXT` and `MESSAGE_READER_CONTEXT` (the open message's body) only. `LIST_DELETE_PERMANENT_MAC`/`_OTHER` (`shift-backspace`/`shift-delete`, the chords menus show), `LIST_ROW_MENU` (`shift-f10`), `SEARCH_MAC`/`SEARCH_OTHER` (global, `main::schedule_focus_search`, only with the main window in front).
- `commands::shortcut(id)`: the chord shown in the row menu and in the palette.
- `root`: **`next_unread(rows, current)`**, `select_next_unread` (with no unread after the current row and `list_more`, first **`unread_past_the_list(current)`**: `store.first_unread_besides` the listed messages, below the current row (never newer mail not read in yet, nor rows skipped between the window and a kept row; test `the_next_unread_past_the_rows_held_is_below_the_current_row`), kept listed by selecting it before `reload_message_list` (through the counts, which marks the mail changed so a sync snapshot read without it kept is dropped; test `the_next_unread_past_the_list_outlives_an_older_reload`), then the row it falls under is selected with it open (`open_in_conversation`; test `the_next_unread_past_the_rows_held_opens_in_its_conversation`); then round to the top), **`keyed_row()`** (the row the keys are on and where its menu goes), `open_move_menu`.
- `app_menus`: every menu bar label comes from `locale` (`Key::Menu*`).

### Dates by language

- **struct `dates::DateText`** (pub): names of months and days (Monday first), calendar initials, first weekday, and the patterns of each place dates show. **`DateText::format(time, pattern)`** (private): `strftime` with the language's names for `%A %a %B %b`.
- `config::load`: without a config file, the language is the system's (`sys-locale`).
