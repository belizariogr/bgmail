# TODO — BGMail

> Source of truth for progress. **Keep it up to date** (see rule 8 in
> [`AGENTS.md`](AGENTS.md)). Legend: ✅ done · 🔄 in progress · ⬜ pending.

## Stage 0 — Foundation & Planning
- ✅ Define vision, architecture and scope (`docs/PLANEJAMENTO.md`)
- ✅ Write the rules for agents (`AGENTS.md`)
- ✅ Create this `TODO.md`
- ✅ Set up the Cargo workspace + pinned toolchain (`rust-toolchain.toml`)
- ✅ `.gitignore`
- ✅ DOX hierarchy: root Child DOX Index + `.dox/` mirrors for `crates/`
      (theme, ui, storage, bgmail), `docs/`, `assets/` (+ icons), `.cargo/`
- ✅ DOX full source API catalogs under `.dox/crates/*/src/AGENTS.md` (every
      function/method: purpose + behavior)
- ✅ Rename app crate path/package `rmail` → `bgmail` (`crates/bgmail`); remove
      `crates/rmail`

## Stage 1 — Visual mock (current)
- ✅ `theme` crate: `ThemeColors`, dark theme (VSCode Dark Modern) and light
      (VSCode Light Modern), `ActiveTheme`, toggle + tests
- ✅ `ui` crate: prelude, `Color`, `Label`, `Icon`, `Button`, `IconButton`,
      `ListItem`, `h_flex`/`v_flex` helpers
- ✅ Sample data (`crates/bgmail/src/data.rs`) + tests
- ✅ macOS Mail-style three-column layout (sidebar, list, reader)
- ✅ Unified toolbar laid out like macOS Mail: sidebar toggle (left), mailbox
      title + message count and filter/more over the list, and compose +
      reply/reply-all/forward, archive/trash/junk, move ▾, flag ▾, search box
      over the reader. List title moved out of the list into the toolbar.
- ✅ Sidebar visibility toggle from the toolbar (`show_sidebar` + tests)
- ✅ Resizable columns (draggable dividers): sidebar (min 250px) and message
      list (min 350px) resize via drag handles; the reader keeps a 550px floor,
      and the window enforces a 950px-wide minimum (`WINDOW_MIN_WIDTH`) so the
      docked list + reader can't clip the titlebar window controls. Dragging a
      divider is locked once the reader hits its floor (the `sidebar + list <=
      total - READER_MIN_WIDTH` invariant holds across drags; covered by
      `resize_locks_panels_once_reader_minimum_is_reached`), and the reader's
      toolbar segment is `min_w_0` so it yields width to the (flex-shrink-0)
      window controls instead of pushing the close button off-screen.
      Below a 900px window width the sidebar auto-collapses and, once reopened,
      floats over the content with a dismissable scrim (`sync_layout`/`resize` +
      tests)
