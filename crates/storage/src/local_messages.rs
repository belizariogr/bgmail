//! Messages written on this machine, before or without a server copy: drafts, and
//! the mail of accounts whose server has no folders (POP3).

use rusqlite::params;

use crate::folder::folders_csv;
use crate::membership::refresh_membership_in;
use crate::search::build_search_text;
use crate::sync::insert_message_row;
use crate::threads::thread_of;
use crate::types::NewRemoteMessage;
use crate::Database;

impl Database {
    /// Stores the headers of a message kept in `folder_path`, in place of `existing`
    /// (same id; its server locations, an older version now, are forgotten: read them
    /// first) or as a new one. The body comes next, with [`Self::store_body`].
    ///
    /// Opens no transaction: runs inside [`Self::atomically`], with whatever must keep
    /// the row from being taken for an orphan.
    pub fn put_local_message(
        &self,
        account_id: i64,
        existing: Option<i64>,
        folder_path: &str,
        message: &NewRemoteMessage,
    ) -> rusqlite::Result<i64> {
        let conn = self.conn();
        let thread_id = thread_of(conn, account_id, message)?;
        let csv = folders_csv([folder_path]);
        let updated = match existing {
            Some(id) => conn.execute(
                "UPDATE messages SET sender = ?1, sender_email = ?2, subject = ?3,
                        search_text = ?4, received_at = ?5, has_attachment = ?6,
                        message_id_hdr = ?7, in_reply_to = ?8, references_hdr = ?9,
                        thread_id = ?10, to_addrs = ?11, cc_addrs = ?12, reply_to = ?13,
                        date_ts = ?14, gm_msgid = NULL, size = ?15, unread = ?16
                 WHERE id = ?17 AND account_id = ?18",
                params![
                    message.sender,
                    message.sender_email,
                    message.subject,
                    build_search_text(
                        &message.sender,
                        &message.sender_email,
                        &message.subject,
                        &message.recipients(),
                        &message.plain_text,
                    ),
                    message.received_at,
                    message.has_attachment as i64,
                    message.message_id_hdr,
                    message.in_reply_to,
                    message.references_hdr,
                    thread_id,
                    message.to_addrs,
                    message.cc_addrs,
                    message.reply_to,
                    message.date_ts,
                    message.size as i64,
                    message.unread as i64,
                    id,
                    account_id,
                ],
            )?,
            None => 0,
        };
        match existing {
            Some(id) if updated > 0 => {
                conn.execute(
                    "DELETE FROM message_locations WHERE message_id = ?1",
                    params![id],
                )?;
                Ok(id)
            }
            _ => {
                let id = insert_message_row(conn, account_id, message)?;
                conn.execute(
                    "UPDATE messages SET folders_csv = ?1 WHERE id = ?2",
                    params![csv, id],
                )?;
                Ok(id)
            }
        }
    }

    /// Records the server copy of a message written here. Opens no transaction, like
    /// [`Self::put_local_message`].
    pub fn locate_local_message(
        &self,
        message_id: i64,
        folder_id: i64,
        uid: u32,
        gm_msgid: Option<u64>,
    ) -> rusqlite::Result<()> {
        let conn = self.conn();
        conn.execute(
            "INSERT OR IGNORE INTO message_locations (message_id, folder_id, uid)
             SELECT id, ?2, ?3 FROM messages WHERE id = ?1",
            params![message_id, folder_id, uid],
        )?;
        conn.execute(
            "UPDATE messages SET gm_msgid = COALESCE(?1, gm_msgid) WHERE id = ?2",
            params![gm_msgid.map(|id| id as i64), message_id],
        )?;
        refresh_membership_in(conn, message_id)
    }
}

#[cfg(test)]
mod tests {
    use crate::system;
    use crate::test_support::{remote_db, remote_message};

    #[test]
    fn a_local_message_is_put_once_and_replaced_in_place() {
        let (_file, db, fx) = remote_db();
        let first = db
            .atomically(|| {
                db.put_local_message(
                    fx.account,
                    None,
                    system::DRAFTS,
                    &remote_message("a", Some(7)),
                )
            })
            .unwrap();
        let stored = db.get_message(first).unwrap().unwrap();
        assert_eq!(stored.folders_csv, ",sys:drafts,");
        let mut next = remote_message("b", None);
        next.subject = "Second version".into();
        let second = db
            .put_local_message(fx.account, Some(first), system::DRAFTS, &next)
            .unwrap();
        assert_eq!(second, first);
        let stored = db.get_message(first).unwrap().unwrap();
        assert_eq!(stored.subject, "Second version");
        assert_eq!(stored.message_id_hdr, next.message_id_hdr);
        assert_eq!(stored.folders_csv, ",sys:drafts,");
        db.locate_local_message(first, fx.archive, 5, Some(9))
            .unwrap();
        assert_eq!(db.message_locations(first).unwrap()[0].uid, 5);
        let stored = db.get_message(first).unwrap().unwrap();
        assert_eq!(stored.folders_csv, ",sys:archive,");
        db.put_local_message(fx.account, Some(first), system::DRAFTS, &next)
            .unwrap();
        assert!(db.message_locations(first).unwrap().is_empty());
        // Gone meanwhile (another client deleted it): it comes back as a new one.
        db.delete_message(first).unwrap();
        let third = db
            .put_local_message(fx.account, Some(first), system::DRAFTS, &next)
            .unwrap();
        assert_eq!(
            db.get_message(third).unwrap().unwrap().folders_csv,
            ",sys:drafts,"
        );
    }
}
