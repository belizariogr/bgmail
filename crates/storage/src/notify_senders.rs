//! Senders whose new mail does or doesn't notify.
//!
//! A sender is muted by the user or, as Gmail and Thunderbird keep spam out of their
//! new-mail alerts, automatically when their mail lands in Junk. An allowed sender is
//! the user's exception: always notified and never muted automatically again. One row
//! per address, so a sender is never on both lists.
//!
//! An automatic mute remembers the mail that set it (so taking exactly that mail out of
//! Junk lifts it) and when Junk last muted the sender: it expires like the spam it came
//! from, so the addresses spammers burn through don't pile up.

use rusqlite::{params, OptionalExtension};

use crate::{parse_folders_csv, Database};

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
    /// When Junk last muted them (unix seconds); 0 for the user's rules.
    pub muted_at: i64,
}

/// The mail whose landing in Junk mutes its sender.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JunkSource<'a> {
    pub message_id: i64,
    /// Its `Message-ID`, which finds it again when another client moves it.
    pub header: Option<&'a str>,
}

/// What a move in or out of Junk needs to know of a message, without its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SenderPlace {
    pub account_id: i64,
    pub sender_email: String,
    pub message_id_hdr: Option<String>,
    pub folders: Vec<String>,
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
            .prepare(
                "SELECT email, allowed, automatic, muted_at FROM notify_senders ORDER BY email",
            )?
            .query_map([], |row| {
                Ok(NotifySender {
                    email: row.get(0)?,
                    rule: if row.get::<_, bool>(1)? {
                        SenderRule::Allowed
                    } else {
                        SenderRule::Muted
                    },
                    automatic: row.get(2)?,
                    muted_at: row.get(3)?,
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
                "INSERT INTO notify_senders (email, allowed) VALUES (?1, ?2)
                 ON CONFLICT(email) DO UPDATE SET allowed = excluded.allowed, automatic = 0,
                     muted_at = 0, source_message = NULL, source_header = NULL",
                params![email, rule == SenderRule::Allowed],
            ),
            None => self.conn().execute(
                "DELETE FROM notify_senders WHERE email = ?1",
                params![email],
            ),
        }
        .map(|_| ())
    }

    /// Mutes a sender whose mail (`source`) landed in Junk at `now`, unless the user
    /// already decided about them; a sender Junk muted before keeps their first source and
    /// is muted for longer. Returns whether they were muted now.
    pub fn mute_sender_from_junk(
        &self,
        email: &str,
        source: JunkSource<'_>,
        now: i64,
    ) -> rusqlite::Result<bool> {
        let Some(email) = normalized(email) else {
            return Ok(false);
        };
        let inserted = self.conn().execute(
            "INSERT OR IGNORE INTO notify_senders
                 (email, allowed, automatic, muted_at, source_message, source_header)
             VALUES (?1, 0, 1, ?2, ?3, ?4)",
            params![email, now, source.message_id, source.header],
        )?;
        if inserted == 0 {
            self.conn().execute(
                "UPDATE notify_senders SET muted_at = max(muted_at, ?2)
                 WHERE email = ?1 AND automatic = 1",
                params![email, now],
            )?;
        }
        Ok(inserted > 0)
    }

    /// Lifts a mute Junk set on `email`: the user took their mail out of it ("Not spam").
    /// A mute the user chose stays.
    pub fn unmute_sender_from_junk(&self, email: &str) -> rusqlite::Result<()> {
        let Some(email) = normalized(email) else {
            return Ok(());
        };
        self.conn()
            .execute(
                "DELETE FROM notify_senders WHERE email = ?1 AND automatic = 1",
                params![email],
            )
            .map(|_| ())
    }

    /// Lifts the mute that message `message_id` set on `email`, as its move into Junk is
    /// undone; one another message set stays.
    pub fn unmute_sender_from_message(&self, email: &str, message_id: i64) -> rusqlite::Result<()> {
        let Some(email) = normalized(email) else {
            return Ok(());
        };
        self.conn()
            .execute(
                "DELETE FROM notify_senders
                 WHERE email = ?1 AND automatic = 1 AND source_message = ?2",
                params![email, message_id],
            )
            .map(|_| ())
    }

    /// Lifts the mutes set by the mail with this `Message-ID`, taken out of Junk in
    /// another client.
    pub fn unmute_senders_from_header(&self, header: &str) -> rusqlite::Result<usize> {
        self.conn().execute(
            "DELETE FROM notify_senders WHERE automatic = 1 AND source_header = ?1",
            params![header],
        )
    }

    /// Whether some automatic mute came from the mail with this `Message-ID`.
    pub fn header_muted_a_sender(&self, header: &str) -> rusqlite::Result<bool> {
        self.conn()
            .prepare_cached(
                "SELECT 1 FROM notify_senders WHERE automatic = 1 AND source_header = ?1",
            )?
            .exists(params![header])
    }

    /// Forgets the automatic mutes Junk hasn't renewed since `before` (unix seconds).
    pub fn expire_junk_mutes(&self, before: i64) -> rusqlite::Result<usize> {
        self.conn().execute(
            "DELETE FROM notify_senders WHERE automatic = 1 AND muted_at < ?1",
            params![before],
        )
    }

    /// See [`SenderPlace`].
    pub fn message_sender_place(&self, id: i64) -> rusqlite::Result<Option<SenderPlace>> {
        self.conn()
            .query_row(
                "SELECT account_id, sender_email, message_id_hdr, folders_csv
                 FROM messages WHERE id = ?1",
                params![id],
                |row| {
                    Ok(SenderPlace {
                        account_id: row.get(0)?,
                        sender_email: row.get(1)?,
                        message_id_hdr: row.get(2)?,
                        folders: parse_folders_csv(&row.get::<_, String>(3)?),
                    })
                },
            )
            .optional()
    }
}

