//! Keeps the contact catalog filled from synced mail.

use std::collections::HashSet;

use mail_core::parse_address_list;
use storage::{system, Account, Database, NewRemoteMessage};

use crate::is_own_address;

/// What a message says about contacts: who wrote it, with their name; or, for
/// the user's own mail (`own` tells their addresses), who it went to, without a name,
/// as a name typed by the user or a client isn't what that person calls themselves.
fn contacts_in(
    own: &dyn Fn(&str) -> bool,
    sender: &str,
    sender_email: &str,
    to: &str,
    cc: &str,
) -> Vec<(String, Option<String>)> {
    if !own(sender_email) {
        let name = sender.trim();
        let named = !name.is_empty() && !name.contains('@');
        return vec![(sender_email.to_string(), named.then(|| name.to_string()))];
    }
    [to, cc]
        .into_iter()
        .flat_map(|list| parse_address_list(list).unwrap_or_default())
        .filter(|address| !own(&address.email))
        .map(|address| (address.email, None))
        .collect()
}

/// Records the contacts of a message just synced into `folder_path`. Junk senders
/// aren't people to suggest. The user's own mail out of Drafts and Trash (mail that
/// went out) tells whom they wrote to (`Database::record_written_to`).
pub(crate) fn record_message(
    db: &Database,
    account: &Account,
    folder_path: &str,
    message: &NewRemoteMessage,
) -> rusqlite::Result<()> {
    if folder_path == system::JUNK {
        return Ok(());
    }
    let own = |email: &str| is_own_address(account, email);
    let contacts = contacts_in(
        &own,
        &message.sender,
        &message.sender_email,
        &message.to_addrs,
        &message.cc_addrs,
    );
    let unsent = folder_path == system::DRAFTS || folder_path == system::TRASH;
    if own(&message.sender_email) && !unsent {
        let emails: Vec<String> = contacts.into_iter().map(|(email, _)| email).collect();
        db.record_written_to(&emails)
    } else {
        db.record_contacts(&contacts)
    }
}

/// How [`backfill`] has met an address already.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Seen {
    Written,
    Received,
    Named,
}