- ✅ Collapsible account groups in the sidebar: clicking an account header folds
      its mailbox list with an accordion animation (height grow/shrink + fade,
      fixed duration regardless of item count) and the disclosure chevron rotates
      0↔90° (an SVG served from `ui::Assets`, since font glyphs can't rotate)
      inside a fixed-size box. Per-account `FoldAnim` state + token-guarded
      finalize timer; rows pinned to a fixed height so the height math never snaps
      (`toggle_account`/`clear_fold`/`account_list_visible` + tests). Custom user
      folders supported (`MailboxKind::Custom` + `Mailbox::label`/`custom`), with
      the Work account seeded with five. Webview HTML rebuild memoized
      (`last_webview_sig`) so animation frames don't re-theme the reader.
- ✅ Unified (global) mailboxes pinned to the top of the sidebar above the
      account groups — Inbox, Flagged, Drafts, Sent (`data::GlobalMailbox`,
      localized; new `MailboxFlagged` key). Sidebar selection generalized to a
      `Selection` enum (`Global` | `Mailbox`), defaulting to the unified inbox;
      aggregated counts via `global_unread` (mock: inbox sums every account,
      flagged counts starred). Will fan out across all accounts once the mail
      layer lands.
- ✅ Draggable title bar: the whole top toolbar moves the window (arm on
      mouse-down, start on first move so toolbar buttons still click; double-click
      runs the platform title-bar action). Portable `window_drag` helper —
      `Window::start_window_move` on Linux/Windows, AppKit
      `performWindowDragWithEvent:` on macOS (GPUI 0.2 has no macOS impl)
- ✅ Status bar
- ✅ Real-time light/dark theme switching
- ✅ Zed-style settings in a separate window (General/Accounts/Appearance/
      Notifications): the toolbar gear opens a dedicated `SettingsView` window
      (reused/refocused if already open) instead of replacing the main content;
      theme/language are app globals so changes apply live to both windows
- ✅ First workspace build (`cargo build --workspace`), `cargo clippy` with no
      warnings and `cargo test --workspace` passing; app starts without crashing
- ✅ macOS/Xcode 26: unbundled Metal Toolchain — `xcodebuild -downloadComponent
      MetalToolchain` + `.cargo/config.toml` forcing
      `TOOLCHAINS = "com.apple.dt.toolchain.Metal"` (gpui's build script uses
      `xcrun -sdk macosx metal`, which does not find the stub)
- ✅ Icons as embedded SVGs (no icon font): every `IconName` maps to an SVG under
      `assets/icons/`, embedded in `crates/ui/src/assets.rs` and rendered with
      `gpui::svg()` (tinted by the icon's color). This replaces the FontAwesome
      glyph *font*, whose face/codepoint lookup rendered inconsistently across
      platforms (broke on macOS after a Windows fix). To keep the exact previous
      look, the SVGs are the official FontAwesome 6 Free *Solid* artwork (Star uses
      Regular for the outline variant; icons CC BY 4.0), normalized to a square
      viewBox so every icon shares a consistent footprint. `chevron-right.svg`
      stays a hand-drawn stroke chevron because the sidebar disclosure rotates it.
- ✅ Localization (i18n): `crates/bgmail/src/locale.rs` with `Language`
      (English default + Brazilian Portuguese), a string catalog and an
      `ActiveLanguage` global; UI resolves strings at render time, with a
      language picker in the General settings. English is the default everywhere.
- ✅ Custom `ui::Scrollbar` element (vertical, draggable thumb + track click)
      overlaying the message list and sidebar; translucent thumb colors added to
      the theme. Default arrow cursor over the strip. Auto-hide: shown while
      hovering the strip, dragging, or scrolling (incl. mouse wheel), and hidden
      ~250ms after scrolling stops or when the mouse leaves the strip. Tested via
      pure thumb-geometry + scroll-recency functions. Mock expanded (18 messages,
      5 accounts, long bodies) so the panels overflow.
- ✅ HTML e-mail viewer via **CEF windowless OSR** on all platforms (default
      `cef-osr` feature → GPUI texture; plain text with `--no-default-features`),
      replacing the hand-rolled GPUI renderer. The OS engine handles layout,
      scrolling, text selection and copy natively. The webview is a child of the
      GPUI window, layered over the reader body; a `canvas` element keeps its
      bounds in sync each paint, and it is hidden when the reader isn't on screen.
      `crates/bgmail/src/web_view.rs` owns the platform abstraction (`EmailWebView`,
      no-op on unsupported targets) plus a themed `email_document` builder
      (theme-aware CSS, dark/light `color-scheme`); the reader falls back to a
      plain-text view where no webview backend exists. `Message::body` stays a
      `MessageBody::{Html, Text}` and the mock mixes both. The first mock message
      embeds a real 700×200 PNG (`crates/bgmail/assets/tweezers.png`) as a
      self-contained base64 `data:` URI with explicit `width`/`height`. Tested:
      HTML escaping, color formatting, document assembly (scheme + body),
      dependency-free base64 (RFC 4648 vectors), the data URI shape and the image
      magic bytes (guards against a mislabeled WebP).
- ✅ Rudimentary persisted settings (`crates/bgmail/src/config.rs`): main window
      position + size (the *restored* bounds — while maximized the full-screen
      frame is never persisted), a       `maximized` flag plus the maximized frame (macOS zoom via
      `Window::is_maximized`). On reopen it starts maximized without flicker —
      Windows/Linux open with `WindowBounds::Maximized`; macOS opens *windowed
      directly at the saved maximized frame* (GPUI's zoom is async and animates).
      Dragging the title bar restores to the saved size under the cursor (manual
      `setFrame` on macOS, native elsewhere). Persistence is armed only after the
      window settles, so opening never overwrites the saved layout. Also the two
      resizable column widths (sidebar default 200px, min 150px; list), stored as
      JSON at
      `~/.config/BGMail/config.json` on every platform (fixed path; home resolved
      via `HOME`/`USERPROFILE`, no extra dep). Loaded at startup (clamped to the
      window/column minimums); saved best-effort on a background thread, debounced
      (~500ms, token-guarded) so a live window/column drag only writes once it
      settles. Tested: JSON round-trip, partial/invalid configs falling back to
      defaults, on-disk save/load round-trip and the fixed path shape.
- ✅ **Measure the startup time** with instrumentation (`startup.rs`: monotonic
      milestones logged to stderr in debug builds — `main entered`, `application
      run callback`, `main window opened`, `first ready frame`)
- ✅ Clickable links / external navigation policy for the webview (open in the
      system browser instead of inside the embedded view)
- ✅ Disable the webview's OS Web Inspector (`with_devtools(false)`): wry enables
      devtools by default in debug builds, which added "Inspect Element" to the
      context menu and, once opened, attached an inspector that resized the child
      WKWebView so it overflowed the reader pane. The body now stays sandboxed.
- ✅ Custom in-webview context menus for **images and links**, because WebKit's
      native image menu items can't be wired without subclassing `WKWebView`
      (`willOpenMenu`, Obj-C — disallowed here): "Download Image" never reaches
      the download delegate and exposes no URL (confirmed; Apple/wry limitation).
      An injected content script replaces the context menu for images and links
      (the native menu stays on plain text, so selection/copy still works),
      reading localized labels from `<body data-rm-*>` and colors from the
      document's CSS variables, so they follow the language/theme without
      rebuilding the view. The link menu offers "Open in browser" + "Copy link".
      Actions route over a small namespaced IPC protocol (`H`/`O`/`D`/`C` →
      hover / open / download / copy; `parse_ipc_message`). Foreground-only
      actions (status-bar hover, clipboard via `cx.write_to_clipboard`) are sent
      to GPUI as a `HostEvent` over the channel; open/download run inline:
      - "Open image in browser": http/https/mailto open in the system browser;
        inline `data:` images are base64-decoded to a temp file and handed to the
        OS default viewer (`decode_data_uri`/`extension_for_mime`/`base64_decode`,
        all dependency-free and unit-tested).
      - "Download image": saves straight to `~/Downloads` (no dialog) with a
        non-clobbering ` (n)` name (`downloads_dir`/`unique_download_path`), then
        fires a desktop notification. macOS uses `osascript` (works for the
        unbundled `cargo run` binary, unlike `UNUserNotificationCenter`);
        `applescript_string` safely quotes the text. Windows notification backend
        is still TODO. Localized notification text is shared via `set_notify_text`
        so a live language switch updates it.
      The navigation handler is deliberately left untouched so the initial
      `data:`/`about:` document load isn't intercepted.
- ✅ Suppress the macOS overlay-scrollbar flash in the reader. On a trackpad the
      WKWebView's overlay scrollbars auto-hide and visibly flicker on every
      gesture (incl. the one that pops the context menu); with a plugged-in mouse
      they stay put and don't flicker. The document CSS now styles
      `::-webkit-scrollbar`, which opts WebKit out of overlay scrollbars in favor
      of a themed, always-present bar — matching the steady mouse behavior.
      (The right-click→menu latency itself comes from GPUI and is out of scope.)
- ✅ Sanitize the e-mail HTML before it reaches the web engine (`sanitize_html`
      in `web_view.rs`, applied to `MessageBody::Html`). Uses `lol_html` (a real
      HTML rewriter, not regex, so malformed markup can't smuggle tags through).
      Two passes per element: drop disallowed elements (+content), then neutralize
      XSS-bearing attributes on survivors (`neutralize_attributes`).
      - **Removed elements** (`DISALLOWED_ELEMENTS`): scripts/plugins
        (`script`/`object`/`embed`/`applet`); frames (`iframe`/`frame`/`frameset`
        — our menu script is main-frame-only, so a sub-frame would resurface the
        native "Reload" menu); media (`video`/`audio`/`source`/`track`);
        editable/interactive controls (`input`/`textarea`/`select`/`button`/`form`);
        document/redirect/external-resource heads (`base`/`meta`/`link`); and misc
        scripting surfaces (`canvas`/`dialog`/`portal`). `head`/`title` are kept so
        full-document e-mails don't lose their `<style>`.
      - **`svg` and `math` are removed** (user decision, review round 5): the sanitizer's
        parser and a browser disagree on where they end, so what follows could hide tags.
      - **Attribute neutralization**: every inline event handler (`on*`),
        `contenteditable`, dangerous URL schemes on link/source attrs
        (`javascript:`/`vbscript:`, and non-image `data:` incl. `image/svg+xml` —
        `is_dangerous_url`), and `style` declarations carrying legacy CSS script
        vectors (`expression(`/`-moz-binding`/`behavior:`/`url(javascript:`).
      Everything else — including inline styles, tables and links — is preserved
      verbatim; a rewrite failure drops the body rather than render unsanitized.
- ✅ Remote-content (tracking-pixel) blocking, **user-configurable**. New
      persisted `Config.load_remote_images` (default **off**; `#[serde(default)]`
      keeps old config files loading). When off, `sanitize_html`/`neutralize_attributes`
      strip remote (`http(s)`/protocol-relative — `is_remote_url`) URL attributes
      and `srcset`; inline `data:` images always render. Threaded through
      `email_document(load_remote)` and `RootView.sync_webview` (added to the
      memoization `signature` so toggling rebuilds the doc). A new **Privacy**
      settings section (shield icon) hosts an on/off control wired to the main
      view via a `WeakEntity<RootView>` (`set_load_remote_images` → persist +
      re-render). Sample rich body now embeds one remote `<img>` next to the
      inline one so the toggle is observable. Localized (EN/PT) label + hint.
      CSS `url(...)` (background images, web fonts, `@import`) in inline `style`
      and `<style>` blocks is also neutralized when blocking, via a blunt textual
      pass (`strip_css_urls`, `url(...)` → `url()`) — deliberately not a CSS
      parser. `<link>`/media/iframes are removed outright regardless.
      - A blocked remote `<img>` keeps its URL out-of-band in
        `data-rm-blocked-src` (the `src` is still dropped, so nothing loads) and
        gets a themed dashed placeholder. The content script then (a) mirrors that
        URL into the status bar on hover (reusing the `H` hover IPC) and (b) adds
        a "Show remote image" context-menu item that loads just that one image in
        place (sets `src` from the stashed URL — pure JS, no host round-trip).
        Localized label `CtxShowImage` (EN/PT) via the `data-rm-img-show` attr.
        Blocked placeholders now use the default cursor (no `context-menu` hint).
      - Reader-header privacy affordance: `email_document` returns a
        `RenderedEmail { html, has_remote, blocked_images }` (the sanitizer
        reports whether the message has remote `<img>` and how many are still
        blocked); `RootView` caches `content_has_remote` + `content_blocked_count`.
        On the subject line a compact, fixed-size shield slot (so the header
        height is identical with or without it) shows, when the message has
        remote images and the global setting is off: a **red** `Shield`
        (`Color::Error`, tooltip `BlockedElements` with the live count) that on
        click opens a deferred/anchored dropdown "Unblock all remote content"
        (`UnblockRemote`), or a **green** `ShieldSolid`+`Check` overlay
        (`Color::Success`, check in the background color, tooltip
        `RemoteContentLoaded`) once `blocked_images == 0`.
      - Two unblock paths, both **per message** (never the global setting):
        the dropdown fully unblocks (`unblocked_messages: HashSet<usize>` →
        effective `load_remote`), or the in-body "Show remote image" reveals one
        image at a time. The latter now also posts an `S` IPC →
        `HostEvent::ImageShown(url)`; the host records the URL in
        `shown_images: HashMap<usize, HashSet<String>>` (so it stays shown across
        re-renders — `sanitize`/`neutralize_attributes` take the allowlist) and
        decrements the blocked count. When the user reveals **all** images the
        count reaches zero and the shield turns green on its own. A full-window
        catcher closes the menu on outside click. New `ui::Tooltip` (text)
        component, `IconName::Check`/`ShieldSolid`, `IconSize::XXSmall`, and
        EN/PT keys. Mock body now embeds two remote images so the count is
        observable.
- ✅ Scrollbar fade animation for list/sidebar (currently instant show/hide)
- ✅ Windows titlebar controls for the custom transparent main window, with
      explicit minimize/maximize/close actions. The buttons occlude the draggable
      toolbar hitbox, so window dragging still works without changing the macOS
      traffic-light layout
- ✅ Linux client-side decorations (Zed-style): request
      `WindowDecorations::Client`, draw caption buttons in the toolbar, and wrap
      the main UI with shadow/resize chrome when the compositor grants CSD.
      Caption buttons use an Adwaita-like circular GTK style and follow the desktop
      `button-layout` (`gsettings org.gnome.desktop.wm.preferences button-layout`)
      plus compositor `WindowControls`, so GNOME's default close-only titlebar hides
      minimize/maximize; left/right placement from the layout string is respected.
- ✅ CEF OSR browser lifecycle: a single windowless browser per main window;
      message switches only `load_url` (`set_html`). Create counter + `Drop` close
      the host; `sync_webview` retries without spawning IPC tasks when CEF is not
      ready yet.
- ✅ HTML reader via **CEF windowless off-screen rendering** on Windows, Linux and
      macOS, on by default via the `cef-osr` feature (`linux-webview` remains an
      alias). Chromium renders each body to an off-screen BGRA buffer that GPUI
      composites as a `RenderImage` (`COMPOSITES_IN_GPUI = true` everywhere; the
      reader drives `paint` + pointer/keyboard forwarding). `crates/bgmail/src/cef_osr.rs`
      owns the CEF integration (handlers, external message pump, console→IPC).
      The former `wry` child webviews (WKWebView / WebView2) are removed.
      Scroll path tuned for soft OSR: disable Chromium smooth-scrolling (full-buffer
      paints per tick), coalesce trackpad wheel deltas per GPUI frame, reuse the
      BGRA staging buffer across `on_paint`, and keep a short redraw warm loop via
      `Context::notify` so late CEF paints are not dropped. On window resize, a
      stale buffer is drawn at its native pixel size (top-left) instead of being
      stretched into the new bounds, and CEF is `was_resized`/`invalidate`d until a
      matching frame arrives. After focus loss, Chromium would throttle the OSR
      browser and the next message switch could stall >2s: disable background
      timer/renderer throttling, keep a persistent ~8ms CEF message-loop tick
      while the webview exists (GPUI often stops painting when inactive), and wake
      on `LoadHandler::on_load_end` / window activate (`was_hidden(0)`, `set_focus`,
      `invalidate`).
      GTK/XWayland preference and `BGMAIL_NATIVE_WAYLAND` are gone. Disable with
      `--no-default-features`.
      - ⬜ Follow-ups: zero-copy GPU texture import (CEF `accelerated_osr`/DMA-BUF),
        desktop notification backend for image downloads, and production sandbox
        (currently `no_sandbox` for dev). Keyboard + cursor for OSR are wired
        (`send_key_event`, `on_cursor_change`, reader focus, Ctrl/Cmd+C via IPC).
        Context-menu actions (Copy / Show remote image) run on `mousedown`; the
        host only dismisses the menu for clicks *outside* the reader (OSR clicks
        are forwarded into CEF, so an early `__rmCloseMenu` raced the item handler).
        Blocked-image menu checks `data-rm-blocked-src` before `img.src` (empty
        `src` still yields a truthy resolved URL against the `data:` document).
- ✅ Fix Windows WebView2 text compositing in the reader by giving the native
      child webview an explicit opaque background that matches the e-mail document
- ✅ Work around Windows WebView2 GPU/DirectComposition transparency failures:
      preserve wry's default browser args and add Microsoft's recommended GPU
      flags for cases where content is interactive but text/page pixels are not
      visible
- ✅ Avoid creating the Windows WebView2 reader hidden: initialize it as a tiny
      visible child surface, then move it to the measured GPUI canvas bounds on
      first paint, avoiding known WebView2 hidden-initialization blank renders
- ✅ Disable GPUI DirectComposition on Windows before platform initialization
      (`GPUI_DISABLE_DIRECT_COMPOSITION=1`) because its `WS_EX_NOREDIRECTIONBITMAP`
      window path does not compose reliably with WebView2's child HWND
- ✅ Fix the Windows maximized-open regression caused by disabling
      DirectComposition: the maximize-on-open is applied asynchronously
      (`ShowWindowAsync(SW_MAXIMIZE)`) and the `WM_SIZE` that grows GPUI's cached
      viewport can be dropped during the busy open sequence, so the UI laid out
      against the small base viewport while the window was already maximized
      (content too small, empty space until a manual resize). Hold the UI behind a
      plain background (`RootView::content_ready`) until the window settles, and
      poll on open re-posting `WM_SIZE` (`window_drag::nudge_window_resize`)
      whenever GPUI's viewport is stale, so it re-reads the real size without
      un-maximizing
- ✅ Remove the open flicker: cloak the window on open so the first paint (and, on
      Windows, the asynchronous maximize) happens off-screen, then reveal it after a
      short settle delay — the window appears already laid out and fully rendered,
      with no restore→maximize or paint-in flash. Windows creates it hidden
      (`show: false`) and uses DWM cloaking; macOS uses the window's `alphaValue`
      (`window_drag::set_window_cloaked`)
- ⬜ Verify the WebView2 GPU workaround visually on the affected Windows host
      after fully restarting the app process
- ⬜ UI tests with `gpui::TestAppContext` (after stabilizing the mock)
- ✅ Functional search field (filters the mock list)
- ✅ Fix main-window search focus on first click so the text input accepts typing
      immediately on Windows
- ✅ Refine text-input caret metrics in the search field (2px width, 4px vertical padding)
- ✅ Debounce the search filter by 150ms after typing
- ✅ Search clear micro-button inside the expanded field (with text on wide toolbar;
      always visible when compact search is force-expanded; clears and collapses)
- ✅ E-mail composition screen/panel (mock): toolbar compose button opens a
      dedicated `ComposeView` window (reused/refocused if already open) with Send,
      Attach and Discard actions (FontAwesome SVG icons), header fields
      (From/To/Cc/Bcc/Subject) and a body placeholder; Cc/Bcc toggle and From
      account cycling are interactive mocks; compose window position/size persist
      in `config.json` (default 790×720, centered on first open)
## Stage 2 — Domain layer
- ✅ `mail_core` crate: addresses, flags, folder roles (special-use + names,
      IMAP UTF-7), MIME parse/build (`mail-parser`/`mail-builder`),
      reply/forward, threading keys, remote traits (`MailRemote`/`MailSender`)
      + in-memory `FakeRemote`/`FakeSender` (feature `fake`)
- ✅ `storage` schema v2: remote folders/UIDs (`message_locations`), raw
      bodies (BLOB), attachments, pending server ops, outbox, FTS5 trigram
      search, WAL; v1 databases migrate in place (accounts become `local`)
- ✅ `ui::TextArea`: multi-line editor (soft wrap, selection, undo/redo, IME)
      for the compose body; `TextInput`/`TextArea` emit `Changed`
- ⬜ GPUI `TestAppContext` tests for `TextArea`'s element code (needs gpui
      `test-support`)
- ✅ `storage` crate: SQLite persistence (`accounts`, `folders`, `messages` with
      `plain_text` + `raw_content`, `folders_csv` multi-folder membership,
      accent-insensitive `search_text` + tests)
- ✅ Seed visual mock into `~/.config/BGMail/mail.db` on first open
      (`db_seed` + `storage::seed_if_empty`)
- ✅ `RootView` wired to SQLite: folder selection, global mailboxes, list
      preview from plain text, reader from raw HTML/text, search mode
      ("Searching" / "Buscando") across all accounts
- ✅ Synchronization state machine (`mail_sync`): per-account worker + IDLE
      threads, pure planner (folder mapping, UIDVALIDITY reset, windowed
      header fetch, CONDSTORE flag refresh), optimistic actions + server-op
      queue, outbox (send then APPEND to Sent unless Gmail), body prefetch,
      `cid:` images inlined, orphan purge; tested against `FakeRemote`

## Stage 3 — Connectivity
- ✅ `protocols` crate: IMAP (`imap` 3.0-alpha + raw commands parsed with
      `imap-proto`: X-GM-*, COPYUID, HIGHESTMODSEQ), STARTTLS/TLS on one
      rustls 0.23 + platform verifier, SMTP (`lettre` transport), IDLE with
      prompt cancellation; GreenMail + Dovecot integration tests
      (`tests/greenmail.sh`, env-gated)
- ✅ Gmail via OAuth2 (PKCE loopback, refresh, id_token e-mail) + XOAUTH2 on
      IMAP/SMTP; client id from `BGMAIL_GOOGLE_CLIENT_ID`/`_SECRET` (GitHub secrets
      in release builds, gitignored `.env` locally, picked up on first creation)
- ✅ Validate Google sign-in with a real account (client configured)
- ✅ Provider presets (Gmail, Outlook, Yahoo, iCloud, Fastmail, UOL, …) +
      Mozilla autoconfig/ISPDB + guess
- ✅ ~~`accounts` crate~~ dropped (decision above); keychain via GPUI
- ✅ POP3, Microsoft OAuth and rotated refresh tokens: see Stage 4b
- ✅ First-run setup in the main window (`onboarding`): welcome, theme cards with
      a mini preview, account (the Settings form embedded), conclusion with an
      opt-in "default mail app" switch. Shown only to a profile with no account
      that never finished it. The theme choice is now persisted
      (`Config::light_theme`, also from Settings).
- ✅ Sent mail can only be deleted: Archive, Junk, Move and dragging are blocked
      for it (`commands::message_only_in_sent`, `selection_movable`).
- ✅ Zoom of the whole app with Ctrl/Cmd `+`/`-`/`0` in every window, persisted
      (`app_zoom`, content scale patched into `vendor/gpui`).
- ✅ The reader's page zoom (Ctrl/Cmd + wheel) belongs to each message: the next one
      opens at 100%, and coming back finds the zoom it was left at (for the session, in
      `reader_zooms`). While it isn't 100%, a small magnifier button (+ above 100%, − below) at the end of the subject row says so; clicking it opens
      a popover with the level, −, + and Reset.
- ✅ Each mailbox remembers its selected messages for the session.
- ✅ Deleting the open message (or a multiple selection) opens the next row, or the
      previous one after the last, as in Thunderbird. Archive, Junk and Move still
      leave nothing open.
- ✅ A click on the empty space of the message list keeps the selection.
- ✅ The UI language persists, with a picker on the first-run welcome step.
- ✅ Whole-project adversarial review, round 1: folder membership by exact match
      (`instr`, commas encoded, schema v6), literal short searches, Reply-To and
      partial To/Cc without a body, `//host` links, emptied multiple selection,
      guarded compose (replace, close, quit), chosen column widths kept across
      zoom, escaped notification bodies on markup servers, live placeholders and
      settings title, handoff files out of Linux's shared temp directory.
- ✅ One BGMail per profile: a later launch activates the running window and exits
      (`instance::lock_profile`), since two processes undid each other's Moves.
- ✅ "Open" refuses attachments that can run code; Save still works.
- ✅ Review round 2: a Content-ID alone no longer hides an attachment (rows stored
      before keep `inline`); `\All` over a label named Archive and shallow folder
      names over nested ones in the role mapping; temporary `NO` to LOGIN retries;
      transparent mail text stays hidden on dark pages; bulk actions off the UI
      thread; a forward waits for the body.
- ✅ Archive with Gmail labels only leaves the Inbox.
- ✅ A message still being retried shows in the unsent panel, with Edit and Discard.
- ✅ Review round 3: Archive leaves Spam on labeled accounts, compose-busy check before
      stopping a retry, no retry of a message being edited, search no longer held to
      its starting folder's rules, whole-token `cid:` match.
- ✅ Messages stuck in the queue for 5 minutes show in the unsent panel, whatever the
      cause; retries stop at 3 days of age, counted from creation or the last Retry.
- ✅ Review round 4: an SVG in a message can't read local files (a device could freeze
      the app); a doctype with markup can't move the print page's CSP; `math` and
      `template` dropped and attributes judged decoded in the sanitizer; an image too
      big to embed stays an attachment; rich-text edits follow the real range.
- ✅ Discovery ignores servers without encryption, so the login test never sends a
      password in clear (user decision); no encryption stays a manual choice.
- ✅ Review round 5: replacing a whole line keeps the next one's style; forwards carry
      what the reader lists; `noscript` dropped; backoff grows when a server fails right
      after login; Sent syncs after sending; a pending attachment read counts as an
      edit; dragging a row no longer scans the list.
- ✅ Review round 6: every body part of a message counts, not only the first of each
      type; text attachments keep their bytes and charset; a press that moved a little
      still clicks its row; a quoted name with a comma stays one recipient, and the
      exact address comes first among suggestions; a secret shared with another
      account survives a removal; a search can't return to a removed account's folder.
- ✅ Review round 7: a charset that isn't a plain token doesn't go back into a forward;
      an attached `.eml` is that message rather than the one around it; other renderings
      of a body aren't attachments; ids lose what a header can't carry; `mailto:` keeps
      a quoted name next to an invalid address.
- ✅ Review round 8: ids keep their spaces, losing only control characters; only known
      renderings leave the attachments; MIME types kept as plain tokens; text after an
      unclosed `<head>` and a literal `<` survive `html_to_text`; a long name can't hide
      `.exe` from `runs_code`; replies keep runs of spaces and the thread's root.
- ✅ A certificate on a loopback address isn't validated, so Proton Bridge's preset works
      (user decision). Confirm it with a real Bridge: only tested against a local server.
- ✅ Review round 9: a message the client can't parse no longer stops a folder's sync;
      `html_to_text` is linear; the database is private to its user; the delete shortcut
      leaves text fields and other windows alone; borders aren't backgrounds for the
      contrast pass, and bullets are adapted; compose's accounts stay current; a click
      forgets a pending style; a comma stays inside typed quotes; the find bar keeps its
      place; an abandoned build clears its crash marker.
- ⬜ Search text of mail stored before round 9 keeps its line breaks: phrases across a
      line break are only found in newer mail (rebuilding needs a background pass).
- ✅ A folder gets a system role by name only at the top, under `INBOX` or under Gmail's
      own folder; an action with no folder to go to says so (user decisions).
- ✅ Review round 10: an unreadable last message no longer leaves the account offline;
      a hostile font can't multiply in memory; other shortcuts on messages only act from
      the main window; discovery keeps its login; IME selection stays inside the text;
      pasting cleans line breaks; single-line fields scroll and clip; `EHLO` doesn't
      send the machine's name, as Thunderbird (decided from its behavior).
- ✅ Review round 14: resizing across `@media` no longer rounds freed hoisted boxes; a body of
  repeated `cid:` no longer copies itself per marker during sync; the parser also budgets comments,
  text (4 MiB), attributes (64 MiB) and depth, so large HTML text opens clipped as text; custom
  properties can't carry layout through a hover; 30k style spans per inline context; forced layouts
  are limited by node visits; `lol_html` 3.0.1 stops the quadratic unmatched end tags, and a scan
  refuses over 500k tags or 1024 attributes in one, also when printing; a frame past 512 MiB of
  pixels leaves the rest out instead of remaking textures; the sync thread has 16 MiB of stack; a
  hostile `COPYUID` isn't expanded.
- ✅ Review round 19 (146000 render seeds with no panic, 671000 on the sanitizer with no violation):
  huge curves aren't recorded, as flattening one froze the window (80 bytes of dashed corner under
  `scale(1e16)`: 10 s); parts declaring boundaries they never use stay linear (3.2 MB: 51 s, now
  0.1 s during sync), and boundaries over 256 bytes are ignored; GPUI's `BoundsTree` balances by
  rotation, which also removes its recursion over a list; anonymous table rows have no color, as
  a first cell's filled the whole row; a `<tr style=display:contents>` is a row of its own; `form`
  and `button` become `div` and `span`, so what they hide stays hidden. Round 18's fixes for ties
  and for `form` were incomplete.
- ✅ Review round 20 (202000 render seeds with no panic, 690000 on the sanitizer with no violation):
  a first layout past 2 s on the UI thread or 30 s in the background opens as text, a last resort for
  what no limit caught. Grid tracks stop on rounding (297 bytes took 3 s). `content` and
  markers share 256 KB per pass (61 KB took over 8 GB). Curves cost their segments, as 112 KB of round
  borders made 7.5 GB of triangles. `BoundsTree` rotates with slack, as at every level it slowed
  grids down. `form` and `button` are written out by hand, as renaming also renamed the parent's end
  tag. Rows of `contents` in separate groups stay apart. Searches stop at 1024 characters, and only 2
  MiB of a body is indexed (128 MB took 21 s during sync). A damaged `mail.db` is kept aside instead
  of aborting at every start. Long names fit 240 bytes. A multipart read no further is text in
  the body. Past 8 failed boundaries it stops searching. Bad percent escapes stay as written.
- ✅ Review round 21 (179000 render seeds, one panic, no sanitizer violation): `<p bgcolor="#日">` no
  longer aborts; sibling selectors walk once per pass, with a budget, as 24 KB of `x~p` took 16 s
  before layout could give up; inline padding saturates (77 bytes made 1.4 GB of corners), and a
  first recording is under the deadline; a damaged database that fails on first load is replaced
  too, keeping `accounts` and `outbox`; a nested multipart without its boundary is the body if none
  was found.
- ✅ Review round 22 (110000 render seeds with no HTML panic, no sanitizer violation): web fonts only
  load from `fonts.gstatic.com`, as a changed byte in a font aborted the app and another filled 3.8 GB;
  decided from Gmail dropping `@font-face` and Thunderbird sanitizing fonts, which isn't available
  here. Floats in tables no longer double per level (801 bytes: 11 s on resizing). Painters stop when
  the budget is out. At most 64 font families per style. CSS animations are off, as nothing runs
  their clock and they redid styles each pass. A subject that isn't text shows a replacement character
  instead of losing the database, and recovery copies the columns both versions have.
- ✅ Review round 23 (140000 render seeds with no panic, no sanitizer violation; the first checked
  against Chromium): undid round 20's 1000-track grid limit, which piled up rows of long tables, and
  round 22's lost float height in cells (results that place floats aren't cached). Dotted borders are
  quads: 500 rows went from 884 ms to 13 ms per frame, and 20000 px from 5 s. Captions span the table.
  Text past a cell's fixed height can be reached. Stopping animations is only paid for where they
  can be.
