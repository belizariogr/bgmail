//! What Junk says about senders' new-mail alerts, as Gmail and Thunderbird keep spam
//! out of theirs: mail that lands in Junk mutes its sender; taking it out ("Not spam",
//! here or in another client) lifts that mute, and undoing a move into Junk forgets the
//! mail it put there. The user's own choices (`storage::SenderRule`) always win.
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

fn logged<T>(what: &str, result: rusqlite::Result<T>) {
    if let Err(error) = result {
        eprintln!("BGMail: could not {what}: {error}");
    }
}

/// Mutes the sender of `source`, mail that landed in Junk; never one of the user's own
/// addresses (any account's: a mute holds for all of them), which spam forges and
/// conversations put in Junk with it.
pub(crate) fn mute_sender(db: &Database, email: &str, source: JunkSource<'_>) {
    let muted = db.list_accounts().and_then(|accounts| {
        if accounts
            .iter()
            .any(|account| is_own_address(account, email))
        {
            return Ok(());
        }
        db.mute_sender_from_junk(email, source, unix_now())
            .map(|_| ())
    });
    logged("mute a sender from Junk", muted);
}

/// Whether the user's sent mail was addressed to `email` (To or Cc). A server's spam
/// filter gets them wrong too, and like Thunderbird, which never takes for junk mail
/// from its address book, BGMail doesn't silence people the user writes to.
fn wrote_to(db: &Database, email: &str) -> bool {
    db.sent_recipients_mentioning(email)
        .unwrap_or_default()
        .iter()
        .flat_map(|recipients| mail_core::valid_addresses(recipients))
        .any(|address| mail_core::same_email(&address.email, email))
}

/// Whether some mail of the account with this `Message-ID` is in Junk here already: a
/// new copy in the server's Junk is then BGMail's own move arriving (or the same mail
/// twice), not news from its spam filter.
pub(crate) fn copy_in_junk(db: &Database, account_id: i64, header: Option<&str>) -> bool {
    let Some(header) = header else {
        return false;
    };
    db.messages_with_message_id(account_id, header)
        .unwrap_or_default()
        .into_iter()
        .any(|id| in_junk(db, id))
}

