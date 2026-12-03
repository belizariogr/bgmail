//! Folder membership helpers and message mutations.

use rusqlite::{params, OptionalExtension};

use crate::folder::{
    decode_csv_path, folder_csv_needle, folders_csv, is_manual_move_destination_forbidden, system,
};
use crate::membership::refresh_membership_in;
use crate::Database;

/// Parses a `folders_csv` column into folder paths (without empty segments).
pub fn parse_folders_csv(csv: &str) -> Vec<String> {
    csv.split(',')
        .filter(|segment| !segment.is_empty())
        .map(decode_csv_path)
        .collect()
}

/// Whether `csv` lists `folder_path`.
pub fn message_has_folder(csv: &str, folder_path: &str) -> bool {
    parse_folders_csv(csv)
        .iter()
        .any(|path| path == folder_path)
}

/// The virtual flagged folder is driven by the `starred` column, not a primary mailbox.
pub fn is_virtual_flagged_folder(path: &str) -> bool {
    path == system::FLAGGED
}

/// Replaces every non-flagged folder with `primary`, keeping flagged membership when present.
pub fn replace_primary_folder(paths: &[String], primary: &str) -> Vec<String> {
    let mut kept: Vec<String> = paths
        .iter()
        .filter(|path| is_virtual_flagged_folder(path))
        .cloned()
        .collect();
    if !kept.iter().any(|path| path == primary) {
        kept.push(primary.to_string());
    }
    kept.sort();
    kept.dedup();
    kept
}

/// Builds a `folders_csv` value from discrete paths.
pub fn folders_csv_from_paths(paths: &[String]) -> String {
    folders_csv(paths.iter().map(String::as_str))
}

impl Database {
    fn load_message_folders(&self, id: i64) -> rusqlite::Result<Option<(Vec<String>, bool)>> {
        let mut stmt = self
            .conn()
            .prepare("SELECT folders_csv, starred FROM messages WHERE id = ?1")?;
        let mut rows = stmt.query_map(params![id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
        })?;
        Ok(rows
            .next()
            .transpose()?
            .map(|(csv, starred)| (parse_folders_csv(&csv), starred)))
    }

    fn set_message_folders(&self, id: i64, paths: &[String]) -> rusqlite::Result<()> {
        let csv = folders_csv_from_paths(paths);
        self.conn()
            .execute(
                "UPDATE messages SET folders_csv = ?1 WHERE id = ?2",
                params![csv, id],
            )
            .map(|_| ())
    }

    fn set_primary_folder(&self, id: i64, primary: &str) -> rusqlite::Result<()> {
        let Some((paths, _starred)) = self.load_message_folders(id)? else {
            return Ok(());
        };
        let updated = replace_primary_folder(&paths, primary);
        self.set_message_folders(id, &updated)
    }

    /// The account of a message and the folders it shows in, without its text.
    pub fn message_place(&self, id: i64) -> rusqlite::Result<Option<(i64, Vec<String>)>> {
        self.conn()
            .query_row(
                "SELECT account_id, folders_csv FROM messages WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, parse_folders_csv(&row.get::<_, String>(1)?))),
            )
            .optional()
    }

    /// Puts the message in exactly `previous` (and Flagged, when starred): where it was
    /// before a move being undone, Sent and Drafts included.
    pub fn restore_message_folders(&self, id: i64, previous: &[String]) -> rusqlite::Result<()> {
        let Some((paths, _starred)) = self.load_message_folders(id)? else {
            return Ok(());
        };
        let mut restored: Vec<String> = paths
            .into_iter()
            .filter(|path| is_virtual_flagged_folder(path))
            .chain(
                previous
                    .iter()
                    .filter(|path| !is_virtual_flagged_folder(path))
                    .cloned(),
            )
            .collect();
        restored.sort();
        restored.dedup();
        self.set_message_folders(id, &restored)
    }

    /// Takes the message out of `left` and into `joined`, keeping its other folders.
    pub fn swap_message_folder(&self, id: i64, left: &str, joined: &str) -> rusqlite::Result<()> {
        let Some((mut paths, _starred)) = self.load_message_folders(id)? else {
            return Ok(());
        };
        paths.retain(|path| path != left);
        paths.push(joined.to_string());
        paths.sort();
        paths.dedup();
        self.set_message_folders(id, &paths)
    }

    /// Moves the message to the Trash folder (keeps flagged membership when starred).
    pub fn move_message_to_trash(&self, id: i64) -> rusqlite::Result<()> {
        self.set_primary_folder(id, system::TRASH)
    }

    /// Restores a trashed message to the Inbox.
    pub fn restore_message_from_trash(&self, id: i64) -> rusqlite::Result<()> {
        let Some((paths, _)) = self.load_message_folders(id)? else {
            return Ok(());
        };
        if !message_has_folder(&folders_csv_from_paths(&paths), system::TRASH) {
            return Ok(());
        }
        self.set_primary_folder(id, system::INBOX)
    }

