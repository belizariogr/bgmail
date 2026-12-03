//! Filters: what to do with mail as it arrives.

use rusqlite::{params, OptionalExtension, Row};

use crate::search::collapse_spaces;
use crate::{fold_for_search, Database};

/// Conditions, all of which a message must meet, and what is then done with it. In each
/// text, ` OR ` separates alternatives, as in Gmail; an empty one asks nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailFilter {
    /// `0` until saved.
    pub id: i64,
    /// Every account when `None`.
    pub account_id: Option<i64>,
    pub from: String,
    pub to: String,
    pub subject: String,
    /// Anywhere in the message.
    pub words: String,
    pub has_attachment: bool,
    /// Folder path; one of the account's, or a system one.
    pub move_to: Option<String>,
    pub mark_read: bool,
    pub star: bool,
}

impl MailFilter {
    /// Whether it asks for anything: one that doesn't would match all mail.
    pub fn has_condition(&self) -> bool {
        self.has_attachment
            || [&self.from, &self.to, &self.subject, &self.words]
                .into_iter()
                .any(|text| !alternatives(text).is_empty())
    }

    pub fn has_action(&self) -> bool {
        self.move_to.is_some() || self.mark_read || self.star
    }

    /// Whether it needs the body, which a message arrives without.
    pub fn reads_body(&self) -> bool {
        !alternatives(&self.words).is_empty()
    }
}

/// What ` OR ` separates, folded as what is searched is.
fn alternatives(text: &str) -> Vec<String> {
    text.split(" OR ")
        .map(|part| collapse_spaces(&fold_for_search(part)))
        .filter(|part| !part.is_empty())
        .collect()
}

/// Whether the folded `text` has one of the alternatives asked for, if any is.
fn has_any(text: &str, wanted: &str) -> bool {
    let wanted = alternatives(wanted);
    wanted.is_empty() || wanted.iter().any(|part| text.contains(part.as_str()))
}

fn filter_from_row(row: &Row<'_>) -> rusqlite::Result<MailFilter> {
    Ok(MailFilter {
        id: row.get(0)?,
        account_id: row.get(1)?,
        from: row.get(2)?,
        to: row.get(3)?,
        subject: row.get(4)?,
        words: row.get(5)?,
        has_attachment: row.get(6)?,
        move_to: row.get(7)?,
        mark_read: row.get(8)?,
        star: row.get(9)?,
    })
}

impl Database {
    /// Oldest first.
    pub fn filters(&self) -> rusqlite::Result<Vec<MailFilter>> {
        self.conn()
            .prepare(
                "SELECT id, account_id, from_text, to_text, subject_text, words, has_attachment,
                        move_to, mark_read, star
                 FROM filters ORDER BY id",
            )?
            .query_map([], filter_from_row)?
            .collect()
    }

    /// Adds the filter (`id` 0) or replaces it; its id.
    pub fn save_filter(&self, filter: &MailFilter) -> rusqlite::Result<i64> {
        let id = (filter.id != 0).then_some(filter.id);
        self.conn().execute(
            "INSERT OR REPLACE INTO filters
                 (id, account_id, from_text, to_text, subject_text, words, has_attachment,
                  move_to, mark_read, star)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                filter.account_id,
                filter.from.trim(),
                filter.to.trim(),
                filter.subject.trim(),
                filter.words.trim(),
                filter.has_attachment,
                filter.move_to,
                filter.mark_read,
                filter.star,
            ],
        )?;
        Ok(id.unwrap_or_else(|| self.conn().last_insert_rowid()))
    }

    pub fn delete_filter(&self, id: i64) -> rusqlite::Result<()> {
        self.conn()
            .execute("DELETE FROM filters WHERE id = ?1", params![id])
            .map(|_| ())
    }

    /// Whether the message meets every condition of the filter. The words are looked for
    /// in what is here of it.
    pub fn filter_matches(&self, filter: &MailFilter, message_id: i64) -> rusqlite::Result<bool> {
        if !filter.has_condition() {
            return Ok(false);
        }
        let matches = self
            .conn()
            .query_row(
                "SELECT account_id, sender || ' ' || sender_email, to_addrs || ' ' || cc_addrs,
                        subject, search_text, has_attachment
                 FROM messages WHERE id = ?1",
                params![message_id],
                |row| {
                    let text = |ix: usize| -> rusqlite::Result<String> {
                        let text = crate::database::lossy_text(row, ix)?;
                        Ok(collapse_spaces(&fold_for_search(&text)))
                    };
                    Ok(filter
                        .account_id
                        .is_none_or(|account| row.get(0) == Ok(account))
                        && has_any(&text(1)?, &filter.from)
                        && has_any(&text(2)?, &filter.to)
                        && has_any(&text(3)?, &filter.subject)
                        && (!filter.reads_body() || has_any(&text(4)?, &filter.words))
                        && (!filter.has_attachment || row.get(5)?))
                },
            )
            .optional()?;
        Ok(matches.unwrap_or(false))
    }
}

