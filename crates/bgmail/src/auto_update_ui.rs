//! Updates in the app (the work is the `auto_update` crate's): one
//! [`AutoUpdater`] entity, held by a global, checks 10 s after startup and
//! every 12 hours (Thunderbird's `app.update.interval`), and by hand from
//! Settings ▸ General or BGMail ▸ Check for Updates… on macOS. An update ready
//! to install or run asks the user in a dialog over the main window ([`Prompt`],
//! drawn by `update_dialog`): update now or later, as Thunderbird's "Update Now /
//! Later" prompt. Its status also shows in the status bar ([`indicator`]) while it
//! needs the user, and in full in Settings ([`status_text`]).

use std::path::PathBuf;
use std::time::Duration;

use auto_update::{AssetInfo, Check, Os, ReleaseInfo, ReleaseSource, Status, System};
use gpui::{App, AppContext, Context, Entity, Global};

use crate::locale::{ActiveLanguage, Key, Language};

/// After startup, so the check never competes with opening the window.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(10);
/// Thunderbird's and Firefox's default `app.update.interval` (43200 s).
const CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);

/// The update state of the app.
pub(crate) struct AutoUpdater {
    status: Status,
    /// Settings ▸ General ▸ "Check for updates automatically".
    enabled: bool,
    /// Start the new version once BGMail has quit.
    relaunch: bool,
    /// The version the user put off ("Later"): its dialog doesn't come back
    /// until the next start; the status bar still offers it.
    postponed: Option<String>,
    /// The user chose "Update now": the dialog follows the install through
    /// (progress, password, error) and BGMail restarts once it is installed.
    /// Settings' Install leaves it off: Settings asks for the password itself.
    accepted: bool,
}

/// What the update dialog asks, while it is up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Prompt {
    /// Installed (on Windows: installs as BGMail quits): restart now or later.
    Restart { version: String },
    /// Downloaded; installing it needs root: update now or later.
    Install { version: String },
    /// polkit could not ask for the password after "Update now", so the dialog
    /// does (`wrong`: the last one was refused).
    Password { version: String, wrong: bool },
    /// Installing after "Update now"; it can be hidden.
    Installing { version: String },
    /// "Update now" failed.
    Failed(String),
}

/// The dialog for `status`, given the version put off and whether the user chose
/// "Update now"; `None` keeps it down.
pub(crate) fn prompt(status: &Status, postponed: Option<&str>, accepted: bool) -> Option<Prompt> {
    let fresh = |version: &str| postponed != Some(version);
    match status {
        // Also after "Update now": it stays up should a draft keep BGMail from quitting.
        Status::Updated { version, .. } if fresh(version) => Some(Prompt::Restart {
            version: version.clone(),
        }),
        Status::ReadyToInstall(prepared) if fresh(&prepared.version) => Some(Prompt::Install {
            version: prepared.version.clone(),
        }),
        Status::NeedsPassword { prepared, wrong } if accepted && fresh(&prepared.version) => {
            Some(Prompt::Password {
                version: prepared.version.clone(),
                wrong: *wrong,
            })
        }
        Status::Installing { version } if accepted => Some(Prompt::Installing {
            version: version.clone(),
        }),
        Status::Errored(error) if accepted => Some(Prompt::Failed(error.clone())),
        _ => None,
    }
}

/// Whether an install that ended in `status` restarts BGMail: only after "Update now".
fn restarts_after_install(accepted: bool, status: &Status) -> bool {
    accepted && matches!(status, Status::Updated { .. })
}

/// The version an update waiting for the user brings.
fn waiting_version(status: &Status) -> Option<&str> {
    match status {
        Status::ReadyToInstall(prepared) | Status::NeedsPassword { prepared, .. } => {
            Some(&prepared.version)
        }
        Status::Updated { version, .. } => Some(version),
        _ => None,
    }
}

struct GlobalAutoUpdater(Entity<AutoUpdater>);

