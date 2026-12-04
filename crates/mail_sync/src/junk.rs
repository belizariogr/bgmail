//! What Junk says about senders' new-mail alerts, as Gmail and Thunderbird keep spam
//! out of theirs: mail that lands in Junk mutes its sender; taking it out ("Not spam",
//! here or in another client, or undoing the move) lifts that mute once none of their
//! mail is left there. The user's own choices (`storage::SenderRule`) always win.
//!
//! Best effort: a failed write is logged and never fails the move or the sync that
//! taught it.

use storage::{system, Account, Database};

/// Whether `email` is one of the account's own addresses (its own or an alias).
pub fn is_own_address(account: &Account, email: &str) -> bool {
    mail_core::same_email(&account.email, email)
        || mail_core::valid_addresses(&account.aliases)
            .iter()
            .any(|alias| mail_core::same_email(&alias.email, email))
}

/// Mutes the sender of mail of `account_id` that landed in Junk; never one of the
/// account's own addresses, which spam forges and conversations put in Junk with it.
pub(crate) fn mute_sender(db: &Database, account_id: i64, email: &str) {
    let muted = db
        .get_account(account_id)
        .and_then(|account| match account {
            Some(account) if !is_own_address(&account, email) => {
                db.mute_sender_from_junk(email).map(|_| ())
            }
            _ => Ok(()),
        });
    if let Err(error) = muted {
        eprintln!("BGMail: could not mute a sender from Junk: {error}");
    }
}

/// Lifts the mute Junk set on `email` as their mail (`leaving`) goes out of it, unless
/// other mail of theirs is still there.
pub(crate) fn unmute_sender(db: &Database, email: &str, leaving: &[i64]) {
    let lifted = db
        .sender_messages_in(email, system::JUNK)
        .and_then(|in_junk| {
            if in_junk.iter().all(|id| leaving.contains(id)) {
                db.unmute_sender_from_junk(email)
            } else {
                Ok(())
            }
        });
    if let Err(error) = lifted {
        eprintln!("BGMail: could not unmute a sender from Junk: {error}");
    }
}

/// Whether the message is in Junk (`false` when it can't be read).
pub(crate) fn in_junk(db: &Database, message_id: i64) -> bool {
    db.message_sender_place(message_id)
        .ok()
        .flatten()
        .is_some_and(|(_, _, folders)| folders.iter().any(|f| f == system::JUNK))
}

/// What a move by the user (or a filter) that just happened says: into Junk mutes the
/// sender; out of it, but not to Trash, lifts that mute.
pub(crate) fn learn_from_move(db: &Database, message_id: i64, was_in_junk: bool) {
    let Ok(Some((account_id, email, folders))) = db.message_sender_place(message_id) else {
        return;
    };
    let has = |path: &str| folders.iter().any(|f| f == path);
    if has(system::JUNK) && !was_in_junk {
        mute_sender(db, account_id, &email);
    } else if was_in_junk && !has(system::JUNK) && !has(system::TRASH) {
        unmute_sender(db, &email, &[message_id]);
    }
}

/// A new arrival in the Inbox with the `Message-ID` of mail still in Junk here was taken
/// out of it in another client ("Not spam" in webmail or on the phone).
pub(crate) fn learn_from_inbox_arrival(
    db: &Database,
    account_id: i64,
    message_id_hdr: Option<&str>,
    email: &str,
) {
    let Some(header) = message_id_hdr else {
        return;
    };
    let leaving: Vec<i64> = db
        .messages_with_message_id(account_id, header)
        .unwrap_or_default()
        .into_iter()
        .filter(|&id| in_junk(db, id))
        .collect();
    if !leaving.is_empty() {
        unmute_sender(db, email, &leaving);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::{NewRemoteMessage, SenderRule, PROVIDER_IMAP};
    use tempfile::NamedTempFile;

    fn fixture() -> (NamedTempFile, Database, i64, i64, i64) {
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
        (file, db, account, inbox, junk)
    }

    fn message(db: &Database, account: i64, folder: i64, uid: u32, email: &str) -> i64 {
        let message = NewRemoteMessage {
            sender_email: email.into(),
            message_id_hdr: Some(format!("m{uid}@x")),
            ..Default::default()
        };
        db.insert_remote_message(account, folder, uid, &message)
            .unwrap()
    }

    #[test]
    fn the_accounts_own_addresses_are_never_muted() {
        let (_file, db, account, _, _) = fixture();
        let me = db.get_account(account).unwrap().unwrap();
        assert!(is_own_address(&me, "ME@x.test"));
        assert!(is_own_address(&me, "alias@x.test"));
        assert!(!is_own_address(&me, "ads@spam.test"));
        for email in ["Me@X.test", "alias@x.test"] {
            mute_sender(&db, account, email);
        }
        assert!(db.notify_senders().unwrap().is_empty());
        mute_sender(&db, account, "ads@spam.test");
        assert!(db.sender_muted("ads@spam.test").unwrap());
    }

    #[test]
    fn the_mute_stays_while_other_mail_of_theirs_is_in_junk() {
        let (_file, db, account, _, junk) = fixture();
        let (a, b) = (
            message(&db, account, junk, 1, "ads@spam.test"),
            message(&db, account, junk, 2, "ads@spam.test"),
        );
        db.mute_sender_from_junk("ads@spam.test").unwrap();
        unmute_sender(&db, "ads@spam.test", &[a]);
        assert!(
            db.sender_muted("ads@spam.test").unwrap(),
            "b is still there"
        );
        unmute_sender(&db, "ads@spam.test", &[a, b]);
        assert!(!db.sender_muted("ads@spam.test").unwrap());
    }

    #[test]
    fn not_spam_in_another_client_lifts_the_mute() {
        let (_file, db, account, _, junk) = fixture();
        message(&db, account, junk, 1, "news@shop.test");
        db.mute_sender_from_junk("news@shop.test").unwrap();
        // New mail in the Inbox is no news about Junk.
        learn_from_inbox_arrival(&db, account, Some("other@x"), "news@shop.test");
        learn_from_inbox_arrival(&db, account, None, "news@shop.test");
        assert!(db.sender_muted("news@shop.test").unwrap());
        // The one in Junk shows up in the Inbox.
        learn_from_inbox_arrival(&db, account, Some("m1@x"), "news@shop.test");
        assert!(!db.sender_muted("news@shop.test").unwrap());

        // The user's own mute is theirs.
        db.set_sender_rule("news@shop.test", Some(SenderRule::Muted))
            .unwrap();
        learn_from_inbox_arrival(&db, account, Some("m1@x"), "news@shop.test");
        assert!(db.sender_muted("news@shop.test").unwrap());
    }

    #[test]
    fn a_move_out_of_junk_to_the_trash_teaches_nothing() {
        let (_file, db, account, inbox, junk) = fixture();
        let id = message(&db, account, inbox, 1, "ads@spam.test");
        assert!(!in_junk(&db, id));
        learn_from_move(&db, id, true);
        assert!(
            db.notify_senders().unwrap().is_empty(),
            "left Junk, nothing set"
        );

        let spam = message(&db, account, junk, 2, "ads@spam.test");
        assert!(in_junk(&db, spam));
        learn_from_move(&db, spam, false);
        assert!(db.sender_muted("ads@spam.test").unwrap());
        db.restore_message_folders(spam, &[system::TRASH.into()])
            .unwrap();
        learn_from_move(&db, spam, true);
        assert!(db.sender_muted("ads@spam.test").unwrap());
    }
}
