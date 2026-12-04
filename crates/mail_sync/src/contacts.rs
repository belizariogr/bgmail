//! Keeps the contact catalog filled from synced mail.

use mail_core::{parse_address_list, same_email};
use storage::{system, Database, NewRemoteMessage};

/// What a message says about contacts: who wrote it, with their name; or, for
/// the user's own mail, who it went to, without a name, as a name typed by the
/// user or a client isn't what that person calls themselves.
fn contacts_in(
    own_email: &str,
    sender: &str,
    sender_email: &str,
    to: &str,
    cc: &str,
) -> Vec<(String, Option<String>)> {
    if !same_email(own_email, sender_email) {
        let name = sender.trim();
        let named = !name.is_empty() && !name.contains('@');
        return vec![(sender_email.to_string(), named.then(|| name.to_string()))];
    }
    [to, cc]
        .into_iter()
        .flat_map(|list| parse_address_list(list).unwrap_or_default())
        .filter(|address| !same_email(own_email, &address.email))
        .map(|address| (address.email, None))
        .collect()
}

/// Records the contacts of a message just synced into `folder_path`. Junk senders
/// aren't people to suggest.
pub(crate) fn record_message(
    db: &Database,
    own_email: &str,
    folder_path: &str,
    message: &NewRemoteMessage,
) -> rusqlite::Result<()> {
    if folder_path == system::JUNK {
        return Ok(());
    }
    let contacts = contacts_in(
        own_email,
        &message.sender,
        &message.sender_email,
        &message.to_addrs,
        &message.cc_addrs,
    );
    if same_email(own_email, &message.sender_email) {
        // The user's own mail: whom they wrote to.
        let emails: Vec<String> = contacts.into_iter().map(|(email, _)| email).collect();
        db.record_written_to(&emails)
    } else {
        db.record_contacts(&contacts)
    }
}

/// Once per account, fills the catalog from the mail synced before it existed.
pub(crate) fn backfill(db: &Database, account_id: i64) -> rusqlite::Result<()> {
    // v2: whom the user wrote to, too.
    let flag = format!("contacts_backfilled_v2_{account_id}");
    if db.meta_flag(&flag)? {
        return Ok(());
    }
    let Some(account) = db.get_account(account_id)? else {
        return Ok(());
    };
    let (mut received, mut written) = (Vec::new(), Vec::new());
    for (sender, email, to, cc) in db.contact_sources(account_id)? {
        let contacts = contacts_in(&account.email, &sender, &email, &to, &cc);
        if same_email(&account.email, &email) {
            written.extend(contacts.into_iter().map(|(email, _)| email));
        } else {
            received.extend(contacts);
        }
    }
    db.record_contacts(&received)?;
    db.record_written_to(&written)?;
    db.set_meta_flag(&flag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn received_mail_gives_the_sender_with_their_name() {
        assert_eq!(
            contacts_in("me@x.test", "Ann", "ann@x.test", "me@x.test", ""),
            [("ann@x.test".to_string(), Some("Ann".to_string()))]
        );
    }

    #[test]
    fn a_sender_shown_by_address_has_no_name() {
        assert_eq!(
            contacts_in("me@x.test", "ann@x.test", "ann@x.test", "", ""),
            [("ann@x.test".to_string(), None)]
        );
        assert_eq!(
            contacts_in("me@x.test", "  ", "ann@x.test", "", ""),
            [("ann@x.test".to_string(), None)]
        );
    }

    #[test]
    fn sent_mail_gives_its_recipients_without_names() {
        assert_eq!(
            contacts_in(
                "ME@x.test",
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
        put(inbox, 1, "ann@x.test", "me@x.test");
        put(sent, 1, "me@x.test", "Bob <bob@x.test>");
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
        assert!(!db.wrote_to("ann@x.test").unwrap());
        assert_eq!(db.list_contacts().unwrap().len(), 2);
        assert!(!db.sender_muted("bob@x.test").unwrap());

        // Once per account.
        mute_bob();
        backfill(&db, account).unwrap();
        assert!(db.sender_muted("bob@x.test").unwrap());
    }
}
