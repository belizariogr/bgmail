//! Conversation view: the list's messages as one row per conversation, as in Gmail.

use std::collections::HashMap;

use storage::MessageListItem;

/// The messages the list's rows stand for.
#[derive(Debug, Default)]
pub struct Conversations {
    /// The listed messages of each row that stands for several, newest first, the row's
    /// own included.
    members: HashMap<i64, Vec<MessageListItem>>,
    /// The row of each listed message that isn't one.
    rows: HashMap<i64, i64>,
}

impl Conversations {
    /// Leaves in `messages` (newest first) the newest of each conversation, with what
    /// any of it is (unread, starred, with a file).
    pub fn group(messages: &mut Vec<MessageListItem>) -> Self {
        let mut this = Self::default();
        let mut first: HashMap<(i64, String), usize> = HashMap::new();
        let mut kept: Vec<MessageListItem> = Vec::with_capacity(messages.len());
        for message in messages.drain(..) {
            let Some(thread) = message.thread_id.clone() else {
                kept.push(message);
                continue;
            };
            match first.get(&(message.account_id, thread.clone())) {
                Some(&ix) => {
                    let row = &mut kept[ix];
                    this.rows.insert(message.id, row.id);
                    this.members
                        .entry(row.id)
                        .or_insert_with(|| vec![row.clone()])
                        .push(message.clone());
                    row.unread |= message.unread;
                    row.starred |= message.starred;
                    row.has_attachment |= message.has_attachment;
                }
                None => {
                    first.insert((message.account_id, thread), kept.len());
                    kept.push(message);
                }
            }
        }
        *messages = kept;
        this
    }

    /// The row that stands for message `id` (itself when it is one or isn't listed).
    pub fn row_of(&self, id: i64) -> i64 {
        self.rows.get(&id).copied().unwrap_or(id)
    }

    /// Whether row `id` stands for several messages.
    pub fn is_several(&self, id: i64) -> bool {
        self.members.contains_key(&id)
    }

    /// How many messages row `id` stands for.
    pub fn count(&self, id: i64) -> usize {
        self.members.get(&id).map_or(1, Vec::len)
    }

    /// The messages the rows `ids` stand for, each once, in order.
    pub fn messages_of(&self, ids: &[i64]) -> Vec<i64> {
        let mut seen = std::collections::HashSet::new();
        ids.iter()
            .flat_map(|id| match self.members.get(id) {
                Some(members) => members.iter().map(|message| message.id).collect(),
                None => vec![*id],
            })
            .filter(|id| seen.insert(*id))
            .collect()
    }

    /// The unread messages of row `id`, when it stands for several.
    pub fn unread_of(&self, id: i64) -> Vec<i64> {
        self.members
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|message| message.unread)
            .map(|message| message.id)
            .collect()
    }

    /// Marks the messages of row `id` read here too, until the next reload.
    pub fn set_read(&mut self, id: i64) {
        for message in self.members.get_mut(&id).into_iter().flatten() {
            message.unread = false;
        }
    }

    /// Who wrote in row `id`, oldest first, by first name when several, as in Gmail.
    /// `None` for a message alone.
    pub fn senders(&self, id: i64) -> Option<String> {
        let members = self.members.get(&id)?;
        let mut seen: Vec<&MessageListItem> = Vec::new();
        for message in members.iter().rev() {
            if !seen.iter().any(|other| {
                other
                    .sender_email
                    .eq_ignore_ascii_case(&message.sender_email)
            }) {
                seen.push(message);
            }
        }
        if let [only] = seen[..] {
            return Some(only.sender.clone());
        }
        let first_name = |message: &MessageListItem| {
            let name = message.sender.split_whitespace().next().unwrap_or_default();
            // "Silva, Ana": the comma would read as another person.
            if name.is_empty() || name.ends_with(',') {
                message.sender.replace(',', "")
            } else {
                name.to_string()
            }
        };
        let names: Vec<String> = seen.into_iter().map(first_name).collect();
        Some(names.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: i64, thread: Option<&str>, sender: &str, unread: bool) -> MessageListItem {
        MessageListItem {
            id,
            account_id: 1,
            sender: sender.into(),
            sender_email: format!("{}@x.test", sender.to_lowercase().replace(' ', ".")),
            thread_id: thread.map(Into::into),
            unread,
            ..Default::default()
        }
    }

    #[test]
    fn a_conversation_takes_the_row_of_its_newest_message() {
        let mut list = vec![
            message(5, Some("a"), "Ana Lima", false),
            message(4, None, "Shop", true),
            message(3, Some("a"), "Bob Ray", true),
            message(2, None, "Shop", false),
            message(1, Some("a"), "Ana Lima", false),
        ];
        list[4].starred = true;
        // The same thread id in another account is another conversation.
        list.push(MessageListItem {
            account_id: 2,
            ..message(9, Some("a"), "Ana Lima", false)
        });
        let mut conversations = Conversations::group(&mut list);
        let ids: Vec<i64> = list.iter().map(|message| message.id).collect();
        assert_eq!(ids, [5, 4, 2, 9]);
        assert!(list[0].unread && list[0].starred && !list[0].has_attachment);
        assert_eq!(conversations.row_of(1), 5);
        assert_eq!(conversations.row_of(4), 4);
        assert!(conversations.is_several(5) && !conversations.is_several(9));
        assert_eq!((conversations.count(5), conversations.count(4)), (3, 1));
        assert_eq!(conversations.messages_of(&[4, 5, 3]), [4, 5, 3, 1]);
        assert_eq!(conversations.unread_of(5), [3]);
        assert!(conversations.unread_of(4).is_empty());
        conversations.set_read(5);
        assert!(conversations.unread_of(5).is_empty());
    }

    #[test]
    fn senders_are_named_once_oldest_first() {
        let mut list = vec![
            message(4, Some("a"), "Ana Lima", false),
            message(3, Some("a"), "Silva, Bob", false),
            message(2, Some("a"), "Ana Lima", false),
            message(1, Some("b"), "Ana Lima", false),
            message(0, Some("b"), "Ana Lima", false),
        ];
        let conversations = Conversations::group(&mut list);
        assert_eq!(conversations.senders(4).as_deref(), Some("Ana, Silva Bob"));
        assert_eq!(conversations.senders(1).as_deref(), Some("Ana Lima"));
        assert_eq!(conversations.senders(3), None);
    }
}