- Lesson of rounds 20 to 23: limits added against hostile mail broke legitimate mail, and only a
  comparison against Chromium found it. A new limit needs a legitimate case just past it, checked
  against a browser; the corpus should grow long tables, tall floats in cells, captions.
- ✅ Review round 24 (161643 render seeds and 376001 sanitizer ones clean; fidelity against Chromium
  over the template corpus and hand-written legitimate documents): legacy colors follow the standard (`#fff` drew almost black, since
  `#rgb` wasn't expanded), and `bgcolor` and `background` reach only what takes them in a browser.
  `background` and `bordercolor` now work, and a long message draws its local background images on
  the first recording. Tables: percentages widen one without a width; a cell's `min-width` and
  `max-width` bound its column's ask; captions wrap and come first; text directly in `display:table`
  keeps its row (a call-to-action lost its label). A long log keeps its line breaks up to 64000.
- ⬜ Known limits of round 24. `display:table-cell` runs outside a table don't sit together.
  A closed `<details>` measures taller than in a browser. An `inline-block` around a float and a float
  in a fixed-height `div` in a cell measure wrong. `text-overflow:ellipsis` only clips. `<body
  bgcolor>` and `<body background>` lose to the reader's own page color (author-level CSS). A tile
  of 2 px or more past 64000 per frame loses later rows. `<br>` past 64000 stops breaking. A selector
  like `h2~p` or `tr:first-child~tr` past the sibling budget (12000 `<p>`, 9000 rows) opens as text.
- ⬜ Known limits of round 22. Layouts after the first have no deadline: a cost that only shows on
  resizing or clicking isn't stopped. Giving up there needs a last good frame kept, and a switch to
  text from `HtmlView`, not done. An animation's final state doesn't show, as none runs. Recording has
  no deadline, only its budget. Recovery of a damaged database doesn't work from a directory whose
  name isn't UTF-8. Icon fonts that aren't Google's show as missing glyphs.
- ⬜ Known limits of round 23. Over 10000 rows pile up. `caption-side` isn't in this Stylo, so captions
  are always on top, inside the table's border and background. `body` with 1750 dotted rows passes the
  budget, and later ones lose their dots.
- ⬜ Known limits of round 21. A database locked by another program, a full disk or no permission
  aborts with only a message on stderr (should be a dialog). `bgcolor` doesn't follow the standard's
  legacy parsing: `#FFFFF` is ignored instead of read as `#FFFFF0`. Past their budget, sibling selectors
  don't match, so such a message may lose styles when resized. 2800 big dotted round boxes pass the
  path budget, and the last ones lose their borders.
- ⬜ A panic while rendering aborts, and a message opens as text only at the next start. Unwinding with
  `catch_unwind` around the document would make it text at once, but reverses a past decision (`panic
  = "abort"`, above), so it's left to the owner.
- ⬜ Known limits of round 20. The deadline only covers a first layout: later ones (resizing, hover)
  and painting aren't bound by time. A message opening as text on a very loaded machine is possible
  at the 2 s limit. `<button><div hidden>x</button><p>` still hides what follows, as `</span>` doesn't
  close a block. A replaced `mail.db` starts empty, including accounts, as `.corrupt` stays beside it.
- ⬜ Known limits of round 19. `form{display:none}` no longer matches, as the tag is a `section`. An
  image with both `style` and a stray `=` attribute loses the tag once allowed.
- ✅ Review round 18 (75000 render seeds, one panic; 1.2 M seeds on the sanitizer against the real tree
  builder, no real violation): a group no longer clears its cells' construction damage, which kept
  a stale inline layout and aborted, and `<tr style=display:contents>` keeps its text and place.
  `mail-parser` is vendored, with continuations in linear time on every path, which removes the scan
  of the raw message that kept being evaded. GPUI's `BoundsTree` balances identical bounds: stacked
  boxes went from 7.7 s to 15 ms per frame, and tiles under a pixel stretch (20 s to under 1 ms). A
  stray `=` no longer drops a tag that isn't rewritten, nor its content. `form` and `button` keep
  what they hold, decided from Gmail and Thunderbird showing forms (caniemail); controls still don't
  exist. Media types are read as browsers read them. Ids over 900 bytes stay out of replies.
- ✅ Review round 17 (159000 render seeds with no panic, 4.3 M on the sanitizer): the sanitizer's output
  is read back with the parser's tokenizer, and what still has active content becomes text; a tag
  with `=` starting a later attribute goes; a tag left open at the end is closed before checking;
  quotes remove doctypes by the tokenizer, and keep a body after an unclosed `<head>`; print adds
  `form-action` and `base-uri`. Form controls no longer exist in any document (user decision). What
  isn't a row or cell in a table gets an anonymous row and cell, so `tbody{display:block}` in a media
  query no longer blanks a message, and a media query changing result rebuilds every box once.
  RFC 2231 limits only touch those headers, so a body keeps its `2*3=6`. End tags are read as the
  tokenizer reads them. Repeated backgrounds start where the window is. `vertical-align` lays out
  again, and nested inlines keep `::before`/`::after`.
- ⬜ Known limits of round 17. Links in print and in a sent quote only refuse `javascript`, `vbscript`
  and `data` (`file:` and the like remain, needing a click). `strip_css_urls` is textual: `url&#40;`
  and `\\75rl(` survive it, and only `Resources` and print's CSP stop the fetch. A caption sits in the
  first column instead of spanning; text directly in `display:table` is lost. Resizing with no
  `@media` can lose a word (`<label style="transform:scale(2)">`, cause unproven).
- ✅ Review round 16 (590000 fuzz seeds, one panic, one abort): text the tokenizer kept as `<` is
  written back as `&lt;`, since `<<script></script>script>` came out of the sanitizer as `<script>`
  (it predates this review), and a tag over 1024 attributes goes with its content; a property test
  reads the sanitizer's output back with the parser's tokenizer. The tag scan no longer follows
  tokenizers: it counts everything that could be a tag, and the words of end tags. A label's
  click reaches its control once. A box that becomes a leaf clears its hoisted list, and one back
  in flow forgets its containing block, so text no longer vanishes after a width crosses `@media`.
  `line-height` saturates. Image tiles only draw what shows, up to 64000 per frame. Layout budgets
  count text, not visits alone. Over 4096 RFC 2231 continuations aren't joined. NUL stays out of
  search. Round 15's `window.drop_image` is gone: it aborted on a texture with uploads pending.
- ⬜ Known limits of round 16. Textures of past messages stay in GPUI's sprite atlas until the
  window closes: `window.drop_image` destroys one with uploads pending, and freeing them safely
  takes a sync point in all three atlases, of which only Blade can be tested here. Tiles past 64000
  in a frame aren't drawn (a 1x1 tile on a very large box). `display:contents` on a `<td>` loses its
  text. `tr{display:block}` stacks its cells (a browser keeps them side by side).
- ⬜ Known limits of round 14, by the rule below. Forwarding puts the whole body in the editor, which
  shapes every line (over 2 MiB should forward as `message/rfc822`, as Thunderbird). Text with
  negative spacing past its own width isn't drawn. `store_body` of 200 MB holds the write lock
  10 s, and another connection can fail with `database is locked`. `References` has no cap (1.1 MB
  replying to 50000). A hostile server: an IMAP line or `FETCH` is unbounded (6.7 GB in 3 s), and
  `BODYSTRUCTURE` parses recursively (16 MiB of stack covers what servers relay).
- Renderer rule from round 14: a panic or abort, and any cost during sync, is always fixed. Cost in
  the renderer is fixed above 2 s on the UI thread for messages under 256 KB, or 30 s and 2 GB in
  the background; below that it is recorded here with its number. The same goes for cost on the
  UI thread outside the renderer. A hostile server is recorded unless the fix is a few lines. The
  review stops after two rounds in a row with no panic in at least 100000 fuzz seeds, nothing over
  these limits and no regression from the round before.
- ✅ Review round 15 (211000 fuzz seeds, one panic): a hidden box no longer runs the layout it had
  when shown; radii saturate, so 2 KB of huge dotted decorations no longer freeze the window for
  minutes; `<html a0><html a1>...` is bounded; the tag scan follows the tokenizer's quotes and
  counts end tags, and the sanitizer drops tags over 1024 attributes; off-screen images use no
  frame pixels, so long newsletters keep their last images; `repair_stale_previews` runs once per account (it rewrote matching messages at every
  start); forwarding parses once, and replying to many addresses is linear; a fetched header block
  is cut at 1 MiB; `NUL.tar.gz` is a device name for saving.
- ✅ Review round 13: nested `message/rfc822` no longer overflow the sync thread's stack on
  every start; a table's `calc()` no longer reads freed styles; rules on `:hover` and other
  states keep only paint properties (from Gmail, which keeps hover for colors), so the pointer
  can't create or free a box; walks up tolerate freed boxes; 60k style spans per inline context,
  and a long word of many styles records in linear time; parsing stops at 500k nodes, and a scan
  refuses over 16k open tags before sanitizing; nested inline tables have a layout budget; the
  display list also charges gradient stops, shadows and layers, with a 2 M budget; images upload
  in halved sizes up to 8192 px, gradients only when visible, with a 512 MiB pixel cache; WOFF1
  and per-document font limits; `space` tiles limited; documents build on an 8 MiB stack; plain
  text shows up to 2 MiB with a notice and builds in the background; MIME parsing is linear in
  parts and references.
- ⬜ Parsing a reply's original (`reply_to_selected`) and sanitizing its quote still run on the
  UI thread; both are linear now, but a large message delays the window.
- ⬜ Rendering in a child process would contain every renderer failure (panic, memory, hang),
  at the cost of IPC for hover, selection, find and zoom, and of moving fonts and pixels across
  processes on three platforms. Build it if a review finds a panic of a new class, or a hang over
  10 s on the UI thread under 256 KB that no generic budget can cover. Try first a non-incremental
  layout pass on transitions (`mark_all_damaged` when a width crosses `@media`, on zoom and on
  `<details>`), as most panics so far came from stale state after rebuilding boxes.
- ✅ Review round 12 (hostile HTML, measured under a memory cap): a 113-byte GIF no longer
  allocates the canvas it declares (decoder limits, 256 MiB per image, 2 GiB per document);
  dotted/dashed borders and text decorations are bounded per line and per document, drawn
  solid past that; `colspan`, `<col span>`, columns and rows are limited, and their `u16`
  sums no longer wrap; lengths saturate at `nscoord_MAX`, so Parley's assert can't trip;
  `display:contents` pseudos of tables, replaced elements styled as tables, boxes freed by
  `:hover` and selections older than their text no longer panic. `try_parse` refuses over
  2 M tags or 2 M cells added by spans (`TooComplex`). The crash guard now stays armed
  while a message shows (a kill makes it open once as text), and reply quotes have their
  own guard and text fallback.
- ✅ Review round 11: `@import url()` and an `<img src>` that doesn't parse no longer abort
      the app; imports have a total budget; an image arriving between timer and paint
      is drawn; Close from the main window leaves compose alone; a menu over a
      scrollbar's track gets its click.
- ✅ A body over 256 MB, attachments apart, is rejected, received or sent (user decision).
- ✅ A search gives the mailbox's selection back; a complete typed address beats the
      suggestion on Enter and Tab; the Sent copy records the Bcc (user decisions).
- ✅ Inline `svg` and `math` removed from mail, in passes before the sanitizer (user
      decision), which closes the mXSS through foreign content.
- ✅ Remote images can't reach this machine or link-local addresses, resolved by IP;
      private ranges stay reachable for intranet images (user decision).
- ✅ A lost sign-in asks the user, as Thunderbird does (`sign_in_alert`): a refusal is
      tried again after 5 s and, refused again (or with nothing in the keychain), Settings ▸
      Accounts opens on the account's reconnect panel (why, its servers, the server's reply),
      which takes the new password or signs in again in the browser, with Try again and
      Later; one account at a time. The account's sidebar header and the status bar show it
      in red until fixed and open the panel instead of a plain reconnect; passing refusals
      stay "Offline". Settings ▸ Accounts offers "Sign in again"
      / "Update password" only while the sign-in isn't known to work.