#[cfg(test)]
mod tests {
    use super::{JunkSource, NotifySender, SenderPlace, SenderRule};
    use crate::test_support::remote_db;

    fn source(message_id: i64) -> JunkSource<'static> {
        JunkSource {
            message_id,
            header: None,
        }
    }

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
        let rule = |email: &str| NotifySender {
            email: email.into(),
            rule: SenderRule::Allowed,
            automatic: false,
            muted_at: 0,
        };
        assert_eq!(
            db.notify_senders().unwrap(),
            [rule("friend@b.c"), rule("spam@shop.com")]
        );
        db.set_sender_rule("spam@shop.com", None).unwrap();
        assert_eq!(db.sender_rule("spam@shop.com").unwrap(), None);
    }

    #[test]
    fn junk_mutes_only_senders_the_user_left_alone() {
        let (_file, db, _) = remote_db();
        assert!(db
            .mute_sender_from_junk("Ads@Spam.test", source(1), 100)
            .unwrap());
        assert!(
            !db.mute_sender_from_junk("ads@spam.test", source(2), 200)
                .unwrap(),
            "once"
        );
        assert_eq!(
            db.notify_senders().unwrap(),
            [NotifySender {
                email: "ads@spam.test".into(),
                rule: SenderRule::Muted,
                automatic: true,
                muted_at: 200,
            }]
        );

        db.set_sender_rule("friend@b.c", Some(SenderRule::Allowed))
            .unwrap();
        assert!(!db
            .mute_sender_from_junk("friend@b.c", source(3), 300)
            .unwrap());
        assert!(!db.sender_muted("friend@b.c").unwrap(), "allowed stays");
        assert_eq!(db.notify_senders().unwrap()[1].muted_at, 0);

        // No address, no rule.
        assert!(!db.mute_sender_from_junk("  ", source(4), 300).unwrap());
        assert_eq!(db.notify_senders().unwrap().len(), 2);
    }

    #[test]
    fn what_lifts_a_mute_junk_set() {
        let (_file, db, _) = remote_db();
        let first = JunkSource {
            message_id: 1,
            header: Some("a@x"),
        };
        db.mute_sender_from_junk("ads@spam.test", first, 1).unwrap();
        db.set_sender_rule("chosen@spam.test", Some(SenderRule::Muted))
            .unwrap();

        // Undoing another message's move keeps the mute the first one set.
        db.unmute_sender_from_message("ads@spam.test", 2).unwrap();
        assert!(db.sender_muted("ads@spam.test").unwrap());
        db.unmute_sender_from_message("ADS@spam.test", 1).unwrap();
        assert!(!db.sender_muted("ads@spam.test").unwrap());

        // Its Message-ID, from another client.
        db.mute_sender_from_junk("ads@spam.test", first, 1).unwrap();
        assert!(db.header_muted_a_sender("a@x").unwrap());
        assert!(!db.header_muted_a_sender("b@x").unwrap());
        assert_eq!(db.unmute_senders_from_header("a@x").unwrap(), 1);
        assert!(!db.sender_muted("ads@spam.test").unwrap());

        // "Not spam" for any of their mail.
        db.mute_sender_from_junk("ads@spam.test", first, 1).unwrap();
        db.unmute_sender_from_junk("ads@spam.test").unwrap();
        assert!(!db.sender_muted("ads@spam.test").unwrap());

        // Never the user's own choice.
        db.unmute_sender_from_junk("chosen@spam.test").unwrap();
        db.unmute_sender_from_message("chosen@spam.test", 0)
            .unwrap();
        assert!(db.sender_muted("chosen@spam.test").unwrap());

        // The user's choice makes an automatic mute theirs.
        db.mute_sender_from_junk("ads@spam.test", first, 1).unwrap();
        db.set_sender_rule("ads@spam.test", Some(SenderRule::Muted))
            .unwrap();
        assert_eq!(db.unmute_senders_from_header("a@x").unwrap(), 0);
        assert!(db.sender_muted("ads@spam.test").unwrap());
    }

    #[test]
    fn junk_mutes_expire_unless_junk_renews_them() {
        let (_file, db, _) = remote_db();
        db.mute_sender_from_junk("old@spam.test", source(1), 100)
            .unwrap();
        db.mute_sender_from_junk("renewed@spam.test", source(2), 100)
            .unwrap();
        db.mute_sender_from_junk("renewed@spam.test", source(3), 500)
            .unwrap();
        db.set_sender_rule("chosen@spam.test", Some(SenderRule::Muted))
            .unwrap();
        assert_eq!(db.expire_junk_mutes(400).unwrap(), 1);
        let left: Vec<String> = db
            .notify_senders()
            .unwrap()
            .into_iter()
            .map(|sender| sender.email)
            .collect();
        assert_eq!(left, ["chosen@spam.test", "renewed@spam.test"]);
    }

    #[test]
    fn the_place_of_a_message_is_read_without_its_text() {
        let (_file, db, fx) = remote_db();
        let message = crate::NewRemoteMessage {
            sender_email: "Ads@Spam.test".into(),
            message_id_hdr: Some("m@x".into()),
            ..Default::default()
        };
        let id = db
            .insert_remote_message(fx.account, fx.inbox, 1, &message)
            .unwrap();
        assert_eq!(
            db.message_sender_place(id).unwrap(),
            Some(SenderPlace {
                account_id: fx.account,
                sender_email: "Ads@Spam.test".into(),
                message_id_hdr: Some("m@x".into()),
                folders: vec![crate::system::INBOX.into()],
            })
        );
        assert_eq!(db.message_sender_place(9999).unwrap(), None);
    }
}
