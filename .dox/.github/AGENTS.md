# .github/ — GitHub Actions workflows

## Purpose

Continuous integration on the three desktop platforms and release packaging
(installable macOS/Linux/Windows packages built by cargo-packager).

## Ownership

- Owns: `.github/workflows/ci.yml`, `.github/workflows/release.yml`, and any
  future GitHub config (issue templates, dependabot).
- Does not own: the packaging config itself (`[package.metadata.packager]` in
  `crates/bgmail/Cargo.toml`, `crates/bgmail/packaging/`, `build.rs` — see
  `.dox/crates/bgmail/AGENTS.md`), app icons (`.dox/assets/AGENTS.md`), Cargo
  build env (`.dox/.cargo/AGENTS.md`).

## Local Contracts

- **Runs only for `release`** (user preference: no runner time on every push).
  Nothing starts on `main`, other branches, tags or pull requests; don't add
  such triggers. A push to `release` runs `ci.yml`; publishing is always a
  manual `release.yml` run on `release`. Both can be started by hand on another
  branch to check it (`release.yml` with `publish` off).
- **Release flow:** `git push origin main:release`, wait for CI, then Actions ▸
  Release ▸ Run workflow on `release`. If that push is refused, merge
  `release` into `main` first.
- **Never merge a change to `.github/workflows/` into `main` while a Release run
  is going:** GITHUB_TOKEN may not tag or release a commit whose workflows differ
  from the default branch's, and the run fails with 403 at its last job. The
  packages stay as artifacts: push the tag and create the release with them by
  hand (`gh release create --verify-tag --draft`, one file per name).
- `script/install.sh` is LF everywhere (`.gitattributes`): every package job
  uploads it, so the Windows checkout's copy may be the published one.
- **`ci.yml`** (push to `release`, manual):
  - `linux` (ubuntu-22.04): installs GPUI build deps via apt (xkbcommon,
    x11-xcb/xcb, wayland, fontconfig/freetype, Vulkan loader, clang,
    pkg-config), then `cargo fmt --all --check`,
    `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo test --workspace --no-fail-fast` (one failing crate must not hide the others on platforms nobody runs locally).
  - The Linux job also runs `script/test-install`, `script/test-rpm-package`
    (apt `rpm`) and `script/test-arch-package` in an `archlinux:base-devel`
    container (git installed, a user with the runner's uid: makepkg refuses
    root).
  - `macos` (macos-15) and `windows` (windows-latest): `cargo build -p bgmail`
    + `cargo test --workspace --no-fail-fast`; macOS also installs dmgbuild
    1.6.7 in a venv and runs `script/test-macos-dmg`.
  - `greenmail` (ubuntu-22.04): GreenMail `greenmail/standalone:2.1.15`
    service container with the users/ports of
    `crates/protocols/tests/greenmail.sh`; waits for the IMAP greeting, then
    runs the ignored `protocols --test greenmail` and
    `mail_sync --test greenmail_e2e` tests with `BGMAIL_GREENMAIL=1`.
  - Reads no secrets.
- **Release file names** are read by `crates/auto_update` and by the homepage
  (`website/src/lib/releases.ts`, its own repository): renaming, adding or dropping
  a package means updating both.
