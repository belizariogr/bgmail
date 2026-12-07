//! Against a real account: times a first sync phase by phase (and, asked, a mail to
//! oneself during it). Ignored by default; the account comes from the environment or the
//! workspace `.env` (gitignored):
//!
//! ```text
//! BGMAIL_TEST_EMAIL=me@gmail.com
//! BGMAIL_TEST_APP_PASSWORD=abcdabcdabcdabcd
//! cargo test -p mail_sync --test live_account -- --ignored --nocapture
//! BGMAIL_LIVE_SEND=1 cargo test …   # also sends one mail to the account itself
//! ```
//!
//! Only reads the server, except that one mail. Prints times, counts and folder names,
//! never subjects or senders.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mail_core::{Address, AuthKind, CancelToken, Draft, MailRemote};
use mail_sync::{AccountStatus, Command, Engine, EngineOptions, SyncEvent};
use protocols::{
    provider_for_email, ConnectOptions, Credential, ImapRemote, ImapSmtpConnector, Secret,
};
use storage::{system, Database, BODY_STATE_FULL};

/// A value from the environment, else from the workspace `.env`.
fn setting(key: &str) -> Option<String> {
    if let Ok(value) = std::env::var(key) {
        return Some(value);
    }
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.env")).ok()?;
    text.lines()
        .filter_map(|line| line.trim().split_once('='))
        .filter(|(name, _)| name.trim() == key)
        .map(|(_, value)| value.trim().trim_matches('"').to_string())
        .rfind(|value| !value.is_empty())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn count(db: &Database, sql: &str, account: i64) -> i64 {
    db.conn()
        .query_row(sql, [account], |row| row.get(0))
        .unwrap()
}

#[test]
#[ignore = "needs a real account: BGMAIL_TEST_EMAIL / BGMAIL_TEST_APP_PASSWORD"]
fn first_sync_of_a_real_account() {
    let email = setting("BGMAIL_TEST_EMAIL").expect("BGMAIL_TEST_EMAIL");
    let password = setting("BGMAIL_TEST_APP_PASSWORD")
        .expect("BGMAIL_TEST_APP_PASSWORD")
        .replace(' ', "");
    let send = setting("BGMAIL_LIVE_SEND").is_some_and(|value| value == "1");
    let mut config = provider_for_email(&email)
        .expect("a known provider")
        .account_config(&email);
    config.auth = AuthKind::Password;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.db");
    let db = Database::open(&path).unwrap();
    let account = db
        .create_account("Live", &email, storage::PROVIDER_GMAIL, &config.to_json())
        .unwrap();
    let watch = (
        config.imap.clone(),
        config.username.clone(),
        password.clone(),
    );
    let connector = ImapSmtpConnector::new(
        config,
        Credential::Password(password),
        ConnectOptions::default(),
    );
    let (tx, events) = async_channel::unbounded();
    let engine = Engine::new(path.clone(), tx, EngineOptions::default());
    let started = Instant::now();
    let secs = |at: Instant| (at - started).as_secs_f64();
    engine.start_account(account, Arc::new(connector));

    let subject = format!("BGMail live check {}", unix_now());
    let mut idle_at = None;
    let mut sent_at = None;
    let mut arrived_at = None;
    let mut folders_at = None;
    let mut queued = false;
    let mut headers_done: HashMap<String, Instant> = HashMap::new();
    let mut bodies_done_at = None;
    let mut status_events = 0;
    let (server_tx, server_rx) = std::sync::mpsc::channel::<Instant>();
    let deadline = started + Duration::from_secs(15 * 60);
    let in_inbox = |db: &Database| {
        db.conn()
            .query_row(
                "SELECT COUNT(*) FROM messages m JOIN message_locations l ON l.message_id = m.id
                 JOIN folders f ON f.id = l.folder_id
                 WHERE m.account_id = ?1 AND m.subject = ?2 AND f.path = ?3",
                (account, subject.as_str(), system::INBOX),
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
            > 0
    };
    loop {
        let now = Instant::now();
        assert!(now < deadline, "the first sync took over 15 minutes");
        for folder in db.list_folders(account).unwrap() {
            if folder.remote_name.is_some()
                && !headers_done.contains_key(&folder.path)
                && db.folder_sync_state(folder.id).unwrap().synced_at.is_some()
            {
                headers_done.insert(folder.path.clone(), now);
            }
        }
        if send && queued && arrived_at.is_none() && in_inbox(&db) {
            arrived_at = Some(now);
            println!("{:7.2}s the mail arrived in the local Inbox", secs(now));
        }
        let finished = folders_at.is_some() && (!send || arrived_at.is_some());
        if finished {
            break;
        }
        let Ok(event) = events.try_recv() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        match event {
            SyncEvent::Status { status, .. } => {
                status_events += 1;
                match status {
                    AccountStatus::Idle { .. } if idle_at.is_none() => {
                        idle_at = Some(now);
                        println!("{:7.2}s Inbox up to date", secs(now));
                        if send {
                            let draft = Draft {
                                from: Address::new(None::<String>, email.as_str()),
                                to: vec![Address::new(None::<String>, email.as_str())],
                                subject: subject.clone(),
                                text: "BGMail live check, sent during a first sync.".into(),
                                ..Draft::default()
                            };
                            let id = format!("bgmail-live-{}@bgmail.local", unix_now());
                            let raw = mail_core::build_message(&draft, &id, unix_now());
                            db.enqueue_outgoing(
                                account,
                                &email,
                                std::slice::from_ref(&email),
                                &raw,
                                Some(&id),
                            )
                            .unwrap();
                            engine.send(account, Command::ProcessQueue);
                            queued = true;
                            let (imap, user, pw) = watch.clone();
                            let server_tx = server_tx.clone();
                            std::thread::spawn(move || {
                                let mut remote = ImapRemote::connect(
                                    &imap,
                                    &user,
                                    &Secret::Password(pw),
                                    ConnectOptions::default(),
                                    &CancelToken::new(),
                                )
                                .expect("watch login");
                                let first = remote.select("INBOX").unwrap().uid_next;
                                for _ in 0..180 {
                                    std::thread::sleep(Duration::from_secs(1));
                                    if remote.select("INBOX").unwrap().uid_next != first {
                                        let _ = server_tx.send(Instant::now());
                                        return;
                                    }
                                }
                            });
                        }
                    }
                    AccountStatus::Offline { error, .. } | AccountStatus::Error { error } => {
                        println!("{:7.2}s status: {error}", secs(now))
                    }
                    _ => {}
                }
            }
            SyncEvent::Sent { .. } => {
                sent_at = Some(now);
                println!("{:7.2}s sent", secs(now));
            }
            SyncEvent::SendFailed { error, .. } => panic!("send failed: {error}"),
            SyncEvent::FoldersSynced { .. } if folders_at.is_none() => {
                let all = db
                    .list_folders(account)
                    .unwrap()
                    .into_iter()
                    .filter(|f| f.remote_name.is_some())
                    .all(|f| db.folder_sync_state(f.id).unwrap().synced_at.is_some());
                if all {
                    folders_at = Some(now);
                    println!("{:7.2}s every folder synced", secs(now));
                }
            }
            SyncEvent::BodyReady { .. } => bodies_done_at = Some(now),
            _ => {}
        }
    }

    let mut order: Vec<(&String, &Instant)> = headers_done.iter().collect();
    order.sort_by_key(|(_, at)| **at);
    println!("\nfolders, in the order they were up to date:");
    for (path, at) in order {
        let folder = db
            .list_folders(account)
            .unwrap()
            .into_iter()
            .find(|f| &f.path == path)
            .unwrap();
        println!(
            "  {:7.2}s {path:<32} {:>5} messages",
            secs(*at),
            db.folder_uids(folder.id).unwrap().len()
        );
    }
    let messages = count(
        &db,
        "SELECT COUNT(*) FROM messages WHERE account_id = ?1",
        account,
    );
    let bodies = count(
        &db,
        &format!("SELECT COUNT(*) FROM messages WHERE account_id = ?1 AND body_state = {BODY_STATE_FULL}"),
        account,
    );
    // Every list row needs its sender and date from the header fields fetched.
    let unparsed = count(
        &db,
        "SELECT COUNT(*) FROM messages WHERE account_id = ?1 AND (sender_email = '' OR date_ts = 0)",
        account,
    );
    println!("{unparsed} messages without a sender or a date");
    println!(
        "\nInbox {:.2}s, every folder {:.2}s, last body {:.2}s; {messages} messages, {bodies} bodies; {status_events} status events",
        idle_at.map_or(f64::NAN, secs),
        folders_at.map_or(f64::NAN, secs),
        bodies_done_at.map_or(f64::NAN, secs),
    );
    if send {
        let on_server = server_rx.recv_timeout(Duration::from_secs(1)).ok();
        println!(
            "mail: sent {:.2}s, on the server {:.2}s, here {:.2}s (before every folder: {})",
            sent_at.map_or(f64::NAN, secs),
            on_server.map_or(f64::NAN, secs),
            arrived_at.map_or(f64::NAN, secs),
            arrived_at < folders_at
        );
    }

    // A second cycle, as the poll runs it.
    while events.try_recv().is_ok() {}
    let again = Instant::now();
    engine.send(account, Command::SyncNow);
    let (mut inbox, mut rest) = (None, None);
    while (inbox.is_none() || rest.is_none()) && again.elapsed() < Duration::from_secs(600) {
        match events.try_recv() {
            Ok(SyncEvent::Status {
                status: AccountStatus::Idle { .. },
                ..
            }) if inbox.is_none() => inbox = Some(again.elapsed()),
            Ok(SyncEvent::FoldersSynced { .. }) => rest = Some(again.elapsed()),
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    println!("second cycle: Inbox {inbox:?}, every folder {rest:?}");
    engine.shutdown();
    assert!(idle_at.is_some() && folders_at.is_some());
    assert_eq!(
        db.purge_orphans(account).unwrap(),
        0,
        "no mail left without a location"
    );
}