- ⬜ An SMTP refusal while sending (`SendError` on `Auth`) is still retried as transient and
      only shows as unsent mail: tie it to the same panel once the outbox reports it.

## Stage 4 — Client features (see scope in PLANEJAMENTO.md §6)
- ✅ Read / mark read-unread (opening marks read on the server; toggle via
      toolbar, menu, palette, Cmd/Ctrl+Shift+U · Ctrl+Shift+M)
- ✅ Compose / reply / reply all / forward (real fields, From picker,
      `ui::TextArea` body, quoting, forwarded attachments, address validation)
- ✅ Send (SMTP + Gmail XOAUTH2) through the outbox; copy APPENDed to Sent
      unless the server files it (Gmail)
- ✅ Mail list and reader round (user list, 2026-11-02): Ctrl/Cmd+K palette;
      `com.bgmail.main|settings|newmail` window classes; word/field selection on
      repeated clicks in `TextInput`; multiple selection (Ctrl/Cmd/Shift, Shift+
      arrows, Ctrl/Cmd+A) with the message on a stack of sheets, as in macOS Mail, and bulk Delete/Archive/Junk; row
      actions centered at the right, icon-sized, only the subject giving way;
      working Archive on Gmail, Move menu and list filter; Get mail moved above
      the list; star icon and "Starred"/"Com estrela"; no badge on Trash; always
      formatted; always-visible reader scrollbars; `[Gmail]/Rascunhos` as Drafts;
      replies with Gmail's markup; readable previews and quotes (HTML in the
      text part, all named entities; stored previews repaired on worker start);
      opaque selection over white pages; web fonts registered per file
      (messages no longer turn italic).
