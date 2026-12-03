//! Accent-insensitive, case-insensitive search helpers.

use rusqlite::{params, OptionalExtension};
use unicode_normalization::UnicodeNormalization;

use crate::database::lossy_text;
use crate::Database;

/// Folds accents and lowercases text for partial SQL `LIKE` search.
pub fn fold_for_search(text: &str) -> String {
    // Without NUL too, which FTS takes for the end of the query.
    text.nfd()
        .filter(|ch| !unicode_normalization::char::is_combining_mark(*ch) && *ch != '\0')
        .collect::<String>()
        .to_lowercase()
}

/// Builds a `LIKE` pattern for a folded query string, for use with `ESCAPE '\\'`:
/// what the user typed is matched literally, even `%` and `_`.
pub fn search_like_pattern(query: &str) -> Option<String> {
    let folded = fold_for_search(query.trim());
    if folded.is_empty() {
        None
    } else {
        let escaped = folded
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        Some(format!("%{escaped}%"))
    }
}

const MAX_INDEXED_TEXT_BYTES: usize = 2 << 20;

/// Concatenates searchable fields into one folded blob stored on each message.
pub fn build_search_text(
    sender: &str,
    sender_email: &str,
    subject: &str,
    recipients: &str,
    plain_text: &str,
) -> String {
    // As much as the reader shows. Trigrams take about 3 times the text, and all of it while
    // holding the write lock: 128 MB of text took 21 s and 2 GB during sync. Thunderbird also
    // indexes only the start of very long bodies.
    let mut end = plain_text.len().min(MAX_INDEXED_TEXT_BYTES);
    while !plain_text.is_char_boundary(end) {
        end -= 1;
    }
    let plain_text = &plain_text[..end];
    collapse_spaces(&fold_for_search(&format!(
        "{sender} {sender_email} {subject} {recipients} {plain_text}"
    )))
}

/// Any run of spaces and line breaks as one space, in what is stored and what is searched:
/// a phrase can cross where a plain text message breaks its lines.
pub(crate) fn collapse_spaces(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Messages read and written at a time by [`Database::index_recipients`].
const INDEX_BATCH: i64 = 100;

impl Database {
    /// Adds To and Cc to what is searched of the next messages stored before they were.
    /// Whether there are more: a batch at a time, off the UI thread.
    pub fn index_recipients(&self) -> rusqlite::Result<bool> {
        let tx = self.write_transaction()?;
        let newest: Option<i64> = tx
            .query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'recipients_to_index'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(newest) = newest else {
            return Ok(false);
        };
        let rows = tx
            .prepare(
                "SELECT id, sender, sender_email, subject, to_addrs || ' ' || cc_addrs, plain_text
                 FROM messages WHERE id <= ?1 ORDER BY id DESC LIMIT ?2",
            )?
            .query_map(params![newest, INDEX_BATCH], |row| {
                let text = build_search_text(
                    &lossy_text(row, 1)?,
                    &lossy_text(row, 2)?,
                    &lossy_text(row, 3)?,
                    &lossy_text(row, 4)?,
                    &lossy_text(row, 5)?,
                );
                Ok((row.get::<_, i64>(0)?, text))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, text) in &rows {
            tx.execute(
                "UPDATE messages SET search_text = ?1 WHERE id = ?2",
                params![text, id],
            )?;
        }
        let more = rows.len() as i64 == INDEX_BATCH;
        match rows.last() {
            Some((last, _)) if more => tx.execute(
                "UPDATE meta SET value = ?1 WHERE key = 'recipients_to_index'",
                params![(last - 1).to_string()],
            )?,
            _ => tx.execute("DELETE FROM meta WHERE key = 'recipients_to_index'", [])?,
        };
        tx.commit()?;
        Ok(more)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{remote_db, remote_message};
    use crate::types::MailListQuery;

    #[test]
    fn mail_is_found_by_its_recipients_and_older_mail_too_once_indexed() {
        let (_file, db, fx) = remote_db();
        let mut message = remote_message("hi", None);
        message.to_addrs = "José Silva <jose@x.test>".into();
        message.cc_addrs = "zoe@x.test".into();
        let id = db
            .insert_remote_message(fx.account, fx.inbox, 1, &message)
            .unwrap();
        let found = |text: &str| {
            let query = MailListQuery::Search(text.into());
            db.list_messages(&query).unwrap().len()
        };
        assert_eq!((found("jose silva"), found("zoe@x")), (1, 1));
        db.store_body(id, b"raw", "body", "text", "body", "body", &[])
            .unwrap();
        assert_eq!(found("jose@x.test"), 1, "the body doesn't push them out");
        // As stored by the version before.
        db.conn()
            .execute("UPDATE messages SET search_text = 'sender hi'", [])
            .unwrap();
        assert!(!db.index_recipients().unwrap(), "nothing left to do");
        assert_eq!(found("zoe@x"), 0);
        db.conn().execute_batch(crate::schema::V13_OBJECTS).unwrap();
        assert!(!db.index_recipients().unwrap());
        assert_eq!((found("zoe@x"), found("body")), (1, 1));
    }

    #[test]
    fn recipients_are_indexed_a_batch_at_a_time() {
        let (_file, db, fx) = remote_db();
        for uid in 1..=150 {
            let mut message = remote_message(&format!("m{uid}"), None);
            message.to_addrs = "zoe@x.test".into();
            db.insert_remote_message(fx.account, fx.inbox, uid, &message)
                .unwrap();
        }
        db.conn()
            .execute("UPDATE messages SET search_text = ''", [])
            .unwrap();
        db.conn().execute_batch(crate::schema::V13_OBJECTS).unwrap();
        let found = || {
            let query = MailListQuery::Search("zoe".into());
            db.list_messages(&query).unwrap().len()
        };
        assert!(db.index_recipients().unwrap());
        assert_eq!(found(), 100);
        assert!(!db.index_recipients().unwrap());
        assert_eq!(found(), 150);
    }

    #[test]
    fn fold_strips_accents_and_lowercases() {
        assert_eq!(fold_for_search("São Paulo"), "sao paulo");
        assert_eq!(fold_for_search("CAFÉ"), "cafe");
    }

    #[test]
    fn search_pattern_is_partial() {
        assert_eq!(search_like_pattern("  Git  "), Some("%git%".to_string()));
        assert!(search_like_pattern("   ").is_none());
        assert_eq!(
            search_like_pattern("a_%\\").as_deref(),
            Some("%a\\_\\%\\\\%")
        );
    }

    #[test]
    fn only_the_start_of_a_very_long_body_is_indexed() {
        let text = "é".repeat(2 << 20);
        let indexed = build_search_text("a", "b", "c", "", &text);
        assert!(indexed.len() < 3 << 20);
        assert!(build_search_text("a", "b", "c", "", "word").ends_with("word"));
    }
}
