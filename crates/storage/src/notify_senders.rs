//! Senders whose new mail does or doesn't notify.
//!
//! A sender is muted by the user or, as Gmail and Thunderbird keep spam out of their
//! new-mail alerts, automatically when their mail lands in Junk. An allowed sender is
//! the user's exception: always notified and never muted automatically again. One row
//! per address, so a sender is never on both lists.

use rusqlite::{params, OptionalExtension};

use crate::Database;

/// What the user (or Junk) decided about a sender's notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SenderRule {
    /// Their new mail doesn't notify.
    Muted,
    /// Their new mail notifies, and Junk never mutes them.
    Allowed,
}

/// One sender of [`Database::notify_senders`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifySender {
    /// In lowercase.
    pub email: String,
    pub rule: SenderRule,
    /// Muted because their mail landed in Junk, not by the user.
    pub automatic: bool,
}

/// The form addresses are kept and looked up in; `None` for no address.
fn normalized(email: &str) -> Option<String> {
    let email = email.trim().to_lowercase();
    (!email.is_empty()).then_some(email)
}

impl Database {
    /// Every sender with a rule, sorted by address.
    pub fn notify_senders(&self) -> rusqlite::Result<Vec<NotifySender>> {
        self.conn()
            .prepare("SELECT email, allowed, automatic FROM notify_senders ORDER BY email")?
            .query_map([], |row| {
                Ok(NotifySender {
                    email: row.get(0)?,
                    rule: if row.get::<_, bool>(1)? {
                        SenderRule::Allowed
                    } else {
                        SenderRule::Muted
                    },
                    automatic: row.get(2)?,
                })
            })?
            .collect()
    }

    /// The rule of a sender, if any.
    pub fn sender_rule(&self, email: &str) -> rusqlite::Result<Option<SenderRule>> {
        let Some(email) = normalized(email) else {
            return Ok(None);
        };
        let allowed: Option<bool> = self
            .conn()
            .query_row(
                "SELECT allowed FROM notify_senders WHERE email = ?1",
                params![email],
                |row| row.get(0),
            )
            .optional()?;
        Ok(allowed.map(|allowed| {
            if allowed {
                SenderRule::Allowed
            } else {
                SenderRule::Muted
            }
        }))
    }

    /// Whether new mail from `email` must not notify.
    pub fn sender_muted(&self, email: &str) -> rusqlite::Result<bool> {
        Ok(self.sender_rule(email)? == Some(SenderRule::Muted))
    }

    /// The user's choice for a sender: a rule, or `None` to drop theirs (Junk may then
    /// mute them again).
    pub fn set_sender_rule(&self, email: &str, rule: Option<SenderRule>) -> rusqlite::Result<()> {
        let Some(email) = normalized(email) else {
            return Ok(());
        };
        match rule {
            Some(rule) => self.conn().execute(
                "INSERT INTO notify_senders (email, allowed, automatic) VALUES (?1, ?2, 0)
                 ON CONFLICT(email) DO UPDATE SET allowed = excluded.allowed, automatic = 0",
                params![email, rule == SenderRule::Allowed],
            ),
            None => self.conn().execute(
                "DELETE FROM notify_senders WHERE email = ?1",
                params![email],
            ),
        }
        .map(|_| ())
    }

    /// Mutes a sender whose mail landed in Junk, unless the user already decided about
    /// them. Returns whether they were muted now.
    pub fn mute_sender_from_junk(&self, email: &str) -> rusqlite::Result<bool> {
        let Some(email) = normalized(email) else {
            return Ok(false);
        };
        self.conn()
            .execute(
                "INSERT OR IGNORE INTO notify_senders (email, allowed, automatic)
                 VALUES (?1, 0, 1)",
                params![email],
            )
            .map(|inserted| inserted > 0)
    }

    /// Lifts a mute that Junk set, when the user takes the sender's mail out of it; a
    /// mute the user chose stays.
    pub fn unmute_sender_from_junk(&self, email: &str) -> rusqlite::Result<()> {
        let Some(email) = normalized(email) else {
            return Ok(());
        };
        self.conn()
            .execute(
                "DELETE FROM notify_senders WHERE email = ?1 AND allowed = 0 AND automatic = 1",
                params![email],
            )
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::{NotifySender, SenderRule};
    use crate::test_support::remote_db;

    #[test]
    fn a_sender_has_one_rule_whatever_the_case_of_the_address() {
        let (_file, db, _) = remote_db();
        db.set_sender_rule("Spam@Shop.com ", Some(SenderRule::Muted))
            .unwrap();
        db.set_sender_rule("friend@b.c", Some(SenderRule::Allowed))
            .unwrap();
        assert!(db.sender_muted("spam@shop.com").unwrap());
        assert!(!db.sender_muted("friend@b.c").unwrap());
        assert!(!db.sender_muted("nobody@b.c").unwrap());

        // The other list takes them over.
        db.set_sender_rule("SPAM@shop.com", Some(SenderRule::Allowed))
            .unwrap();
        assert_eq!(
            db.notify_senders().unwrap(),
            [
                NotifySender {
                    email: "friend@b.c".into(),
                    rule: SenderRule::Allowed,
                    automatic: false,
                },
                NotifySender {
                    email: "spam@shop.com".into(),
                    rule: SenderRule::Allowed,
                    automatic: false,
                },
            ]
        );
        db.set_sender_rule("spam@shop.com", None).unwrap();
        assert_eq!(db.sender_rule("spam@shop.com").unwrap(), None);
    }

    #[test]
    fn junk_mutes_only_senders_the_user_left_alone() {
        let (_file, db, _) = remote_db();
        assert!(db.mute_sender_from_junk("Ads@Spam.test").unwrap());
        assert!(!db.mute_sender_from_junk("ads@spam.test").unwrap(), "once");
        assert_eq!(
            db.notify_senders().unwrap(),
            [NotifySender {
                email: "ads@spam.test".into(),
                rule: SenderRule::Muted,
                automatic: true,
            }]
        );

        db.set_sender_rule("friend@b.c", Some(SenderRule::Allowed))
            .unwrap();
        assert!(!db.mute_sender_from_junk("friend@b.c").unwrap());
        assert!(!db.sender_muted("friend@b.c").unwrap(), "allowed stays");

        // No address, no rule.
        assert!(!db.mute_sender_from_junk("  ").unwrap());
        assert_eq!(db.notify_senders().unwrap().len(), 2);
    }

    #[test]
    fn leaving_junk_lifts_only_the_mute_junk_set() {
        let (_file, db, _) = remote_db();
        db.mute_sender_from_junk("ads@spam.test").unwrap();
        db.set_sender_rule("chosen@spam.test", Some(SenderRule::Muted))
            .unwrap();
        db.set_sender_rule("friend@b.c", Some(SenderRule::Allowed))
            .unwrap();
        for email in ["ADS@spam.test", "chosen@spam.test", "friend@b.c"] {
            db.unmute_sender_from_junk(email).unwrap();
        }
        assert!(!db.sender_muted("ads@spam.test").unwrap());
        assert!(db.sender_muted("chosen@spam.test").unwrap());
        assert_eq!(
            db.sender_rule("friend@b.c").unwrap(),
            Some(SenderRule::Allowed)
        );

        // The user's choice makes an automatic mute theirs.
        db.mute_sender_from_junk("ads@spam.test").unwrap();
        db.set_sender_rule("ads@spam.test", Some(SenderRule::Muted))
            .unwrap();
        db.unmute_sender_from_junk("ads@spam.test").unwrap();
        assert!(db.sender_muted("ads@spam.test").unwrap());
    }
}
