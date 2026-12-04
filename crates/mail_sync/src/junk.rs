//! What Junk says about senders' new-mail alerts, as Gmail and Thunderbird keep spam
//! out of theirs: mail that lands in Junk mutes its sender; taking it out ("Not spam",
//! here or in another client) lifts that mute, and undoing a move into Junk lifts the
//! mute that move set. The user's own choices (`storage::SenderRule`) always win.
//!
//! Best effort: a failed write is logged and never fails the move or the sync that
//! taught it.

use storage::{system, Account, Database, JunkSource};

use crate::worker::unix_now;

/// How long a mute Junk set lasts after the sender's last spam: as long as Gmail keeps
/// spam.
pub const JUNK_MUTE_SECS: i64 = 30 * 24 * 60 * 60;

/// Whether `email` is one of the account's own addresses (its own or an alias).
pub fn is_own_address(account: &Account, email: &str) -> bool {
    mail_core::same_email(&account.email, email)
        || mail_core::valid_addresses(&account.aliases)
            .iter()
            .any(|alias| mail_core::same_email(&alias.email, email))
}

/// Forgets the mutes Junk set that it hasn't renewed for [`JUNK_MUTE_SECS`].
pub fn expire_junk_mutes(db: &Database) -> rusqlite::Result<usize> {
    db.expire_junk_mutes(unix_now() - JUNK_MUTE_SECS)
}

fn logged(what: &str, result: rusqlite::Result<()>) {
    if let Err(error) = result {
        eprintln!("BGMail: could not {what}: {error}");
    }
}

/// Mutes the sender of `source`, mail of `account_id` that landed in Junk; never one of
/// the account's own addresses, which spam forges and conversations put in Junk with it.
pub(crate) fn mute_sender(db: &Database, account_id: i64, email: &str, source: JunkSource<'_>) {
    let muted = db
        .get_account(account_id)
        .and_then(|account| match account {
            Some(account) if !is_own_address(&account, email) => db
                .mute_sender_from_junk(email, source, unix_now())
                .map(|_| ()),
            _ => Ok(()),
        });
    logged("mute a sender from Junk", muted);
}

/// Whether the message is in Junk (`false` when it can't be read).
pub(crate) fn in_junk(db: &Database, message_id: i64) -> bool {
    db.message_sender_place(message_id)
        .ok()
        .flatten()
        .is_some_and(|place| place.folders.iter().any(|f| f == system::JUNK))
}

/// What a move by the user (or a filter) that just happened says: into Junk mutes the
/// sender; out of it, but not to Trash, is "Not spam" and lifts the mute Junk set on
/// them, while an `undo` lifts only the one this message set.
pub(crate) fn learn_from_move(db: &Database, message_id: i64, was_in_junk: bool, undo: bool) {
    let Ok(Some(place)) = db.message_sender_place(message_id) else {
        return;
    };
    let has = |path: &str| place.folders.iter().any(|f| f == path);
    if has(system::JUNK) && !was_in_junk {
        let source = JunkSource {
            message_id,
            header: place.message_id_hdr.as_deref(),
        };
        mute_sender(db, place.account_id, &place.sender_email, source);
    } else if was_in_junk && !has(system::JUNK) && !has(system::TRASH) {
        let lifted = if undo {
            db.unmute_sender_from_message(&place.sender_email, message_id)
        } else {
            db.unmute_sender_from_junk(&place.sender_email)
        };
        logged("unmute a sender from Junk", lifted);
    }
}

