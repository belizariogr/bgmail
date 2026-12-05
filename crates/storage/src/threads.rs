//! Conversations: which messages answer which.

use rusqlite::{params, Connection, OptionalExtension};

use crate::database::{list_item_from_row, LIST_COLUMNS};
use crate::folder::{folder_csv_needle, system};
use crate::types::{MessageListItem, NewRemoteMessage};
use crate::Database;

/// Start of a thread id given by Gmail, which groups by itself.
const GMAIL_THREAD: &str = "gm:";

/// The conversation `message` goes in: its own thread id, or the one of a message it
/// answers that is stored under another (a client that doesn't send the whole
/// `References`).
pub(crate) fn thread_of(
    conn: &Connection,
    account_id: i64,
    message: &NewRemoteMessage,
) -> rusqlite::Result<Option<String>> {
    let own = message.thread_id.clone();
    if own.as_deref().is_none_or(|id| id.starts_with(GMAIL_THREAD)) {
        return Ok(own);
    }
    let mut parent = conn.prepare_cached(
        "SELECT thread_id FROM messages
         WHERE account_id = ?1 AND message_id_hdr = ?2 AND thread_id IS NOT NULL LIMIT 1",
    )?;
    // The nearest first; a long chain says no more than its end.
    let answered = message
        .in_reply_to
        .iter()
        .map(String::as_str)
        .chain(message.references_hdr.lines().rev().take(8));
    for id in answered {
        let found: Option<String> = parent
            .query_row(params![account_id, id], |row| row.get(0))
            .optional()?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(own)
}

/// Brings along the answers to the message just stored that came before it, under its
/// id for want of the thread's.
pub(crate) fn join_answers(
    conn: &Connection,
    account_id: i64,
    message_id_hdr: Option<&str>,
    thread_id: Option<&str>,
) -> rusqlite::Result<()> {
    let (Some(message_id), Some(thread_id)) = (message_id_hdr, thread_id) else {
        return Ok(());
    };
    if message_id != thread_id {
        conn.execute(
            "UPDATE messages SET thread_id = ?1 WHERE account_id = ?2 AND thread_id = ?3",
            params![thread_id, account_id, message_id],
        )?;
    }
    Ok(())
}

/// Which messages [`Database::conversation`] lists (`?1` the message, `?2`/`?3` the
/// Trash/Junk needles).
const CONVERSATION_FILTER: &str = "WHERE id = ?1
    OR (+account_id = (SELECT account_id FROM messages WHERE id = ?1)
        AND thread_id = (SELECT thread_id FROM messages WHERE id = ?1)
        AND (instr(folders_csv, ?2) > 0) =
            (SELECT instr(folders_csv, ?2) > 0 FROM messages WHERE id = ?1)
        AND (instr(folders_csv, ?3) > 0) =
            (SELECT instr(folders_csv, ?3) > 0 FROM messages WHERE id = ?1))";

impl Database {
    /// The conversation message `id` is in, oldest first, from every folder: the
    /// answers are in Sent. What is in the Trash or in Junk only counts for a message
    /// that is there too. Just itself when it has no thread.
    ///
    /// `+account_id` keeps SQLite on `idx_messages_thread`: left to choose, it took
    /// the account's index and read every message of the account (21 ms → 0.5 ms on
    /// a 100k-message mailbox).
    pub fn conversation(&self, id: i64) -> rusqlite::Result<Vec<MessageListItem>> {
        let sql = format!(
            "SELECT {LIST_COLUMNS} FROM messages {CONVERSATION_FILTER} ORDER BY date_ts ASC, id ASC"
        );
        let mut stmt = self.conn().prepare(&sql)?;
        let rows = stmt.query_map(
            params![
                id,
                folder_csv_needle(system::TRASH),
                folder_csv_needle(system::JUNK)
            ],
            list_item_from_row,
        )?;
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{remote_db, Fixture};

    #[test]
    fn a_conversation_is_found_through_the_thread_index() {
        let (_file, db, _) = remote_db();
        let plan: Vec<String> = db
            .conn()
            .prepare(&format!(
                "EXPLAIN QUERY PLAN SELECT id FROM messages {CONVERSATION_FILTER}"
            ))
            .unwrap()
            .query_map(params![1, "a", "b"], |row| row.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter().any(|step| step.contains("idx_messages_thread")),
            "{plan:?}"
        );
        assert!(
            !plan
                .iter()
                .any(|step| step.contains("idx_messages_account")),
            "{plan:?}"
        );
    }

    /// A message with Message-ID `id` answering `answers` (the whole chain).
    fn message(id: &str, answers: &[&str], thread: &str, date: i64) -> NewRemoteMessage {
        NewRemoteMessage {
            subject: id.into(),
            message_id_hdr: Some(id.into()),
            in_reply_to: answers.last().map(|id| id.to_string()),
            references_hdr: answers.iter().map(|id| format!("{id}\n")).collect(),
            thread_id: Some(thread.into()),
            date_ts: date,
            ..Default::default()
        }
    }

    fn subjects(db: &Database, id: i64) -> Vec<String> {
        let rows = db.conversation(id).unwrap();
        rows.into_iter().map(|row| row.subject).collect()
    }

    fn put(db: &Database, fx: &Fixture, uid: u32, message: &NewRemoteMessage) -> i64 {
        db.insert_remote_message(fx.account, fx.inbox, uid, message)
            .unwrap()
    }

    #[test]
    fn a_conversation_is_listed_from_every_folder_oldest_first() {
        let (_file, db, fx) = remote_db();
        let answer = put(&db, &fx, 1, &message("b", &["a"], "a", 2));
        put(&db, &fx, 2, &message("a", &[], "a", 1));
        db.insert_remote_message(
            fx.account,
            fx.archive,
            1,
            &message("c", &["a", "b"], "a", 3),
        )
        .unwrap();
        let trashed = db
            .insert_remote_message(fx.account, fx.trash, 1, &message("d", &["a"], "a", 4))
            .unwrap();
        db.insert_remote_message(
            fx.local_account,
            fx.local_inbox,
            1,
            &message("e", &[], "a", 5),
        )
        .unwrap();
        assert_eq!(subjects(&db, answer), ["a", "b", "c"]);
        assert_eq!(subjects(&db, trashed), ["d"]);
        let alone = put(
            &db,
            &fx,
            9,
            &NewRemoteMessage {
                subject: "x".into(),
                ..Default::default()
            },
        );
        assert_eq!(subjects(&db, alone), ["x"]);
    }

    #[test]
    fn answers_join_the_thread_whichever_comes_first() {
        let (_file, db, fx) = remote_db();
        // Its client only says what it answers; the answered one is not here yet.
        let last = put(&db, &fx, 1, &message("c", &["b"], "b", 3));
        put(&db, &fx, 2, &message("b", &["a"], "a", 2));
        assert_eq!(subjects(&db, last), ["b", "c"]);
        // And after it: the thread is the one of what it answers.
        put(&db, &fx, 3, &message("d", &["c"], "c", 4));
        assert_eq!(subjects(&db, last), ["b", "c", "d"]);
    }

    #[test]
    fn gmail_says_the_thread() {
        let (_file, db, fx) = remote_db();
        put(&db, &fx, 1, &message("a", &[], "gm:1", 1));
        let other = put(&db, &fx, 2, &message("b", &["a"], "gm:2", 2));
        assert_eq!(subjects(&db, other), ["b"]);
    }
}