impl Database {
    /// The id of the last message stored, `0` without any.
    pub fn newest_message_id(&self) -> rusqlite::Result<i64> {
        self.conn()
            .query_row("SELECT COALESCE(MAX(id), 0) FROM messages", [], |row| {
                row.get(0)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{remote_db, remote_message};
    use crate::user_folder_path;

    #[test]
    fn filters_are_kept_until_deleted_and_go_with_their_account() {
        let (_file, db, fx) = remote_db();
        let filter = MailFilter {
            account_id: Some(fx.account),
            from: " a@x.test ".into(),
            move_to: Some(crate::system::ARCHIVE.into()),
            ..Default::default()
        };
        let id = db.save_filter(&filter).unwrap();
        let everywhere = MailFilter {
            words: "w".into(),
            star: true,
            ..Default::default()
        };
        let other = db.save_filter(&everywhere).unwrap();
        let saved = db.filters().unwrap();
        assert_eq!(saved.iter().map(|f| f.id).collect::<Vec<_>>(), [id, other]);
        assert_eq!(saved[0].from, "a@x.test");
        let changed = MailFilter {
            mark_read: true,
            ..saved[0].clone()
        };
        assert_eq!(db.save_filter(&changed).unwrap(), id);
        assert_eq!(db.filters().unwrap()[0], changed);
        db.delete_account(fx.account).unwrap();
        assert_eq!(db.filters().unwrap().len(), 1);
        db.delete_filter(other).unwrap();
        assert!(db.filters().unwrap().is_empty());
    }

    #[test]
    fn a_message_must_meet_every_condition() {
        let (_file, db, fx) = remote_db();
        let mut message = remote_message("Relatório de  março", None);
        message.sender = "Ana".into();
        message.sender_email = "ana@x.test".into();
        message.to_addrs = "me@x.test".into();
        message.cc_addrs = "list@x.test".into();
        let id = db
            .insert_remote_message(fx.account, fx.inbox, 1, &message)
            .unwrap();
        db.store_body(id, b"raw", "the Contract", "text", "the Contract", "", &[])
            .unwrap();
        let matches = |change: &dyn Fn(&mut MailFilter)| {
            let mut filter = MailFilter::default();
            change(&mut filter);
            db.filter_matches(&filter, id).unwrap()
        };
        assert!(!matches(&|_| {}), "nothing asked is nothing matched");
        assert!(!matches(&|f| f.from = " OR ".into()));
        assert!(matches(&|f| f.from = "ANA@x.test".into()));
        assert!(matches(&|f| f.from = "bob@x.test OR ana".into()));
        assert!(matches(&|f| f.to = "list@x".into()));
        assert!(matches(&|f| f.subject = "relatorio de marco".into()));
        assert!(matches(&|f| f.words = "contract".into()));
        assert!(!matches(&|f| f.has_attachment = true));
        assert!(!matches(&|f| {
            f.from = "ana".into();
            f.subject = "other".into();
        }));
        assert!(!matches(&|f| {
            f.from = "ana".into();
            f.account_id = Some(fx.account + 1);
        }));
        let gone = MailFilter {
            from: "ana".into(),
            ..Default::default()
        };
        assert!(!db.filter_matches(&gone, id + 1).unwrap());
        assert_eq!(db.newest_message_id().unwrap(), id);
    }

    #[test]
    fn a_filter_says_what_it_has() {
        let mut filter = MailFilter::default();
        assert!(!filter.has_condition() && !filter.has_action() && !filter.reads_body());
        filter.words = "x".into();
        filter.star = true;
        assert!(filter.has_condition() && filter.has_action() && filter.reads_body());
    }

    #[test]
    fn a_filter_follows_its_folder_when_renamed() {
        let (_file, db, fx) = remote_db();
        let folder = db
            .upsert_remote_folder(fx.account, &user_folder_path("Old"), "Old", "Old", None)
            .unwrap();
        db.save_filter(&MailFilter {
            account_id: Some(fx.account),
            from: "a".into(),
            move_to: Some(user_folder_path("Old")),
            ..Default::default()
        })
        .unwrap();
        db.rename_folders(fx.account, &[(folder, "New".into(), Some("New".into()))])
            .unwrap();
        assert_eq!(
            db.filters().unwrap()[0].move_to,
            Some(user_folder_path("New"))
        );
    }
}