/// Run when mail with this `Message-ID` shows up in the account's Inbox or leaves its
/// Junk on the server, in either order: once it is in the Inbox and no longer in Junk,
/// another client took it out of Junk ("Not spam"), and the mute it set is lifted. A
/// copy still in Junk (the same mail sent twice) lifts nothing.
pub(crate) fn learn_from_server(db: &Database, account_id: i64, header: Option<&str>) {
    let Some(header) = header else {
        return;
    };
    let lifted = db.header_muted_a_sender(header).and_then(|muted| {
        if !muted {
            return Ok(());
        }
        let (mut in_inbox, mut in_junk) = (false, false);
        for id in db.messages_with_message_id(account_id, header)? {
            if let Some(place) = db.message_sender_place(id)? {
                in_inbox |= place.folders.iter().any(|f| f == system::INBOX);
                in_junk |= place.folders.iter().any(|f| f == system::JUNK);
            }
        }
        if in_inbox && !in_junk {
            db.unmute_senders_from_header(header)?;
        }
        Ok(())
    });
    logged("unmute a sender taken out of Junk", lifted);
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::{NewRemoteMessage, SenderRule, PROVIDER_IMAP};
    use tempfile::NamedTempFile;

    struct Fx {
        _file: NamedTempFile,
        db: Database,
        account: i64,
        inbox: i64,
        junk: i64,
    }

    fn fixture() -> Fx {
        let file = NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        let account = db
            .create_account("A", "me@x.test", PROVIDER_IMAP, "{}")
            .unwrap();
        db.set_account_aliases(account, "Me <alias@x.test>")
            .unwrap();
        let inbox = db
            .upsert_remote_folder(account, system::INBOX, "", "INBOX", Some("inbox"))
            .unwrap();
        let junk = db
            .upsert_remote_folder(account, system::JUNK, "", "Junk", Some("junk"))
            .unwrap();
        Fx {
            _file: file,
            db,
            account,
            inbox,
            junk,
        }
    }

    fn message(fx: &Fx, folder: i64, uid: u32, email: &str, header: &str) -> i64 {
        let message = NewRemoteMessage {
            sender_email: email.into(),
            message_id_hdr: Some(header.into()),
            ..Default::default()
        };
        fx.db
            .insert_remote_message(fx.account, folder, uid, &message)
            .unwrap()
    }

    fn muted(fx: &Fx, email: &str) -> bool {
        fx.db.sender_muted(email).unwrap()
    }

    #[test]
    fn the_accounts_own_addresses_are_never_muted() {
        let fx = fixture();
        let me = fx.db.get_account(fx.account).unwrap().unwrap();
        assert!(is_own_address(&me, "ME@x.test"));
        assert!(is_own_address(&me, "alias@x.test"));
        assert!(!is_own_address(&me, "ads@spam.test"));
        let source = JunkSource {
            message_id: 1,
            header: None,
        };
        for email in ["Me@X.test", "alias@x.test"] {
            mute_sender(&fx.db, fx.account, email, source);
        }
        assert!(fx.db.notify_senders().unwrap().is_empty());
        mute_sender(&fx.db, fx.account, "ads@spam.test", source);
        assert!(muted(&fx, "ads@spam.test"));
    }

    #[test]
    fn undo_lifts_only_the_mute_its_move_set() {
        let fx = fixture();
        let old = message(&fx, fx.junk, 1, "ads@spam.test", "a@x");
        learn_from_move(&fx.db, old, false, false);
        assert!(muted(&fx, "ads@spam.test"));

        // Another of theirs, junked and undone, while the first mute holds.
        let other = message(&fx, fx.junk, 2, "ads@spam.test", "b@x");
        learn_from_move(&fx.db, other, false, false);
        fx.db
            .restore_message_folders(other, &[system::INBOX.into()])
            .unwrap();
        learn_from_move(&fx.db, other, true, true);
        assert!(muted(&fx, "ads@spam.test"));

        // Undoing the move that set it.
        fx.db
            .restore_message_folders(old, &[system::INBOX.into()])
            .unwrap();
        learn_from_move(&fx.db, old, true, true);
        assert!(!muted(&fx, "ads@spam.test"));
    }

    #[test]
    fn not_spam_lifts_the_mute_but_trash_does_not() {
        let fx = fixture();
        let spam = message(&fx, fx.junk, 1, "ads@spam.test", "a@x");
        learn_from_move(&fx.db, spam, false, false);
        fx.db
            .restore_message_folders(spam, &[system::TRASH.into()])
            .unwrap();
        learn_from_move(&fx.db, spam, true, false);
        assert!(muted(&fx, "ads@spam.test"), "deleting spam");

        let other = message(&fx, fx.junk, 2, "ads@spam.test", "b@x");
        assert!(in_junk(&fx.db, other));
        fx.db
            .restore_message_folders(other, &[system::INBOX.into()])
            .unwrap();
        assert!(!in_junk(&fx.db, other));
        learn_from_move(&fx.db, other, true, false);
        assert!(!muted(&fx, "ads@spam.test"), "Not spam");
    }

    #[test]
    fn not_spam_in_another_client_lifts_the_mute_in_either_order() {
        let fx = fixture();
        let spam = message(&fx, fx.junk, 1, "news@shop.test", "a@x");
        learn_from_move(&fx.db, spam, false, false);

        // In the Inbox while still in Junk: the same mail twice.
        let copy = message(&fx, fx.inbox, 1, "news@shop.test", "a@x");
        learn_from_server(&fx.db, fx.account, Some("a@x"));
        assert!(muted(&fx, "news@shop.test"));

        // Gone from Junk too.
        fx.db.delete_message(spam).unwrap();
        learn_from_server(&fx.db, fx.account, None);
        learn_from_server(&fx.db, fx.account, Some("other@x"));
        assert!(muted(&fx, "news@shop.test"));
        learn_from_server(&fx.db, fx.account, Some("a@x"));
        assert!(!muted(&fx, "news@shop.test"));

        // The user's own mute is theirs.
        fx.db
            .set_sender_rule("news@shop.test", Some(SenderRule::Muted))
            .unwrap();
        learn_from_server(&fx.db, fx.account, Some("a@x"));
        assert!(muted(&fx, "news@shop.test"));
        assert!(fx.db.get_message(copy).unwrap().is_some());
    }
}