/// Once per account, fills the catalog from the mail synced before it existed, as
/// [`record_message`] would have; each address once, as a mailbox can hold many
/// thousands of messages to a few hundred people.
pub(crate) fn backfill(db: &Database, account_id: i64) -> rusqlite::Result<()> {
    // v2: whom the user wrote to, too.
    let flag = format!("contacts_backfilled_v2_{account_id}");
    if db.meta_flag(&flag)? {
        return Ok(());
    }
    let Some(account) = db.get_account(account_id)? else {
        return Ok(());
    };
    let own = |email: &str| is_own_address(&account, email);
    let (mut received, mut written) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    for source in db.contact_sources(account_id)? {
        let wrote = own(&source.sender_email) && !source.unsent;
        let contacts = contacts_in(
            &own,
            &source.sender,
            &source.sender_email,
            &source.to,
            &source.cc,
        );
        for (email, name) in contacts {
            // Each address once as written to, and once as received: with a name when
            // any of their mail brings one (the first, as `record_contacts` keeps).
            let key = email.to_lowercase();
            if wrote {
                if seen.insert((key, Seen::Written)) {
                    written.push(email);
                }
            } else {
                let kind = if name.is_some() {
                    Seen::Named
                } else {
                    Seen::Received
                };
                if seen.insert((key, kind)) {
                    received.push((email, name));
                }
            }
        }
    }
    db.record_contacts(&received)?;
    db.record_written_to(&written)?;
    db.set_meta_flag(&flag)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me(email: &str) -> bool {
        mail_core::same_email("ME@x.test", email)
    }

    #[test]
    fn received_mail_gives_the_sender_with_their_name() {
        assert_eq!(
            contacts_in(&me, "Ann", "ann@x.test", "me@x.test", ""),
            [("ann@x.test".to_string(), Some("Ann".to_string()))]
        );
    }

    #[test]
    fn a_sender_shown_by_address_has_no_name() {
        assert_eq!(
            contacts_in(&me, "ann@x.test", "ann@x.test", "", ""),
            [("ann@x.test".to_string(), None)]
        );
        assert_eq!(
            contacts_in(&me, "  ", "ann@x.test", "", ""),
            [("ann@x.test".to_string(), None)]
        );
    }

    #[test]
    fn sent_mail_gives_its_recipients_without_names() {
        assert_eq!(
            contacts_in(
                &me,
                "Me",
                "me@x.test",
                "Ann <ann@x.test>, me@x.test",
                "bob@x.test"
            ),
            [
                ("ann@x.test".to_string(), None),
                ("bob@x.test".to_string(), None)
            ]
        );
    }

    #[test]
    fn synced_mail_tells_whom_the_user_wrote_to_but_not_drafts() {
        use storage::PROVIDER_IMAP;
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        let id = db
            .create_account("A", "me@x.test", PROVIDER_IMAP, "{}")
            .unwrap();
        db.set_account_aliases(id, "alias@x.test").unwrap();
        let account = db.get_account(id).unwrap().unwrap();
        let mail = |sender: &str, to: &str| NewRemoteMessage {
            sender_email: sender.into(),
            to_addrs: to.into(),
            ..Default::default()
        };
        record_message(
            &db,
            &account,
            system::DRAFTS,
            &mail("me@x.test", "a@x.test"),
        )
        .unwrap();
        record_message(&db, &account, system::TRASH, &mail("me@x.test", "b@x.test")).unwrap();
        record_message(
            &db,
            &account,
            system::SENT,
            &mail("alias@x.test", "c@x.test"),
        )
        .unwrap();
        record_message(&db, &account, system::JUNK, &mail("me@x.test", "d@x.test")).unwrap();
        record_message(&db, &account, system::INBOX, &mail("e@x.test", "me@x.test")).unwrap();
        let written: Vec<bool> = ["a@x.test", "b@x.test", "c@x.test", "e@x.test"]
            .iter()
            .map(|email| db.wrote_to(email).unwrap())
            .collect();
        assert_eq!(written, [false, false, true, false]);
        assert_eq!(db.list_contacts().unwrap().len(), 4, "Junk adds no one");
    }

    #[test]
    fn the_backfill_tells_whom_the_user_wrote_to() {
        use storage::{JunkSource, PROVIDER_IMAP};
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        let account = db
            .create_account("A", "me@x.test", PROVIDER_IMAP, "{}")
            .unwrap();
        let folder = |path, role| {
            db.upsert_remote_folder(account, path, "", role, Some(role))
                .unwrap()
        };
        let (inbox, sent) = (folder(system::INBOX, "inbox"), folder(system::SENT, "sent"));
        let put = |folder, uid, sender: &str, to: &str| {
            let message = NewRemoteMessage {
                sender_email: sender.into(),
                to_addrs: to.into(),
                ..Default::default()
            };
            db.insert_remote_message(account, folder, uid, &message)
                .unwrap();
        };
        db.set_account_aliases(account, "Me <alias@x.test>")
            .unwrap();
        let drafts = folder(system::DRAFTS, "drafts");
        put(inbox, 1, "ann@x.test", "me@x.test");
        put(inbox, 2, "ann@x.test", "me@x.test");
        put(sent, 1, "me@x.test", "Bob <bob@x.test>");
        put(sent, 2, "alias@x.test", "carol@x.test, me@x.test");
        put(drafts, 1, "me@x.test", "dave@x.test");
        let mute_bob = || {
            let source = JunkSource {
                account_id: account,
                message_id: 99,
                header: None,
            };
            db.mute_sender_from_junk("bob@x.test", source, 1).unwrap();
        };
        mute_bob();

        backfill(&db, account).unwrap();
        assert!(db.wrote_to("bob@x.test").unwrap());
        assert!(db.wrote_to("carol@x.test").unwrap(), "from an alias");
        assert!(!db.wrote_to("ann@x.test").unwrap());
        assert!(!db.wrote_to("dave@x.test").unwrap(), "a draft");
        let contacts: Vec<String> = db
            .list_contacts()
            .unwrap()
            .into_iter()
            .map(|contact| contact.email)
            .collect();
        assert_eq!(
            contacts,
            ["ann@x.test", "bob@x.test", "carol@x.test", "dave@x.test"],
            "never the user's own addresses"
        );
        assert!(!db.sender_muted("bob@x.test").unwrap());

        // Once per account.
        mute_bob();
        backfill(&db, account).unwrap();
        assert!(db.sender_muted("bob@x.test").unwrap());
    }
}
