# BGMail Planning

> Guidance document for humans **and AI agents**. Before writing any code, also
> read [`AGENTS.md`](../AGENTS.md) (mandatory rules) and [`TODO.md`](../TODO.md)
> (current implementation state).

## 1. Vision

**BGMail** is a **fast** (near-instant startup), **simple** desktop e-mail client
with a **beautiful and elegant design**. It reuses the UI foundation of the
[Zed](https://github.com/zed-industries/zed) editor — the **GPUI** framework and
the component patterns from the `ui` crate — to deliver a native, GPU-accelerated
and lightweight interface.

- **Layout**: like the **macOS** mail client (three columns + unified top toolbar
  + status bar), but built with Zed's elements.
- **Platforms**: Windows, Linux and macOS (GPUI is cross-platform).
- **Language**: Rust.
- **Philosophy**: no fluff, but with impeccable visual finish.

> Local Zed reference: `~/dev/zed`. Consult it whenever you need to understand a
> component, layout pattern or GPUI API.

## 2. Execution strategy (in parts)

1. **Visual mock.** Build the full interface with static data to validate the
   layout and — most importantly — the **startup speed**. Done.
2. **Domain layer.** Models, local storage (`crates/storage`, SQLite)
   and a synchronization state machine (`mail_core`, `mail_sync`).
3. **Connectivity (current).** Generic IMAP + SMTP and **Gmail** (OAuth2 +
   XOAUTH2), and POP3 (downloaded once, kept on the server by default).
4. **E-mail client features.** Read, compose, reply, forward, move, mark, search,
   attachments (full list in section 6).
5. **Polish.** Keyboard shortcuts, accessibility, subtle animations, packaging.

Each stage only starts once the previous one is tested and stable.

## 3. Why GPUI / Zed

- **Fast startup**: native binary, no web/Electron runtime.
- **GPU rendering**: smooth scrolling and resizing.
- **"Tailwind in Rust" style**: `div().flex().px_3().bg(...)` — productive and
  readable.
- **Mature theme system**, which we mirror in a lean `theme` crate.

We depend on `gpui` **published on crates.io** (version `0.2.2`) to keep the
project **reproducible and portable**, rather than depending on the local Zed
checkout. The local crate in `~/dev/zed` is used only as a **read-only reference**.

## 4. Crate architecture

The project is a Cargo *workspace*. Splitting into crates favors reuse, isolated
testing and shorter incremental compile times.

| Crate            | Role                                                                  | Status |
| ---------------- | --------------------------------------------------------------------- | ------ |
| `crates/theme`   | Theme and color definitions (light/dark). Mirrors Zed's `theme`.      | ✅ |
| `crates/ui`      | Component library (`Label`, `Icon`, `Button`, `ListItem`…).           | ✅ |
| `crates/bgmail`   | Binary: window, layout, UI state and localization.       | ✅ |
| `crates/storage` | Local persistence (SQLite via `rusqlite`, `mail.db`).    | ✅ Stage 2 |
| `crates/html_view` | Native GPUI HTML rendering: Blitz layout, GPUI paint and text. | ✅ reader |
| `crates/mail_core` | Domain types (addresses, flags, folders), MIME parse/build, reply/thread rules, `MailRemote`/`MailSender` traits + fakes. No UI, no I/O. | ✅ Stage 2 |
| `crates/mail_sync` | Sync engine: per-account worker + IDLE threads, pure planner, optimistic actions, server-op queue, outbox. | ✅ Stage 2 |
| `crates/auto_update` | Self-updates from GitHub Releases: install detection, release file, SHA-256 check, per-platform installers (no GPUI, no network of its own). | ✅ |
| `crates/protocols` | IMAP (`imap` + rustls), SMTP (`lettre`), Gmail OAuth2/XOAUTH2, provider presets and autoconfig. Implements `mail_core::MailConnector`. | ✅ Stage 3 |

> No `accounts` crate (decided with two opposing reviews): account config lives
> in `storage` (`AccountConfig` JSON), secrets in the platform keychain through
> GPUI's credential API (Keychain / Credential Manager / Secret Service via
> `oo7`), OAuth and presets in `protocols`.

**Dependency rule:** the UI depends on the domain, never the other way around.
Domain and protocols do not know about GPUI.

**UI data layer** (`crates/bgmail/src/store/`): inside the app, only `store` talks
to `storage`. `store::adapter` turns rows into what the windows show, and
`store::MailStore` (the controller) owns the connection and the `MailState`
snapshot. Rendering reads only the snapshot. It is refreshed on events (user
actions, sync-engine events), and the sync engine's bursts are read off the UI
thread.

### Cross-platform without *bloat*

- All OS-dependent functionality (keychain, data directories, notifications)
  lives behind a **trait** with per-platform implementations
  (`#[cfg(target_os = ...)]`), exposed through a single API.
- Prefer existing cross-platform crates (`directories`, `keyring`,
  `notify-rust`) over reimplementing. Create a custom abstraction **only** when
  necessary.
- Minimize `unsafe`: ideally **zero** in our code. Any use must be isolated,
  commented with a justification and covered by tests.

## 5. UI layout (reference: macOS Mail)