- **`release.yml`** (manual only). `workflow_dispatch` works only once the
  file is on the default branch.
  - `prepare` (ubuntu, `contents: write`) decides the commit, tag and release
    kind (outputs `sha`, `tag`, `publish`, `draft`, `prerelease`):
    - Manual run with `publish` (default on): tag `v<version>`. `version` is
      the `version` input (leading `v` dropped) or, when blank, the
      `[workspace.package]` version in `Cargo.toml` bumped by the `bump` input
      (`patch` default, `minor`, `major`; a prerelease's patch bump is its final
      version, `1.0.0-beta.1` → `1.0.0`). Fails on anything but `X.Y.Z[-pre]`,
      on an existing tag, when run from anything but `release`,
      or when its workflows differ from `main`'s. A version
      other than `Cargo.toml`'s is committed first (`Cargo.toml` + `Cargo.lock` via
      `cargo metadata`, as `github-actions[bot]`, "Release vX.Y.Z") and pushed to
      `release`, so the packages carry it, and to `main` when that is a
      fast-forward (a warning otherwise); those pushes trigger no other
      workflow (GITHUB_TOKEN). `draft` input (default off).
    - Manual run without `publish`: build only, from any branch.
    - A `-` in the tag makes it a prerelease.
  - `package` matrix (checks out `prepare.sha`): linux-x86_64 (ubuntu-22.04:
    cargo-packager deb + AppImage; then the `bundle-linux` tarball, the deb
    renamed `bgmail-linux-<arch>.deb`, `script/bundle-linux-rpm` (apt `rpm`)
    and `script/bundle-linux-pacman` in an `archlinux:base-devel` container as
    a user with the runner's uid, all from the same `BGMail` binary; stable
    names for `install.sh`), macos-aarch64 and macos-x86_64 (both macos-15;
    x86_64 cross-compiled via `CARGO_BUILD_TARGET` + `--target`: packager
    `app`, then `script/bundle-macos-dmg` → `BGMail_<version>_<arch>.dmg` in
    `target/<triple>/release/`, dmgbuild pinned `DMGBUILD_VERSION`),
    windows-x86_64 (NSIS, WiX msi). Installs `cargo-packager` (pinned
    `CARGO_PACKAGER_VERSION`), builds the release binary before any secret is
    in the environment (on Windows, fails if `BGMail.exe` names a
    `vcruntime*`/`msvcp*` DLL or isn't a windowed app, PE subsystem 2), runs `cargo packager --release --formats …`, uploads the
    packages as `BGMail-<name>` artifacts. macOS packaging and the DMG step
    each retry up to 3 times (`hdiutil` fails now and then on runners:
    "Resource busy").
    Linux: a step before it puts the AppImage's `AppRun` in the packager's cache
    with mode 0755; its own download's 0764 is refused by appimagetool.
  - `release` (when `prepare.publish`): downloads all artifacts, creates the tag
    at `prepare.sha` through the API if missing (only after every package
    built; a draft would otherwise leave it uncreated), then the GitHub Release
    (`softprops/action-gh-release`, generated notes, `draft`/`prerelease` from
    `prepare`).
  - One run per ref at a time (`concurrency`; a running one is never cancelled).
  - Signing is optional and skipped when secrets are absent (unsigned builds
    still succeed). Secrets are only passed to the step that needs them:
    - macOS signing: `APPLE_CERTIFICATE` (base64 .p12 of a **Developer ID
      Application** certificate + key), `APPLE_CERTIFICATE_PASSWORD`,
      `APPLE_SIGNING_IDENTITY` (e.g. `Developer ID Application: … (TEAMID)`;
      injected into the packager config at build time, never committed). The
      workflow imports the .p12 into its own keychain (`$RUNNER_TEMP`, random
      password, `APPLE_KEYCHAIN` in the job env; checks the identity is in it;
      deleted in an `always()` step): the packager deletes its own keychain
      right after signing the .app, before the .dmg is signed. The certificate
      never reaches the packager. Set to BGDesk's certificate (team
      `3Z7C3Q7NMT`, Apple ID notarization), from BGDesk's local `.env`
      (`MACOS_P12_*`, `MACOS_NOTARY_*`).
    - macOS notarization (needs signing), either `APPLE_ID` + `APPLE_PASSWORD`
      (app-specific password) + `APPLE_TEAM_ID` (wins when both are set), or an
      App Store Connect API key: `APPLE_API_KEY` (key id), `APPLE_API_ISSUER`,
      `APPLE_API_PRIVATE_KEY` (the .p8 text, written to `$RUNNER_TEMP` for the
      step only). cargo-packager only signs the `.app` (the notarization vars
      are unset for it: its single stapler call fails on runners, CloudKit
      error 68); `script/bundle-macos-dmg` notarizes and staples the `.app`,
      then signs, notarizes and staples the `.dmg`, with BGDesk's
      IPv6-off/rcodesign fallback for stapling.
      Signed without credentials: warning, not failure.
    - Windows Authenticode: `WINDOWS_CERTIFICATE` (base64 .pfx),
      `WINDOWS_CERTIFICATE_PASSWORD`; imported into the runner's user store and
      its thumbprint injected as `certificate-thumbprint`. CAs no longer issue
      exportable code-signing keys, so a real certificate needs a cloud signer
      (SignPath, Certum SimplySign) in place of this step.
- Toolchain comes from `rust-toolchain.toml` (`rustup toolchain install`);
  caches via `Swatinem/rust-cache@v2`.
- macOS jobs set `TOOLCHAINS=com.apple.dt.toolchain.XcodeDefault` (runner
  Xcode bundles Metal; overrides `.cargo/config.toml`). Release macOS builds
  use `MACOSX_DEPLOYMENT_TARGET=10.15.7` (= packager `minimum-system-version`).
- Never commit secrets or certificate files; never print secret values.
- `BGMAIL_GOOGLE_CLIENT_ID` / `_SECRET` and `BGMAIL_MICROSOFT_CLIENT_ID` (repository secrets) go only to the steps
  that compile the app (binary, packager, Linux bundle), whose binaries embed them.

## Work Guidance

- Keep the apt package list in sync between `ci.yml` and `release.yml`.
- New package formats go in the matrix `formats` (or a Linux packaging step) and the upload globs; packages `install.sh` downloads keep stable `bgmail-linux-<arch>.*` names.
- When bumping cargo-packager, re-check config keys and the desktop template
  variables (`crates/bgmail/packaging/linux/BGMail.desktop`).

## Verification

- `actionlint .github/workflows/*.yml` (release binary from
  github.com/rhysd/actionlint), or at least
  `python3 -c 'import yaml; [yaml.safe_load(open(f)) for f in [".github/workflows/ci.yml", ".github/workflows/release.yml"]]'`.
- Locally mirror the Linux packaging job: `cargo packager --release`.

## Child DOX Index

_(none)_
