//! Telling the user that an account lost its sign-in, as Thunderbird does: a refusal
//! that isn't a passing server problem (those read as offline and are retried by the
//! engine) opens a dialog over the main window that says so and offers to sign in
//! again or enter the new password, to try again, or to put it off. The account in the
//! sidebar and the status bar keep saying it until it is fixed.
//!
//! A refusal is checked once more, a few seconds later, before it is believed: a
//! server can turn a good password or token away for a moment (Office 365 does), and
//! a dialog for that would only be noise. Credentials missing from the keychain need
//! no second look.

use std::collections::HashSet;
use std::time::Duration;

use mail_sync::AccountStatus;

use crate::account_setup::{AccountHealth, SignInWith};
use crate::locale::{Key, Language};

/// How long after a first refusal the account is tried once more.
pub(crate) const RECHECK_DELAY: Duration = Duration::from_secs(5);

/// What the main window knows about the refusals of each account.
#[derive(Debug, Default)]
pub(crate) struct SignInAlerts {
    /// Refused once: tried again before anything is said.
    rechecking: HashSet<i64>,
    /// Refused again after that check, until a sign-in works.
    refused: HashSet<i64>,
    /// "Later": no dialog until the account is tried again.
    put_off: HashSet<i64>,
}

impl SignInAlerts {
    /// Follows an account's new status. `true` asks for the one check of a first
    /// refusal, [`RECHECK_DELAY`] from now.
    pub(crate) fn on_status(&mut self, account_id: i64, status: &AccountStatus) -> bool {
        match status {
            AccountStatus::AuthFailed { .. } => {
                if self.rechecking.remove(&account_id) || self.refused.contains(&account_id) {
                    self.refused.insert(account_id);
                    false
                } else {
                    self.rechecking.insert(account_id);
                    true
                }
            }
            // Signed in: whatever was refused before is over.
            AccountStatus::Syncing { .. } | AccountStatus::Idle { .. } => {
                self.forget(account_id);
                false
            }
            // Tried again (by the user, the check or new credentials): a new refusal
            // asks again.
            AccountStatus::Connecting => {
                self.put_off.remove(&account_id);
                false
            }
            AccountStatus::Offline { .. } | AccountStatus::Error { .. } => false,
        }
    }

    /// A first refusal waits for its check: it isn't shown as one yet.
    pub(crate) fn rechecking(&self, account_id: i64) -> bool {
        self.rechecking.contains(&account_id)
    }

    /// Whether the account needs new credentials from the user: refused after the
    /// check, or with none stored (`start_failed`).
    pub(crate) fn needs_user(
        &self,
        account_id: i64,
        health: AccountHealth,
        start_failed: bool,
    ) -> bool {
        health.needs_sign_in() && (start_failed || self.refused.contains(&account_id))
    }

    /// Whether the dialog asks about the account: it needs the user, who hasn't put
    /// it off.
    pub(crate) fn prompts(
        &self,
        account_id: i64,
        health: AccountHealth,
        start_failed: bool,
    ) -> bool {
        self.needs_user(account_id, health, start_failed) && !self.put_off.contains(&account_id)
    }

    /// "Later", or an answer that is on its way (a new sign-in, a password).
    pub(crate) fn put_off(&mut self, account_id: i64) {
        self.put_off.insert(account_id);
    }

    /// The user asks to see the dialog again (the sidebar or the status bar).
    pub(crate) fn bring_back(&mut self, account_id: i64) {
        self.put_off.remove(&account_id);
    }

    /// The account signed in, or is gone.
    pub(crate) fn forget(&mut self, account_id: i64) {
        self.rechecking.remove(&account_id);
        self.refused.remove(&account_id);
        self.put_off.remove(&account_id);
    }
}