    /// Permanently deletes a message. Only succeeds when the message is in Trash.
    pub fn delete_message_permanently(&self, id: i64) -> rusqlite::Result<bool> {
        let Some((paths, _)) = self.load_message_folders(id)? else {
            return Ok(false);
        };
        if !message_has_folder(&folders_csv_from_paths(&paths), system::TRASH) {
            return Ok(false);
        }
        let changed = self
            .conn()
            .execute("DELETE FROM messages WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Deletes the message row wherever it lives (cascades locations, body,
    /// attachments; FTS follows). Callers queue the server-side delete first.
    /// Returns whether a row was deleted.
    pub fn delete_message(&self, id: i64) -> rusqlite::Result<bool> {
        let changed = self
            .conn()
            .execute("DELETE FROM messages WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Archives the message (primary folder becomes Archive).
    pub fn archive_message(&self, id: i64) -> rusqlite::Result<()> {
        self.set_primary_folder(id, system::ARCHIVE)
    }

    /// Marks the message as junk (primary folder becomes Junk).
    pub fn mark_message_junk(&self, id: i64) -> rusqlite::Result<()> {
        self.set_primary_folder(id, system::JUNK)
    }

    /// Moves the message to an arbitrary folder path for its account.
    pub fn move_message_to_folder(&self, id: i64, folder_path: &str) -> rusqlite::Result<()> {
        if is_manual_move_destination_forbidden(folder_path) {
            return Ok(());
        }
        self.set_primary_folder(id, folder_path)
    }

    /// Toggles the starred flag and flagged-folder membership.
    pub fn toggle_message_starred(&self, id: i64) -> rusqlite::Result<bool> {
        let Some((mut paths, starred)) = self.load_message_folders(id)? else {
            return Ok(false);
        };
        let new_starred = !starred;
        if new_starred {
            if !paths.iter().any(|path| path == system::FLAGGED) {
                paths.push(system::FLAGGED.to_string());
            }
        } else {
            paths.retain(|path| path != system::FLAGGED);
        }
        paths.sort();
        paths.dedup();
        let tx = self.write_transaction()?;
        tx.execute(
            "UPDATE messages SET starred = ?1, folders_csv = ?2 WHERE id = ?3",
            params![new_starred as i64, folders_csv_from_paths(&paths), id],
        )?;
        // Messages with server locations derive membership from them.
        refresh_membership_in(&tx, id)?;
        tx.commit()?;
        Ok(new_starred)
    }

    /// Sets the unread flag; returns whether the row changed.
    pub fn set_message_unread(&self, id: i64, unread: bool) -> rusqlite::Result<bool> {
        let changed = self.conn().execute(
            "UPDATE messages SET unread = ?1 WHERE id = ?2 AND unread != ?1",
            params![unread as i64, id],
        )?;
        Ok(changed > 0)
    }

    /// Records that the user replied to the message; returns whether the row changed.
    pub fn set_message_answered(&self, id: i64) -> rusqlite::Result<bool> {
        let changed = self.conn().execute(
            "UPDATE messages SET answered = 1 WHERE id = ?1 AND answered = 0",
            params![id],
        )?;
        Ok(changed > 0)
    }

    /// The account's messages with this `Message-ID` (without angle brackets).
    pub fn messages_with_message_id(
        &self,
        account_id: i64,
        message_id_hdr: &str,
    ) -> rusqlite::Result<Vec<i64>> {
        let mut stmt = self.conn().prepare(
            "SELECT id FROM messages WHERE account_id = ?1 AND message_id_hdr = ?2 ORDER BY id",
        )?;
        let ids = stmt.query_map(params![account_id, message_id_hdr], |row| row.get(0))?;
        ids.collect()
    }

    /// Sets the unread flag on many messages at once; returns how many changed.
    pub fn set_messages_unread(&self, ids: &[i64], unread: bool) -> rusqlite::Result<usize> {
        let tx = self.write_transaction()?;
        let mut changed = 0;
        for &id in ids {
            changed += tx.execute(
                "UPDATE messages SET unread = ?1 WHERE id = ?2 AND unread != ?1",
                params![unread as i64, id],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Returns whether the message currently lives in Trash.
    pub fn message_is_in_trash(&self, id: i64) -> rusqlite::Result<bool> {
        let needle = folder_csv_needle(system::TRASH);
        let count: i64 = self.conn().query_row(
            "SELECT COUNT(*) FROM messages WHERE id = ?1 AND instr(folders_csv, ?2) > 0",
            params![id, needle],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed::{seed, SeedAccount, SeedMailbox, SeedMessage};
    use tempfile::NamedTempFile;

    #[test]
    fn restoring_folders_puts_a_message_where_it_was_and_keeps_its_star() {
        let (_file, db) = seeded_db();
        let id: i64 = db
            .conn()
            .query_row("SELECT MIN(id) FROM messages", [], |row| row.get(0))
            .unwrap();
        db.set_message_folders(id, &[system::FLAGGED.into(), system::TRASH.into()])
            .unwrap();
        db.restore_message_folders(id, &[system::SENT.into(), "user:Work".into()])
            .unwrap();
        let (_, folders) = db.message_place(id).unwrap().unwrap();
        assert_eq!(folders, [system::FLAGGED, system::SENT, "user:Work"]);
        assert_eq!(db.message_place(9999).unwrap(), None);
        db.restore_message_folders(9999, &[]).unwrap();
    }

    fn seeded_db() -> (NamedTempFile, Database) {
        let file = NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        seed(
            db.conn(),
            &[SeedAccount {
                name: "Me".into(),
                email: "me@test.com".into(),
                mailboxes: vec![
                    SeedMailbox {
                        system_path: Some(system::INBOX),
                        custom_name: None,
                        unread: 1,
                    },
                    SeedMailbox {
                        system_path: Some(system::TRASH),
                        custom_name: None,
                        unread: 0,
                    },
                    SeedMailbox {
                        system_path: Some(system::ARCHIVE),
                        custom_name: None,
                        unread: 0,
                    },
                    SeedMailbox {
                        system_path: Some(system::JUNK),
                        custom_name: None,
                        unread: 0,
                    },
                    SeedMailbox {
                        system_path: None,
                        custom_name: Some("Clients".into()),
                        unread: 0,
                    },
                ],
            }],
            &[
                SeedMessage {
                    account_email: "me@test.com".into(),
                    sender: "A".into(),
                    sender_email: "a@test.com".into(),
                    subject: "Inbox".into(),
                    preview: "p".into(),
                    plain_text: "p".into(),
                    raw_content: "p".into(),
                    raw_format: "text",
                    received_at: "1".into(),
                    sort_order: 0,
                    unread: true,
                    starred: true,
                    has_attachment: false,
                    extra_folders: vec![],
                },
                SeedMessage {
                    account_email: "me@test.com".into(),
                    sender: "B".into(),
                    sender_email: "b@test.com".into(),
                    subject: "Trashed".into(),
                    preview: "p".into(),
                    plain_text: "p".into(),
                    raw_content: "p".into(),
                    raw_format: "text",
                    received_at: "2".into(),
                    sort_order: 1,
                    unread: false,
                    starred: false,
                    has_attachment: false,
                    extra_folders: vec![system::TRASH.to_string()],
                },
            ],
        )
        .unwrap();
        (file, db)
    }

    fn message_csv(db: &Database, subject: &str) -> String {
        db.conn()
            .query_row(
                "SELECT folders_csv FROM messages WHERE subject = ?1",
                params![subject],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn message_id(db: &Database, subject: &str) -> i64 {
        db.conn()
            .query_row(
                "SELECT id FROM messages WHERE subject = ?1",
                params![subject],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn a_message_is_marked_answered_by_its_message_id() {
        let (_file, db) = seeded_db();
        let account = db.list_accounts().unwrap()[0].id;
        let id = db.list_messages(&crate::MailListQuery::AccountFolder {
            account_id: account,
            folder_path: system::INBOX.into(),
        });
        let id = id.unwrap()[0].id;
        db.conn()
            .execute(
                "UPDATE messages SET message_id_hdr = 'a@x', to_addrs = 'b@x' WHERE id = ?1",
                params![id],
            )
            .unwrap();
        assert_eq!(db.messages_with_message_id(account, "a@x").unwrap(), [id]);
        assert!(db
            .messages_with_message_id(account + 1, "a@x")
            .unwrap()
            .is_empty());
        assert!(db.set_message_answered(id).unwrap());
        assert!(!db.set_message_answered(id).unwrap());
        let row = db.list_messages(&crate::MailListQuery::AccountFolder {
            account_id: account,
            folder_path: system::INBOX.into(),
        });
        let row = row.unwrap().into_iter().find(|row| row.id == id).unwrap();
        assert!(row.answered);
        assert_eq!(row.to_addrs, "b@x");
    }

    #[test]
    fn delete_message_works_outside_trash() {
        let (_file, db) = seeded_db();
        let id = message_id(&db, "Inbox");
        assert!(db.delete_message(id).unwrap());
        assert!(db.get_message(id).unwrap().is_none());
        assert!(!db.delete_message(id).unwrap());
    }

    #[test]
    fn replace_primary_folder_keeps_flagged() {
        let paths = vec![system::INBOX.to_string(), system::FLAGGED.to_string()];
        let updated = replace_primary_folder(&paths, system::TRASH);
        assert_eq!(
            updated,
            vec![system::FLAGGED.to_string(), system::TRASH.to_string()]
        );
    }

    #[test]
    fn move_to_trash_keeps_flagged_membership() {
        let (_file, db) = seeded_db();
        let id = message_id(&db, "Inbox");
        db.move_message_to_trash(id).unwrap();
        let csv = message_csv(&db, "Inbox");
        assert!(message_has_folder(&csv, system::TRASH));
        assert!(message_has_folder(&csv, system::FLAGGED));
        assert!(!message_has_folder(&csv, system::INBOX));
    }

    #[test]
    fn restore_from_trash_moves_to_inbox() {
        let (_file, db) = seeded_db();
        let id = message_id(&db, "Trashed");
        db.restore_message_from_trash(id).unwrap();
        let csv = message_csv(&db, "Trashed");
        assert!(message_has_folder(&csv, system::INBOX));
        assert!(!message_has_folder(&csv, system::TRASH));
    }

    #[test]
    fn permanent_delete_only_from_trash() {
        let (_file, db) = seeded_db();
        let inbox_id = message_id(&db, "Inbox");
        assert!(!db.delete_message_permanently(inbox_id).unwrap());

        let trash_id = message_id(&db, "Trashed");
        assert!(db.delete_message_permanently(trash_id).unwrap());
        let count: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn archive_and_junk_replace_primary() {
        let (_file, db) = seeded_db();
        let id = message_id(&db, "Inbox");
        db.archive_message(id).unwrap();
        assert!(message_has_folder(
            &message_csv(&db, "Inbox"),
            system::ARCHIVE
        ));

        db.mark_message_junk(id).unwrap();
        assert!(message_has_folder(&message_csv(&db, "Inbox"), system::JUNK));
    }

    #[test]
    fn toggle_starred_updates_flagged_folder() {
        let (_file, db) = seeded_db();
        let id = message_id(&db, "Inbox");
        assert!(!db.toggle_message_starred(id).unwrap());
        let csv = message_csv(&db, "Inbox");
        assert!(!message_has_folder(&csv, system::FLAGGED));

        assert!(db.toggle_message_starred(id).unwrap());
        assert!(message_has_folder(
            &message_csv(&db, "Inbox"),
            system::FLAGGED
        ));
    }

    #[test]
    fn move_to_custom_folder() {
        let (_file, db) = seeded_db();
        let id = message_id(&db, "Inbox");
        let custom = crate::folder::user_folder_path("Clients");
        db.move_message_to_folder(id, &custom).unwrap();
        let csv = message_csv(&db, "Inbox");
        assert!(message_has_folder(&csv, &custom));
        assert!(!message_has_folder(&csv, system::INBOX));
    }

    #[test]
    fn set_message_unread_reports_change() {
        let (_file, db) = seeded_db();
        let id = message_id(&db, "Inbox");
        assert!(!db.set_message_unread(id, true).unwrap());
        assert!(db.set_message_unread(id, false).unwrap());
        assert!(!db.get_message(id).unwrap().unwrap().unread);
        assert!(!db.set_message_unread(9999, true).unwrap());
    }

    #[test]
    fn set_messages_unread_counts_changes() {
        let (_file, db) = seeded_db();
        let inbox = message_id(&db, "Inbox");
        let trashed = message_id(&db, "Trashed");
        assert_eq!(db.set_messages_unread(&[inbox, trashed], true).unwrap(), 1);
        assert_eq!(db.unread_count_total().unwrap(), 2);
        assert_eq!(db.set_messages_unread(&[inbox, trashed], false).unwrap(), 2);
        assert_eq!(db.unread_count_total().unwrap(), 0);
    }

    #[test]
    fn toggle_starred_on_remote_message_keeps_location_membership() {
        let (_file, db, fx) = crate::test_support::remote_db();
        let id = db
            .insert_remote_message(
                fx.account,
                fx.archive,
                1,
                &crate::test_support::remote_message("r", None),
            )
            .unwrap();
        assert!(db.toggle_message_starred(id).unwrap());
        assert_eq!(
            db.get_message(id).unwrap().unwrap().folders_csv,
            ",sys:archive,sys:flagged,"
        );
        assert!(!db.toggle_message_starred(id).unwrap());
        assert_eq!(
            db.get_message(id).unwrap().unwrap().folders_csv,
            ",sys:archive,"
        );
    }

    #[test]
    fn move_to_sent_is_noop() {
        let (_file, db) = seeded_db();
        let id = message_id(&db, "Inbox");
        db.move_message_to_folder(id, system::SENT).unwrap();
        let csv = message_csv(&db, "Inbox");
        assert!(message_has_folder(&csv, system::INBOX));
        assert!(!message_has_folder(&csv, system::SENT));
    }
}
