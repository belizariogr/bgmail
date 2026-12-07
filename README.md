<p align="center">
  <img src="assets/appIcon/BGMail.svg" alt="BGMail icon" width="128" height="128">
</p>

<h1 align="center">BGMail</h1>

A **fast**, **simple** and **elegant** desktop e-mail client, written in Rust on
top of **GPUI** (the GPU-accelerated UI framework from
[Zed](https://github.com/zed-industries/zed)).

> **Status:** works with real accounts (IMAP, POP3, SMTP, Google and Microsoft
> sign-in). What is done and what is left is in [`TODO.md`](TODO.md); the design is
> in [`docs/PLANEJAMENTO.md`](docs/PLANEJAMENTO.md).

## Highlights

- **Fast startup**: native binary, no Electron/web runtime.
- **macOS Mail-style layout**: accounts sidebar, message list and reading pane,
  with a unified toolbar and a status bar.
- **Two themes**: light (VSCode *Light Modern*) and dark (VSCode *Dark Modern*),
  switchable at runtime.
- **Everyday mail**: unified inbox, conversations, drafts, undo and scheduled send,
  filters, signatures, search on the server, unsubscribe, blocked remote images.
- **Twelve languages**: English, Brazilian Portuguese, Spanish, French, German, Italian,
  Russian, Simplified Chinese, Japanese, Korean, Arabic (with the window from right to
  left) and Hindi. The first run follows the system; Settings ▸ General changes it.
- **Keyboard**: Ctrl/Cmd+K opens the command palette, which shows the shortcuts. In the
  list, Gmail's keys: `j` `k` next and previous, `r` `a` `f` reply, reply all and
  forward, `e` archive, `#` delete, `!` junk, `s` star, `m` read or unread, `n` next
  unread, `v` move, `z` undo, `c` compose, `/` search.
- **Cross-platform**: Windows, Linux and macOS.

## Running

Requires the Rust toolchain defined in `rust-toolchain.toml` (installed
automatically by `rustup`).

```bash
cargo run -p bgmail        # opens the app
cargo test --workspace    # runs the tests
cargo clippy --workspace  # lint
```

### HTML reader (native)

Message bodies are rendered **natively inside GPUI** by `crates/html_view`: no
webview, no browser runtime. Blitz (vendored in `vendor/blitz`) parses, styles
and lays out the HTML; the result is painted with GPUI primitives and GPUI's
own text system. Bodies are sanitized first (`lol_html`), remote content is
blocked (loading it on request comes with account sync), and mail wider than
the pane scrolls horizontally. Fidelity against Chromium is tracked in
`spikes/html_render/REPORT.md`.

On Linux the renderer uses fontconfig (loaded at runtime, like GPUI) to pick
fonts the way browsers do.

### macOS: Metal Toolchain (Xcode 26+)

GPUI compiles Metal shaders at build time. On Xcode 26 the Metal Toolchain was
unbundled and must be installed separately:

```bash
xcodebuild -downloadComponent MetalToolchain
```

The project's `.cargo/config.toml` sets `TOOLCHAINS = "com.apple.dt.toolchain.Metal"`
so GPUI's `xcrun -sdk macosx metal` build step finds the installed toolchain.

## Install / Build packages

GitHub Actions runs only for the `release` branch, so you choose when a release
is tested and made:

1. `git push origin main:release` runs the checks (`.github/workflows/ci.yml`)
   on Linux, macOS and Windows.
2. Run the **Release** workflow by hand on that branch (Actions ▸ Release ▸ Run
   workflow ▸ `release`). It bumps the version in `Cargo.toml` (patch by default;
   minor/major, or an exact version, on request), builds every package, creates
   the `v*` tag and publishes the GitHub Release (or a draft, on request).

Pushes to `main`, other branches and pull requests run nothing, so run the
checks locally before merging.

| OS | Packages |
|---|---|
| macOS (Apple silicon, Intel) | `BGMail.app` inside a `.dmg` (min. macOS 10.15.7) |
| Linux x86_64 | `.deb`, `.rpm`, Arch `.pkg.tar.zst`, `.AppImage`, standalone `.tar.gz` |
| Windows x86_64 | NSIS `-setup.exe` (per-user, no admin) and WiX `.msi` |

macOS builds are signed with a Developer ID certificate and notarized (the
`.app` and the `.dmg`). Windows builds are signed only once a certificate is
configured; unsigned, SmartScreen asks for confirmation. On Linux, account passwords are stored through the Secret
Service, so a keyring (GNOME Keyring, KWallet ≥ 5.97, KeePassXC…) must be
running.

On Linux, `install.sh` installs the latest release with your package manager:
the `.deb` on Debian/Ubuntu and derivatives, the `.rpm` on Fedora/RHEL/openSUSE,
the `.pkg.tar.zst` on Arch and derivatives (asks for sudo). Anywhere else, or
with `BGMAIL_INSTALL=local`, it unpacks the standalone build into `~/.local`
without root:

```bash
curl -fL https://github.com/belizariogr/bgmail/releases/latest/download/install.sh | sh
```

These scripts install without a package manager (same layout as Zed's). Only
the system-wide one needs root:

```bash
script/install-linux            # build this checkout, into ~/.local
script/install-linux-system     # build this checkout, into /usr (asks for sudo)
script/uninstall.sh             # remove the ~/.local install; asks before deleting mail
script/install-linux-system --uninstall
```

On Arch Linux (and derivatives), install this checkout as a real pacman package
instead, so pacman tracks, upgrades and removes it:

```bash
script/install-arch        # makepkg -si on crates/bgmail/packaging/linux/PKGBUILD
sudo pacman -R bgmail      # remove; ~/.config/BGMail is kept
```

It installs missing build dependencies (`clang`, plus `rust` unless a rustup
`cargo` is on PATH) and keeps the built package in `target/pacman/`.

To build packages locally, use [cargo-packager](https://github.com/crabnebula-dev/cargo-packager)
(configured in `[package.metadata.packager]` of `crates/bgmail/Cargo.toml`):

```bash
cargo install cargo-packager --locked
cargo packager --release                     # this OS's default formats
cargo packager --release --formats deb       # just one format
```

Packages are written to `target/release/` (or `target/<triple>/release/` with
`--target`). Linux defaults are deb + AppImage + pacman, macOS app + dmg (the
release `.dmg`, with the installer window art, comes from
`script/bundle-macos-dmg target/release/BGMail.app out.dmg`, which needs
`pip install dmgbuild` and signs/notarizes when the `APPLE_*` variables are set),
Windows NSIS (`--formats nsis,wix` for the MSI too). On rolling distros whose
libraries use `.relr.dyn` (e.g. Arch), the AppImage step needs `NO_STRIP=1`
(linuxdeploy's bundled `strip` is too old); release AppImages are built on
Ubuntu 22.04 for wider glibc compatibility. Building on Linux needs the GPUI
development packages, e.g. on Debian/Ubuntu:

```bash
sudo apt install pkg-config clang libxkbcommon-dev libxkbcommon-x11-dev \
  libx11-xcb-dev libxcb1-dev libwayland-dev libvulkan1 libfontconfig-dev libfreetype-dev
```

### Google and Microsoft sign-in in local builds

Copy `.env.example` to `.env` and fill in your OAuth client (desktop app type).
`cargo build` and `script/install-linux*` embed it; `.env` is gitignored and an
empty one is created by the first build. Without a client, Gmail and Outlook are
still offered but sign-in explains that the client isn't configured.

Google: an OAuth client of the desktop type, with the Gmail API enabled. Microsoft:
an app registration (Entra ID) for personal and work accounts, with
`http://localhost` as a "Mobile and desktop applications" redirect, public client
flows allowed, and the `IMAP.AccessAsUser.All` and `SMTP.Send` permissions.

## Updates

BGMail checks GitHub for a new release 10 s after it starts and then every 12
hours (Settings ▸ General ▸ Updates turns this off or checks by hand, as does
BGMail ▸ Check for Updates… on macOS). A newer release's file that matches how
this copy was installed is downloaded, checked against the SHA-256 digest
GitHub publishes, and installed. A dialog then asks to restart into it now
or later; an update that needs the administrator password asks to "Update
now" (password, install, restart) or later. Put off, it stays in the status
bar ("Restart to update" / "Install update") and in Settings:

| Installed with | Updated from | Password |
|---|---|---|
| `install.sh` into `~/.local` | `bgmail-linux-<arch>.tar.gz` | no, silent |
| `script/install-linux-system` (`/usr`, `/usr/local`) | the same tarball | root (polkit, or `sudo`) |
| `.deb`, `.rpm`, Arch package (also `script/install-arch`) | the same format, through apt / dnf·zypper·yum / pacman | root (polkit, or `sudo`) |
| AppImage | the `.AppImage` | only if its folder is not writable |
| macOS `.dmg` | the `.dmg` for the Mac's CPU (same Developer ID required) | only if the app's folder is not writable |
| Windows setup / MSI | the `-setup.exe` / `.msi`, run when BGMail quits or restarts | MSI: Windows asks (UAC) |

Root is requested through the desktop's polkit agent (`pkexec`); without one,
BGMail asks for the password itself and runs `sudo`. Copies built from source
only say that a new version exists. Debug builds and `BGMAIL_NO_UPDATE=1` skip
the automatic checks; `BGMAIL_UPDATE_API=<url>` reads a test release instead of
GitHub's. The work is in `crates/auto_update`.

## Structure

```
crates/
├── theme/   # themes and colors (light/dark)
├── ui/      # reusable visual components (Label, Icon, Button, ListItem…)
├── storage/ # SQLite persistence (mail.db under ~/.config/BGMail/)
├── auto_update/ # self-updates from GitHub Releases
└── bgmail/   # binary: window, layout, UI state and localization
```

## Project documentation

- [`docs/PLANEJAMENTO.md`](docs/PLANEJAMENTO.md) — vision, architecture, scope and
  planned features.
- [`AGENTS.md`](AGENTS.md) — development rules and DOX rail for AI agents and humans.
- [`.dox/`](.dox/) — child DOX contracts per subtree (`crates/`, `docs/`, `assets/`, …).
- [`TODO.md`](TODO.md) — living implementation progress.

## License

MIT.