impl Global for GlobalAutoUpdater {}

/// GitHub Releases, through `protocols::release`.
struct GitHub;

impl ReleaseSource for GitHub {
    fn latest(&self) -> Result<ReleaseInfo, String> {
        // A staging or test release instead of GitHub's (same JSON).
        let release = match std::env::var("BGMAIL_UPDATE_API") {
            Ok(url) => protocols::release::latest_release_at(&url),
            Err(_) => protocols::release::latest_release(auto_update::REPO),
        }
        .map_err(|e| e.message)?;
        Ok(ReleaseInfo {
            tag: release.tag_name,
            assets: release
                .assets
                .into_iter()
                .map(|asset| AssetInfo {
                    name: asset.name,
                    url: asset.browser_download_url,
                    size: asset.size,
                    digest: asset.digest,
                })
                .collect(),
        })
    }

    fn download(
        &self,
        url: &str,
        dest: &std::path::Path,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), String> {
        protocols::release::download(url, dest, progress).map_err(|e| e.message)
    }
}

/// Downloads and the install script: `~/.config/BGMail/updates`.
fn updates_dir() -> PathBuf {
    crate::config::config_path()
        .map(|config| config.with_file_name("updates"))
        .unwrap_or_else(|| std::env::temp_dir().join("bgmail-updates"))
}

/// Creates the updater and schedules its checks (`enabled`: the saved setting).
pub(crate) fn init(enabled: bool, cx: &mut App) {
    let updater = cx.new(|cx| {
        // Held by a global, so it outlives the windows and sees the quit.
        cx.on_app_quit(|this: &mut AutoUpdater, _| {
            auto_update::on_quit(&this.status, this.relaunch);
            async {}
        })
        .detach();
        AutoUpdater {
            status: Status::Idle,
            enabled,
            relaunch: false,
            postponed: None,
            accepted: false,
        }
    });
    cx.set_global(GlobalAutoUpdater(updater.clone()));
    if !auto_update::automatic_checks_allowed() {
        return;
    }
    let updater = updater.downgrade();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(FIRST_CHECK_DELAY).await;
        loop {
            let alive = updater.update(cx, |this, cx| {
                if this.enabled {
                    this.check(false, cx);
                }
            });
            if alive.is_err() {
                break;
            }
            cx.background_executor().timer(CHECK_INTERVAL).await;
        }
    })
    .detach();
}

/// Turns the automatic checks on or off. Turned on, one runs now rather than at the
/// next interval (up to 12 h away), as turning it on is when the user expects one.
pub(crate) fn set_enabled(enabled: bool, cx: &mut App) {
    if let Some(updater) = AutoUpdater::get(cx) {
        updater.update(cx, |this, cx| {
            let check = checks_when_set(
                this.enabled,
                enabled,
                auto_update::automatic_checks_allowed(),
            );
            this.enabled = enabled;
            if check {
                this.check(false, cx);
            }
        });
    }
}

/// Whether setting the automatic checks to `enabled` (from `was`) starts one now: only
/// when turned on, where automatic checks may run at all (release builds).
fn checks_when_set(was: bool, enabled: bool, allowed: bool) -> bool {
    enabled && !was && allowed
}

/// A check asked for by the user.
pub(crate) fn check_now(cx: &mut App) {
    if let Some(updater) = AutoUpdater::get(cx) {
        updater.update(cx, |this, cx| this.check(true, cx));
    }
}

/// Quits (unless a draft keeps BGMail open) and starts the installed version.
pub(crate) fn restart(cx: &mut App) {
    crate::schedule_quit_then(cx, |cx| {
        if let Some(updater) = AutoUpdater::get(cx) {
            updater.update(cx, |this, _| this.relaunch = true);
        }
    });
}

