//! POP3 accounts: their local folders and what is known of each message on the server.

use rusqlite::params;

use crate::folder::system;
use crate::Database;

/// Folders of an account whose mail lives here: the server has none.
const LOCAL_FOLDERS: [&str; 6] = [
    system::INBOX,
    system::DRAFTS,
    system::SENT,
    system::JUNK,
    system::TRASH,
    system::ARCHIVE,
];

/// A message of a POP3 server already downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopUidl {
    pub uidl: String,
    /// The message here; `None` once deleted.
    pub message_id: Option<i64>,
    /// The user deleted it for good: the server's copy goes at the next connection.
    pub delete_requested: bool,
}

impl Database {
    /// Creates the folders of an account without server folders, those still missing.
    pub fn create_local_folders(&self, account_id: i64) -> rusqlite::Result<()> {
        let tx = self.write_transaction()?;
        for path in LOCAL_FOLDERS {
            tx.execute(
                "INSERT OR IGNORE INTO folders (account_id, path, display_name)
                 VALUES (?1, ?2, '')",
                params![account_id, path],
            )?;
        }
        tx.commit()
    }

    pub fn pop_uidls(&self, account_id: i64) -> rusqlite::Result<Vec<PopUidl>> {
        self.conn()
            .prepare(
                "SELECT uidl, message_id, delete_requested FROM pop_uidls
                 WHERE account_id = ?1 ORDER BY uidl",
            )?
            .query_map(params![account_id], |row| {
                Ok(PopUidl {
                    uidl: row.get(0)?,
                    message_id: row.get(1)?,
                    delete_requested: row.get(2)?,
                })
            })?
            .collect()
    }

    /// Remembers that the server's `uidl` is `message_id` here. For the transaction that
    /// stores the message, so neither exists without the other.
    pub fn record_pop_uidl(
        &self,
        account_id: i64,
        uidl: &str,
        message_id: i64,
    ) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO pop_uidls (account_id, uidl, message_id) VALUES (?1, ?2, ?3)",
            params![account_id, uidl, message_id],
        )?;
        Ok(())
    }

    /// Drops what the server no longer has.
    pub fn forget_pop_uidls(&self, account_id: i64, uidls: &[String]) -> rusqlite::Result<()> {
        let tx = self.write_transaction()?;
        for uidl in uidls {
            tx.execute(
                "DELETE FROM pop_uidls WHERE account_id = ?1 AND uidl = ?2",
                params![account_id, uidl],
            )?;
        }
        tx.commit()
    }

    /// Asks for the server's copy of the message to go too; whether it has one. An
    /// explicit mark: a message missing for any other reason never deletes anything there.
    pub fn request_pop_delete(&self, message_id: i64) -> rusqlite::Result<bool> {
        let changed = self.conn().execute(
            "UPDATE pop_uidls SET delete_requested = 1 WHERE message_id = ?1",
            params![message_id],
        )?;
        Ok(changed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewRemoteMessage, PROVIDER_POP3};

    #[test]
    fn a_deleted_message_is_still_known_on_the_server() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        let account = db
            .create_account("Me", "me@x.test", PROVIDER_POP3, "{}")
            .unwrap();
        db.create_local_folders(account).unwrap();
        db.create_local_folders(account).unwrap();
        assert_eq!(db.list_folders(account).unwrap().len(), LOCAL_FOLDERS.len());

        let message = NewRemoteMessage {
            subject: "Hi".into(),
            ..Default::default()
        };
        let put = |uidl: &str| {
            db.atomically(|| {
                let id = db.put_local_message(account, None, system::INBOX, &message)?;
                db.record_pop_uidl(account, uidl, id)?;
                Ok(id)
            })
            .unwrap()
        };
        let (gone, kept) = (put("a"), put("b"));
        assert_eq!(db.purge_orphans(account).unwrap(), 0, "its mail lives here");
        assert!(db.request_pop_delete(gone).unwrap());
        db.delete_message(gone).unwrap();
        assert!(!db.request_pop_delete(gone).unwrap());
        let known = db.pop_uidls(account).unwrap();
        assert_eq!(
            known,
            [
                PopUidl {
                    uidl: "a".into(),
                    message_id: None,
                    delete_requested: true
                },
                PopUidl {
                    uidl: "b".into(),
                    message_id: Some(kept),
                    delete_requested: false
                },
            ]
        );
        db.forget_pop_uidls(account, &["a".into()]).unwrap();
        assert_eq!(db.pop_uidls(account).unwrap().len(), 1);
        db.delete_account(account).unwrap();
        assert!(db.pop_uidls(account).unwrap().is_empty());
    }
}