- ✅ Bulk star, read/unread and move; bulk restore and confirmed permanent
      deletion in the Trash
- ✅ Default mail app: Settings ▸ General (status + "Make default"), `mailto:` links
      open a prefilled compose window, later launches hand links to the running one
- ⬜ Confirm the default mail app on macOS and Windows (only Linux was exercised)
- ✅ Account name and sender name, both editable; contact catalog filled from mail; recipient fields with
      cards and suggestions
- ✅ Drag messages from the list onto a folder, past 50 px or out of the list
- ✅ Text fixed for a white page stays readable on a dark page
- ✅ Text in collapsed-border tables keeps its color on a dark page: zero-width cell
      edges aren't painted, and the contrast pass closes each subpath of a shape
      before asking whether it covers the text (open subpaths chained into a box)
- ✅ Delete Permanently is red in its confirmation (and in Empty Trash/Junk's):
      `ui::prompt::DESTRUCTIVE` + `ButtonStyle::Danger` in the themed dialog (Linux);
      macOS shows its critical (data loss) alert
- ⬜ Native dialogs keep their buttons' color: macOS could mark the button with
      `hasDestructiveAction` (vendored GPUI, macOS 11+); Windows' TaskDialog can't
- ⬜ Other confirmations that lose data (remove account, discard unsent, delete
      folder) still ask at `Warning` and pass Cancel as a plain string (Escape on
      macOS only finds an English "Cancel")
- ⬜ Selection on a dark page is still translucent, so a translucent window
      shows the desktop through it
- ✅ Replies quote the original's formatted HTML (images embedded with `cid:` are
      left out)
- ⬜ Editing the quote in the reply composer (it can be left out, not edited)
- ⬜ Confirm on a real account: Archive, Move, Drafts folder, a sent reply
- ✅ Large HTML bodies (from 256 KB) build on a background thread; texture upload
      of their images on first paint still happens on the UI thread
- ✅ Reply composer as in Gmail: quote out of the editor, behind a `⋯` button,
      rendered with its formatting
- ✅ HTML composing: formatting bar in the compose window (font, size, B/I/U, color,
      alignment, lists, indent, undo/redo)
- ⬜ Text size within a line (per paragraph today: GPUI shapes a line at one size);
      pasting with formatting; editing an unsent message loses its formatting
- ✅ Images in the editor (Insert image: PNG/JPEG/GIF on their own line, sent as
      `cid:` parts of a `multipart/related`) and web/e-mail addresses linked as Gmail
      does while typing