/// Whether a check may start now. One already found waits for the user (or a
/// restart) instead of being looked for again.
pub(crate) fn should_check(status: &Status) -> bool {
    !status.busy()
        && !matches!(
            status,
            Status::ReadyToInstall(_) | Status::NeedsPassword { .. } | Status::Updated { .. }
        )
}

impl AutoUpdater {
    pub(crate) fn get(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalAutoUpdater>()
            .map(|global| global.0.clone())
    }

    pub(crate) fn status(&self) -> &Status {
        &self.status
    }

    /// An updater at `status`, with no checks scheduled (`accepted`: after "Update now").
    #[cfg(test)]
    pub(crate) fn for_tests(status: Status, accepted: bool) -> Self {
        AutoUpdater {
            status,
            enabled: false,
            relaunch: false,
            postponed: None,
            accepted,
        }
    }

    /// Moves the update on as a check or an install elsewhere (Settings) would.
    #[cfg(test)]
    pub(crate) fn set_status_for_tests(&mut self, status: Status, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    /// What the update dialog asks now, if it is up.
    pub(crate) fn prompt(&self) -> Option<Prompt> {
        prompt(&self.status, self.postponed.as_deref(), self.accepted)
    }

    /// "Update now" / "Restart now": installs the update (`password`: typed into
    /// the dialog after polkit could not ask) and restarts into it.
    pub(crate) fn accept(&mut self, password: Option<String>, cx: &mut Context<Self>) {
        match &self.status {
            // Not inside this update: quitting updates the updater too.
            Status::Updated { .. } => cx.defer(restart),
            Status::ReadyToInstall(_) | Status::NeedsPassword { .. } => {
                self.install(password, cx);
                self.accepted = true;
            }
            _ => {}
        }
    }

    /// "Later": the dialog goes until the next start; the status bar keeps the
    /// update. Closing a failure, or hiding an install, only closes the dialog
    /// (a hidden install doesn't restart BGMail).
    pub(crate) fn postpone(&mut self, cx: &mut Context<Self>) {
        if let Some(version) = waiting_version(&self.status) {
            self.postponed = Some(version.to_owned());
        }
        self.accepted = false;
        cx.notify();
    }

    /// Looks for a newer release in the background; downloads and, when no
    /// password is needed, installs it. `manual`: report every result.
    pub(crate) fn check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if !should_check(&self.status) {
            return;
        }
        // A new check isn't the "Update now" of an earlier (failed) one.
        self.accepted = false;
        self.status = Status::Checking;
        cx.notify();
        let (tx, rx) = async_channel::unbounded();
        cx.background_spawn(async move {
            let dir = updates_dir();
            let installer = System {
                updates_dir: dir.clone(),
            };
            let check = Check {
                manual,
                current_version: env!("CARGO_PKG_VERSION"),
                install: auto_update::detect(),
                arch: std::env::consts::ARCH,
                updates_dir: &dir,
            };
            auto_update::check(&GitHub, &installer, check, &mut |status| {
                let _ = tx.send_blocking(status);
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(status) = rx.recv().await {
                let applied = this.update(cx, |this, cx| {
                    this.status = status;
                    cx.notify();
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Installs a downloaded update that needs root. `password`: typed into
    /// BGMail after polkit could not ask (used only then).
    pub(crate) fn install(&mut self, password: Option<String>, cx: &mut Context<Self>) {
        let (prepared, password) = match &self.status {
            Status::ReadyToInstall(prepared) => (prepared.clone(), None),
            Status::NeedsPassword { prepared, .. } => (prepared.clone(), password),
            _ => return,
        };
        // From Settings, unless `accept` says otherwise.
        self.accepted = false;
        let elevation = auto_update::elevation_for(
            Os::current(),
            password,
            Key::UpdatesAdminPrompt.tr(cx.language()),
        );
        self.status = Status::Installing {
            version: prepared.version.clone(),
        };
        cx.notify();
        let installed = cx.background_spawn(async move {
            let installer = System {
                updates_dir: updates_dir(),
            };
            auto_update::install_with_root(&installer, prepared, elevation)
        });
        cx.spawn(async move |this, cx| {
            let status = installed.await;
            this.update(cx, |this, cx| {
                // "Update now" ends in the new version.
                if restarts_after_install(this.accepted, &status) {
                    cx.defer(restart);
                }
                this.status = status;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// What the status bar offers when the updater needs the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Indicator {
    /// Installed: restart to run it.
    Restart,
    /// Downloaded; installing it needs the password.
    Install,
    /// A new version this copy can't install.
    Available,
    Failed,
}

impl Indicator {
    pub(crate) fn label(self) -> Key {
        match self {
            Indicator::Restart => Key::StatusUpdateRestart,
            Indicator::Install => Key::StatusUpdateInstall,
            Indicator::Available => Key::StatusUpdateAvailable,
            Indicator::Failed => Key::StatusUpdateFailed,
        }
    }
}

pub(crate) fn indicator(status: &Status) -> Option<Indicator> {
    match status {
        Status::Updated { .. } => Some(Indicator::Restart),
        Status::ReadyToInstall(_) | Status::NeedsPassword { .. } => Some(Indicator::Install),
        Status::Available { .. } => Some(Indicator::Available),
        Status::Errored(_) => Some(Indicator::Failed),
        _ => None,
    }
}

/// The updater's status for Settings, and the error detail below it.
pub(crate) fn status_text(status: &Status, language: Language) -> Option<(String, Option<String>)> {
    let with = |key: Key, version: &str| key.tr(language).replace("{version}", version);
    Some(match status {
        Status::Idle => return None,
        Status::Checking => (Key::UpdatesChecking.tr(language).into(), None),
        Status::UpToDate => (Key::UpdatesUpToDate.tr(language).into(), None),
        Status::CheckFailed(error) => (
            Key::UpdatesCheckFailed.tr(language).into(),
            Some(error.clone()),
        ),
        Status::Downloading {
            version,
            received,
            total,
        } => {
            let text = with(Key::UpdatesDownloading, version);
            if *total > 0 {
                let percent = (received.saturating_mul(100) / total).min(100);
                (format!("{text} {percent}%"), None)
            } else {
                (text, None)
            }
        }
        Status::ReadyToInstall(prepared) => (with(Key::UpdatesReady, &prepared.version), None),
        Status::NeedsPassword { prepared, .. } => {
            (with(Key::UpdatesPassword, &prepared.version), None)
        }
        Status::Installing { version } => (with(Key::UpdatesInstalling, version), None),
        Status::Updated {
            version,
            apply_on_quit,
            ..
        } => {
            let key = if apply_on_quit.is_some() {
                Key::UpdatesInstallOnRestart
            } else {
                Key::UpdatesInstalled
            };
            (with(key, version), None)
        }
        Status::Available { version } => (with(Key::UpdatesAvailable, version), None),
        Status::Errored(error) => (Key::UpdatesFailed.tr(language).into(), Some(error.clone())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use auto_update::{Install, Package, Prepared};

    #[test]
    fn turning_the_checks_on_checks_at_once() {
        assert!(checks_when_set(false, true, true));
        assert!(
            !checks_when_set(true, true, true),
            "already on: its timer runs"
        );
        assert!(!checks_when_set(true, false, true), "turned off");
        assert!(
            !checks_when_set(false, true, false),
            "debug builds never check"
        );
    }

    fn prepared() -> Prepared {
        Prepared {
            version: "0.3.0".into(),
            install: Install::Package(Package::Pacman),
            file: "/u/f".into(),
        }
    }

    fn updated(apply_on_quit: Option<Prepared>) -> Status {
        Status::Updated {
            version: "0.3.0".into(),
            install: Install::Package(Package::Pacman),
            apply_on_quit,
        }
    }

    #[test]
    fn the_dialog_asks_for_an_update_waiting_on_the_user() {
        let version = || "0.3.0".to_string();
        assert_eq!(
            prompt(&updated(None), None, false),
            Some(Prompt::Restart { version: version() })
        );
        assert_eq!(
            prompt(&updated(Some(prepared())), None, false),
            Some(Prompt::Restart { version: version() }),
            "Windows installs as it quits"
        );
        assert_eq!(
            prompt(&Status::ReadyToInstall(prepared()), None, false),
            Some(Prompt::Install { version: version() })
        );
        let needs_password = Status::NeedsPassword {
            prepared: prepared(),
            wrong: true,
        };
        assert_eq!(
            prompt(&needs_password, None, true),
            Some(Prompt::Password {
                version: version(),
                wrong: true
            })
        );
        assert_eq!(
            prompt(&needs_password, None, false),
            None,
            "Settings asks for it there"
        );
        // polkit cancelled: asked again.
        assert_eq!(
            prompt(&Status::ReadyToInstall(prepared()), None, true),
            Some(Prompt::Install { version: version() })
        );
        for quiet in [
            Status::Idle,
            Status::Checking,
            Status::UpToDate,
            Status::CheckFailed("x".into()),
            Status::Available { version: version() },
            Status::Downloading {
                version: version(),
                received: 1,
                total: 2,
            },
        ] {
            assert_eq!(prompt(&quiet, None, false), None, "{quiet:?}");
        }
    }

    #[test]
    fn later_puts_off_that_version_only() {
        let later = Some("0.3.0");
        assert_eq!(prompt(&updated(None), later, false), None);
        assert_eq!(
            prompt(&Status::ReadyToInstall(prepared()), later, false),
            None
        );
        assert_eq!(
            prompt(&Status::ReadyToInstall(prepared()), Some("0.2.0"), false),
            Some(Prompt::Install {
                version: "0.3.0".into()
            }),
            "a newer version asks again"
        );
    }

    #[test]
    fn update_now_follows_the_install_through() {
        let installing = Status::Installing {
            version: "0.3.0".into(),
        };
        assert_eq!(
            prompt(&installing, None, true),
            Some(Prompt::Installing {
                version: "0.3.0".into()
            })
        );
        assert_eq!(prompt(&installing, None, false), None, "from Settings");
        let failed = Status::Errored("disk full".into());
        assert_eq!(
            prompt(&failed, None, true),
            Some(Prompt::Failed("disk full".into()))
        );
        assert_eq!(
            prompt(&failed, None, false),
            None,
            "a quiet check's failure"
        );
        assert_eq!(
            prompt(&updated(None), None, true),
            Some(Prompt::Restart {
                version: "0.3.0".into()
            }),
            "still there if a draft keeps BGMail open"
        );
    }

    #[test]
    fn only_update_now_restarts_once_installed() {
        assert!(restarts_after_install(true, &updated(None)));
        assert!(
            !restarts_after_install(false, &updated(None)),
            "from Settings"
        );
        assert!(!restarts_after_install(
            true,
            &Status::ReadyToInstall(prepared())
        ));
        assert!(!restarts_after_install(true, &Status::Errored("x".into())));
    }

    #[gpui::test]
    fn restart_now_quits_into_the_new_version(cx: &mut gpui::TestAppContext) {
        let updater = cx.new(|_| AutoUpdater::for_tests(updated(None), false));
        cx.update(|cx| cx.set_global(GlobalAutoUpdater(updater.clone())));
        updater.update(cx, |updater, cx| updater.accept(None, cx));
        cx.run_until_parked();
        updater.read_with(cx, |updater, _| {
            assert!(updater.relaunch, "starts the new version as it quits");
            assert!(updater.prompt().is_some(), "up until BGMail is gone");
        });
    }

    #[gpui::test]
    fn later_and_hiding_close_the_dialog(cx: &mut gpui::TestAppContext) {
        let updater = cx.new(|_| AutoUpdater::for_tests(updated(None), false));
        updater.update(cx, |updater, cx| updater.postpone(cx));
        updater.read_with(cx, |updater, _| {
            assert_eq!(updater.postponed.as_deref(), Some("0.3.0"));
            assert!(updater.prompt().is_none());
        });
        let installing = Status::Installing {
            version: "0.3.0".into(),
        };
        let updater = cx.new(|_| AutoUpdater::for_tests(installing, true));
        updater.update(cx, |updater, cx| {
            assert!(updater.prompt().is_some());
            updater.postpone(cx);
            assert!(updater.prompt().is_none(), "hidden");
            assert!(!updater.accepted, "and won't restart BGMail");
            assert_eq!(updater.postponed, None, "Restart still asks once installed");
        });
    }

    #[test]
    fn the_waiting_version_is_the_one_put_off() {
        assert_eq!(waiting_version(&updated(None)), Some("0.3.0"));
        assert_eq!(
            waiting_version(&Status::ReadyToInstall(prepared())),
            Some("0.3.0")
        );
        assert_eq!(waiting_version(&Status::Errored("x".into())), None);
    }

    #[test]
    fn found_updates_are_not_looked_for_again() {
        assert!(should_check(&Status::Idle));
        assert!(should_check(&Status::UpToDate));
        assert!(should_check(&Status::Errored("x".into())));
        assert!(should_check(&Status::Available {
            version: "1".into()
        }));
        assert!(!should_check(&Status::Checking));
        assert!(!should_check(&Status::ReadyToInstall(prepared())));
        assert!(!should_check(&updated(None)));
    }

    #[test]
    fn the_status_bar_shows_only_what_needs_the_user() {
        assert_eq!(indicator(&updated(None)), Some(Indicator::Restart));
        assert_eq!(
            indicator(&Status::NeedsPassword {
                prepared: prepared(),
                wrong: true
            }),
            Some(Indicator::Install)
        );
        assert_eq!(
            indicator(&Status::Available {
                version: "1".into()
            }),
            Some(Indicator::Available)
        );
        assert_eq!(
            indicator(&Status::Errored("x".into())),
            Some(Indicator::Failed)
        );
        for quiet in [
            Status::Idle,
            Status::Checking,
            Status::UpToDate,
            Status::CheckFailed("x".into()),
            Status::Downloading {
                version: "1".into(),
                received: 1,
                total: 2,
            },
        ] {
            assert_eq!(indicator(&quiet), None, "{quiet:?}");
        }
        for indicator in [
            Indicator::Restart,
            Indicator::Install,
            Indicator::Available,
            Indicator::Failed,
        ] {
            assert!(!indicator.label().tr(Language::English).is_empty());
        }
    }

    #[test]
    fn settings_describe_every_status() {
        let en = Language::English;
        assert_eq!(status_text(&Status::Idle, en), None);
        let (text, _) = status_text(
            &Status::Downloading {
                version: "0.3.0".into(),
                received: 50,
                total: 200,
            },
            en,
        )
        .unwrap();
        assert_eq!(text, "Downloading BGMail 0.3.0… 25%");
        let (text, detail) = status_text(&Status::Errored("disk full".into()), en).unwrap();
        assert_eq!(text, "The update could not be installed.");
        assert_eq!(detail.as_deref(), Some("disk full"));
        let (restart, _) = status_text(&updated(None), Language::Portuguese).unwrap();
        assert!(
            restart.contains("0.3.0") && restart.contains("Reinicie"),
            "{restart}"
        );
        let (windows, _) = status_text(&updated(Some(prepared())), en).unwrap();
        assert!(windows.contains("when BGMail restarts"), "{windows}");
        let (ready, _) = status_text(&Status::ReadyToInstall(prepared()), en).unwrap();
        assert!(ready.contains("0.3.0") && !ready.contains("{version}"));
    }
}
