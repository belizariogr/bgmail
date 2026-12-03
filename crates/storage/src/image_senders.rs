//! Senders whose remote images are always loaded.

use rusqlite::params;

use crate::Database;

impl Database {
    /// Their addresses, in lowercase, sorted.
    pub fn image_senders(&self) -> rusqlite::Result<Vec<String>> {
        self.conn()
            .prepare("SELECT email FROM image_senders ORDER BY email")?
            .query_map([], |row| row.get(0))?
            .collect()
    }

    /// Adds or removes a sender.
    pub fn set_image_sender(&self, email: &str, allowed: bool) -> rusqlite::Result<()> {
        let email = email.trim().to_lowercase();
        let sql = if allowed {
            "INSERT OR IGNORE INTO image_senders (email) VALUES (?1)"
        } else {
            "DELETE FROM image_senders WHERE email = ?1"
        };
        self.conn().execute(sql, params![email]).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::remote_db;

    #[test]
    fn senders_are_kept_once_whatever_their_case() {
        let (_file, db, _) = remote_db();
        for email in ["News@Shop.com", " news@shop.com", "a@b.c"] {
            db.set_image_sender(email, true).unwrap();
        }
        assert_eq!(db.image_senders().unwrap(), ["a@b.c", "news@shop.com"]);
        db.set_image_sender("NEWS@shop.com", false).unwrap();
        assert_eq!(db.image_senders().unwrap(), ["a@b.c"]);
    }
}