- ⬜ Images inside a line of text (they go on a line of their own)
- ✅ Drafts (save/resume; see Stage 4b)
- ✅ Signatures, as in Gmail: a catalog in Settings ▸ Signatures (name + the compose
      editor, with formatting, images and links; saved 400 ms after the last edit),
      per account one for new mail and one for replies/forwards ("Signature
      defaults"), inserted in the editor after a blank line and before the quote
      (above the forwarded message), without the `-- ` line; changing From swaps it,
      a toolbar menu changes or removes it. Schema v10 (`signatures`,
      `accounts.signature_new/_reply`)
- ✅ Signatures: import an HTML signature made elsewhere (a file, or pasted HTML, as
      Thunderbird's "Use HTML"); today one is written in the editor
- ✅ Signatures save off the UI thread (a background writer of the latest edit of
      each; written at once when the settings close or the app quits) and are read
      once per session (a cache kept current by every change)
- ✅ Set `\\Answered` on the original after a reply is sent
- ✅ Move / delete / archive / junk, reflected on the server (optimistic
      local change + queued op, MOVE or COPY/EXPUNGE)
- ✅ Star / flag (`\\Flagged` on the server + `sys:flagged` folder)
- ✅ Command palette (Ctrl/Cmd+Shift+P) with contextual message commands — in-window
      GPUI overlay (no `WindowKind::PopUp`; OSR composites under it on all platforms)
- ✅ macOS menu bar (File/Edit/View/Message; unavailable actions omitted on GPUI 0.2)
- ✅ Attachments: reader chips (Open / Save As… / Save to Downloads,
      sanitized private temp files), attach in compose (picker, drag & drop,
      25 MB cap), `cid:` images inlined
- ✅ Search: local FTS5 trigram over every synced message (accent-insensitive)
- ✅ Server-side search for mail outside the sync window (IMAP SEARCH)
- ✅ Accounts: welcome screen, Settings ▸ Accounts (presets, autoconfig,
      manual servers, connection test, Google sign-in, update password,
      remove), secrets in the platform keychain
- ✅ Status bar sync state (Updating… / Updated at / Offline / sign-in
      failed), message list virtualized (`uniform_list`), keyboard navigation
- ✅ Validated end to end: `mail_sync/tests/greenmail_e2e.rs` (engine +
      real IMAP/SMTP + SQLite) and the running app against GreenMail (add
      account in the UI, read, reply, trash, IDLE notification, attachment,
      search, remove account)
- ✅ Unsent mail panel in the status bar (Retry / Edit / Discard): outbox
      state machine `queued → sending → append_pending` with `failed` /
      `maybe_sent` waiting for the user; an edit replaces its original
      atomically, so both never go out
- ✅ Two independent reviews of the engine, UI and packaging, all confirmed
      findings fixed (stale UIDs after UIDVALIDITY, EXPUNGE sparing other
      clients' `\Deleted`, 4xx back-off, duplicate sends, op/UI races, lost
      flags after moves without COPYUID, Sent copy retries, autoconfig
      preferring plaintext, OAuth redirects with a foreign state)
- ⬜ Known limitation: on servers without MOVE, if COPY works and the expunge
      fails, each replay leaves another copy in the target. Accepted: skipping
      the copy could lose mail another client flagged `\Deleted`
- ✅ Linux install scripts as in Zed (`script/`): tarball into `~/.local`
      (from a release or this checkout), or system-wide into `/usr`
- ⬜ Known limitation (Windows): cancelling a network read waits for the peer
      to close or for the read timeout, since `shutdown` doesn't wake it. Stopping
      an account still returns at once and detaches the worker

- ✅ Tab / Shift+Tab move between text fields (`ui::FocusNext`/`FocusPrevious`;
      `TextInput`/`TextArea` are tab stops; the command palette traps Tab)
- ✅ Message list rows show Reply and Delete on hover (right edge); Delete keeps
      the selection and is omitted in Trash
- ✅ New-mail notifications carry the app icon on Linux (bundle icon or theme
      name + `desktop-entry` hint)
- ✅ Backspace deletes a message from the list only on macOS (Delete everywhere)
- ✅ Clicking a new-mail notification brings the window up in the unified Inbox at
      that message (a summary of several opens just the Inbox)
- ✅ The keyboard stays on the open message: a notification click focuses the list,
      and a click in the message's body keeps Delete, Shift+Delete and the letter keys
      (`MessageReader` context), as in Thunderbird and Gmail
- ⬜ Clicking a notification after the app quit: start it at that message (Windows
      toast launch arguments / macOS relaunch; freedesktop has no launch path)
- ✅ Gmail: new mail met in All Mail before the Inbox is still announced
      (`plan::is_new_arrival`)
- 🔄 Confirm why a Gmail message arrived with no notification on 2026-11-02:
      delivery works and config is on, but the cause wasn't reproduced. Errors go
      only to stderr (`/dev/null` when launched from the desktop); log them if it
      happens again

## Stage 4b — Complete client (user request, 2026-12-02: "implement everything to the end")

What Gmail and Thunderbird both have and BGMail lacked, in the order it is done:
- ✅ Drafts: autosave, server Drafts folder, resume, discard (Gmail model)
- ✅ HTML into the editor: drafts, unsent mail and HTML signature files (Settings ▸ Signatures)
- ✅ `\Answered` after a reply is sent, and its mark in the list
- ✅ POP3 accounts (no longer postponed, user request): client, worker cycle, account form.
      SMTP reviewed (TLS/STARTTLS, PLAIN/LOGIN/XOAUTH2, SMTPUTF8, 8BITMIME, failure classes):
      nothing missing for usual accounts. Next: validate POP3 on a real server
- ✅ Undo of move/archive/delete/junk (Ctrl/Cmd+Z and a notice, up to 20 steps as in
      Thunderbird), Undo send (Gmail: held 5 s by default, up to 30), schedule send
      (Gmail's suggestions or a calendar; the app must be open at that time)
- ✅ Mark all as read; empty Trash and Junk (mailbox menu); equal queued ops go as one command
- ✅ Delete permanently from any folder, skipping the Trash, only with Shift held (user decision,
      as Thunderbird's Shift+Delete; Gmail has none): Shift+Delete (macOS: Shift+Backspace too),
      Shift+click on a delete button (toolbar, row, selection bar), and in the row menu Delete turns
      into Delete permanently while Shift is held. For a message, a conversation or a selection,
      always confirmed; a draft is discarded. Outside the Trash the palette and the Message menu
      keep only Delete. The queue holds only deletes (one per message on Gmail), so a selection
      goes in batches; on Gmail, which keeps in All Mail what is expunged outside its Trash and
      Spam, the worker moves each batch to the Trash and deletes it there. Next: say "Shift for
      permanently" in the delete tooltips
- ✅ Unsubscribe (`List-Unsubscribe`, RFC 8058)
- ✅ Always load images from a sender (privacy shield, Settings ▸ Privacy)
- ✅ View source and save as `.eml`
- ✅ Insert link (button, Ctrl/Cmd+K); pictures pasted or dropped in the text, with sizes;
      questions for a missing subject or attachment; the quote can be left out of a reply
- ✅ Conversations: one row per thread (Settings ▸ General turns it off), the thread's messages
      over the reader; actions act on the conversation, the strip's bin on one message
- ✅ Server-side search (older mail and bodies not downloaded) and To/Cc in the local search
- ✅ Filters (Settings ▸ Filters, "Filter messages like this"): on what arrives, and on the Inbox when asked
- ✅ Identities: "Also send as" in the account's names; a reply goes from the address it was for
- ✅ Menus opened from a button stay in the window (`ui::hung_from_button`): the language menu in
      Settings was cut, and those of the format bar, the send row and the recipients could be.
      Next: scroll the folder menu of a filter when it is taller than the window
- ✅ Browser sign-in ends on a page with the app's logo, language and colors, and the window is
      locked with what is going on until the new account's Inbox is there (user request); a first
      sync that fails is said in the last step of the first-run setup
- ✅ Adding an account starts with its service, picked from a list (user request): Google, Microsoft,
      iCloud, Yahoo (their logos in color), or another, whose servers the address tells. A Google Workspace address on its
      own domain signs in with Google. Next: the site's help (`bgmail-website`) says the old steps
- ✅ Settings ▸ Accounts shows each account's service logo (user request); its buttons line up, with a
      pencil and a trash can as in Filters
- ✅ Settings, the first-run setup and the signature editor have a scrollbar when they don't fit (user request)
- ✅ A first compose window is just wide enough for its toolbar on one line in the app's language (measured with the real font), within the screen; the "Draft saved" label is gone (user request)
- ✅ The font menu's label has a fixed width ("…" past it); Settings has a minimum width and scrolls sideways below it instead of stacking the accounts' buttons (user request)
- ✅ The first-run setup and the end of a browser sign-in look like the homepage (user request):
      `theme::BrandColors`, IBM Plex Sans, the gradient in titles, the glow at the foot of the page
- ✅ Muted and always-notified senders (user request, 2026-12-04): mail whose sender is muted
      doesn't notify; a sender is muted when their new mail lands in Junk (server spam filter,
      delivered or moved there) or the user marks it as spam, unless always notified ("Not spam"
      here or in another client lifts it, undo forgets only the mail its move put there; Junk
      mutes expire 30 days after the last spam, also while the app runs; reporting a conversation
      mutes only the row's sender; no account's own address, nor anyone the user wrote to, is
      muted by Junk, and writing to someone lifts it). Known limit: a conversation reported as
      spam in another client arrives as several spam-filtered mails, so its other senders the
      user never wrote to are muted too (the sync can't tell which one was reported). Row menu / palette "Mute notifications from …" / "Notify me about mail
      from …"; Settings ▸ Notifications lists both. As Gmail's spam stays out of its alerts and
      "Never send it to Spam", Thunderbird's junk whitelist. Next: a message the server moves to
      Junk only after it was announced still notifies once (its sender is muted from then on)
- ✅ Microsoft sign-in (`BGMAIL_MICROSOFT_CLIENT_ID`); rotated refresh tokens go to the keychain
- ✅ BGMail registered at Microsoft (Entra ID); a real Hotmail account signs in and syncs
- ✅ `BGMAIL_MICROSOFT_CLIENT_ID` in the repository secrets
- ⬜ Validate a Microsoft 365 work account, one whose UPN isn't its mailbox address included (the Microsoft form asks for the address)
- ⬜ Google's verification of the restricted scope `https://mail.google.com/` (needs the user): until it is
      approved, new Gmail users see "Google hasn't verified this app", up to 100 of them. Only the brand is verified
- ⬜ The user's name (and photo) from the Google sign-in (user idea): scope `userinfo.profile`, declared in the
      console too; accounts already signed in get it only by signing in again
- ✅ Each profile has its own secrets in the keychain (user request), as in Thunderbird: removing an
      account from a test profile no longer signs the installed app out. Existing ones keep their keys
- ✅ More UI languages (user request): es, fr, de, it, ru, zh-CN, ja, ko; first run in the
      system's. Next: have native speakers review them
- ✅ Arabic and Hindi (user request), with the window mirrored in Arabic, as Gmail and Thunderbird do;
      right-to-left text wraps, takes the caret and goes out with `dir="rtl"`
- ✅ Arabic and Hindi checked on Windows (debug build, 96 DPI): main window, Settings, menus,
      reader, compose and its fields; lines were laid out left to right (`direct_write.rs`)
- ⬜ Reader: a right-to-left row shows the space it wraps at between two directions as a double
      space inside the row (Parley)
- ⬜ Check Arabic on macOS (traffic lights), not even compiled so far; have native speakers
      review ar and hi
- ⬜ The Settings window's native title bar on Windows isn't mirrored in Arabic
- ⬜ Column resize handles: only the half over their own column grabs (4 of 6 px), the next
      column is painted over the other
- ✅ Gmail's and Thunderbird's single keys in the list, chords in the palette; arrows, Enter
      and Escape in every menu (`ui::ContextMenu`); menu bar in the app's language

## Stage 5 — Polish
- ✅ Rename product to **BGMail** (binary, window/menu titles, themes, docs;
      config/db under `~/.config/BGMail/`)
- ✅ Keyboard shortcuts (command palette, per-action bindings, list keys)
- ⬜ Accessibility
- ✅ Native notifications (`notify-rust`, bursts summarized, Settings switch)
- ✅ App icon: white envelope with a small **BG** monogram in the corner, on a blue-gradient tile
      (`assets/appIcon/BGMail.svg`; PNG 16–1024, `BGMail.ico`, `BGMail.icns`)
- 🔄 Packaging: `cargo-packager` metadata, icons, desktop entry, CI + release
      workflows (GitHub Actions matrix). deb/AppImage/pacman built locally;
      **macOS and Windows jobs never ran yet** (check the first CI run);
      signing/notarization secrets are optional and unset
- ✅ Homepage in `website/` (own repository `bgmail-website`, Astro on Cloudflare Pages, https://bgmail.app),
      downloads always from the latest release
- ⬜ `LICENSE` file: the README says MIT, the repository has none
- ✅ macOS: scrolling no longer stutters and frames run at the display's full rate. Vendored GPUI
      0.2.2 blocked the main thread in `nextDrawable` for about one refresh on every frame on
      macOS 26+. Measured on an M5 Max running macOS 27: 60 fps on a 120 Hz display, with input
      arriving in bursts. Frames are now paced by `CAMetalDisplayLink`, backported from Zed #65472
      (see `.dox/vendor/AGENTS.md`): 8.3 ms per frame, and an idle window uses 0% CPU. The
      separate `zed-industries/gpui` had no release yet, and the `gpui-ce` 0.3.0 fork lacks the fix.
      Next: check live resize, moving the window between displays and fullscreen on macOS 14/15.
      Drop the patch when crates.io's `gpui` ships the fix.
- ✅ Performance audit (user request), measured on a 112k-message copy of the profile, release:
      - Mail data layer `crates/bgmail/src/store/`: `storage` → `store::adapter` (pure loaders) →
        `store::MailStore` (controller: connection + `MailState` snapshot). Drawing never touches
        the database (test `drawing_reads_no_database`); refreshes run on events only.
      - Sync-engine reloads are read off the UI thread (`SnapshotReader`, own connection) and
        applied in one step; rows read for a mailbox the user left are dropped.
      - Unread badges: one pass over the new partial index `idx_messages_unread`
        (schema v18): 260 ms → 0.5 ms.
      - Folder lists use the covering `idx_messages_folders`: 53 ms → 5 ms.
      - Opening a message (`+account_id` keeps the thread index): 20 ms → 0.1 ms.
      - Startup (open + first list): 342 ms → 46 ms.
      - `synchronous` stays FULL: the worker acts on the server from the UI's commits, so
        none may be lost on a power cut (review decision).
      - The v18 index is built once, on the first start after updating.
      - Blitz caches warmed off-thread at startup (first message build 98 ms → 0.5 ms).
      - Reader bodies of 32 KB or more are built in the background; "Preparing" shows only after
        150 ms.
      - The macOS menu bar is reinstalled only when it changes.
      - Reader layout is memoized (no re-layout per scroll frame).
      - Scroll frame p50 5.2 ms → 2.7 ms, p99 4 ms (120 fps).
      - Reviewed in a loop (17 rounds, cached panes and background lists included) until no
        correctness finding was left. A frame the vendored renderer skips (the display link
        restarted mid-frame) is now drawn again in full on the next link update.
      - ✅ Sidebar and message list drawn as cached views (`root::Pane`). Scrolling a message
        no longer lays them out or paints them: draw work −39%, frame p50 2.4 → 1.6–2.0 ms.
      - ✅ In a store of 10 000+ messages, switching mailbox reads the list off the UI thread
        (55 000 rows: 45 ms, no longer on it); the previous rows stay until the new ones come.
      - ✅ Lists never read a whole folder (user decision, replacing the Thunderbird-style
        whole-folder model): the newest 100 rows, three screens more read off the UI thread
        when scrolling nears their end; the filter in SQL; the selection kept listed. Schema
        v19's covering folder index picks a window of any folder in ~6 ms on 112k messages
        (was 28–60 ms), so an action's list re-read costs that instead of ~45–60 ms.
      - ✅ Whole-folder actions (mark read, empty Trash/Junk, run a filter) read their ids on
        their own connection; the folder menu asks `EXISTS` instead of reading every row.
      Next steps:
      - An action's list re-read (~6 ms on 112k messages) still runs on the UI thread, as the
        selection logic after it needs the new rows at once; move it off if it shows.
      - Search results still load every match (bounded by the search, not by a window).
      - The v19 migration builds the covering folder index on the UI thread before the first
        frame: once per install, ~0.7 s on 112k messages (measured, accepted for now). Build
        it off the UI thread if large mailboxes make the upgrade launch feel stuck.
      - ✅ Decided from Thunderbird: Select All takes the whole mailbox (actions read its ids
        off the UI thread), Next Unread looks past the rows held (below the current row), the status bar counts the
        mailbox, a conversation acts on all of itself past the window, Select All ends after an
        action that changes what the list's filter narrows by (Gmail), Select All acts on
        the mailbox as it is when the action runs, minus mail stored after the list was
        read (Gmail), and a mailbox switch
        no longer waits for a running bulk action.
- ✅ First sync no longer waits for every folder (user request): the account's main worker
      keeps queued actions, sending, the folder list and the Inbox, and reports "up to date"
      once the Inbox is; a background worker on its own connection syncs every other folder
      (Junk, All Mail, Trash…) in parallel without touching the status bar. Each folder has one
      owner, so they never sync the same folder. A folder the user opens is synced between two
      batches of the one in progress (Thunderbird checks an opened folder); mail sent during a
      large first Inbox sync goes out between its batches. The orphan purge waits for both
      workers to have synced since the queue last ran (`PurgeGate`). Decided against a third
      connection for the opened folder: the background one switches to it within a batch, and
      servers cap connections per account (Dovecot's default 10 per user and IP, shared with
      the user's other devices; BGMail already holds one more for IDLE).
- ✅ Smoother sync, from a review of the whole engine (user request), measured on the same
      Gmail account:
      - A background pass lists every folder's headers before any body (Thunderbird does too):
        all 17 folders listed by 33 s, bodies after.
      - A folder not synced yet says "Downloading messages…" in its empty list and shows a
        muted mark in the sidebar (twelve languages); an empty folder's first sync clears it.
      - The setup screen unlocks with the Inbox's first batch (newest 100), not its last.
      - "Get mail" syncs on the open connection when the account works (no new sign-in);
        offline or failed, it reconnects at once. A sync that finds its connection dropped
        (sleep, NAT) signs in again once, silently, before reading as offline.
      - Bodies prefetched outside the Inbox stop at 512 KiB (Inbox: 10 MiB).
      - IDLE renews every 9 min (Gmail and routers drop quieter connections sooner). Mail sent
        to oneself is looked for in the Inbox 3 s and 10 s after sending (Gmail's IDLE
        announced it ~25 s late). The window coming to the front checks an Inbox last checked
        over a minute ago, or retries an account waiting a minute or more to reconnect.
      - Gmail searches All Mail alone once it is synced (one round trip, as Gmail does); a
        search while folders still download says its results may be incomplete.
      - "Try again" reaches every connection: a reconnect also restarts the background
        worker's connection and back-off, and wakes the IDLE thread. Clicking the status
        bar's sync text runs "Get mail".
      - A folder unchanged since its last sync (same UIDVALIDITY, UIDNEXT, EXISTS and, with
        CONDSTORE, HIGHESTMODSEQ; schema v20 stores EXISTS) stops at its SELECT: a second
        cycle of every folder took 5.2 s (Inbox 0.5 s).
      - Headers are fetched as the fields a list row needs (`HEADER.FIELDS`), not whole:
        every folder listed in 49 s instead of 59 s, the same rows (A/B on Gmail).
      Decided against, with the reason:
      - One transaction per header batch: a commit costs 0.19 ms per message here (~1 s for
        5,000), against tens of seconds of network.
      - Sending on a thread of its own: mail already goes out between two header batches
        (sent 3 s after the user, measured), without a third lock holder on the account.
      - Falling back to one connection when the background one is refused: BGMail holds 3
        per account (Thunderbird caches up to 5 per server), and two workers would then
        share folders.
      - Fetching only a large message's text parts: a body over the prefetch caps is already
        fetched on demand; partial fetches need attachment loading reworked.
      Next steps:
      - Gmail's IDLE delay for other senders' mail is the server's: confirm with another IMAP
        client before trying a NOOP while idling.
      - A macOS build made locally is unsigned: notifications need the app signed (ad hoc at
        least) to be allowed.
- ✅ macOS notifications never showed (user report): `notify-rust`'s default macOS path
      (`NSUserNotification`) posted as Finder and never asked permission. Now through
      `UNUserNotificationCenter` (`preview-macos-un`): the app asks once the window is up (and
      when notifications are turned on), posts as its bundle, and does nothing outside one
      (`cargo run`). Linux and Windows unchanged.
- ✅ Updates (user report: no sign of automatic updates): checks were running (10 s after
      start, then every 12 h, as Thunderbird) but 0.7.1 is the newest release, so nothing
      showed. Turning the setting on now checks at once, and a failed automatic check leaves
      a line in the log.
- ✅ Update dialog (user report: the status bar label goes unnoticed): an update ready to
      install or run asks in a modal over the main window (and the first-run setup), as
      Thunderbird's "Update Now / Later": Restart now (installed; Windows installs on quit) or
      Update now (needs root: polkit / macOS prompt, or the password typed into the dialog),
      then BGMail restarts into it. "Later" puts that version off until the next start; the
      status bar and Settings keep offering it (`update_dialog`, `auto_update_ui::prompt`).
- ⬜ macOS: the compose window's title bar follows the system's appearance, not BGMail's theme
      (light theme on a dark Mac: dark bar; seen on macOS 27 with 0.5.0)
- ✅ One-click release: manual `Release` run bumps the version (patch/minor/major or exact), builds,
      creates the `v*` tag and publishes the GitHub Release (draft optional)
- ✅ CI only for the `release` branch (user request): pushes to `main`, other branches, tags and
      pull requests run nothing; `Release` is manual and publishes only from `release`
- ✅ CI green again: `auth_failure_stops_retrying_until_reconnect` still counted one
      connection after `Reconnect`, but since the background worker a reconnect opens two
      (main + background); it failed every CI run since that landed (PR #23). It now
      waits for both workers and also checks nothing signs in before the reconnect.
      Also `a_secret_that_cant_be_kept_is_refused` (failed now and then under load): its
      window drew sample mail, whose brand-logo thread's `Database::open` re-created the
      `meta` table it had dropped; it now opens an unseeded database
- ✅ v0.6.0 published. Next: first release made from the `release` branch
- ✅ macOS signing + notarization with BGDesk's Developer ID (team 3Z7C3Q7NMT): `.app`
      and `.dmg` notarized and stapled, locally and in the release workflow (`APPLE_*`
      secrets set). Next: check `spctl -a -vv` on a .dmg downloaded from a CI release
- ✅ macOS installer DMG with BGDesk's window (background art, White Drive volume icon,
      app → Applications), built from the command line by dmgbuild
      (`script/bundle-macos-dmg`, tested by `script/test-macos-dmg`)
- ✅ App icon: envelope centered on the tile (`script/generate-app-icons`)
- ✅ App icon: flatter envelope (164×110 instead of 164×128, slightly larger on the tile, bigger BG),
      still centered on the tile; every raster regenerated, DMG volume icon included
      (`script/generate-macos-dmg-assets` now packs the ICNS in python3, no iconutil)
- ✅ Arch Linux: native pacman package `bgmail` from this checkout
      (`crates/bgmail/packaging/linux/PKGBUILD`, `script/install-arch` = makepkg -si,
      tested by `script/test-arch-package`). Next: publish an AUR `bgmail-bin`
      from the release tarball
- ✅ `install.sh` installs the distro's native package (deb / rpm / pkg.tar.zst,
      from `/etc/os-release`), else the `~/.local` tarball; releases publish
      `bgmail-linux-<arch>.{deb,rpm,pkg.tar.zst}` (rpm: `bgmail.spec`; pacman:
      the PKGBUILD in an Arch container). Next: check the first release run, and
      aarch64 Linux packages (no aarch64 job yet)
- ✅ Automatic updates (ported from BGPaint): `crates/auto_update` (install detection,
      release file, SHA-256 check, `install.sh` for tarball/prefix/AppImage/deb/rpm/pacman/.app,
      Windows setup/MSI after quit, relaunch that waits for the old process),
      `protocols::release` (GitHub API + download), `auto_update_ui` (10 s after start + every
      12 h, status bar "Restart to update", Settings ▸ General ▸ Updates with password fallback,
      macOS "Check for Updates…"). Only builds from source just report. Verified end to end on
      Linux (`~/.local` bundle against a local fake release). Next: check the first real release
      on each platform: polkit/sudo for deb/rpm/pacman, the macOS admin prompt, and the Windows
      NSIS `/S` and MSI runs (written but not yet run on Windows/macOS)
- ✅ Windows: the C runtime is linked in (`crt-static`), so BGMail opens without the Visual C++
      Redistributable ("VCRUNTIME140.dll not found" in 0.8.6); `release.yml` checks the binary
- ✅ Windows: release builds no longer open a console window (`windows_subsystem`, checked by
      `release.yml`)
- ⬜ Open the next release on a Windows without the Visual C++ Redistributable: it opens, and
      with no console window
- ⬜ Windows signing: apply to SignPath Foundation (free for OSS) and swap the
      PFX import step for its action

- ✅ Right-click menu on list rows: the toolbar's actions in the toolbar's order and
      blocks (reply / delete / flag-read-move), plus Restore and Print. As in
      Thunderbird it doesn't change the selection: it acts on the selection if the
      row is part of it, otherwise on that row alone (Reply, Reply all, Forward and
      Print open the row first, like its Reply button, since they need the message)
      (`commands::row_menu_groups`, `RootView::render_row_menu`)
- ✅ Row menu with icons, in the order of Gmail's: reply all/reply/forward; archive
      (restore)/delete/read/star; move/junk; print in the place of Gmail's "open in a
      new window" (`commands::row_menu_icon`, `ContextMenu::icon`)
- ✅ Row menu: Move opens the folders as a submenu on hover (`ContextMenu::submenu`,
      `RootView::hover_row_menu_folders`), and "Find emails from X" puts the sender's
      address in the search field (`RootView::find_from_sender`)
- ✅ Move menus (toolbar and row): a dozen folders with a scrollbar past that, and Junk,
      Trash and Archive apart below them, as in Gmail (`RootView::move_menu_items`)
- ✅ Move menus leave out the folder the list shows, also in a unified mailbox (not in a search)
- ✅ Buttons that open a menu show a small triangle (`IconButton::opens_menu`): Move in the
      toolbar and on a multiple selection, the list's filter, attachment chips, and compose's From and format menus
- ✅ "View normally" on the notice of a message shown as text after a crash
- ✅ Only a real crash costs a message its formatting: the marker is on disk only while
      a message is built and first painted (`HtmlViewEvent::Rendered`), so closing the
      window, logging out or killing the app later no longer opens it as text; a UI-thread
      panic while it shows writes it back (`crash_guard::install_panic_hook`). Each render
      has its own `RenderMark` (reply windows no longer clear each other's quote), and an
      app-level quit hook clears the markers (on Linux the view is gone before quit hooks run)
- ✅ Delete buttons in the theme's danger red (`ThemeColors::danger`, `ui::Color::Danger`)
- ✅ Mark as unread shows the list's blue dot on its icon; Mark as read doesn't
      (`IconButton::dot`, `ContextMenu::icon_dot`)
- ✅ A message becomes read after 2.5 s open, not on opening (`RootView::pending_read`)
- ✅ Search results: starred first, then by folder in sidebar order across all accounts,
      newest first in each
- ✅ The search field grows smoothly with the focus or text in it, when the toolbar has room
- ✅ The sidebar marks no folder during a search
- ✅ Search in one folder (`inbox: text`, by the folder's slug) and a sidebar menu to search
      a folder, create, rename and delete folders of the user's (`search_scope`,
      `mail_sync::actions::{create,rename,delete}_folder`, `FolderAction`): mail of a deleted
      folder goes to the Trash first, even what was never downloaded; on Gmail too (user
      decision), but only what would be left in no folder: mail also in the Inbox, Sent or
      another label stays there (`X-GM-LABELS`), and All Mail is resynced after
- ✅ Subfolders under their parent in the sidebar, indented; New subfolder in the menu, and
      renaming asks only for the folder's own name; names go to the server in its encoding,
      with its delimiter and prefix (`folders.delimiter`, `accounts.folder_prefix`; the prefix
      is read from the folder list: the `imap` crate can't parse a `NAMESPACE` answer)
- ✅ List selection as in macOS Mail: rows inset and rounded; consecutive selected rows
      form one block rounded only at its ends (`row_edges`); separators span only the
      text, inside a selection a step lighter than it (`ThemeColors::border_selected`); hover drops the
      line of the row above, as a selection does; 8 px gap above and below the rows; no
      separator under the last row
- ✅ Clicking the open message again doesn't reload it (the reader no longer flashes)
- ✅ Message list minimum width 210 px (was 350)
- ✅ Search field bordered in the light theme (`ThemeColors::border_input`)
- ✅ Reader recipients light up under the pointer (`RootView::hovered_recipient`)
- ✅ Reader header: recipients line spaced like the name and address above it; the
      avatar's letter centered by its ink (`ui::Avatar`, `TextSystem::glyph_ink_bounds`)
- ✅ Brand logo in the reader's avatar (BIMI), as Gmail and Apple Mail: our own DKIM +
      DMARC check (enforcing policy), mark certificate verified against the authorities'
      roots, logo from the certificate, cached per domain; the initial shows meanwhile
      (drawn at the exact device size, colors in GPUI's BGRA order)
- ⬜ BIMI: check mark certificate revocation (CRL), as Gmail does
- ✅ Search recipients too (To/Cc in `search_text`, schema v13), as Thunderbird
      and Gmail do
- ✅ Keyboard navigation in `ui::ContextMenu`
- ✅ **Mail stack decided** (two opposing reviews, 2026-10-31):
      sync std threads per account (IDLE + command thread, IDLE cancelled by
      `shutdown()` on a cloned socket) pushing events over `async-channel`;
      `imap` 3.0.0-alpha.15 without default features over our own rustls 0.23
      stream; `lettre` 0.11 as SMTP transport only (`send_raw`);
      `mail-parser` 0.11 (1.0 needs Rust 1.98) + `mail-builder` 2.0; Gmail =
      IMAP/SMTP with XOAUTH2 (hand-written PKCE loopback OAuth on `ureq`),
      deduped by `X-GM-MSGID`; secrets through GPUI's credential API
      (Keychain / Credential Manager / oo7) — so **no `accounts` crate**
      (config in `storage`, OAuth/presets in `protocols`); crates `mail_core`,
      `protocols`, `mail_sync`; storage v2 = `messages` + `message_locations`
      + BLOB bodies + FTS5; POP3 left for later (done since, Stage 4b: its own
      worker cycle, the remote traits weren't bent for it); packaging with
      `cargo-packager` in a GitHub Actions matrix; GreenMail (docker) for
      env-gated integration tests. Risk noted: Google's restricted
      `mail.google.com` scope needs app verification beyond 100 test users.
- ✅ Spike: native HTML engine to replace CEF (`spikes/html_render/REPORT.md`).
      47 e-mails, Chromium as reference. Mean fidelity: **Blitz 7.9/10**
      (31/47 ≥ 8), **litehtml 6.6/10** (15/47 ≥ 8). Blitz bugs found:
      XHTML doctype/`xmlns` sniffing parses mail as XML (workaround: force the
      HTML parser), `<td style="display:block">` content vanishes, `align=center`
      tables not centered. litehtml: `max-width` on `<table>` ignored (breaks
      22/47), litehtml-rs sample painter ignores image scaling.
      With 3 small engine fixes (+48 lines C++: table `max-width`, table
      `align`/`<center>` centering, intrinsic width honoring `max-width`;
      `spikes/html_render/patches/`) litehtml reaches **8.1/10** (35/47 ≥ 8,
      none ≤ 4), on par with Blitz; leftovers are mostly painter-side
      (underlines, generic font fallback) plus no `box-shadow`.
      Blitz with 2 engine fixes (anonymous table cell for non-cell row
      children, HTML `table align`; `patches/blitz-*.patch`, Blitz tests pass)
      reaches **8.2/10** (36/47 ≥ 8, none ≤ 4).
- ✅ Reader engine decided: **Blitz** (pure Rust) for parse/style/layout,
      painted natively by GPUI in a new `crates/html_view` (no webview, no
      child window, no bitmap).
- ✅ `crates/html_view` milestone 1: Blitz-based HTML element for GPUI.
      Builds next to `gpui 0.2.2` (fontique `fontconfig-dlopen`; patched
      `vendor/serde_fmt`); painter vendored from `blitz-paint` records a
      display list replayed with GPUI quads/paths/shadows/images/content masks;
      text drawn word by word with GPUI's `shape_line` at Blitz positions
      (face resolved from Parley's font); radial/sweep/multi-stop gradients
      sampled to cached textures; offline resources (`data:`/`cid:`, remote
      blocked + recorded); `viewer` example. 59 tests.
- ✅ `html_view` fidelity loop vs Chromium (47-mail corpus, `spikes/html_render`,
      captures of the real GPUI window): visual score **8.16 → 9.67/10**
      (41/47 ≥ 9.5, min 8.0); mean SSIM 0.739 → 0.975. Blitz/Taffy now vendored
      (`vendor/blitz`, `vendor/taffy`) with fixes: legacy table/font attributes
      (`cellspacing`/`cellpadding`/`border`/`<font>`/named `bgcolor`), td padding
      UA rule, browser automatic table layout, compressible replaced
      min-content, replaced elements avoiding floats, float/padding height,
      `table align`, anonymous cells, `-apple-system`→system-ui, line height
      quirk ((limited-)quirks docs), line-fit tolerance, inline padding spacers.
      Painter: per-cluster text placement, colour emoji from CBDT/sbix bitmaps
      (GPUI 0.2.2 can't draw them), rounded boxes/clips, dashes, grayscale/
      opacity filters, canvas to viewport bottom, non-finite geometry guard,
      hierarchical default base URL (relative `src` crashed Blitz).
- ✅ `html_view` fidelity round 2: score **9.67 → 9.77** (46/47 ≥ 9.5, min
      9.2), SSIM 0.985. Doctype-less mail renders in standards mode (references
      regenerated the same way); `dir="rtl"` box-only lines mirrored; keyword
      `max-width` (`min-content`/`max-content`); anonymous-cell margin
      collapsing; list markers drawn as Chromium-sized shapes.
- ✅ `html_view` fidelity round 3 (multi-width): validated at 375/600/800/1280
      px; reviewed combinations average **9.75** (57/60 ≥ 9.5), SSIM 0.969 /
      0.982 / 0.989 / 0.994. Browser font policy (one font per generic,
      per-character fallback like Chromium, default `serif`); responsive
      stacking (`display:block` cells share one anonymous cell); horizontal
      scrolling for overflowing mail; collapsed borders counted once; images
      pre-downscaled; rounded clip corners on partial fills; definite image
      heights under `max-width`; inline-block baselines (buttons, tables);
      percent columns summing to 100%; markers on a block item's first line.
- ⬜ `html_view` remaining: weight 800 picks "Arial Black" when Windows fonts
      are installed on Linux (Chromium picks Bold; mailgun/plaid 9.0–9.4);
      quirks-mode strut for text lines (legacy doctypes only; needs Parley);
      ≤5px `<br>`/line-height drifts; `inline-table` with block content in its
      first cell keeps a text baseline (Chromium: bottom).
- ⬜ GPUI 0.2.2 renders CBDT colour emoji as monochrome masks on Linux (whole
      app, not just mail); `html_view` works around it; upstream/upgrade later.
- ✅ **Reader roadmap (agreed order, after the fidelity block):**
  1. ✅ `html_view` milestone 2 — reader integrated and CEF era removed: the
     reader shows bodies through `HtmlView` (sanitized + themed by the new
     `mail_html` module, dark/light page, forced-white option, per-message
     document cache via `ReaderSignature`). Removed `cef_osr.rs`,
     `web_view.rs` (~3.3k lines), the `cef`/`cef-osr`/`linux-webview`
     features and deps (`cef`, `open`, `image`, `smallvec`, `urlencoding`,
     `async-channel`), CEF init/shutdown/sub-process handling, the OSR tick,
     focus, input forwarding and IPC plumbing, the text fallback, and the
     remote-content unblock UI (decided with two opposing reviews: no
     networking before Stage 3; the shield now only reports blocked images,
     Settings ▸ Privacy explains it). Palette overlay, global menu handlers and
     the palette key interceptor kept (still needed without a webview).
  2. ✅ Milestone 3 — interaction: `html_view` drives Blitz's event driver
     (hover, drag selection, link clicks captured, never navigated),
     double/triple click word/paragraph, `hit_info`, select all, find with
     match scrolling, theme selection color; `HtmlView` routes window-level
     mouse events, sets hand/I-beam cursors, emits `HtmlViewEvent`, handles
     copy/select-all/arrow/page/home/end keys. BGMail: status-bar link URL,
     open http/https/mailto in the browser, `ui::ContextMenu` (new, Zed API)
     with open/copy link, copy, select all, and a find bar (Cmd/Ctrl+F,
     Enter/Shift+Enter, Esc). Fixed Blitz multi-root selection order with
     anonymous blocks. Verified in the running app (uinput clicks, wtype).
     Gaps: selections can't start in blank space; find highlights only the
     current match.
  3. ✅ Milestone 4 — robustness: nesting deeper than 256 is refused
     (`html_view::try_parse`; ~2,000 levels overflowed the 8 MB stack) and
     never laid out; HTML over 1 MB shown as plain text with "Show
     formatted"; a crash while rendering a message (panic, stack overflow,
     OOM: all abort) is remembered by a marker file and that message opens
     as plain text next time; plain-text extraction is a linear scanner.
     Windows main thread gets an 8 MB stack. Kept `panic = "abort"` (two
     opposing reviews: unwinding through Blitz/GPUI state is unsound and
     doesn't cover overflow/OOM). Measured: 660 KB mail ~60 ms, 2.6 MB
     ~260 ms (release, UI thread; the Blitz document is not `Send`).
  4. ✅ Real-mail round. The corpus is `spikes/html_render/corpus_real/`
     (git-ignored): 25 newsletters from 2002, mostly in quirks mode, plus 20
     current templates.
     - Body heights against Chromium at 800px: mean deviation 0.51% over 89
       mails, counting the template corpus.
     - Capture 7 SSIM (375/600/800/1280): 0.689 / 0.739 / 0.788 / 0.846, up
       from 0.584 / 0.590 / 0.658 / 0.744 (capture 3).
     - Agent review average: 9.06 (capture 7), up from 8.78 (capture 6) and
       about 7.3 before the round.
     - Fixed:
       - broken-image rendering (alt text keeping the image's font, frames
         only from 18px, floats, spacing, width-only blocks);
       - the quirks-mode line height rule (strut, nested spans, `&nbsp;`,
         lone `<br>`);
       - quirky margins, quirks.css and quirks-mode parsing (`<p><table>`);
       - the rowspan column cursor;
       - spanning cells (fixed columns first, widths not given to their
         first column), short fixed columns, table width/height as
         minimums, capped padded percentage columns, collapsed tables
         without padding;
       - collapsed borders painted per cell;
       - Chromium's inset/outset shading and plain `<hr>` bevel;
       - inline width ignored around blocks;
       - cell `vertical-align` growing lines;
       - empty-inline blocks collapsing margins;
       - `valign`, image `align`/`hspace`, `<body link>`, `<hr>` attributes;
       - inline borders drawn as rings;
       - `<select>` (closed drop-down with its option and ▾) and
         `<input size>` with Chromium's metrics;
       - Windows-1252 C1 characters;
       - `align=justify`;
       - the reader keeping the message's doctype.
     - Next:
       - recapture and re-review;
       - ✅ ham-17: rowspan cells spread their extra height like Chromium
         (rows starting other rowspans first) and colspans overlapping
         rowspan cells keep their HTML column;
       - remaining drift in ham-01, ham-16 and ham-05 (fonts missing here,
         iframe ads, listbox `<select size>`);
       - alt-text boxes: clipping and wrapping match Chromium; only in
         cramped table rows Chromium keeps the alt box atomic (MasterClass
         social icons) where html_view flows it as text;
       - ~~fonts registered under another family~~ decided: keep the
         system's family names; "<Family> Black" is drawn as the family at
         weight 900 (Arial Black filed under Arial gets its black face);
       - CJK/RTL checked with synthetic Chinese, Japanese, Korean, Arabic
         and Hebrew mails: box geometry within 3px of Chromium, shaping
         and bidi order identical. Multi-MB mail timed in milestone 4.
  5. ✅ Zoom, print, animated GIF.
     - ✅ Zoom: page zoom as Blitz's scale factor (text reflows and stays
       sharp); Ctrl/Cmd + wheel over the reader,
       Chromium's levels (25%–500%). Now per message (see above), shown
       as an icon next to the subject when it isn't 100%. Not persisted between runs yet.
     - ✅ Print (Cmd/Ctrl+P, Message menu, palette): decided with two
       opposing reviews to print through the system browser (native
       dialog, pagination, "Save as PDF"): a light print page with a header
       and the sanitized body, locked down by a CSP (only `data:` images
       and its own nonce'd `print()` script), written to a private temp
       file (0600 in a 0700 dir; stale pages removed on the next print).
       Later: a native "Save as PDF" from the display list if needed.
     - ✅ Animated GIF: Blitz keeps the frames (capped), replay draws the
       current one and the view repaints only when a painted animation's
       next frame is due (GIF `background-image` too). Loop counts are not
       honoured (always loops, like most mail GIFs); APNG/WebP stay still.
- ✅ Remote images on request (user decision, ahead of Stage 3): `html_view`
      fetches `http(s)` only for documents that allow it (4 lazy threads,
      15s timeout, 15 MB cap, no cookies/referrer, 64 MB cache) and
      re-lays out as images arrive; the reader's shield loads them for one
      message, Settings ▸ Privacy ▸ "Always load remote images" everywhere.
      Later: per-image unblock, an optional privacy proxy, a disk cache.
- ✅ Bigger text: reader base font 16px (Chromium's default; was 14px);
      UI text scale from one `ui::UI_FONT_SIZE` (15px, was 14px), all UI
      sizes derived from it. Reader CSS no longer forces `img` to block.
- ✅ Reader review fixes: plain-text fallback no longer panics on multi-byte
      text at entity/tag cuts and skips blocks in linear time; the crash
      guard is set before parsing; protocol-relative (`//host/…`) images load
      as `https:` when remote content is allowed; the reader's paint cache
      drops the previous message's images.
- ✅ Ctrl/Cmd+P prints; the command palette moved to Ctrl/Cmd+Shift+P (as
      in Zed), so the two no longer share a chord.
- ✅ CSS `url(...)` is blanked only in `style` attributes and `<style>`
      contents (lol_html handlers), never in the message's text.
- ⬜ `HtmlDocument::layout` re-resolves and walks the tree for overflow on every frame.
- ⬜ Upstream the `vendor/blitz` and `vendor/taffy` fixes (each is marked
      `BGMail`), then drop the vendored copies. Either way: behind a `crates/html_view` API, with
      "Open in browser" as the escape hatch.
- Reassess GPUI crates.io `0.2.2` vs `main` if some API is missing.
- ~~Define the local storage format (SQLite vs files) in Stage 2.~~ **SQLite**
      (`crates/storage`, `mail.db` under `~/.config/BGMail/`).
- Add more UI languages by extending `locale::Language` and the catalog.