/// Title and text of the dialog for the account `email`: signed in with
/// `oauth_provider` (an `AuthKind::OAuth2` id) or with a password, refused by the
/// server or with nothing stored on this computer (`missing`).
pub(crate) fn texts(
    email: &str,
    oauth_provider: Option<&str>,
    missing: bool,
    language: Language,
) -> (String, String) {
    let title = Key::SignInAlertTitle
        .tr(language)
        .replace("{account}", email);
    let body = match (oauth_provider, missing) {
        (Some(provider), false) => {
            let name = SignInWith::from_id(provider).map_or(provider, |with| with.name());
            Key::SignInAlertOAuth
                .tr(language)
                .replace("{provider}", name)
        }
        (Some(_), true) => Key::SignInAlertOAuthMissing.tr(language).to_string(),
        (None, false) => Key::SignInAlertPassword.tr(language).to_string(),
        (None, true) => Key::SignInAlertPasswordMissing.tr(language).to_string(),
    };
    (title, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused() -> AccountStatus {
        AccountStatus::AuthFailed { error: "no".into() }
    }

    #[test]
    fn a_refusal_is_checked_once_before_it_is_believed() {
        let mut alerts = SignInAlerts::default();
        let failed = AccountHealth::SignInFailed;
        assert!(alerts.on_status(1, &refused()));
        assert!(alerts.rechecking(1));
        assert!(!alerts.needs_user(1, failed, false));
        assert!(!alerts.prompts(1, failed, false));

        // The check connects again and is refused again: now it's said.
        assert!(!alerts.on_status(1, &AccountStatus::Connecting));
        assert!(!alerts.on_status(1, &refused()));
        assert!(!alerts.rechecking(1));
        assert!(alerts.needs_user(1, failed, false));
        assert!(alerts.prompts(1, failed, false));
    }

    #[test]
    fn a_passing_refusal_says_nothing() {
        let mut alerts = SignInAlerts::default();
        assert!(alerts.on_status(1, &refused()));
        alerts.on_status(1, &AccountStatus::Connecting);
        alerts.on_status(1, &AccountStatus::Idle { last_sync: 5 });
        assert!(!alerts.rechecking(1));
        assert!(!alerts.needs_user(1, AccountHealth::SignInFailed, false));
        // A later refusal is checked again, as a first one.
        assert!(alerts.on_status(1, &refused()));
    }

    #[test]
    fn put_off_until_tried_again() {
        let mut alerts = SignInAlerts::default();
        let failed = AccountHealth::SignInFailed;
        alerts.on_status(1, &refused());
        alerts.on_status(1, &refused());
        alerts.put_off(1);
        assert!(alerts.needs_user(1, failed, false));
        assert!(!alerts.prompts(1, failed, false));

        // Trying again and being refused asks again, with no second check.
        alerts.on_status(1, &AccountStatus::Connecting);
        assert!(!alerts.on_status(1, &refused()));
        assert!(alerts.prompts(1, failed, false));

        alerts.put_off(1);
        alerts.bring_back(1);
        assert!(alerts.prompts(1, failed, false));
    }

    #[test]
    fn offline_or_an_error_changes_nothing() {
        let mut alerts = SignInAlerts::default();
        alerts.on_status(1, &refused());
        let offline = AccountStatus::Offline {
            error: "down".into(),
            retry_in_secs: 5,
        };
        assert!(!alerts.on_status(1, &offline));
        assert!(!alerts.on_status(1, &AccountStatus::Error { error: "x".into() }));
        assert!(alerts.rechecking(1));
    }

    #[test]
    fn missing_credentials_ask_at_once() {
        let alerts = SignInAlerts::default();
        assert!(alerts.prompts(2, AccountHealth::PasswordMissing, true));
        assert!(alerts.prompts(2, AccountHealth::SignInFailed, true));
        // Only states new credentials fix.
        assert!(!alerts.prompts(2, AccountHealth::SignInUnavailable, true));
        assert!(!alerts.prompts(2, AccountHealth::UpToDate, false));
    }

    #[test]
    fn forgetting_an_account_clears_it() {
        let mut alerts = SignInAlerts::default();
        alerts.on_status(3, &refused());
        alerts.on_status(3, &refused());
        alerts.put_off(3);
        alerts.forget(3);
        assert!(!alerts.needs_user(3, AccountHealth::SignInFailed, false));
        assert!(!alerts.rechecking(3));
    }

    #[test]
    fn the_dialog_says_who_refused_and_what_to_do() {
        let en = Language::English;
        let (title, body) = texts("me@gmail.com", Some("google"), false, en);
        assert!(title.contains("me@gmail.com"), "{title}");
        assert!(body.contains("Google"), "{body}");
        assert!(!body.contains("{provider}"));
        let (_, body) = texts("me@outlook.com", Some("microsoft"), false, en);
        assert!(body.contains("Microsoft"), "{body}");
        let bodies = [
            texts("a@b.c", Some("google"), true, en).1,
            texts("a@b.c", None, false, en).1,
            texts("a@b.c", None, true, en).1,
        ];
        assert_eq!(
            bodies,
            [
                Key::SignInAlertOAuthMissing.tr(en),
                Key::SignInAlertPassword.tr(en),
                Key::SignInAlertPasswordMissing.tr(en),
            ]
        );
        // Every language fills both placeholders.
        for language in Language::ALL {
            let (title, body) = texts("me@x.com", Some("google"), false, language);
            assert!(title.contains("me@x.com"), "{language:?}: {title}");
            assert!(body.contains("Google"), "{language:?}: {body}");
        }
    }
}
