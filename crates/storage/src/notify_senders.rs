//! Senders whose new mail does or doesn't notify.
//!
//! A sender is muted by the user or, as Gmail and Thunderbird keep spam out of their
//! new-mail alerts, automatically when their mail lands in Junk. An allowed sender is
//! the user's exception: always notified and never muted automatically again. One row
//! per address, so a sender is never on both lists.
//!
//! An automatic mute lasts while some mail of theirs that landed in Junk backs it
//! (`junk_sources`): taking that mail out of Junk, or undoing the move that put it
//! there, drops it, and it expires like the spam it came from, so the addresses spammers
//! burn through don't pile up.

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
    /// When their newest mail backing an automatic mute landed in Junk (unix seconds);
    /// 0 for the user's rules.
    pub muted_at: i64,
}

/// Mail of `account_id` whose landing in Junk mutes its sender.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JunkSource<'a> {
    pub account_id: i64,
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

/// Drops the automatic mutes no mail in Junk backs any more.
const DROP_UNBACKED: &str = "DELETE FROM notify_senders WHERE automatic = 1
     AND NOT EXISTS (SELECT 1 FROM junk_sources s WHERE s.email = notify_senders.email)";

impl Database {
    /// Every sender with a rule, sorted by address.
    pub fn notify_senders(&self) -> rusqlite::Result<Vec<NotifySender>> {
        self.conn()
            .prepare(
                "SELECT n.email, n.allowed, n.automatic,
                     COALESCE((SELECT MAX(s.at) FROM junk_sources s WHERE s.email = n.email), 0)
                 FROM notify_senders n ORDER BY n.email",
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

    /// The rule of a sender and whether Junk set it, if any.
    fn sender_rule_row(&self, email: &str) -> rusqlite::Result<Option<(SenderRule, bool)>> {
        self.conn()
            .query_row(
                "SELECT allowed, automatic FROM notify_senders WHERE email = ?1",
                params![email],
                |row| {
                    let rule = if row.get::<_, bool>(0)? {
                        SenderRule::Allowed
                    } else {
                        SenderRule::Muted
                    };
                    Ok((rule, row.get(1)?))
                },
            )
            .optional()
    }

    /// The rule of a sender, if any.
    pub fn sender_rule(&self, email: &str) -> rusqlite::Result<Option<SenderRule>> {
        let Some(email) = normalized(email) else {
            return Ok(None);
        };
        Ok(self.sender_rule_row(&email)?.map(|(rule, _)| rule))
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
        let tx = self.write_transaction()?;
        tx.execute("DELETE FROM junk_sources WHERE email = ?1", params![email])?;
        match rule {
            Some(rule) => tx.execute(
                "INSERT INTO notify_senders (email, allowed) VALUES (?1, ?2)
                 ON CONFLICT(email) DO UPDATE SET allowed = excluded.allowed, automatic = 0",
                params![email, rule == SenderRule::Allowed],
            )?,
            None => tx.execute(
                "DELETE FROM notify_senders WHERE email = ?1",
                params![email],
            )?,
        };
        tx.commit()
    }

    /// Mutes a sender whose mail (`source`) landed in Junk at `now`, unless the user
    /// already decided about them; a sender Junk muted before gets one more mail backing
    /// it. Returns whether they were muted now.
    pub fn mute_sender_from_junk(
        &self,
        email: &str,
        source: JunkSource<'_>,
        now: i64,
    ) -> rusqlite::Result<bool> {
        let Some(email) = normalized(email) else {
            return Ok(false);
        };
        let tx = self.write_transaction()?;
        let created = match self.sender_rule_row(&email)? {
            Some((_, false)) => return Ok(false),
            Some((_, true)) => false,
            None => {
                tx.execute(
                    "INSERT INTO notify_senders (email, allowed, automatic) VALUES (?1, 0, 1)",
                    params![email],
                )?;
                true
            }
        };
        tx.execute(
            "INSERT OR REPLACE INTO junk_sources (email, account_id, message_id, header, at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                email,
                source.account_id,
                source.message_id,
                source.header,
                now
            ],
        )?;
        tx.commit()?;
        Ok(created)
    }

    /// Lifts a mute Junk set on `email`: the user took their mail out of it ("Not spam").
    /// A mute the user chose stays.
    pub fn unmute_sender_from_junk(&self, email: &str) -> rusqlite::Result<()> {
        let Some(email) = normalized(email) else {
            return Ok(());
        };
        let tx = self.write_transaction()?;
        tx.execute("DELETE FROM junk_sources WHERE email = ?1", params![email])?;
        tx.execute(
            "DELETE FROM notify_senders WHERE email = ?1 AND automatic = 1",
            params![email],
        )?;
        tx.commit()
    }

    /// Forgets message `message_id` as mail that landed in Junk (its move there undone, or
    /// not what the user reported); a mute no other mail backs is lifted.
    pub fn forget_junk_source(&self, message_id: i64) -> rusqlite::Result<()> {
        let tx = self.write_transaction()?;
        tx.execute(
            "DELETE FROM junk_sources WHERE message_id = ?1",
            params![message_id],
        )?;
        tx.execute(DROP_UNBACKED, [])?;
        tx.commit()
    }

    /// The senders and messages of `account_id` whose landing in Junk, with this
    /// `Message-ID`, backs a mute.
    pub fn junk_sources_with_header(
        &self,
        account_id: i64,
        header: &str,
    ) -> rusqlite::Result<Vec<(String, i64)>> {
        self.conn()
            .prepare_cached(
                "SELECT email, message_id FROM junk_sources
                 WHERE account_id = ?1 AND header = ?2",
            )?
            .query_map(params![account_id, header], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect()
    }

    /// Forgets the mail that landed in Junk before `before` (unix seconds), and the
    /// automatic mutes nothing backs any more.
    pub fn expire_junk_mutes(&self, before: i64) -> rusqlite::Result<usize> {
        let tx = self.write_transaction()?;
        tx.execute("DELETE FROM junk_sources WHERE at < ?1", params![before])?;
        let dropped = tx.execute(DROP_UNBACKED, [])?;
        tx.commit()?;
        Ok(dropped)
    }

    /// The user wrote to these addresses (mail sent, or their own mail synced): each is a
    /// contact written to, and any mute Junk set on them is lifted, as a server's spam
    /// filter never silences people the user writes to (see [`Self::wrote_to`]).
    pub fn record_written_to(&self, emails: &[String]) -> rusqlite::Result<()> {
        let emails: Vec<(&str, String)> = emails
            .iter()
            .filter_map(|email| Some((email.trim(), normalized(email)?)))
            .collect();
        if emails.is_empty() {
            return Ok(());
        }
        let tx = self.write_transaction()?;
        {
            let mut contact = tx.prepare_cached(
                "INSERT INTO contacts (email, written) VALUES (?1, 1)
                 ON CONFLICT(email) DO UPDATE SET written = 1 WHERE contacts.written = 0",
            )?;
            let mut sources = tx.prepare_cached("DELETE FROM junk_sources WHERE email = ?1")?;
            let mut mute =
                tx.prepare_cached("DELETE FROM notify_senders WHERE email = ?1 AND automatic = 1")?;
            for (email, key) in &emails {
                contact.execute(params![email])?;
                sources.execute(params![key])?;
                mute.execute(params![key])?;
            }
        }
        tx.commit()
    }

    /// Whether the user wrote to `email` ([`Self::record_written_to`]).
    pub fn wrote_to(&self, email: &str) -> rusqlite::Result<bool> {
        let found: Option<bool> = self
            .conn()
            .query_row(
                "SELECT written FROM contacts WHERE email = ?1",
                params![email.trim()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.unwrap_or(false))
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

    fn source(account_id: i64, message_id: i64, header: Option<&str>) -> JunkSource<'_> {
        JunkSource {
            account_id,
            message_id,
            header,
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
        let (_file, db, fx) = remote_db();
        let a = fx.account;
        assert!(db
            .mute_sender_from_junk("Ads@Spam.test", source(a, 1, None), 100)
            .unwrap());
        assert!(
            !db.mute_sender_from_junk("ads@spam.test", source(a, 2, None), 200)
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
            .mute_sender_from_junk("friend@b.c", source(a, 3, None), 300)
            .unwrap());
        assert!(!db.sender_muted("friend@b.c").unwrap(), "allowed stays");
        assert_eq!(db.notify_senders().unwrap()[1].muted_at, 0);

        // No address, no rule.
        assert!(!db
            .mute_sender_from_junk("  ", source(a, 4, None), 300)
            .unwrap());
        assert_eq!(db.notify_senders().unwrap().len(), 2);
    }

    #[test]
    fn a_junk_mute_lasts_while_some_mail_backs_it() {
        let (_file, db, fx) = remote_db();
        let a = fx.account;
        db.mute_sender_from_junk("ads@spam.test", source(a, 1, Some("a@x")), 100)
            .unwrap();
        db.mute_sender_from_junk("ads@spam.test", source(a, 2, Some("b@x")), 200)
            .unwrap();
        db.set_sender_rule("chosen@spam.test", Some(SenderRule::Muted))
            .unwrap();

        // Undoing the newest move leaves the older one, and its date.
        db.forget_junk_source(2).unwrap();
        assert!(db.sender_muted("ads@spam.test").unwrap());
        assert_eq!(db.notify_senders().unwrap()[0].muted_at, 100);
        db.forget_junk_source(1).unwrap();
        assert!(!db.sender_muted("ads@spam.test").unwrap());

        // Found again by account and Message-ID.
        db.mute_sender_from_junk("ads@spam.test", source(a, 3, Some("c@x")), 300)
            .unwrap();
        assert_eq!(
            db.junk_sources_with_header(a, "c@x").unwrap(),
            [("ads@spam.test".to_string(), 3)]
        );
        assert!(db
            .junk_sources_with_header(a + 1, "c@x")
            .unwrap()
            .is_empty());

        // "Not spam" for any of their mail.
        db.unmute_sender_from_junk("ADS@spam.test").unwrap();
        assert!(!db.sender_muted("ads@spam.test").unwrap());
        assert!(db.junk_sources_with_header(a, "c@x").unwrap().is_empty());

        // Never the user's own choice, which also drops what Junk knew.
        db.unmute_sender_from_junk("chosen@spam.test").unwrap();
        assert!(db.sender_muted("chosen@spam.test").unwrap());
        db.mute_sender_from_junk("ads@spam.test", source(a, 4, Some("d@x")), 400)
            .unwrap();
        db.set_sender_rule("ads@spam.test", Some(SenderRule::Muted))
            .unwrap();
        assert!(db.junk_sources_with_header(a, "d@x").unwrap().is_empty());
        db.forget_junk_source(4).unwrap();
        assert!(db.sender_muted("ads@spam.test").unwrap());
    }

    #[test]
    fn junk_mutes_expire_with_the_mail_that_backs_them() {
        let (_file, db, fx) = remote_db();
        let a = fx.account;
        db.mute_sender_from_junk("old@spam.test", source(a, 1, None), 100)
            .unwrap();
        db.mute_sender_from_junk("renewed@spam.test", source(a, 2, None), 100)
            .unwrap();
        db.mute_sender_from_junk("renewed@spam.test", source(a, 3, None), 500)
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

    #[test]
    fn writing_to_someone_lifts_what_junk_set_on_them() {
        let (_file, db, fx) = remote_db();
        db.record_contacts(&[("Ann@X.test".into(), Some("Ann".into()))])
            .unwrap();
        assert!(!db.wrote_to("ann@x.test").unwrap(), "she only wrote");
        db.mute_sender_from_junk("ann@x.test", source(fx.account, 1, None), 1)
            .unwrap();
        db.set_sender_rule("bob@x.test", Some(SenderRule::Muted))
            .unwrap();

        db.record_written_to(&["ANN@x.test".into(), "bob@x.test".into(), " ".into()])
            .unwrap();
        assert!(db.wrote_to("Ann@x.test ").unwrap());
        assert!(db.wrote_to("bob@x.test").unwrap());
        assert!(!db.wrote_to("carol@x.test").unwrap());
        assert!(!db.sender_muted("ann@x.test").unwrap());
        assert!(
            db.sender_muted("bob@x.test").unwrap(),
            "the user's own mute"
        );
        // One contact each, Ann's name kept.
        let contacts = db.list_contacts().unwrap();
        assert_eq!(contacts.len(), 2);
        assert_eq!(contacts[0].name, "Ann");
    }
}