```
┌──────────────────────────────────────────────────────────────────────┐
│  ⦿⦿⦿   [✍ new] [↻]            [↩][↩↩][↪][🗄][⚑][⌦]   [Theme] [⚙]        │  ← Toolbar (transparent titlebar)
├───────────────┬───────────────────────┬───────────────────────────────┤
│  ACCOUNTS      │  Inbox              ⌕ │  Message subject              │
│  ▾ Personal    │ ● GitHub      09:42 📎│  ◉  Sender                     │
│    ✉ Inbox   7 │   New release v0.200  │     sender@domain.com     today│
│    ✎ Drafts    │   The new version...  │ ───────────────────────────── │
│    ↗ Sent      │ ● Mary        09:05 ★ │  Message body...               │
│    ⚠ Junk    3 │   Meeting...          │                                │
│  ▾ Work        │   ...                 │                                │
├───────────────┴───────────────────────┴───────────────────────────────┤
│  2 accounts · 12 messages                   9 unread · Updated just now │  ← Status bar
└──────────────────────────────────────────────────────────────────────┘
```

- **Column 1 — Sidebar** (`panel_background`, ~240px): accounts and their
  mailboxes (Inbox, Drafts, Sent, Junk, Trash, Archive), with unread counters.
- **Column 2 — Message list** (`surface_background`, ~360px): sender, subject,
  preview, timestamp, unread indicator, star and attachment clip.
- **Column 3 — Reader** (`background`, flexible): header (subject, avatar, sender,
  date) + body.
- **Toolbar** unified with the transparent title bar (macOS style).
- **Settings screen** in the Zed style: navigation on the left + content on the
  right (General, Accounts, Appearance, Notifications).

## 6. E-mail client features (scope)

### MVP (minimum viable)
- [x] Connect accounts: **IMAP/POP3** (generic) and **Gmail** and **Outlook** (OAuth2).
- [x] List mailboxes/folders per account.
- [x] List messages in a mailbox (with pagination/scroll).
- [x] Read a message (sanitized basic text and HTML).
- [x] Mark as read/unread.
- [x] Compose, **reply**, **reply all**, **forward**.
- [x] Send via **SMTP**.
- [x] Move/delete/archive; mark as junk.
- [x] Star and flag.
- [x] Attachments: view the list, download, attach when composing.
- [x] Search (subject/sender/body).
- [x] **2 themes**: light and dark, with runtime switching.
- [x] Settings screen.

### Post-MVP (desirable)
- [x] Multiple accounts with a unified inbox.
- [x] Grouped threads/conversations.
- [x] Drafts with auto-save.
- [x] Native notifications for new e-mail.
- [ ] Configurable keyboard shortcuts (they are fixed: Gmail's and Thunderbird's).
- [x] Filters and signatures (Gmail model, see `TODO.md`).
- [x] Offline mode with synchronization.

## 7. Themes

Two built-in themes, switchable at runtime:

- **Dark** — palette based on
  [`vscode_dark_modern.zed`](https://github.com/kevcamel/vscode_dark_modern.zed)
  (VSCode *Dark Modern*). Key colors: background `#1f1f1f`, surface `#181818`,
  text `#cccccc`, accent `#0078d4`, selection `#04395e`.
- **Light** — palette based on
  [`zed-theme-vscode-light-modern`](https://github.com/XiangpengHao/zed-theme-vscode-light-modern)
  (VSCode *Light Modern*). Key colors: background `#ffffff`, surface `#f8f8f8`,
  text `#3b3b3b`, accent `#005fb8`.

The colors live in `crates/theme/src/theme.rs` (`ThemeColors`). Components never
use literal colors: they use semantic roles via `ui::Color` resolved against the
active theme.

## 8. Testing strategy

- **Every function/action implemented must have tests** (project rule).
- Pure logic (themes, parsing, domain, protocols, localization) → `#[cfg(test)]`
  unit tests.
- Visual/component and UI flows → tests with GPUI's `test-support`
  (`gpui::TestAppContext`) once the logic stage begins.
- Always run: `cargo test --workspace` and `cargo clippy --workspace -- -D warnings`.

## 9. Recorded decisions

- **GPUI via crates.io (`0.2.2`)** instead of path/git to the local checkout —
  for reproducibility. (Reassess if we need APIs only present on `main`.)
- **Icons as embedded SVGs**, abstracted by `IconName`. Each icon resolves to an
  SVG under `assets/icons/` (embedded in `crates/ui/src/assets.rs`) and is rendered
  with `gpui::svg()`, which tints it with the icon's color. SVGs are used instead
  of a glyph font so rendering can't depend on a platform font being matched
  correctly (the FontAwesome font broke across platforms). The artwork is the
  official FontAwesome 6 Free Solid set (Star uses Regular for its outline variant;
  icons under CC BY 4.0), normalized to a square viewBox for a consistent footprint.
- **UI language**: English by default, with a localization layer
  (`crates/bgmail/src/locale.rs`, one file per language under `locale/`) with twelve
  languages, switched at runtime from the settings. The first run takes the system's.
  In Arabic the windows are laid out from right to left, as Gmail's and Thunderbird's.

## 10. How to run

```bash
cargo run -p bgmail        # opens the app
cargo test --workspace    # runs the tests
cargo clippy --workspace  # lint
```