/// Mail the server's spam filter put in Junk: mutes its sender, unless the user writes
/// to them ([`wrote_to`]).
pub(crate) fn learn_from_spam_filter(db: &Database, email: &str, source: JunkSource<'_>) {
    if !wrote_to(db, email) {
        mute_sender(db, email, source);
    }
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
/// them. An `undo` teaches nothing: out of Junk it only forgets this message as their
/// spam (wherever it goes back to), and back into Junk it mutes no one, as the move it
/// undoes may have spared the rest of a conversation.
pub(crate) fn learn_from_move(db: &Database, message_id: i64, was_in_junk: bool, undo: bool) {
    let Ok(Some(place)) = db.message_sender_place(message_id) else {
        return;
    };
    let has = |path: &str| place.folders.iter().any(|f| f == path);
    if undo {
        if was_in_junk && !has(system::JUNK) {
            logged("forget a move into Junk", db.forget_junk_source(message_id));
        }
    } else if has(system::JUNK) && !was_in_junk {
        let source = JunkSource {
            account_id: place.account_id,
            message_id,
            header: place.message_id_hdr.as_deref(),
        };
        mute_sender(db, &place.sender_email, source);
    } else if was_in_junk && !has(system::JUNK) && !has(system::TRASH) {
        let lifted = db.unmute_sender_from_junk(&place.sender_email);
        logged("unmute a sender from Junk", lifted);
    }
}

/// Run when mail with this `Message-ID` shows up in the account's Inbox or leaves its
/// Junk on the server, in either order: once a copy stored after the spam it was is in
/// the Inbox and none is left in Junk, another client took it out of Junk ("Not spam"),
/// and its sender's mute is lifted. A copy still in Junk (the same mail sent twice), or
/// one already in the Inbox before, lifts nothing; nor does other accounts' mail.
pub(crate) fn learn_from_server(db: &Database, account_id: i64, header: Option<&str>) {
    let Some(header) = header else {
        return;
    };
    let lifted = db
        .junk_sources_with_header(account_id, header)
        .and_then(|sources| {
            if sources.is_empty() {
                return Ok(());
            }
            let mut inbox_copies = Vec::new();
            for id in db.messages_with_message_id(account_id, header)? {
                let Some(place) = db.message_sender_place(id)? else {
                    continue;
                };
                if place.folders.iter().any(|f| f == system::JUNK) {
                    return Ok(());
                }
                if place.folders.iter().any(|f| f == system::INBOX) {
                    inbox_copies.push(id);
                }
            }
            for (email, spam) in sources {
                // Ids only grow: the spam's own row (a Gmail move) or a newer one.
                if inbox_copies.iter().any(|&id| id >= spam) {
                    db.unmute_sender_from_junk(&email)?;
                }
            }
            Ok(())
        });
    logged("unmute a sender taken out of Junk", lifted);
}

/// Runs `action` (a move) on message `id` that only follows another one, as the rest of
/// a conversation reported as spam by one of its messages: whatever its landing in Junk
/// would teach is forgotten, so only the sender of the message reported is muted (Gmail
/// reports the conversation; its other people aren't spammers).
pub fn as_rest_of_conversation<R>(
    db: &Database,
    id: i64,
    action: impl FnOnce(&Database, i64) -> R,
) -> R {
    let was_in_junk = in_junk(db, id);
    let result = action(db, id);
    if !was_in_junk && in_junk(db, id) {
        logged("forget a move into Junk", db.forget_junk_source(id));
    }
    result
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
            account_id: fx.account,
            message_id: 1,
            header: None,
        };
        for email in ["Me@X.test", "alias@x.test"] {
            mute_sender(&fx.db, email, source);
        }
        assert!(fx.db.notify_senders().unwrap().is_empty());
        mute_sender(&fx.db, "ads@spam.test", source);
        assert!(muted(&fx, "ads@spam.test"));
    }

    #[test]
    fn no_account_s_own_address_is_muted() {
        let fx = fixture();
        fx.db
            .create_account("W", "work@y.test", PROVIDER_IMAP, "{}")
            .unwrap();
        let source = JunkSource {
            account_id: fx.account,
            message_id: 1,
            header: None,
        };
        mute_sender(&fx.db, "Work@Y.test", source);
        assert!(fx.db.notify_senders().unwrap().is_empty());
    }

    #[test]
    fn an_undo_teaches_nothing() {
        let fx = fixture();
        // Undoing "Not spam" (or a delete from Junk) mutes no one.
        let friend = message(&fx, fx.junk, 1, "alice@x.test", "a@x");
        learn_from_move(&fx.db, friend, false, true);
        assert!(!muted(&fx, "alice@x.test"));

        // Undoing a move from Trash into Junk forgets it, though back in Trash.
        let spam = message(&fx, fx.inbox, 2, "ads@spam.test", "b@x");
        fx.db
            .restore_message_folders(spam, &[system::JUNK.into()])
            .unwrap();
        learn_from_move(&fx.db, spam, false, false);
        assert!(muted(&fx, "ads@spam.test"));
        fx.db
            .restore_message_folders(spam, &[system::TRASH.into()])
            .unwrap();
        learn_from_move(&fx.db, spam, true, true);
        assert!(!muted(&fx, "ads@spam.test"));
    }

    #[test]
    fn a_copy_already_in_junk_here_is_no_news_from_the_spam_filter() {
        let fx = fixture();
        let id = message(&fx, fx.inbox, 1, "alice@x.test", "a@x");
        assert!(!copy_in_junk(&fx.db, fx.account, Some("a@x")));
        fx.db
            .restore_message_folders(id, &[system::JUNK.into()])
            .unwrap();
        assert!(copy_in_junk(&fx.db, fx.account, Some("a@x")));
        assert!(!copy_in_junk(&fx.db, fx.account + 1, Some("a@x")));
        assert!(!copy_in_junk(&fx.db, fx.account, None));
    }

    #[test]
    fn undo_forgets_only_the_mail_its_move_put_in_junk() {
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
        let old = message(&fx, fx.junk, 1, "news@shop.test", "a@x");
        learn_from_move(&fx.db, old, false, false);
        // A newer one of theirs keeps them muted too.
        let spam = message(&fx, fx.junk, 2, "news@shop.test", "b@x");
        learn_from_move(&fx.db, spam, false, false);

        // In the Inbox while still in Junk: the same mail twice.
        let copy = message(&fx, fx.inbox, 1, "news@shop.test", "b@x");
        learn_from_server(&fx.db, fx.account, Some("b@x"));
        assert!(muted(&fx, "news@shop.test"));

        // Gone from Junk too.
        fx.db.delete_message(spam).unwrap();
        learn_from_server(&fx.db, fx.account, None);
        learn_from_server(&fx.db, fx.account, Some("other@x"));
        learn_from_server(&fx.db, fx.account + 1, Some("b@x"));
        assert!(muted(&fx, "news@shop.test"), "another account's mail");
        learn_from_server(&fx.db, fx.account, Some("b@x"));
        assert!(!muted(&fx, "news@shop.test"), "whichever spam it was");
        assert!(fx.db.get_message(copy).unwrap().is_some());
    }

    #[test]
    fn a_copy_in_the_inbox_before_the_spam_lifts_nothing() {
        let fx = fixture();
        message(&fx, fx.inbox, 1, "news@shop.test", "a@x");
        let spam = message(&fx, fx.junk, 1, "news@shop.test", "a@x");
        learn_from_move(&fx.db, spam, false, false);
        fx.db.delete_message(spam).unwrap();
        learn_from_server(&fx.db, fx.account, Some("a@x"));
        assert!(muted(&fx, "news@shop.test"));

        // The user's own mute is theirs.
        fx.db
            .set_sender_rule("news@shop.test", Some(SenderRule::Muted))
            .unwrap();
        learn_from_server(&fx.db, fx.account, Some("a@x"));
        assert!(muted(&fx, "news@shop.test"));
    }

    #[test]
    fn the_rest_of_a_reported_conversation_mutes_no_one() {
        let fx = fixture();
        let friend = message(&fx, fx.inbox, 1, "alice@x.test", "a@x");
        let moved = as_rest_of_conversation(&fx.db, friend, |db, id| {
            db.restore_message_folders(id, &[system::JUNK.into()])?;
            learn_from_move(db, id, false, false);
            Ok::<_, rusqlite::Error>(7)
        });
        assert_eq!(moved.unwrap(), 7);
        assert!(in_junk(&fx.db, friend));
        assert!(!muted(&fx, "alice@x.test"));

        // Already in Junk: what it taught before stays.
        let spam = message(&fx, fx.junk, 2, "ads@spam.test", "b@x");
        learn_from_move(&fx.db, spam, false, false);
        as_rest_of_conversation(&fx.db, spam, |_, _| ());
        assert!(muted(&fx, "ads@spam.test"));
    }
}
