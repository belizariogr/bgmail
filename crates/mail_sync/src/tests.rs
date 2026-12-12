//! End-to-end engine tests: a real worker thread against `FakeConnector` on a
//! temp database, observed through the event channel and a second ("UI")
//! connection.

use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mail_core::fake::{FakeConnector, FakeRemote, FakeSender};
use mail_core::{
    AccountConfig, Capabilities, MailRemote, MessageFlags, RemoteErrorKind, ServerConfig,
};
use storage::{
    system, Database, MailListQuery, SenderRule, PROVIDER_GMAIL, PROVIDER_IMAP, PROVIDER_LOCAL,
};
use tempfile::NamedTempFile;

use crate::actions;
use crate::{AccountStatus, Command, Engine, EngineOptions, SyncEvent};

const WAIT: Duration = Duration::from_secs(10);

fn seen() -> MessageFlags {
    MessageFlags {
        seen: true,
        ..Default::default()
    }
}

fn unread() -> MessageFlags {
    MessageFlags::default()
}

/// A minimal message; `id` doubles as Message-ID and ordering key (date).
fn mail(subject: &str, id: u32) -> Vec<u8> {
    format!(
        "From: Ann <ann@example.com>\r\nTo: me@example.com\r\nSubject: {subject}\r\n\
Message-ID: <{subject}-{id}@example.com>\r\nDate: {}\r\n\r\nBody of {subject}\r\n",
        date(id)
    )
    .into_bytes()
}

fn date(n: u32) -> String {
    format!("Tue, 14 Nov 2023 {:02}:{:02}:00 +0000", n / 60 % 24, n % 60)
}

fn test_options() -> EngineOptions {
    EngineOptions {
        poll_interval: Duration::from_secs(3600),
        idle_timeout: Duration::ZERO,
        body_prefetch_inbox: 0,
        body_prefetch: 0,
        retry_base: Duration::from_millis(10),
        retry_max: Duration::from_millis(40),
        send_retry_delays: vec![Duration::ZERO],
        ..EngineOptions::default()
    }
}

struct Harness {
    _file: NamedTempFile,
    db: Database,
    account: i64,
    server: FakeRemote,
    connector: FakeConnector,
    engine: Engine,
    events: async_channel::Receiver<SyncEvent>,
    /// POP3 has no background worker.
    pop3: bool,
}

impl Harness {
    /// Server with INBOX/Sent/Drafts/Archive/Trash/Junk; not started yet.
    fn new(provider: &str, config_json: &str, options: EngineOptions) -> Self {
        let file = NamedTempFile::new().unwrap();
        let db = Database::open(file.path()).unwrap();
        let account = db
            .create_account("Me", "me@example.com", provider, config_json)
            .unwrap();
        let server = FakeRemote::new();
        server.add_folder("INBOX", &[]);
        server.add_folder("Sent", &["\\Sent"]);
        server.add_folder("Drafts", &["\\Drafts"]);
        server.add_folder("Archive", &["\\Archive"]);
        server.add_folder("Trash", &["\\Trash"]);
        server.add_folder("Junk", &["\\Junk"]);
        let connector = FakeConnector::new(server.clone(), FakeSender::new());
        let (tx, events) = async_channel::unbounded();
        let engine = Engine::new(file.path().to_path_buf(), tx, options);
        Self {
            _file: file,
            db,
            account,
            server,
            connector,
            engine,
            events,
            pop3: provider == storage::PROVIDER_POP3,
        }
    }

    fn imap() -> Self {
        Self::new(PROVIDER_IMAP, "{}", test_options())
    }

    fn start(&self) {
        self.engine
            .start_account(self.account, Arc::new(self.connector.clone()));
    }

    /// Starts and waits for the first full sync.
    fn started(self) -> Self {
        self.start();
        self.wait_synced();
        self
    }

    fn drain(&self) {
        while self.events.try_recv().is_ok() {}
    }

    /// Waits for an event matching `pred`, returning every event seen up to
    /// and including it.
    fn wait_for(&self, what: &str, pred: impl Fn(&SyncEvent) -> bool) -> Vec<SyncEvent> {
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            match self.events.try_recv() {
                Ok(event) => {
                    let done = pred(&event);
                    seen.push(event);
                    if done {
                        return seen;
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        panic!("timed out waiting for {what}; got {seen:#?}");
    }

    fn wait_status(&self, what: &str, pred: impl Fn(&AccountStatus) -> bool) -> Vec<SyncEvent> {
        self.wait_for(
            what,
            |event| matches!(event, SyncEvent::Status { status, .. } if pred(status)),
        )
    }

    fn wait_idle(&self) -> Vec<SyncEvent> {
        self.wait_status("Idle", |s| matches!(s, AccountStatus::Idle { .. }))
    }

    /// Waits for the main worker's `Idle` and the background worker's `FoldersSynced`, in
    /// whichever order they come: every folder is synced then.
    fn wait_synced(&self) -> Vec<SyncEvent> {
        if self.pop3 {
            return self.wait_idle();
        }
        let (idle, folders) = (Cell::new(false), Cell::new(false));
        self.wait_for("Idle and FoldersSynced", |event| {
            match event {
                SyncEvent::Status {
                    status: AccountStatus::Idle { .. },
                    ..
                } => idle.set(true),
                SyncEvent::FoldersSynced { .. } => folders.set(true),
                _ => {}
            }
            idle.get() && folders.get()
        })
    }

    /// Sends `command` and waits for the background worker to be done with it.
    fn run_in_background(&self, command: Command) -> Vec<SyncEvent> {
        self.drain();
        assert!(self.engine.send(self.account, command));
        self.wait_for("FoldersSynced", |event| {
            matches!(event, SyncEvent::FoldersSynced { .. })
        })
    }

    /// Sends `command` and waits for the worker to be idle again.
    fn run(&self, command: Command) -> Vec<SyncEvent> {
        self.drain();
        assert!(self.engine.send(self.account, command));
        self.wait_idle()
    }

    /// Processes the queue until nothing is pending. A round that finds the queue already
    /// emptied by one still running says nothing, so each round waits for an `Idle` or an
    /// empty queue, whichever comes first.
    fn process_queue_until_empty(&self, what: &str) {
        let deadline = Instant::now() + WAIT;
        let pending = || !self.db.pending_ops(self.account).unwrap().is_empty();
        while pending() {
            assert!(Instant::now() < deadline, "{what}");
            assert!(self.engine.send(self.account, Command::ProcessQueue));
            let round = Instant::now() + Duration::from_millis(500);
            while Instant::now() < round && pending() {
                match self.events.try_recv() {
                    Ok(SyncEvent::Status {
                        status: AccountStatus::Idle { .. },
                        ..
                    }) => break,
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(1)),
                }
            }
        }
    }

    fn sync(&self) -> Vec<SyncEvent> {
        self.drain();
        assert!(self.engine.send(self.account, Command::SyncNow));
        self.wait_synced()
    }

    fn folder_id(&self, path: &str) -> i64 {
        self.db
            .list_folders(self.account)
            .unwrap()
            .into_iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("no folder {path}"))
            .id
    }

    fn subjects(&self, path: &str) -> Vec<String> {
        let mut subjects: Vec<String> = self
            .db
            .list_messages(&MailListQuery::AccountFolder {
                account_id: self.account,
                folder_path: path.into(),
            })
            .unwrap()
            .into_iter()
            .map(|m| m.subject)
            .collect();
        subjects.sort();
        subjects
    }

    fn id_of(&self, subject: &str) -> i64 {
        self.db
            .conn()
            .query_row(
                "SELECT id FROM messages WHERE subject = ?1 AND account_id = ?2",
                (subject, self.account),
                |row| row.get(0),
            )
            .unwrap_or_else(|_| panic!("no message {subject}"))
    }

    fn message_count(&self) -> i64 {
        self.db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE account_id = ?1",
                [self.account],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn server_subjects(&self, folder: &str) -> Vec<String> {
        let mut subjects: Vec<String> = self
            .server
            .messages(folder)
            .iter()
            .filter_map(|m| mail_core::parse_message(&m.raw).map(|p| p.subject))
            .collect();
        subjects.sort();
        subjects
    }
}

fn new_mail(events: &[SyncEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            SyncEvent::NewMail { messages, .. } => Some(messages),
            _ => None,
        })
        .flatten()
        .map(|n| n.subject.clone())
        .collect()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_sync_on_a_dropped_connection_signs_in_again_at_once() {
    let h = Harness::imap().started();
    let offline = |events: &[SyncEvent]| {
        events.iter().any(|e| {
            matches!(
                e,
                SyncEvent::Status {
                    status: AccountStatus::Offline { .. },
                    ..
                }
            )
        })
    };
    let connects = h.connector.connects();
    h.server.deliver("INBOX", &mail("after", 9), unread());
    h.server.fail_next(RemoteErrorKind::Network);
    let events = h.sync();
    assert!(
        !offline(&events),
        "a dropped connection isn't the network down"
    );
    assert_eq!(h.connector.connects(), connects + 1);
    assert_eq!(h.subjects(system::INBOX), strings(&["after"]));

    // A folder opened on a background connection that died meanwhile.
    h.server.deliver("Archive", &mail("filed", 10), seen());
    h.server.fail_next(RemoteErrorKind::Network);
    h.run_in_background(Command::SyncFolder(h.folder_id(system::ARCHIVE)));
    assert_eq!(h.subjects(system::ARCHIVE), strings(&["filed"]));
}

#[test]
fn reconnecting_starts_the_background_connection_afresh_too() {
    let h = Harness::imap().started();
    let connects = h.connector.connects();
    h.sync();
    assert_eq!(
        h.connector.connects(),
        connects,
        "a sync keeps both connections"
    );
    h.drain();
    assert!(h.engine.send(h.account, Command::Reconnect));
    h.wait_synced();
    assert_eq!(h.connector.connects(), connects + 2, "main and background");
}

#[test]
fn a_folder_that_has_not_changed_is_not_listed_again() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("one", 1), unread());
    h.server.deliver("Archive", &mail("kept", 2), seen());
    let h = h.started();
    let listed = |h: &Harness, folder: &str| {
        let call = format!("uids {folder}");
        h.server.calls().iter().filter(|c| **c == call).count()
    };

    h.server.clear_calls();
    h.sync();
    assert_eq!((listed(&h, "INBOX"), listed(&h, "Archive")), (0, 0));

    // A flag changed elsewhere, mail arrived, mail left: each is seen.
    let uid = h.server.messages("Archive")[0].uid;
    h.server.set_flags("Archive", uid, unread());
    h.server.deliver("INBOX", &mail("two", 3), unread());
    h.server.clear_calls();
    h.sync();
    assert_eq!((listed(&h, "INBOX"), listed(&h, "Archive")), (1, 1));
    assert!(h.db.get_message(h.id_of("kept")).unwrap().unwrap().unread);
    assert_eq!(h.subjects(system::INBOX), strings(&["one", "two"]));
    let uid = h.server.messages("INBOX")[0].uid;
    h.server.expunge("INBOX", uid);
    h.sync();
    assert_eq!(h.subjects(system::INBOX), strings(&["two"]));

    // Without CONDSTORE a flag change can't be told: listed every time.
    h.server.set_capabilities(Capabilities {
        condstore: false,
        ..h.server.capabilities()
    });
    h.engine.send(h.account, Command::Reconnect);
    h.wait_synced();
    h.server.clear_calls();
    h.sync();
    assert_eq!(listed(&h, "Archive"), 1);
}

#[test]
fn an_empty_folder_says_its_mail_changed_on_its_first_sync_only() {
    let h = Harness::imap();
    h.start();
    let changed = |events: &[SyncEvent]| {
        events
            .iter()
            .filter(|e| matches!(e, SyncEvent::MailboxChanged { .. }))
            .count()
    };
    // Six empty folders: the app stops showing them as downloading.
    assert!(changed(&h.wait_synced()) >= 6);
    assert_eq!(changed(&h.sync()), 0, "nothing changed since");
}

#[test]
fn initial_sync_maps_folders_and_fills_lists_incrementally() {
    let h = Harness::imap();
    h.server.add_folder("Clients/Acme", &[]);
    h.server.add_folder("[Gmail]/Starred", &["\\Flagged"]);
    h.server.deliver("INBOX", &mail("one", 1), unread());
    h.server.deliver("INBOX", &mail("two", 2), seen());
    h.server.deliver("Sent", &mail("sent", 3), seen());
    h.server.deliver("Clients/Acme", &mail("acme", 4), unread());
    h.start();
    let events = h.wait_synced();

    assert!(matches!(
        &events[0],
        SyncEvent::Status {
            status: AccountStatus::Connecting,
            ..
        }
    ));
    assert!(events
        .iter()
        .any(|e| matches!(e, SyncEvent::FoldersChanged { .. })));
    assert!(events.iter().any(|e| matches!(
        e,
        SyncEvent::Status { status: AccountStatus::Syncing { folder, done: 2, total: 2 }, .. }
            if folder == system::INBOX
    )));
    assert!(events
        .iter()
        .any(|e| matches!(e, SyncEvent::MailboxChanged { .. })));
    assert!(new_mail(&events).is_empty(), "never on the initial sync");

    let folders = h.db.list_folders(h.account).unwrap();
    let mut paths: Vec<&str> = folders.iter().map(|f| f.path.as_str()).collect();
    paths.sort();
    assert_eq!(
        paths,
        vec![
            system::ARCHIVE,
            system::DRAFTS,
            system::INBOX,
            system::JUNK,
            system::SENT,
            system::TRASH,
            "user:Clients/Acme"
        ]
    );
    let acme = folders
        .iter()
        .find(|f| f.path == "user:Clients/Acme")
        .unwrap();
    assert_eq!(acme.display_name, "Clients/Acme");
    assert_eq!(acme.remote_name.as_deref(), Some("Clients/Acme"));

    assert_eq!(h.subjects(system::INBOX), strings(&["one", "two"]));
    assert_eq!(h.subjects(system::SENT), strings(&["sent"]));
    assert_eq!(h.subjects("user:Clients/Acme"), strings(&["acme"]));
    let one = h.db.get_message(h.id_of("one")).unwrap().unwrap();
    assert!(one.unread);
    assert_eq!(one.sender, "Ann");
    assert_eq!(one.message_id_hdr.as_deref(), Some("one-1@example.com"));
    assert_eq!(one.body_state, 0, "prefetch disabled");
    assert!(!h.db.get_message(h.id_of("two")).unwrap().unwrap().unread);

    let state = h.db.folder_sync_state(h.folder_id(system::INBOX)).unwrap();
    assert!(state.uid_validity.is_some() && state.synced_at.is_some());
    assert_eq!(state.uid_next, Some(3));
    assert!(state.highest_modseq.is_some());
    assert!(h.engine.is_running(h.account));
}

/// Runs what the UI queued, and waits for the folder list to settle.
fn process_queue(h: &Harness) -> Vec<SyncEvent> {
    h.engine.send(h.account, Command::ProcessQueue);
    h.wait_idle()
}

#[test]
fn a_new_folder_reaches_the_server() {
    let h = Harness::imap().started();
    let outcome = actions::create_folder(&h.db, h.account, None, "Minha Pasta").unwrap();
    assert!(outcome.needs_sync);
    assert!(h
        .db
        .list_folders(h.account)
        .unwrap()
        .iter()
        .any(|f| f.display_name == "Minha Pasta"));
    process_queue(&h);
    assert!(h.server.folder_names().contains(&"Minha Pasta".to_string()));
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn a_subfolder_goes_inside_its_parent_with_the_servers_encoding() {
    let h = Harness::imap();
    h.server.add_folder("Work", &[]);
    let h = h.started();
    let parent = storage::user_folder_path("Work");
    actions::create_folder(&h.db, h.account, Some(&parent), "São").unwrap();
    let displayed = |h: &Harness| -> Vec<String> {
        h.db.list_folders(h.account)
            .unwrap()
            .into_iter()
            .map(|f| f.display_name)
            .filter(|name| name.starts_with("Work"))
            .collect()
    };
    assert_eq!(displayed(&h), ["Work", "Work/São"], "right away");
    process_queue(&h);
    assert!(h
        .server
        .folder_names()
        .contains(&"Work/S&AOM-o".to_string()));
    assert_eq!(displayed(&h), ["Work", "Work/São"], "after the sync");
    // There is no subfolder of a system folder, or of what isn't there.
    let outcome = actions::create_folder(&h.db, h.account, Some(system::INBOX), "x").unwrap();
    assert!(!outcome.changed);
}

/// A server like Courier: `.` between levels, and `INBOX.` before everything.
fn dotted_server() -> Harness {
    let h = Harness::imap();
    h.server.set_delimiter(".");
    for name in h.server.folder_names() {
        if name != "INBOX" {
            h.server.remove_folder(&name);
        }
    }
    h.server.add_folder("INBOX.Trash", &["\\Trash"]);
    h.server.add_folder("INBOX.Work", &[]);
    h.server.deliver("INBOX", &mail("moved", 1), seen());
    h.started()
}

#[test]
fn mail_moved_at_once_into_a_new_subfolder_reaches_it_whatever_the_delimiter() {
    let h = dotted_server();
    let parent = storage::user_folder_path("Work");
    actions::create_folder(&h.db, h.account, Some(&parent), "Sub").unwrap();
    let path = storage::user_folder_path("Work/Sub");
    let folder = h.folder_id(&path);
    let remote = h.db.folder_by_id(folder).unwrap().unwrap().remote_name;
    assert_eq!(
        remote.as_deref(),
        Some("INBOX.Work.Sub"),
        "before the server"
    );

    let query = MailListQuery::GlobalSystemFolder(system::INBOX.to_string());
    let message = h.db.list_messages(&query).unwrap()[0].id;
    actions::move_to_folder(&h.db, message, &path).unwrap();
    process_queue(&h);
    assert_eq!(h.server.messages("INBOX.Work.Sub").len(), 1);
    assert_eq!(h.folder_id(&path), folder, "the same folder after the sync");
}

#[test]
fn mail_moved_at_once_into_a_new_folder_reaches_it_under_the_servers_prefix() {
    let h = dotted_server();
    actions::create_folder(&h.db, h.account, None, "Nova").unwrap();
    let path = storage::user_folder_path("Nova");
    let folder = h.folder_id(&path);
    let remote = h.db.folder_by_id(folder).unwrap().unwrap().remote_name;
    assert_eq!(remote.as_deref(), Some("INBOX.Nova"), "before the server");

    let query = MailListQuery::GlobalSystemFolder(system::INBOX.to_string());
    let message = h.db.list_messages(&query).unwrap()[0].id;
    actions::move_to_folder(&h.db, message, &path).unwrap();
    process_queue(&h);
    assert_eq!(h.server.messages("INBOX.Nova").len(), 1);
    assert_eq!(h.folder_id(&path), folder, "the same folder after the sync");
}

#[test]
fn renaming_on_a_dotted_server_keeps_its_prefix_and_parent() {
    let h = dotted_server();
    actions::rename_folder(&h.db, h.account, &storage::user_folder_path("Work"), "Job").unwrap();
    process_queue(&h);
    assert!(h.server.folder_names().contains(&"INBOX.Job".to_string()));
}

#[test]
fn renaming_a_subfolder_leaves_it_in_its_parent() {
    let h = Harness::imap();
    h.server.add_folder("Work", &[]);
    h.server.add_folder("Work/Acme", &[]);
    h.server.deliver("Work/Acme", &mail("kept", 1), seen());
    let h = h.started();
    let path = storage::user_folder_path("Work/Acme");
    actions::rename_folder(&h.db, h.account, &path, "Novo").unwrap();
    process_queue(&h);
    assert!(h.server.folder_names().contains(&"Work/Novo".to_string()));
    assert_eq!(h.server.messages("Work/Novo").len(), 1);
}

#[test]
fn renaming_a_folder_takes_its_subfolders_along_and_keeps_their_mail() {
    let h = Harness::imap();
    h.server.add_folder("Work", &[]);
    h.server.add_folder("Work/Acme", &[]);
    h.server.deliver("Work/Acme", &mail("kept", 1), seen());
    let h = h.started();
    let child = h.folder_id(&storage::user_folder_path("Work/Acme"));
    actions::rename_folder(&h.db, h.account, &storage::user_folder_path("Work"), "Job").unwrap();
    let query = MailListQuery::AccountFolder {
        account_id: h.account,
        folder_path: storage::user_folder_path("Job/Acme"),
    };
    process_queue(&h);
    let names = h.server.folder_names();
    assert!(names.contains(&"Job/Acme".to_string()), "{names:?}");
    assert_eq!(h.folder_id(&storage::user_folder_path("Job/Acme")), child);
    assert_eq!(
        h.db.list_messages(&query).unwrap().len(),
        1,
        "after the sync"
    );
}

#[test]
fn folder_changes_queued_together_keep_each_folders_mail() {
    let h = Harness::imap();
    for name in ["A", "C"] {
        h.server.add_folder(name, &[]);
    }
    h.server.deliver("C", &mail("kept", 1), seen());
    let h = h.started();
    let c = h.folder_id(&storage::user_folder_path("C"));
    actions::rename_folder(&h.db, h.account, &storage::user_folder_path("A"), "B").unwrap();
    actions::rename_folder(&h.db, h.account, &storage::user_folder_path("C"), "D").unwrap();
    actions::create_folder(&h.db, h.account, None, "E").unwrap();
    process_queue(&h);
    let names = h.server.folder_names();
    for name in ["B", "D", "E"] {
        assert!(names.contains(&name.to_string()), "{name} in {names:?}");
    }
    // The same folder, not one downloaded again.
    assert_eq!(h.folder_id(&storage::user_folder_path("D")), c);
    let query = MailListQuery::AccountFolder {
        account_id: h.account,
        folder_path: storage::user_folder_path("D"),
    };
    assert_eq!(h.db.list_messages(&query).unwrap().len(), 1);
}

#[test]
fn a_create_or_rename_the_server_had_done_before_a_lost_answer_is_no_failure() {
    let h = Harness::imap();
    h.server.add_folder("Old", &[]);
    h.server.deliver("Old", &mail("kept", 1), seen());
    let h = h.started();
    let folder = h.folder_id(&storage::user_folder_path("Old"));
    actions::rename_folder(&h.db, h.account, &storage::user_folder_path("Old"), "New").unwrap();
    actions::create_folder(&h.db, h.account, None, "Made").unwrap();
    // As if a first try had got through just before the connection dropped.
    h.server.add_folder("New", &[]);
    h.server.remove_folder("Old");
    h.server.add_folder("Made", &[]);
    let events = process_queue(&h);
    assert!(!events
        .iter()
        .any(|event| matches!(event, SyncEvent::FolderActionFailed { .. })));
    assert_eq!(h.folder_id(&storage::user_folder_path("New")), folder);
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn a_level_left_with_nothing_to_open_is_no_folder_made_by_a_retry() {
    let h = Harness::imap().started();
    actions::create_folder(&h.db, h.account, None, "Level").unwrap();
    // Another client left it as a level only: the server's own answer settles it.
    h.server.add_folder("Level", &["\\Noselect"]);
    let events = process_queue(&h);
    assert!(h
        .server
        .calls()
        .iter()
        .any(|call| call == "create_folder Level"));
    assert!(events
        .iter()
        .any(|event| matches!(event, SyncEvent::FolderActionFailed { .. })));
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn a_refused_rename_never_blocks_the_queue_even_if_the_old_name_is_taken() {
    let h = Harness::imap();
    h.server.add_folder("Work", &[]);
    h.server.add_folder("Jobs", &[]);
    let h = h.started();
    let jobs = h.folder_id(&storage::user_folder_path("Jobs"));
    h.db.delete_folder(jobs).unwrap();
    actions::rename_folder(&h.db, h.account, &storage::user_folder_path("Work"), "Jobs").unwrap();
    actions::create_folder(&h.db, h.account, None, "Work").unwrap();
    let events = process_queue(&h);
    assert!(events
        .iter()
        .any(|event| matches!(event, SyncEvent::FolderActionFailed { .. })));
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn deleting_a_folder_takes_its_subfolders_and_sends_their_mail_to_the_trash() {
    let h = Harness::imap();
    h.server.add_folder("Work", &[]);
    h.server.add_folder("Work/Acme", &[]);
    h.server.add_folder("Work 2", &[]);
    h.server.deliver("Work/Acme", &mail("kept", 1), seen());
    let h = h.started();
    actions::delete_folder(&h.db, h.account, &storage::user_folder_path("Work")).unwrap();
    process_queue(&h);
    let names = h.server.folder_names();
    assert!(!names.contains(&"Work".to_string()), "{names:?}");
    assert!(!names.contains(&"Work/Acme".to_string()), "{names:?}");
    assert!(names.contains(&"Work 2".to_string()), "{names:?}");
    assert_eq!(h.server.messages("Trash").len(), 1);
}

#[test]
fn a_folder_holding_a_system_folder_is_not_deleted() {
    let h = Harness::imap();
    h.server.add_folder("Mail", &[]);
    h.server.add_folder("Mail/Bin", &["\\Junk"]);
    h.server.deliver("Mail", &mail("kept", 1), seen());
    let h = h.started();
    actions::delete_folder(&h.db, h.account, &storage::user_folder_path("Mail")).unwrap();
    let events = process_queue(&h);
    assert!(events.iter().any(|event| matches!(
        event,
        SyncEvent::FolderActionFailed {
            refusal: Some(crate::FolderRefusal::HoldsSystemFolder),
            ..
        }
    )));
    assert!(h.server.folder_names().contains(&"Mail".to_string()));
    assert_eq!(h.server.messages("Mail").len(), 1);
}

#[test]
fn a_folder_that_cant_be_opened_doesnt_stop_a_delete() {
    let h = Harness::imap();
    h.server.add_folder("Work", &[]);
    h.server.add_folder("Work/Sub", &["\\Noselect"]);
    h.server.add_folder("Work/Sub/X", &[]);
    h.server.deliver("Work/Sub/X", &mail("kept", 1), seen());
    let h = h.started();
    actions::delete_folder(&h.db, h.account, &storage::user_folder_path("Work")).unwrap();
    process_queue(&h);
    assert!(!h
        .server
        .folder_names()
        .iter()
        .any(|n| n.starts_with("Work")));
    assert_eq!(h.server.messages("Trash").len(), 1);
}

#[test]
fn a_folder_change_waits_for_what_was_queued_before_it() {
    let h = Harness::imap();
    h.server.add_folder("Old", &[]);
    h.server.add_folder("Other", &[]);
    h.server.deliver("Old", &mail("filed", 1), seen());
    let h = h.started();
    let query = MailListQuery::AccountFolder {
        account_id: h.account,
        folder_path: storage::user_folder_path("Old"),
    };
    let message = h.db.list_messages(&query).unwrap()[0].id;
    let other = storage::user_folder_path("Other");
    actions::move_to_folder(&h.db, message, &other).unwrap();
    actions::delete_folder(&h.db, h.account, &storage::user_folder_path("Old")).unwrap();
    // A refusal the first time: the move stays queued, for a retry.
    h.server.fail_next(RemoteErrorKind::Protocol);
    process_queue(&h);
    h.process_queue_until_empty("the queue never emptied");
    assert_eq!(
        h.server.messages("Other").len(),
        1,
        "where the user filed it"
    );
    assert!(h.server.messages("Trash").is_empty());
    assert!(!h.server.folder_names().contains(&"Old".to_string()));
}

#[test]
fn a_folder_holding_a_system_folder_is_not_renamed() {
    let h = Harness::imap();
    h.server.add_folder("Mail", &[]);
    h.server.remove_folder("Trash");
    h.server.add_folder("Mail/Bin", &["\\Trash"]);
    let h = h.started();
    let path = storage::user_folder_path("Mail");
    assert!(actions::holds_system_folder(&h.db, h.account, &path).unwrap());
    let outcome = actions::rename_folder(&h.db, h.account, &path, "Box").unwrap();
    assert!(!outcome.changed);
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn what_is_queued_after_a_rename_follows_it() {
    let h = Harness::imap();
    h.server.add_folder("Old", &[]);
    h.server.deliver("INBOX", &mail("filed", 1), seen());
    let h = h.started();
    let query = MailListQuery::GlobalSystemFolder(system::INBOX.to_string());
    let message = h.db.list_messages(&query).unwrap()[0].id;
    let old = storage::user_folder_path("Old");
    actions::move_to_folder(&h.db, message, &old).unwrap();
    actions::rename_folder(&h.db, h.account, &old, "New").unwrap();
    actions::set_starred(&h.db, message, true).unwrap();
    h.process_queue_until_empty("the queue never emptied");
    let there = h.server.messages("New");
    assert_eq!(there.len(), 1);
    assert!(there[0].flags.flagged, "the star reached it");
}

#[test]
fn a_rename_announces_the_new_path_and_a_refused_one_changes_nothing() {
    let h = Harness::imap();
    h.server.add_folder("Old", &[]);
    h.server.add_folder("Taken", &[]);
    let h = h.started();
    let old = storage::user_folder_path("Old");
    let new = storage::user_folder_path("New");
    actions::rename_folder(&h.db, h.account, &old, "New").unwrap();
    let events = process_queue(&h);
    assert!(events.iter().any(|event| matches!(
        event,
        SyncEvent::FolderRenamed { old_path, new_path, .. } if *old_path == old && *new_path == new
    )));

    h.server.fail_next(RemoteErrorKind::Protocol);
    let folder = h.folder_id(&new);
    actions::rename_folder(&h.db, h.account, &new, "Other").unwrap();
    let events = process_queue(&h);
    assert!(!events
        .iter()
        .any(|event| matches!(event, SyncEvent::FolderRenamed { .. })));
    assert_eq!(h.folder_id(&new), folder, "as it was");
}

#[test]
fn a_deleted_gmail_label_sends_to_the_trash_only_what_shows_nowhere_else() {
    let h = Harness::imap();
    h.server.set_capabilities(Capabilities {
        gmail: true,
        ..Default::default()
    });
    h.server.add_folder("Label", &[]);
    h.server.add_folder("Label/Sub", &[]);
    h.server.add_folder("Other", &[]);
    h.server.deliver("Label", &mail("only here", 1), seen());
    h.server
        .deliver("Label/Sub", &mail("in both going", 2), seen());
    h.server.deliver("Label", &mail("in both going", 2), seen());
    // One copy on Gmail: what also shows in the Inbox or another label stays there.
    h.server.deliver("Label", &mail("inboxed", 3), seen());
    h.server.deliver("INBOX", &mail("inboxed", 3), seen());
    h.server.deliver("Label", &mail("filed", 4), seen());
    h.server.deliver("Other", &mail("filed", 4), seen());
    let h = h.started();
    actions::delete_folder(&h.db, h.account, &storage::user_folder_path("Label")).unwrap();
    process_queue(&h);
    let names = h.server.folder_names();
    assert!(
        !names.iter().any(|name| name.starts_with("Label")),
        "{names:?}"
    );
    // The fake keeps a copy per label, which Gmail's one copy is: moved once from each.
    let mut trashed = h.server_subjects("Trash");
    trashed.dedup();
    assert_eq!(trashed, strings(&["in both going", "only here"]));
    assert_eq!(h.server_subjects("INBOX"), strings(&["inboxed"]));
    assert_eq!(h.server_subjects("Other"), strings(&["filed"]));
    // And the Trash shows them, as the confirmation said.
    let deadline = Instant::now() + WAIT;
    while h.subjects(system::TRASH) != strings(&["in both going", "only here"]) {
        assert!(Instant::now() < deadline, "the Trash never showed them");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.subjects(system::INBOX), strings(&["inboxed"]));
}

#[test]
fn a_gmail_label_goes_without_a_trash_only_if_its_mail_shows_elsewhere() {
    let h = Harness::new(PROVIDER_GMAIL, "{}", test_options());
    h.server.set_capabilities(Capabilities {
        gmail: true,
        ..Default::default()
    });
    h.server.remove_folder("Trash");
    h.server.add_folder("Kept", &[]);
    h.server.add_folder("Alone", &[]);
    h.server.add_folder("Alone/Sub", &[]);
    h.server.deliver("Kept", &mail("inboxed", 1), seen());
    h.server.deliver("INBOX", &mail("inboxed", 1), seen());
    h.server.deliver("Alone", &mail("only here", 2), seen());
    // Its sublabel alone could go: none of them does, for a refusal to leave all as it was.
    h.server
        .deliver("Alone/Sub", &mail("also inboxed", 3), seen());
    h.server.deliver("INBOX", &mail("also inboxed", 3), seen());
    let h = h.started();
    for label in ["Kept", "Alone"] {
        let outcome =
            actions::delete_folder(&h.db, h.account, &storage::user_folder_path(label)).unwrap();
        assert!(outcome.needs_sync, "{label}");
    }
    h.drain();
    assert!(h.engine.send(h.account, Command::ProcessQueue));
    h.wait_for("the refusal for lack of a Trash", |event| {
        matches!(
            event,
            SyncEvent::FolderActionFailed {
                refusal: Some(crate::FolderRefusal::NoTrash),
                ..
            }
        )
    });
    h.process_queue_until_empty("the deletes never ran");
    let names = h.server.folder_names();
    assert!(!names.contains(&"Kept".to_string()), "{names:?}");
    assert!(names.contains(&"Alone".to_string()), "{names:?}");
    assert!(names.contains(&"Alone/Sub".to_string()), "{names:?}");
    assert_eq!(h.server_subjects("Alone"), strings(&["only here"]));
    assert_eq!(h.server_subjects("Alone/Sub"), strings(&["also inboxed"]));
}

#[test]
fn all_mail_is_synced_from_scratch_even_when_the_label_goes_on_a_retry() {
    let h = Harness::new(PROVIDER_GMAIL, "{}", test_options());
    h.server.set_capabilities(Capabilities {
        gmail: true,
        condstore: true,
        ..Default::default()
    });
    h.server.add_folder("Label", &[]);
    h.server.deliver("Label", &mail("only here", 1), seen());
    h.server.deliver("Archive", &mail("archived", 2), seen());
    let h = h.started();
    // The connection drops after the move, ahead of `DELETE`: the retry finds the label
    // empty, and moves nothing.
    let server = h.server.clone();
    h.server.on_next_call("delete_folder Label", move || {
        server.fail_next(RemoteErrorKind::Network);
    });
    h.server.clear_calls();
    actions::delete_folder(&h.db, h.account, &storage::user_folder_path("Label")).unwrap();
    h.process_queue_until_empty("the delete never ran");
    assert!(!h.server.folder_names().contains(&"Label".to_string()));
    eventually("All Mail synced from scratch", || {
        h.server
            .calls()
            .iter()
            .any(|call| call.starts_with("fetch_flags Archive ") && !call.contains(" since "))
    });
}

#[test]
fn after_a_gmail_label_goes_all_mail_is_synced_from_scratch() {
    let h = Harness::imap();
    h.server.set_capabilities(Capabilities {
        gmail: true,
        condstore: true,
        ..Default::default()
    });
    h.server.add_folder("Label", &[]);
    h.server.deliver("Label", &mail("only here", 1), seen());
    h.server.deliver("Archive", &mail("archived", 2), seen());
    let h = h.started();
    h.server.clear_calls();
    actions::delete_folder(&h.db, h.account, &storage::user_folder_path("Label")).unwrap();
    process_queue(&h);
    // What Gmail took out of All Mail with the move is only seen by a full flag check.
    eventually("All Mail synced from scratch", || {
        h.server
            .calls()
            .iter()
            .any(|call| call.starts_with("fetch_flags Archive ") && !call.contains(" since "))
    });
}

#[test]
fn the_same_rename_asked_twice_is_no_failure() {
    let h = Harness::imap();
    h.server.add_folder("A", &[]);
    let h = h.started();
    let path = storage::user_folder_path("A");
    actions::rename_folder(&h.db, h.account, &path, "B").unwrap();
    actions::rename_folder(&h.db, h.account, &path, "B").unwrap();
    let events = process_queue(&h);
    assert!(!events
        .iter()
        .any(|event| matches!(event, SyncEvent::FolderActionFailed { .. })));
    assert!(h.server.folder_names().contains(&"B".to_string()));
}

#[test]
fn what_is_queued_for_a_subfolder_follows_a_rename_whatever_the_delimiter() {
    let h = dotted_server();
    let work = storage::user_folder_path("Work");
    actions::create_folder(&h.db, h.account, Some(&work), "Sub").unwrap();
    process_queue(&h);
    let sub = storage::user_folder_path("Work/Sub");
    let query = MailListQuery::GlobalSystemFolder(system::INBOX.to_string());
    let message = h.db.list_messages(&query).unwrap()[0].id;
    actions::move_to_folder(&h.db, message, &sub).unwrap();
    // Not to the server yet: both wait in the queue, the rename behind the move.
    actions::rename_folder(&h.db, h.account, &work, "Job").unwrap();
    process_queue(&h);
    assert_eq!(h.server.messages("INBOX.Job.Sub").len(), 1);
}

#[test]
fn a_new_folder_takes_the_prefix_even_before_the_first_list_stored_it() {
    let h = dotted_server();
    h.db.set_folder_prefix(h.account, "").unwrap();
    actions::create_folder(&h.db, h.account, None, "Nova").unwrap();
    // Queued under the name it was guessed to have, and following the real one.
    let query = MailListQuery::GlobalSystemFolder(system::INBOX.to_string());
    let message = h.db.list_messages(&query).unwrap()[0].id;
    actions::move_to_folder(&h.db, message, &storage::user_folder_path("Nova")).unwrap();
    process_queue(&h);
    assert!(h.server.folder_names().contains(&"INBOX.Nova".to_string()));
    assert_eq!(h.server.messages("INBOX.Nova").len(), 1);
}

#[test]
fn renaming_a_folder_to_its_own_name_does_nothing() {
    let h = Harness::imap();
    h.server.add_folder("A", &[]);
    let h = h.started();
    let outcome =
        actions::rename_folder(&h.db, h.account, &storage::user_folder_path("A"), "A").unwrap();
    assert!(!outcome.changed);
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn a_new_folder_the_server_refuses_says_so() {
    let h = Harness::imap().started();
    let path = storage::user_folder_path("Taken");
    h.server.fail_next(RemoteErrorKind::Protocol);
    actions::create_folder(&h.db, h.account, None, "Taken").unwrap();
    let events = process_queue(&h);
    assert!(events
        .iter()
        .any(|event| matches!(event, SyncEvent::FolderActionFailed { .. })));
    assert!(
        h.db.list_folders(h.account)
            .unwrap()
            .iter()
            .all(|f| f.path != path),
        "the next list takes it away"
    );
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn deleting_a_folder_sends_all_its_mail_to_the_trash_first() {
    let h = Harness::imap();
    h.server.add_folder("Old", &[]);
    h.server.deliver("Old", &mail("kept", 1), seen());
    let h = h.started();
    // Mail this client never saw would go with the folder too.
    h.server.deliver("Old", &mail("unseen here", 2), seen());
    let outcome =
        actions::delete_folder(&h.db, h.account, &storage::user_folder_path("Old")).unwrap();
    assert!(outcome.needs_sync);
    process_queue(&h);
    assert!(!h.server.folder_names().contains(&"Old".to_string()));
    let trash = h.server.messages("Trash");
    assert_eq!(trash.len(), 2, "nothing is lost");
    // It takes one op, whatever the size of the folder, and the mail shows in the Trash.
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
    let query = MailListQuery::GlobalSystemFolder(system::TRASH.to_string());
    let deadline = Instant::now() + WAIT;
    while h.db.list_messages(&query).unwrap().len() < 2 {
        assert!(Instant::now() < deadline, "the Trash never showed them");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!h
        .db
        .list_folders(h.account)
        .unwrap()
        .iter()
        .any(|f| f.display_name == "Old"));
}

#[test]
fn renaming_a_folder_reaches_the_server_and_keeps_its_mail() {
    let h = Harness::imap();
    h.server.add_folder("Old", &[]);
    h.server.deliver("Old", &mail("kept", 1), seen());
    let h = h.started();
    actions::rename_folder(&h.db, h.account, &storage::user_folder_path("Old"), "New").unwrap();
    let query = MailListQuery::AccountFolder {
        account_id: h.account,
        folder_path: storage::user_folder_path("New"),
    };
    assert!(
        h.db.list_messages(&query).unwrap().is_empty(),
        "the server first"
    );
    process_queue(&h);
    let names = h.server.folder_names();
    assert!(names.contains(&"New".to_string()) && !names.contains(&"Old".to_string()));
    assert_eq!(h.server.messages("New").len(), 1);
    assert_eq!(
        h.db.list_messages(&query).unwrap().len(),
        1,
        "after the sync"
    );
}

#[test]
fn a_rename_the_server_refuses_puts_the_old_name_back() {
    let h = Harness::imap();
    h.server.add_folder("Old", &[]);
    h.server.add_folder("Taken", &[]);
    let h = h.started();
    let taken =
        h.db.list_folders(h.account)
            .unwrap()
            .into_iter()
            .find(|f| f.display_name == "Taken")
            .unwrap();
    h.db.delete_folder(taken.id).unwrap();
    actions::rename_folder(&h.db, h.account, &storage::user_folder_path("Old"), "Taken").unwrap();
    let events = process_queue(&h);
    assert!(events
        .iter()
        .any(|event| matches!(event, SyncEvent::FolderActionFailed { .. })));
    let names: Vec<String> =
        h.db.list_folders(h.account)
            .unwrap()
            .into_iter()
            .map(|f| f.display_name)
            .collect();
    assert!(names.contains(&"Old".to_string()), "{names:?}");
}

#[test]
fn system_folders_are_never_deleted_or_renamed() {
    let h = Harness::imap().started();
    for path in [system::TRASH, system::INBOX, system::ARCHIVE, system::JUNK] {
        let outcome = actions::delete_folder(&h.db, h.account, path).unwrap();
        assert!(!outcome.changed, "{path}");
        let outcome = actions::rename_folder(&h.db, h.account, path, "Other").unwrap();
        assert!(!outcome.changed, "{path}");
    }
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn archive_role_wins_over_all_mail() {
    let h = Harness::imap();
    h.server.add_folder("All Mail", &["\\All"]);
    h.server
        .deliver("All Mail", &mail("everything", 1), unread());
    h.server.deliver("INBOX", &mail("inboxed", 2), unread());
    let h = h.started();
    let archive = h.folder_id(system::ARCHIVE);
    assert_eq!(
        h.db.folder_by_id(archive)
            .unwrap()
            .unwrap()
            .remote_name
            .as_deref(),
        Some("Archive")
    );
    assert_eq!(
        h.message_count(),
        1,
        "All Mail is not synced next to Archive"
    );
    assert!(!h.server.calls().iter().any(|c| c.ends_with("All Mail")));
}

#[test]
fn gmail_without_archive_folder_maps_all_mail() {
    let file = NamedTempFile::new().unwrap();
    let db = Database::open(file.path()).unwrap();
    let account = db
        .create_account("G", "g@gmail.com", PROVIDER_GMAIL, "{}")
        .unwrap();
    let server = FakeRemote::new();
    server.set_capabilities(Capabilities {
        gmail: true,
        ..server.capabilities()
    });
    server.add_folder("INBOX", &[]);
    server.add_folder("[Gmail]", &["\\Noselect"]);
    server.add_folder("[Gmail]/All Mail", &["\\All"]);
    server.add_folder("[Gmail]/Sent Mail", &["\\Sent"]);
    server.add_folder("[Gmail]/Starred", &["\\Flagged"]);
    let inboxed = mail("inboxed", 1);
    server.deliver("INBOX", &inboxed, unread());
    server.deliver("[Gmail]/All Mail", &inboxed, unread());
    server.deliver("[Gmail]/All Mail", &mail("archived", 2), seen());
    server.deliver("[Gmail]/Starred", &inboxed, unread());
    let connector = FakeConnector::new(server, FakeSender::new());
    let (tx, events) = async_channel::unbounded();
    let engine = Engine::new(file.path().to_path_buf(), tx, test_options());
    engine.start_account(account, Arc::new(connector));
    let h = Harness {
        _file: file,
        db,
        account,
        server: FakeRemote::new(),
        connector: FakeConnector::default(),
        engine,
        events,
        pop3: false,
    };
    h.wait_synced();
    assert_eq!(h.message_count(), 2);
    assert_eq!(h.subjects(system::INBOX), strings(&["inboxed"]));
    assert_eq!(
        h.subjects(system::ARCHIVE),
        strings(&["archived", "inboxed"])
    );
    let inboxed = h.db.get_message(h.id_of("inboxed")).unwrap().unwrap();
    assert_eq!(inboxed.folders_csv, ",sys:archive,sys:inbox,");
    let paths: Vec<String> =
        h.db.list_folders(account)
            .unwrap()
            .into_iter()
            .map(|f| f.path)
            .collect();
    assert!(!paths
        .iter()
        .any(|p| p.contains("Starred") || p.contains("Gmail")));
}

#[test]
fn incremental_sync_announces_only_new_unread_inbox_mail() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("old", 1), unread());
    let h = h.started();
    h.server.deliver("INBOX", &mail("fresh", 2), unread());
    h.server
        .deliver("INBOX", &mail("read elsewhere", 3), seen());
    h.server.deliver("Archive", &mail("archived", 4), unread());
    let events = h.sync();
    assert_eq!(new_mail(&events), strings(&["fresh"]));
    let notice = events
        .iter()
        .find_map(|e| match e {
            SyncEvent::NewMail {
                account_id,
                messages,
            } => Some((*account_id, messages[0].clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(notice.0, h.account);
    assert_eq!(notice.1.sender, "Ann");
    assert_eq!(notice.1.message_id, h.id_of("fresh"));
    assert_eq!(
        h.subjects(system::INBOX),
        strings(&["fresh", "old", "read elsewhere"])
    );
    assert!(
        new_mail(&h.sync()).is_empty(),
        "nothing new the second time"
    );
}

#[test]
fn mail_the_server_puts_in_junk_mutes_its_sender() {
    let h = Harness::imap().started();
    let uid = h.server.deliver("INBOX", &mail("prize", 1), unread());
    assert_eq!(new_mail(&h.sync()), strings(&["prize"]));

    // Its spam filter moves it after the alert went out.
    h.server.deliver("Junk", &mail("prize", 1), unread());
    h.server.expunge("INBOX", uid);
    h.sync();
    assert!(h.db.sender_muted("ann@example.com").unwrap());

    // The next one from them arrives quietly; others still notify.
    h.server.deliver("INBOX", &mail("prize again", 2), unread());
    let other = b"From: Bob <bob@example.com>\r\nTo: me@example.com\r\nSubject: hi\r\n\
Message-ID: <hi-3@example.com>\r\n\r\nHi\r\n";
    h.server.deliver("INBOX", other, unread());
    assert_eq!(new_mail(&h.sync()), strings(&["hi"]));
    assert!(h
        .subjects(system::INBOX)
        .contains(&"prize again".to_string()));
}

#[test]
fn junk_never_mutes_a_sender_the_user_allowed() {
    let h = Harness::imap().started();
    h.db.set_sender_rule("Ann@example.com", Some(SenderRule::Allowed))
        .unwrap();
    h.server.deliver("Junk", &mail("prize", 1), unread());
    h.sync();
    assert!(!h.db.sender_muted("ann@example.com").unwrap());
    h.server.deliver("INBOX", &mail("hello", 2), unread());
    assert_eq!(new_mail(&h.sync()), strings(&["hello"]));
}

#[test]
fn a_junk_mute_ends_after_its_time_while_the_app_runs() {
    let h = Harness::imap().started();
    // Junk muted them more than a month ago, and nothing renewed it.
    let source = storage::JunkSource {
        account_id: h.account,
        message_id: 1,
        header: None,
    };
    let long_ago = crate::worker::unix_now() - crate::JUNK_MUTE_SECS - 60;
    h.db.mute_sender_from_junk("ann@example.com", source, long_ago)
        .unwrap();
    h.server.deliver("INBOX", &mail("back", 1), unread());
    assert_eq!(new_mail(&h.sync()), strings(&["back"]));
    assert!(h.db.notify_senders().unwrap().is_empty());
}

#[test]
fn junk_already_there_on_the_first_sync_mutes_no_one() {
    let h = Harness::imap();
    h.server.deliver("Junk", &mail("old spam", 1), unread());
    let h = h.started();
    assert!(h.db.notify_senders().unwrap().is_empty());
}

/// [`mail`] from another sender.
fn mail_from(from: &str, subject: &str, id: u32) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: me@example.com\r\nSubject: {subject}\r\n\
Message-ID: <{subject}-{id}@example.com>\r\nDate: {}\r\n\r\nBody\r\n",
        date(id)
    )
    .into_bytes()
}

#[test]
fn not_spam_in_another_client_lets_the_sender_notify_again() {
    let h = Harness::imap().started();
    let uid = h.server.deliver("Junk", &mail("deal", 1), unread());
    h.sync();
    assert!(h.db.sender_muted("ann@example.com").unwrap());

    // Webmail's "Not spam" moves it back to the Inbox.
    h.server.deliver("INBOX", &mail("deal", 1), unread());
    h.server.expunge("Junk", uid);
    h.sync();
    assert!(!h.db.sender_muted("ann@example.com").unwrap());
    h.server.deliver("INBOX", &mail("next deal", 2), unread());
    assert_eq!(new_mail(&h.sync()), strings(&["next deal"]));
}

#[test]
fn junk_never_mutes_the_accounts_own_address() {
    let h = Harness::imap().started();
    h.server.deliver(
        "Junk",
        &mail_from("Me <ME@example.com>", "forged", 1),
        unread(),
    );
    h.sync();
    assert!(h.db.notify_senders().unwrap().is_empty());
}

#[test]
fn junk_never_mutes_someone_the_user_wrote_to() {
    let h = Harness::imap().started();
    let to_ann = b"From: me@example.com\r\nTo: Ann <ANN@example.com>\r\nSubject: hi\r\n\
Message-ID: <hi-1@example.com>\r\n\r\nHi\r\n";
    h.server.deliver("Sent", to_ann, seen());
    h.sync();
    // The server's filter takes Ann's answer for spam.
    h.server.deliver("Junk", &mail("re: hi", 2), unread());
    h.sync();
    assert!(h.db.notify_senders().unwrap().is_empty());
}

#[test]
fn writing_to_a_sender_junk_muted_lets_them_notify_again() {
    let h = Harness::imap().started();
    h.server
        .deliver("Junk", &mail("first contact", 1), unread());
    h.sync();
    assert!(h.db.sender_muted("ann@example.com").unwrap());
    // Answered from another client, without taking it out of Junk.
    let to_ann = b"From: me@example.com\r\nTo: ann@example.com\r\nSubject: re\r\n\
Message-ID: <re-2@example.com>\r\n\r\nHi\r\n";
    h.server.deliver("Sent", to_ann, seen());
    h.sync();
    assert!(!h.db.sender_muted("ann@example.com").unwrap());
    h.server.deliver("INBOX", &mail("thanks", 3), unread());
    assert_eq!(new_mail(&h.sync()), strings(&["thanks"]));
}

#[test]
fn a_move_into_junk_coming_back_from_the_server_teaches_nothing() {
    let h = Harness::imap();
    h.server.set_capabilities(Capabilities {
        uidplus: false,
        ..h.server.capabilities()
    });
    h.server.deliver(
        "INBOX",
        &mail_from("Alice <alice@x.test>", "re", 1),
        unread(),
    );
    let h = h.started();
    // The rest of a conversation reported as spam: without COPYUID, the sync finds
    // it as new in Junk.
    let id = h.id_of("re");
    crate::as_rest_of_conversation(&h.db, id, |db, id| {
        actions::move_to_folder(db, id, system::JUNK)
    })
    .unwrap();
    h.run(Command::ProcessQueue);
    h.sync();
    assert_eq!(h.server.messages("Junk").len(), 1);
    assert!(h.db.notify_senders().unwrap().is_empty());
}

#[test]
fn old_junk_brought_in_by_the_sync_window_mutes_no_one() {
    let config = AccountConfig {
        email: "me@example.com".into(),
        username: "me@example.com".into(),
        sync_window: 1,
        ..Default::default()
    };
    let h = Harness::new(PROVIDER_IMAP, &config.to_json(), test_options());
    h.server.deliver(
        "Junk",
        &mail_from("Old <old@spam.test>", "old", 1),
        unread(),
    );
    let newest = h.server.deliver(
        "Junk",
        &mail_from("New <new@spam.test>", "new", 2),
        unread(),
    );
    let h = h.started();
    // Deleting the newest lets the old one into the window: it didn't just arrive.
    h.server.expunge("Junk", newest);
    h.sync();
    assert!(h.subjects(system::JUNK).contains(&"old".to_string()));
    assert!(h.db.notify_senders().unwrap().is_empty());
}

#[test]
fn gmail_mail_seen_first_in_all_mail_is_still_announced() {
    let h = Harness::new(PROVIDER_GMAIL, "{}", test_options());
    h.server.set_capabilities(Capabilities {
        gmail: true,
        ..h.server.capabilities()
    });
    h.server.deliver("INBOX", &mail("old", 1), unread());
    h.server.deliver("Archive", &mail("old", 1), unread());
    let h = h.started();
    let raw = mail("fresh", 2);
    // Delivered right after the Inbox step of a pass: All Mail sees it first.
    h.server.deliver("Archive", &raw, unread());
    assert!(new_mail(&h.sync()).is_empty(), "not in the Inbox yet");
    h.server.deliver("INBOX", &raw, unread());
    assert_eq!(new_mail(&h.sync()), strings(&["fresh"]));
    assert!(new_mail(&h.sync()).is_empty(), "announced once");
}

#[test]
fn flags_sync_in_both_directions() {
    let h = Harness::imap();
    let uid = h.server.deliver("INBOX", &mail("a", 1), unread());
    let h = h.started();
    let id = h.id_of("a");

    // Server → local (another client read and starred it).
    h.server.set_flags(
        "INBOX",
        uid,
        MessageFlags {
            seen: true,
            flagged: true,
            ..Default::default()
        },
    );
    h.sync();
    let detail = h.db.get_message(id).unwrap().unwrap();
    assert!(!detail.unread && detail.starred);
    assert_eq!(detail.folders_csv, ",sys:flagged,sys:inbox,");

    // Unchanged modseq: no flag fetch at all.
    h.server.clear_calls();
    h.sync();
    assert!(!h
        .server
        .calls()
        .iter()
        .any(|c| c.starts_with("fetch_flags")));

    // Local → server.
    assert!(actions::set_read(&h.db, id, false).unwrap().needs_sync);
    assert!(actions::set_starred(&h.db, id, false).unwrap().needs_sync);
    h.run(Command::ProcessQueue);
    let flags = h.server.messages("INBOX")[0].flags;
    assert!(!flags.seen && !flags.flagged);
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
    h.sync();
    let detail = h.db.get_message(id).unwrap().unwrap();
    assert!(detail.unread && !detail.starred, "server agrees now");
}

#[test]
fn server_expunge_removes_the_local_message() {
    let h = Harness::imap();
    let uid = h.server.deliver("INBOX", &mail("gone", 1), unread());
    h.server.deliver("INBOX", &mail("kept", 2), unread());
    let h = h.started();
    h.server.expunge("INBOX", uid);
    h.sync();
    assert_eq!(h.subjects(system::INBOX), strings(&["kept"]));
    assert_eq!(h.message_count(), 1);
}

#[test]
fn uid_validity_reset_refetches_without_duplicates_or_notices() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("a", 1), unread());
    h.server.deliver("INBOX", &mail("b", 2), unread());
    let h = h.started();
    h.server.expunge("INBOX", 1);
    let validity = h.server.reset_uid_validity("INBOX");
    let events = h.sync();
    assert!(new_mail(&events).is_empty());
    assert_eq!(h.subjects(system::INBOX), strings(&["b"]));
    assert_eq!(h.message_count(), 1);
    let inbox = h.folder_id(system::INBOX);
    assert_eq!(h.db.folder_uids(inbox).unwrap()[0].0, 1, "renumbered");
    assert_eq!(
        h.db.folder_sync_state(inbox).unwrap().uid_validity,
        Some(validity)
    );
}

fn move_round_trip(uidplus: bool) {
    let h = Harness::imap();
    if !uidplus {
        h.server.set_capabilities(Capabilities {
            uidplus: false,
            ..h.server.capabilities()
        });
    }
    h.server.deliver("INBOX", &mail("mover", 1), unread());
    h.server.deliver("INBOX", &mail("stayer", 2), unread());
    let h = h.started();
    let id = h.id_of("mover");

    let outcome = actions::archive(&h.db, id).unwrap();
    assert!(outcome.changed && outcome.needs_sync);
    assert_eq!(
        h.subjects(system::ARCHIVE),
        strings(&["mover"]),
        "optimistic"
    );
    assert_eq!(h.subjects(system::INBOX), strings(&["stayer"]));

    // A sync before the queue ran must not re-attach it to the Inbox: the
    // full cycle replays the queue first.
    h.sync();
    assert_eq!(h.server_subjects("Archive"), strings(&["mover"]));
    assert_eq!(h.server_subjects("INBOX"), strings(&["stayer"]));
    assert_eq!(h.subjects(system::ARCHIVE), strings(&["mover"]));
    assert_eq!(h.subjects(system::INBOX), strings(&["stayer"]));
    assert_eq!(h.message_count(), 2, "no duplicate");
    assert_eq!(
        h.id_of("mover"),
        id,
        "same row kept (merged by Message-ID or COPYUID)"
    );
    assert_eq!(
        h.db.folder_uids(h.folder_id(system::ARCHIVE)).unwrap(),
        vec![(1, id)]
    );
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
    h.sync();
    assert_eq!(h.message_count(), 2);
}

#[test]
fn move_with_uidplus_attaches_the_new_uid() {
    move_round_trip(true);
}

#[test]
fn move_without_uidplus_reattaches_by_message_id() {
    move_round_trip(false);
}

#[test]
fn queued_move_is_not_undone_by_a_folder_sync() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("mover", 1), unread());
    let h = h.started();
    let id = h.id_of("mover");
    // Queue a move but make the server refuse it once: the op stays queued
    // while the Inbox is synced again.
    h.server.fail_next(RemoteErrorKind::Protocol);
    actions::move_to_folder(&h.db, id, system::TRASH).unwrap();
    h.run(Command::SyncFolder(h.folder_id(system::INBOX)));
    assert_eq!(h.db.pending_ops(h.account).unwrap().len(), 1);
    assert_eq!(h.subjects(system::INBOX), Vec::<String>::new());
    assert_eq!(h.subjects(system::TRASH), strings(&["mover"]));
    h.sync();
    assert_eq!(h.server_subjects("Trash"), strings(&["mover"]));
    assert_eq!(h.subjects(system::TRASH), strings(&["mover"]));
    assert_eq!(h.message_count(), 1);
}

#[test]
fn trash_then_delete_permanently() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("doomed", 1), unread());
    let h = h.started();
    let id = h.id_of("doomed");
    actions::trash(&h.db, id).unwrap();
    h.sync();
    assert_eq!(h.server_subjects("Trash"), strings(&["doomed"]));
    let id = h.id_of("doomed");
    assert!(h.db.message_is_in_trash(id).unwrap());
    let outcome = actions::trash(&h.db, id).unwrap();
    assert!(outcome.changed && outcome.needs_sync);
    assert!(h.db.get_message(id).unwrap().is_none());
    h.run(Command::ProcessQueue);
    assert!(h.server.messages("Trash").is_empty());
    h.sync();
    assert_eq!(h.message_count(), 0);
}

#[test]
fn delete_permanently_from_the_inbox_skips_the_trash() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("doomed", 1), unread());
    let h = h.started();
    let id = h.id_of("doomed");
    let outcome = actions::delete_permanently(&h.db, id).unwrap();
    assert!(outcome.changed && outcome.needs_sync);
    assert!(h.db.get_message(id).unwrap().is_none());
    h.server.clear_calls();
    h.process_queue_until_empty("the delete");
    assert!(h.server.messages("INBOX").is_empty());
    assert!(h.server.messages("Trash").is_empty());
    assert!(
        !h.server
            .calls()
            .iter()
            .any(|c| c.starts_with("move_messages")),
        "never through the Trash: {:?}",
        h.server.calls()
    );
    h.sync();
    assert_eq!(h.message_count(), 0);
}

fn gmail_harness() -> Harness {
    let h = Harness::new(PROVIDER_GMAIL, "{}", test_options());
    h.server.set_capabilities(Capabilities {
        gmail: true,
        r#move: true,
        uidplus: true,
        ..Default::default()
    });
    h
}

/// Gmail keeps in All Mail what is expunged outside its Trash: deleting for good from
/// the Inbox moves the messages there, all in one command, and deletes them there.
#[test]
fn gmail_deletes_for_good_through_its_trash() {
    let h = gmail_harness();
    h.server.deliver("INBOX", &mail("one", 1), unread());
    h.server.deliver("INBOX", &mail("two", 2), unread());
    let h = h.started();
    for subject in ["one", "two"] {
        actions::delete_permanently(&h.db, h.id_of(subject)).unwrap();
    }
    h.server.clear_calls();
    h.process_queue_until_empty("the deletes");
    assert!(h.server.messages("INBOX").is_empty());
    assert!(h.server.messages("Trash").is_empty());
    let calls = h.server.calls();
    let moves: Vec<_> = calls
        .iter()
        .filter(|c| c.starts_with("move_messages INBOX"))
        .collect();
    assert_eq!(moves.len(), 1, "one batch: {calls:?}");
    assert!(moves[0].ends_with("Trash"), "{calls:?}");
    let deleted = calls
        .iter()
        .position(|c| c.starts_with("delete_messages Trash"));
    let moved = calls.iter().position(|c| c == moves[0]);
    assert!(
        matches!((moved, deleted), (Some(m), Some(d)) if m < d),
        "{calls:?}"
    );
    h.sync();
    assert_eq!(h.message_count(), 0);
}

/// A Gmail delete the server keeps refusing gives back every copy it took with it.
#[test]
fn a_refused_gmail_delete_restores_all_its_copies() {
    let h = gmail_harness();
    h.server.deliver("INBOX", &mail("kept", 1), unread());
    h.server.deliver("Archive", &mail("kept", 1), unread());
    let h = h.started();
    let id = h.id_of("kept");
    assert_eq!(h.db.message_locations(id).unwrap().len(), 2);
    actions::delete_permanently(&h.db, id).unwrap();
    assert!(matches!(
        &h.db.pending_ops(h.account).unwrap()[..],
        [op] if !crate::PendingAction::decode(&op.payload).unwrap().also().is_empty()
    ));
    for _ in 0..3 {
        h.server.fail_next(RemoteErrorKind::Protocol);
        h.run(Command::ProcessQueue);
    }
    assert!(h.db.pending_ops(h.account).unwrap().is_empty(), "given up");
    eventually("both copies back", || {
        h.subjects(system::INBOX) == ["kept"] && h.subjects(system::ARCHIVE) == ["kept"]
    });
    assert_eq!(h.server.messages("INBOX").len(), 1);
}

/// Gmail's Spam deletes for good in place, as its Trash does.
#[test]
fn gmail_deletes_spam_in_place() {
    let h = gmail_harness();
    h.server.deliver("Junk", &mail("spam", 1), unread());
    let h = h.started();
    actions::delete_permanently(&h.db, h.id_of("spam")).unwrap();
    h.server.clear_calls();
    h.process_queue_until_empty("the delete");
    assert!(h.server.messages("Junk").is_empty());
    let calls = h.server.calls();
    assert!(
        !calls.iter().any(|c| c.starts_with("move_messages")),
        "{calls:?}"
    );
}

#[test]
fn op_failing_three_times_is_dropped_and_the_folder_resynced() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("a", 1), unread());
    let h = h.started();
    let id = h.id_of("a");
    actions::set_read(&h.db, id, true).unwrap();
    for attempt in 1..=3 {
        h.server.fail_next(RemoteErrorKind::Protocol);
        h.run(Command::ProcessQueue);
        let ops = h.db.pending_ops(h.account).unwrap();
        if attempt < 3 {
            assert_eq!(ops[0].attempts, attempt);
        } else {
            assert!(ops.is_empty(), "dropped after 3 attempts");
        }
    }
    // The queued SyncFolder restores the server truth (still unread) with a
    // full flag check.
    h.wait_idle();
    assert!(h.db.get_message(id).unwrap().unwrap().unread);
    let inbox = h.folder_id(system::INBOX);
    assert!(h
        .db
        .folder_sync_state(inbox)
        .unwrap()
        .highest_modseq
        .is_some());
}

#[test]
fn offline_queue_is_replayed_after_reconnect() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("a", 1), unread());
    let h = h.started();
    let id = h.id_of("a");

    h.connector
        .set_connect_failure(Some(RemoteErrorKind::Network));
    h.drain();
    h.engine.send(h.account, Command::Reconnect);
    let events = h.wait_status("Offline", |s| matches!(s, AccountStatus::Offline { .. }));
    assert!(events.iter().any(|e| matches!(
        e,
        SyncEvent::Status { status: AccountStatus::Offline { error, .. }, .. } if error.contains("network")
    )));
    // Edits while offline only touch the database.
    actions::set_read(&h.db, id, true).unwrap();
    actions::archive(&h.db, id).unwrap();
    // Several retries back off and stay offline…
    h.wait_status("second Offline", |s| {
        matches!(s, AccountStatus::Offline { .. })
    });
    // …until the server is back: the worker reconnects by itself.
    h.connector.set_connect_failure(None);
    h.wait_idle();
    let archived = h.server.messages("Archive");
    assert_eq!(archived.len(), 1);
    assert!(archived[0].flags.seen);
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn auth_failure_stops_retrying_until_reconnect() {
    let h = Harness::imap();
    h.connector.set_connect_failure(Some(RemoteErrorKind::Auth));
    h.start();
    // The status carries the server's own words, without the error kind before them.
    h.wait_status(
        "AuthFailed",
        |s| matches!(s, AccountStatus::AuthFailed { error } if error == "injected connect failure"),
    );
    // Even with the server accepting again, nothing signs in until the user's reconnect:
    // no automatic retries (many test back-offs pass in the quiet window), and queue and
    // body commands are refused without connecting.
    h.connector.set_connect_failure(None);
    h.engine.send(h.account, Command::ProcessQueue);
    std::thread::sleep(Duration::from_millis(100));
    assert!(h.events.try_recv().is_err(), "worker stays quiet");
    h.engine.send(h.account, Command::FetchBody(1));
    h.wait_for("BodyFailed", |e| matches!(e, SyncEvent::BodyFailed { .. }));
    assert_eq!(h.connector.connects(), 0, "no sign-in before the reconnect");
    h.drain();
    assert!(h.engine.send(h.account, Command::Reconnect));
    // Waiting for both workers: the background one connects on its own thread, so the
    // main worker's `Idle` alone can come before or after it.
    h.wait_synced();
    assert_eq!(h.connector.connects(), 2, "main and background");
}

#[test]
fn mail_sent_to_oneself_is_looked_for_in_the_inbox_without_idle() {
    let options = EngineOptions {
        self_sent_checks: vec![Duration::from_millis(300)],
        ..test_options()
    };
    let h = Harness::new(PROVIDER_IMAP, "{}", options).started();
    let to = |recipient: &str| {
        h.db.enqueue_outgoing(
            h.account,
            "Me@Example.com",
            &strings(&[recipient]),
            &mail(recipient, 9),
            None,
        )
        .unwrap()
    };
    // To someone else: the Inbox waits for its next check.
    to("b@x.com");
    h.run(Command::ProcessQueue);
    h.server.deliver("INBOX", &mail("unrelated", 1), unread());
    std::thread::sleep(Duration::from_millis(600));
    assert!(h.subjects(system::INBOX).is_empty());

    // To oneself (any case): the Inbox is checked soon after, IDLE or not.
    to("me@example.com");
    h.drain();
    assert!(h.engine.send(h.account, Command::ProcessQueue));
    h.wait_for("Sent", |e| matches!(e, SyncEvent::Sent { .. }));
    h.server.deliver("INBOX", &mail("to me", 2), unread());
    eventually("the mail to oneself", || {
        h.subjects(system::INBOX).contains(&"to me".to_string())
    });
}

#[test]
fn outbox_is_sent_and_filed_in_sent() {
    let h = Harness::imap().started();
    let raw = mail("outgoing", 9);
    let outbox_id =
        h.db.enqueue_outgoing(
            h.account,
            "me@example.com",
            &strings(&["b@x.com"]),
            &raw,
            None,
        )
        .unwrap();
    let events = h.run(Command::ProcessQueue);
    assert!(events.contains(&SyncEvent::Sent {
        account_id: h.account,
        outbox_id
    }));
    let sent = h.connector.sender().sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].recipients, strings(&["b@x.com"]));
    assert_eq!(sent[0].raw, raw);
    let copies = h.server.messages("Sent");
    assert_eq!(copies.len(), 1);
    assert!(copies[0].flags.seen);
    assert_eq!(h.db.outbox_count().unwrap(), 0);
    h.sync();
    assert_eq!(h.subjects(system::SENT), strings(&["outgoing"]));

    // Gmail-like servers file the copy themselves.
    h.connector.set_saves_sent_copy(true);
    h.db.enqueue_outgoing(
        h.account,
        "me@example.com",
        &strings(&["c@x.com"]),
        &raw,
        None,
    )
    .unwrap();
    h.run(Command::ProcessQueue);
    assert_eq!(h.connector.sender().sent().len(), 2);
    assert_eq!(h.server.messages("Sent").len(), 1, "no APPEND");
}

#[test]
fn the_message_a_reply_answers_is_marked_on_both_sides() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("question", 1), seen());
    h.server.deliver("INBOX", &mail("other", 2), seen());
    let h = h.started();
    let reply = b"From: me@example.com\r\nTo: ann@example.com\r\nSubject: Re: question\r\n\
Message-ID: <r@example.com>\r\nIn-Reply-To: <question-1@example.com>\r\n\r\nYes\r\n";
    h.db.enqueue_outgoing(
        h.account,
        "me@example.com",
        &strings(&["ann@example.com"]),
        reply,
        None,
    )
    .unwrap();
    h.run(Command::ProcessQueue);
    h.process_queue_until_empty("the answered flag");
    let answered: Vec<bool> = h
        .server
        .messages("INBOX")
        .iter()
        .map(|message| message.flags.answered)
        .collect();
    assert_eq!(answered, [true, false]);
    let shown =
        h.db.messages_with_message_id(h.account, "question-1@example.com");
    let id = shown.unwrap()[0];
    assert!(h.db.get_message(id).unwrap().unwrap().answered);
}

#[test]
fn send_failures_retry_then_become_permanent() {
    let h = Harness::imap().started();
    let outbox_id =
        h.db.enqueue_outgoing(
            h.account,
            "me@example.com",
            &strings(&["b@x.com"]),
            b"raw",
            None,
        )
        .unwrap();
    let sender = h.connector.sender();

    sender.fail_next(RemoteErrorKind::Network);
    let events = h.run(Command::ProcessQueue);
    assert!(events.iter().any(|e| matches!(
        e,
        SyncEvent::SendFailed { outbox_id: id, permanent: false, .. } if *id == outbox_id
    )));
    assert_eq!(
        h.db.outbox(h.account).unwrap()[0].attempts,
        0,
        "kept for retry"
    );

    for attempt in 1..=3u32 {
        sender.fail_next(RemoteErrorKind::Protocol);
        let events = h.run(Command::ProcessQueue);
        let permanent = events
            .iter()
            .find_map(|e| match e {
                SyncEvent::SendFailed { permanent, .. } => Some(*permanent),
                _ => None,
            })
            .unwrap();
        assert_eq!(permanent, attempt == 3);
        assert_eq!(h.db.outbox(h.account).unwrap()[0].attempts, attempt);
    }
    // No more automatic attempts; the row stays for the UI.
    h.sync();
    assert!(sender.sent().is_empty());
    assert_eq!(h.db.outbox_count().unwrap(), 0);
    let failed = h.db.unsent_outgoing().unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].state, storage::OutgoingState::Failed);
    // The user retries: sent on the next cycle.
    h.db.retry_outgoing(outbox_id).unwrap();
    h.run(Command::ProcessQueue);
    assert_eq!(sender.sent().len(), 1);
    assert!(h.db.unsent_outgoing().unwrap().is_empty());
}

#[test]
fn bodies_prefetch_newest_small_ones_and_fetch_others_on_demand() {
    let options = EngineOptions {
        body_prefetch_inbox: 2,
        max_body_size: 2_000,
        body_prefetch: 2,
        max_body_size_other: 1_000,
        ..test_options()
    };
    let h = Harness::new(PROVIDER_IMAP, "{}", options);
    h.server.deliver("INBOX", &mail("oldest", 1), unread());
    h.server.deliver("INBOX", &mail("middle", 2), unread());
    let mut big = mail("big", 3);
    big.extend(std::iter::repeat_n(b'x', 3_000));
    h.server.deliver("INBOX", &big, unread());
    // Under the Inbox's cap, over the other folders' one.
    let mut filed = mail("filed", 4);
    filed.extend(std::iter::repeat_n(b'x', 1_500));
    h.server.deliver("Archive", &filed, unread());
    h.server.deliver("Archive", &mail("archived", 5), unread());
    h.start();
    let events = h.wait_synced();
    let middle = h.id_of("middle");
    assert!(events.contains(&SyncEvent::BodyReady { message_id: middle }));
    let state = |subject: &str| {
        h.db.get_message(h.id_of(subject))
            .unwrap()
            .unwrap()
            .body_state
    };
    // Newest two are "big" (too large) and "middle"; in the Archive, "filed" is
    // over its lower cap.
    assert_eq!(
        (
            state("big"),
            state("middle"),
            state("oldest"),
            state("archived"),
            state("filed")
        ),
        (0, 1, 0, 1, 0)
    );
    let detail = h.db.get_message(middle).unwrap().unwrap();
    assert_eq!(detail.raw_format, "text");
    assert!(detail.plain_text.contains("Body of middle"));
    let preview: String =
        h.db.conn()
            .query_row(
                "SELECT preview FROM messages WHERE id = ?1",
                [middle],
                |row| row.get(0),
            )
            .unwrap();
    assert_eq!(preview, "Body of middle");
    assert!(detail.unread, "fetching a body never marks it read");

    // On demand: any size, and the server flags stay untouched.
    let big_id = h.id_of("big");
    h.drain();
    h.engine.send(h.account, Command::FetchBody(big_id));
    h.wait_for("BodyReady", |e| {
        *e == SyncEvent::BodyReady { message_id: big_id }
    });
    assert_eq!(state("big"), 1);
    assert!(!h.server.messages("INBOX")[2].flags.seen);
    // Already downloaded: ready again without a server round trip.
    h.server.clear_calls();
    h.engine.send(h.account, Command::FetchBody(big_id));
    h.wait_for("BodyReady", |e| {
        *e == SyncEvent::BodyReady { message_id: big_id }
    });
    assert!(!h.server.calls().iter().any(|c| c.starts_with("fetch_body")));
    // Unknown message.
    h.engine.send(h.account, Command::FetchBody(9999));
    h.wait_for("BodyFailed", |e| {
        matches!(
            e,
            SyncEvent::BodyFailed {
                message_id: 9999,
                ..
            }
        )
    });
}

#[test]
fn cid_images_are_inlined_into_stored_html() {
    let h = Harness::imap();
    let raw = b"From: a@x.com\r\nSubject: logo\r\nMessage-ID: <logo@x>\r\n\
Content-Type: multipart/related; boundary=\"r\"\r\n\r\n\
--r\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:logo@x\">\r\n\
--r\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\n\
Content-Transfer-Encoding: base64\r\n\r\niVBORw0K\r\n--r--\r\n";
    h.server.deliver("INBOX", raw, unread());
    let h = h.started();
    let id = h.id_of("logo");
    h.drain();
    h.engine.send(h.account, Command::FetchBody(id));
    h.wait_for("BodyReady", |e| {
        *e == SyncEvent::BodyReady { message_id: id }
    });
    let detail = h.db.get_message(id).unwrap().unwrap();
    assert_eq!(detail.raw_format, "html");
    assert!(detail
        .raw_content
        .contains("src=\"data:image/png;base64,iVBORw0K\""));
    assert!(!detail.has_attachment, "inline image is not an attachment");
    assert_eq!(h.db.list_attachments(id).unwrap().len(), 1);
    assert_eq!(h.db.message_raw(id).unwrap().unwrap(), raw.to_vec());
}

fn idle_options() -> EngineOptions {
    EngineOptions {
        idle_timeout: Duration::from_secs(30),
        ..test_options()
    }
}

fn wait_for_idle_call(server: &FakeRemote) {
    let deadline = Instant::now() + WAIT;
    while !server.calls().iter().any(|c| c == "idle INBOX") {
        assert!(Instant::now() < deadline, "IDLE never started");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn idle_wakeup_brings_new_mail() {
    let h = Harness::new(PROVIDER_IMAP, "{}", idle_options()).started();
    wait_for_idle_call(&h.server);
    h.drain();
    h.server.deliver("INBOX", &mail("pushed", 1), unread());
    let events = h.wait_for("NewMail", |e| matches!(e, SyncEvent::NewMail { .. }));
    assert_eq!(new_mail(&events), strings(&["pushed"]));
}

#[test]
fn stop_account_returns_quickly_while_idle_is_blocked() {
    let h = Harness::new(PROVIDER_IMAP, "{}", idle_options()).started();
    wait_for_idle_call(&h.server);
    let started = Instant::now();
    assert!(h.engine.stop_account(h.account));
    assert!(started.elapsed() < Duration::from_millis(900));
    assert!(!h.engine.is_running(h.account));
    assert!(!h.engine.stop_account(h.account));
    assert!(!h.engine.send(h.account, Command::SyncNow));
}

#[test]
fn servers_without_idle_fall_back_to_polling() {
    let options = EngineOptions {
        poll_interval: Duration::from_millis(30),
        ..idle_options()
    };
    let h = Harness::new(PROVIDER_IMAP, "{}", options);
    h.server.set_capabilities(Capabilities {
        idle: false,
        ..h.server.capabilities()
    });
    let h = h.started();
    h.server.deliver("INBOX", &mail("polled", 1), unread());
    let events = h.wait_for("NewMail", |e| matches!(e, SyncEvent::NewMail { .. }));
    assert_eq!(new_mail(&events), strings(&["polled"]));
    assert!(!h.server.calls().iter().any(|c| c.starts_with("idle")));
}

#[test]
fn sync_window_caps_downloaded_headers() {
    let config = AccountConfig {
        email: "me@example.com".into(),
        username: "me@example.com".into(),
        imap: ServerConfig::default(),
        smtp: ServerConfig::default(),
        sync_window: 2,
        ..Default::default()
    };
    let h = Harness::new(PROVIDER_IMAP, &config.to_json(), test_options());
    for n in 1..=5 {
        h.server
            .deliver("INBOX", &mail(&format!("m{n}"), n), unread());
    }
    let h = h.started();
    assert_eq!(h.subjects(system::INBOX), strings(&["m4", "m5"]));
    h.server.clear_calls();
    h.server.deliver("INBOX", &mail("m6", 6), unread());
    h.sync();
    assert_eq!(h.subjects(system::INBOX), strings(&["m4", "m5", "m6"]));
    assert!(h
        .server
        .calls()
        .contains(&"fetch_headers INBOX 6".to_string()));
}

#[test]
fn local_accounts_are_not_synced() {
    let h = Harness::new(PROVIDER_LOCAL, "{}", test_options());
    h.start();
    h.wait_status("Error", |s| matches!(s, AccountStatus::Error { .. }));
    let deadline = Instant::now() + WAIT;
    while h.engine.is_running(h.account) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(h.connector.connects(), 0);
}

#[test]
fn engine_handles_many_accounts_and_shuts_down() {
    let h = Harness::imap().started();
    assert!(!h.engine.send(9999, Command::SyncNow));
    assert!(!h.engine.is_running(9999));
    h.drain();
    h.engine.sync_all();
    h.wait_idle();
    // Restarting replaces the worker.
    h.start();
    h.wait_idle();
    assert!(h.engine.is_running(h.account));
    let started = Instant::now();
    h.engine.shutdown();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(!h.engine.is_running(h.account));
    h.engine.sync_all(); // no accounts: no-op
    drop(h); // Drop after shutdown is fine.
}

#[test]
fn shutdown_command_and_unopenable_database() {
    let h = Harness::imap().started();
    assert!(h.engine.send(h.account, Command::Shutdown));
    let deadline = Instant::now() + WAIT;
    while h.engine.is_running(h.account) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }

    let dir = tempfile::tempdir().unwrap();
    let (tx, events) = async_channel::unbounded();
    // A directory is not a database file.
    let engine = Engine::new(dir.path().to_path_buf(), tx, test_options());
    engine.start_account(1, Arc::new(FakeConnector::default()));
    let event = events.recv_blocking().unwrap();
    assert!(matches!(
        event,
        SyncEvent::Status {
            account_id: 1,
            status: AccountStatus::Error { .. }
        }
    ));
}

// --- Review findings: stale UIDs, races, outbox state machine ---

/// The engine's database file, for a second ("UI") connection opened from a
/// hook running on the worker thread.
fn db_path(h: &Harness) -> std::path::PathBuf {
    h._file.path().to_path_buf()
}

#[test]
fn queued_ops_follow_the_message_across_a_uid_validity_change() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("a", 1), unread());
    h.server.deliver("INBOX", &mail("b", 2), unread());
    let h = h.started();
    let b = h.id_of("b");
    // Queued against b = UID 2 under the old UIDVALIDITY…
    actions::set_starred(&h.db, b, true).unwrap();
    actions::archive(&h.db, b).unwrap();
    // …then the server renumbers: b is UID 1 and a new message takes UID 2.
    h.server.expunge("INBOX", 1);
    h.server.reset_uid_validity("INBOX");
    h.server.deliver("INBOX", &mail("c", 3), unread());
    h.run(Command::ProcessQueue);
    assert_eq!(h.server_subjects("Archive"), strings(&["b"]));
    assert_eq!(h.server_subjects("INBOX"), strings(&["c"]), "c untouched");
    assert!(h.server.messages("Archive")[0].flags.flagged);
    assert!(!h.server.messages("INBOX")[0].flags.flagged);
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
    h.sync();
    assert_eq!(h.subjects(system::ARCHIVE), strings(&["b"]));
    assert_eq!(h.subjects(system::INBOX), strings(&["c"]));
}

#[test]
fn legacy_payloads_without_validity_are_rechecked() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("a", 1), unread());
    h.server.deliver("INBOX", &mail("b", 2), unread());
    let h = h.started();
    let (a, b) = (h.id_of("a"), h.id_of("b"));
    let legacy_flag = |uid: u32| {
        format!(
            r#"{{"type":"flags","folder":"INBOX","uid":{uid},
            "add":{{"seen":true,"flagged":false,"answered":false,"draft":false,"deleted":false}},
            "remove":{{"seen":false,"flagged":false,"answered":false,"draft":false,"deleted":false}}}}"#
        )
    };
    // Checkpoint unchanged: the recorded UID is trusted.
    h.db.enqueue_op(h.account, "flags", Some(a), &legacy_flag(1))
        .unwrap();
    h.run(Command::ProcessQueue);
    assert!(h.server.messages("INBOX")[0].flags.seen);
    // After a renumbering the stored message's Message-ID finds it.
    h.server.expunge("INBOX", 1);
    h.server.reset_uid_validity("INBOX");
    h.server.deliver("INBOX", &mail("c", 3), unread());
    h.db.enqueue_op(h.account, "flags", Some(b), &legacy_flag(2))
        .unwrap();
    h.run(Command::ProcessQueue);
    let inbox = h.server.messages("INBOX");
    assert!(inbox[0].flags.seen, "b (now UID 1) was marked");
    assert!(!inbox[1].flags.seen, "c (UID 2) was not");
}

#[test]
fn move_without_uidplus_keeps_later_flag_edits() {
    let h = Harness::imap();
    h.server.set_capabilities(Capabilities {
        uidplus: false,
        ..h.server.capabilities()
    });
    h.server.deliver("INBOX", &mail("m", 1), unread());
    let h = h.started();
    let id = h.id_of("m");
    actions::archive(&h.db, id).unwrap();
    actions::set_starred(&h.db, id, true).unwrap();
    actions::set_read(&h.db, id, true).unwrap();
    h.run(Command::ProcessQueue);
    let archived = h.server.messages("Archive");
    assert_eq!(archived.len(), 1);
    assert!(archived[0].flags.flagged && archived[0].flags.seen);
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
    h.sync();
    let detail = h.db.get_message(h.id_of("m")).unwrap().unwrap();
    assert!(detail.starred && !detail.unread, "the UI never flips back");
    assert_eq!(h.message_count(), 1);
}

/// A move without COPYUID, run but not yet followed by a sync: the message
/// has no location and no queued op.
fn moved_without_copyuid(h: &Harness, subject: &str) -> i64 {
    let id = h.id_of(subject);
    actions::archive(&h.db, id).unwrap();
    h.run(Command::ProcessQueue);
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
    // The worker resyncs the target right away; the state before that sync
    // lands is what these tests are about.
    h.db.detach_locations(id).unwrap();
    id
}

fn imap_without_uidplus() -> Harness {
    let h = Harness::imap();
    h.server.set_capabilities(Capabilities {
        uidplus: false,
        ..h.server.capabilities()
    });
    h
}

#[test]
fn move_without_copyuid_resyncs_the_target_right_away() {
    let h = imap_without_uidplus();
    h.server.deliver("INBOX", &mail("m", 1), unread());
    let h = h.started();
    let id = h.id_of("m");
    actions::archive(&h.db, id).unwrap();
    h.run(Command::ProcessQueue);
    let archive = h.folder_id(system::ARCHIVE);
    let deadline = Instant::now() + WAIT;
    while h.db.folder_uids(archive).unwrap().is_empty() {
        assert!(Instant::now() < deadline, "never re-attached");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(h.db.folder_uids(archive).unwrap()[0].1, id);
}

/// Polls `check`: the resync after a move without COPYUID may still be
/// running when a later command's `Idle` arrives.
fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn flag_edit_after_a_move_without_copyuid_reaches_the_server() {
    let h = imap_without_uidplus();
    h.server.deliver("INBOX", &mail("m", 1), unread());
    let h = h.started();
    let id = moved_without_copyuid(&h, "m");
    actions::set_starred(&h.db, id, true).unwrap();
    h.run(Command::ProcessQueue);
    eventually("the flag on the server", || {
        h.server.messages("Archive")[0].flags.flagged
    });
    h.sync();
    eventually("the local copy to settle", || {
        h.message_count() == 1 && h.db.get_message(h.id_of("m")).unwrap().unwrap().starred
    });
}

#[test]
fn flag_edit_during_a_header_fetch_is_not_overwritten() {
    let h = imap_without_uidplus();
    h.server.deliver("INBOX", &mail("m", 1), unread());
    let h = h.started();
    let id = h.id_of("m");
    let path = db_path(&h);
    h.server.on_next_call("fetch_headers Archive", move || {
        let ui = Database::open(&path).unwrap();
        actions::set_starred(&ui, id, true).unwrap();
    });
    actions::archive(&h.db, id).unwrap();
    h.run(Command::ProcessQueue);
    eventually("the merged header", || {
        !h.db
            .folder_uids(h.folder_id(system::ARCHIVE))
            .unwrap()
            .is_empty()
    });
    assert!(
        h.db.get_message(id).unwrap().unwrap().starred,
        "the header fetched before the edit must not undo it"
    );
    h.run(Command::ProcessQueue);
    eventually("the flag on the server", || {
        h.server.messages("Archive")[0].flags.flagged
    });
}

#[test]
fn move_after_a_move_without_copyuid_reaches_the_server() {
    let h = imap_without_uidplus();
    h.server.deliver("INBOX", &mail("m", 1), unread());
    let h = h.started();
    let id = moved_without_copyuid(&h, "m");
    actions::trash(&h.db, id).unwrap();
    h.run(Command::ProcessQueue);
    eventually("the move on the server", || {
        h.server.messages("Archive").is_empty() && h.server.messages("Trash").len() == 1
    });
    h.sync();
    eventually("the local copy to settle", || {
        h.message_count() == 1 && h.db.pending_ops(h.account).unwrap().is_empty()
    });
}

#[test]
fn delete_after_a_move_without_copyuid_reaches_the_server() {
    let h = imap_without_uidplus();
    h.server.deliver("INBOX", &mail("m", 1), unread());
    let h = h.started();
    let id = moved_without_copyuid(&h, "m");
    actions::delete_permanently(&h.db, id).unwrap();
    h.run(Command::ProcessQueue);
    eventually("the delete on the server", || {
        h.server.messages("Archive").is_empty()
    });
    h.sync();
    eventually("the row to stay gone", || {
        h.db.pending_ops(h.account).unwrap().is_empty() && h.message_count() == 0
    });
}

#[test]
fn failed_message_id_search_is_not_a_missing_message() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("m", 1), unread());
    let h = h.started();
    let id = h.id_of("m");
    actions::archive(&h.db, id).unwrap();
    h.server.reset_uid_validity("INBOX");
    h.server.on_next_call("find_uid", {
        let server = h.server.clone();
        move || server.fail_next(RemoteErrorKind::Protocol)
    });
    h.run(Command::ProcessQueue);
    let ops = h.db.pending_ops(h.account).unwrap();
    assert_eq!(ops.len(), 1, "kept for another attempt");
    assert_eq!(ops[0].attempts, 1);
    assert!(h.server.messages("Archive").is_empty());
    h.run(Command::ProcessQueue);
    assert_eq!(h.server.messages("Archive").len(), 1);
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn expired_send_lease_tells_the_ui() {
    let h = Harness::imap().started();
    let id =
        h.db.enqueue_outgoing(
            h.account,
            "me@example.com",
            &strings(&["b@x.com"]),
            &mail("outgoing", 9),
            None,
        )
        .unwrap();
    h.db.claim_outgoing(id, 0).unwrap();
    let events = h.run(Command::SyncNow);
    assert!(events.iter().any(|event| matches!(
        event,
        SyncEvent::SendFailed { outbox_id, permanent: true, .. } if *outbox_id == id
    )));
    assert_eq!(
        h.db.outgoing(id).unwrap().unwrap().state,
        storage::OutgoingState::MaybeSent
    );
    assert!(h.connector.sender().sent().is_empty(), "never resent");
}

#[test]
fn giving_up_on_the_sent_copy_tells_the_ui() {
    let h = Harness::imap().started();
    h.db.enqueue_outgoing(
        h.account,
        "me@example.com",
        &strings(&["b@x.com"]),
        &mail("outgoing", 9),
        None,
    )
    .unwrap();
    let mut events = Vec::new();
    for _ in 0..crate::worker::MAX_APPEND_DEFERRALS {
        h.server.on_next_call("append Sent", {
            let server = h.server.clone();
            move || server.fail_next(RemoteErrorKind::Protocol)
        });
        for row in h.db.outbox(h.account).unwrap() {
            h.db.conn()
                .execute(
                    "UPDATE outbox SET next_attempt_at = 0 WHERE id = ?1",
                    [row.id],
                )
                .unwrap();
        }
        events = h.run(Command::ProcessQueue);
    }
    assert!(h.db.outbox(h.account).unwrap().is_empty());
    assert_eq!(h.connector.sender().sent().len(), 1, "sent once");
    assert!(events
        .iter()
        .any(|event| matches!(event, SyncEvent::SentCopyFailed { .. })));
}

#[test]
fn sync_keeps_local_flags_while_a_flag_op_is_pending() {
    let h = Harness::imap();
    let uid = h.server.deliver("INBOX", &mail("m", 1), unread());
    let h = h.started();
    let id = h.id_of("m");
    // The server refuses the STORE once; meanwhile another client changes
    // an unrelated flag so a flag check runs.
    actions::set_starred(&h.db, id, true).unwrap();
    h.server.on_next_call("store_flags", {
        let server = h.server.clone();
        move || {
            server.fail_next(RemoteErrorKind::Protocol);
        }
    });
    h.server.set_flags(
        "INBOX",
        uid,
        MessageFlags {
            answered: true,
            ..Default::default()
        },
    );
    h.run(Command::SyncFolder(h.folder_id(system::INBOX)));
    assert_eq!(h.db.pending_ops(h.account).unwrap().len(), 1);
    assert!(h.db.get_message(id).unwrap().unwrap().starred, "kept");
    h.run(Command::ProcessQueue);
    assert!(h.server.messages("INBOX")[0].flags.flagged);
}

#[test]
fn trash_then_restore_while_the_move_runs_converges_to_inbox() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("m", 1), unread());
    let h = h.started();
    let id = h.id_of("m");
    actions::trash(&h.db, id).unwrap();
    let path = db_path(&h);
    h.server.on_next_call("move_messages INBOX", move || {
        let ui = Database::open(&path).unwrap();
        actions::restore_from_trash(&ui, id).unwrap();
    });
    h.run(Command::ProcessQueue);
    // The compensating move runs right after.
    h.process_queue_until_empty("compensating move never ran");
    assert_eq!(h.server_subjects("INBOX"), strings(&["m"]));
    assert!(h.server.messages("Trash").is_empty());
    assert_eq!(h.subjects(system::INBOX), strings(&["m"]));
    h.sync();
    assert_eq!(h.subjects(system::INBOX), strings(&["m"]));
    assert!(h.subjects(system::TRASH).is_empty());
    assert_eq!(h.message_count(), 1);
}

#[test]
fn retargeting_a_move_while_it_runs_converges_to_the_new_target() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("m", 1), unread());
    let h = h.started();
    let id = h.id_of("m");
    actions::trash(&h.db, id).unwrap();
    let path = db_path(&h);
    h.server.on_next_call("move_messages INBOX", move || {
        let ui = Database::open(&path).unwrap();
        actions::archive(&ui, id).unwrap();
    });
    h.run(Command::ProcessQueue);
    assert_eq!(
        h.subjects(system::ARCHIVE),
        strings(&["m"]),
        "UI intent kept"
    );
    h.process_queue_until_empty("retargeted move never ran");
    assert_eq!(h.server_subjects("Archive"), strings(&["m"]));
    assert!(h.server.messages("Trash").is_empty());
    h.sync();
    assert_eq!(h.subjects(system::ARCHIVE), strings(&["m"]));
    assert_eq!(h.message_count(), 1);
}

#[test]
fn dropped_ops_outside_the_window_restore_the_local_copy() {
    let config = AccountConfig {
        email: "me@example.com".into(),
        username: "me@example.com".into(),
        sync_window: 1,
        ..Default::default()
    };
    let h = Harness::new(PROVIDER_IMAP, &config.to_json(), test_options());
    h.server.deliver("INBOX", &mail("old", 1), unread());
    let h = h.started();
    // "old" falls out of the 1-message window.
    h.server.deliver("INBOX", &mail("new", 2), unread());
    h.server.deliver("INBOX", &mail("doomed", 3), unread());
    h.sync();
    let old = h.id_of("old");
    actions::archive(&h.db, old).unwrap();
    for _ in 0..crate::worker::MAX_OP_ATTEMPTS {
        h.server.on_next_call("move_messages", {
            let server = h.server.clone();
            move || server.fail_next(RemoteErrorKind::Protocol)
        });
        h.run(Command::ProcessQueue);
    }
    assert!(h.db.pending_ops(h.account).unwrap().is_empty(), "dropped");
    h.sync(); // full cycle: purge_orphans runs
    assert_eq!(h.id_of("old"), old, "local copy kept");
    assert!(h.subjects(system::INBOX).contains(&"old".to_string()));
    assert!(h.subjects(system::ARCHIVE).is_empty());

    // A refused permanent delete: the row is gone locally, so the header
    // is fetched again regardless of the window.
    let doomed = h.id_of("doomed");
    actions::delete_permanently(&h.db, doomed).unwrap();
    assert!(h.db.get_message(doomed).unwrap().is_none());
    for _ in 0..crate::worker::MAX_OP_ATTEMPTS {
        h.server.on_next_call("delete_messages", {
            let server = h.server.clone();
            move || server.fail_next(RemoteErrorKind::Protocol)
        });
        h.run(Command::ProcessQueue);
    }
    h.sync();
    assert!(h.subjects(system::INBOX).contains(&"doomed".to_string()));
}

#[test]
fn transient_send_failures_back_off_without_using_attempts() {
    let options = EngineOptions {
        send_retry_delays: vec![Duration::from_secs(60)],
        ..test_options()
    };
    let h = Harness::new(PROVIDER_IMAP, "{}", options).started();
    let id =
        h.db.enqueue_outgoing(
            h.account,
            "me@example.com",
            &strings(&["b@x.com"]),
            b"raw",
            None,
        )
        .unwrap();
    let sender = h.connector.sender();
    for _ in 0..5 {
        sender.fail_next_with(mail_core::SendError::transient(
            mail_core::RemoteError::new(RemoteErrorKind::Protocol, "451 try later"),
        ));
    }
    let events = h.run(Command::ProcessQueue);
    assert!(events.iter().any(|e| matches!(
        e,
        SyncEvent::SendFailed { permanent: false, outbox_id, .. } if *outbox_id == id
    )));
    let row = &h.db.outbox(h.account).unwrap()[0];
    assert_eq!((row.attempts, row.deferrals), (0, 1));
    assert_eq!(row.state, storage::OutgoingState::Queued);
    assert!(row.next_attempt_at >= crate::worker::unix_now() + 50);
    // Not due yet: further cycles do not retry.
    h.sync();
    h.sync();
    assert_eq!(sender.sends(), 1);
    assert_eq!(h.db.outbox(h.account).unwrap()[0].deferrals, 1);
}

#[test]
fn a_message_three_days_old_is_not_sent_any_more() {
    let h = Harness::imap().started();
    let id =
        h.db.enqueue_outgoing(
            h.account,
            "me@example.com",
            &strings(&["b@x.com"]),
            b"raw",
            None,
        )
        .unwrap();
    let age = crate::worker::SEND_GIVE_UP_AFTER.as_secs() as i64;
    h.db.conn()
        .execute(
            "UPDATE outbox SET created_at = ?1 WHERE id = ?2",
            [crate::worker::unix_now() - age, id],
        )
        .unwrap();
    let events = h.run(Command::ProcessQueue);
    assert!(events.iter().any(|e| matches!(
        e,
        SyncEvent::SendFailed {
            permanent: true,
            ..
        }
    )));
    assert_eq!(h.connector.sender().sends(), 0);
    let row = &h.db.outbox(h.account).unwrap()[0];
    assert_eq!(row.state, storage::OutgoingState::Failed);
}

#[test]
fn only_the_sent_copy_records_the_bcc() {
    let h = Harness::imap().started();
    let raw = mail("outgoing", 9);
    h.db.enqueue_outgoing(
        h.account,
        "me@example.com",
        &strings(&["hidden@x.com"]),
        &raw,
        None,
    )
    .unwrap();
    h.run(Command::ProcessQueue);
    assert_eq!(h.connector.sender().sent()[0].raw, raw);
    let copy = &h.server.messages("Sent")[0];
    let parsed = mail_core::parse_message(&copy.raw).unwrap();
    assert_eq!(parsed.bcc[0].email, "hidden@x.com");
}

#[test]
fn a_message_the_client_cannot_parse_does_not_stop_the_sync() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("a", 1), unread());
    h.server.on_next_call("fetch_headers INBOX 1", {
        let server = h.server.clone();
        move || server.fail_next(RemoteErrorKind::Unreadable)
    });
    let h = h.started();
    assert!(h
        .server
        .calls()
        .iter()
        .any(|call| call == "fetch_headers_plain INBOX 1"));
    assert_eq!(h.subjects(system::INBOX), strings(&["a"]));
}

#[test]
fn without_a_sent_folder_the_lost_copy_is_reported() {
    let h = Harness::imap().started();
    assert!(h.server.remove_folder("Sent"));
    h.sync();
    h.db.enqueue_outgoing(
        h.account,
        "me@example.com",
        &strings(&["b@x.com"]),
        &mail("outgoing", 9),
        None,
    )
    .unwrap();
    let events = h.run(Command::ProcessQueue);
    assert_eq!(h.connector.sender().sent().len(), 1);
    assert!(events
        .iter()
        .any(|event| matches!(event, SyncEvent::SentCopyFailed { .. })));
}

#[test]
fn a_message_unreadable_every_way_is_skipped_and_the_rest_syncs() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("a", 1), unread());
    for call in [
        "fetch_headers INBOX 1",
        "fetch_headers_plain INBOX 1",
        "fetch_headers_plain INBOX 1",
    ] {
        h.server.on_next_call(call, {
            let server = h.server.clone();
            move || server.fail_next(RemoteErrorKind::Unreadable)
        });
    }
    h.server.deliver("Archive", &mail("b", 2), unread());
    let h = h.started();
    assert_eq!(h.subjects(system::ARCHIVE), strings(&["b"]));
}

#[test]
fn a_body_over_the_limit_is_rejected_and_not_downloaded_again() {
    let options = EngineOptions {
        max_message_body: 1,
        ..test_options()
    };
    let h = Harness::new(PROVIDER_IMAP, "{}", options);
    h.server.deliver("INBOX", &mail("a", 1), unread());
    let h = h.started();
    let id = h.id_of("a");
    let wait_rejected = || {
        h.wait_for(
            "BodyRejected",
            |event| matches!(event, SyncEvent::BodyRejected { message_id } if *message_id == id),
        )
    };
    assert!(h.engine.send(h.account, Command::FetchBody(id)));
    wait_rejected();
    let fetches = || {
        h.server
            .calls()
            .iter()
            .filter(|call| call.starts_with("fetch_body"))
            .count()
    };
    assert_eq!(fetches(), 1);
    assert_eq!(
        h.db.get_message(id).unwrap().unwrap().body_state,
        storage::BODY_STATE_HEADERS
    );

    assert!(h.engine.send(h.account, Command::FetchBody(id)));
    wait_rejected();
    assert_eq!(fetches(), 1);
}

#[test]
fn a_sent_message_is_listed_in_sent_right_away() {
    let h = Harness::imap().started();
    h.db.enqueue_outgoing(
        h.account,
        "me@example.com",
        &strings(&["b@x.com"]),
        &mail("outgoing", 9),
        None,
    )
    .unwrap();
    h.drain();
    assert!(h.engine.send(h.account, Command::ProcessQueue));
    // Sent is synced on the background connection, right after the send.
    h.wait_synced();
    let sent =
        h.db.list_folders(h.account)
            .unwrap()
            .into_iter()
            .find(|folder| folder.path == system::SENT)
            .unwrap();
    assert!(!h.db.folder_uids(sent.id).unwrap().is_empty());
}

#[test]
fn uncertain_sends_are_never_resent_automatically() {
    let h = Harness::imap().started();
    let id =
        h.db.enqueue_outgoing(
            h.account,
            "me@example.com",
            &strings(&["b@x.com"]),
            b"raw",
            None,
        )
        .unwrap();
    let sender = h.connector.sender();
    sender.deliver_then_fail_next();
    let events = h.run(Command::ProcessQueue);
    assert!(events.iter().any(|e| matches!(
        e,
        SyncEvent::SendFailed { permanent: true, outbox_id, .. } if *outbox_id == id
    )));
    h.sync();
    h.sync();
    assert_eq!(sender.sent().len(), 1, "delivered once, never resent");
    let stuck = h.db.unsent_outgoing().unwrap();
    assert_eq!(stuck.len(), 1);
    assert_eq!(stuck[0].state, storage::OutgoingState::MaybeSent);
    // The user discards it.
    h.db.delete_outgoing(id).unwrap();
    assert!(h.db.unsent_outgoing().unwrap().is_empty());
}

/// Inbox messages 1..=`count`, synced here.
fn inbox_of(h: &Harness, count: u32) -> Vec<i64> {
    for ix in 0..count {
        h.server
            .deliver("INBOX", &mail(&format!("m{ix}"), ix), Default::default());
    }
    h.sync();
    let query = storage::MailListQuery::AccountFolder {
        account_id: h.account,
        folder_path: storage::system::INBOX.into(),
    };
    let mut ids: Vec<i64> =
        h.db.list_messages(&query)
            .unwrap()
            .iter()
            .map(|message| message.id)
            .collect();
    ids.sort();
    assert_eq!(ids.len(), count as usize);
    ids
}

fn calls_to(h: &Harness, prefix: &str) -> usize {
    h.server
        .calls()
        .iter()
        .filter(|call| call.starts_with(prefix))
        .count()
}

#[test]
fn the_same_change_to_many_messages_is_one_command() {
    let h = Harness::imap().started();
    let ids = inbox_of(&h, 5);
    h.server.clear_calls();
    for id in &ids {
        crate::actions::set_read(&h.db, *id, true).unwrap();
    }
    for id in &ids[..3] {
        crate::actions::trash(&h.db, *id).unwrap();
    }
    h.run(Command::ProcessQueue);
    assert_eq!(calls_to(&h, "store_flags"), 1, "{:?}", h.server.calls());
    assert_eq!(calls_to(&h, "move"), 1, "{:?}", h.server.calls());
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
    assert_eq!(h.server.messages("Trash").len(), 3);
    assert!(h
        .server
        .messages("INBOX")
        .iter()
        .all(|message| message.flags.seen));
    // Each got the UID it has there.
    for id in &ids[..3] {
        assert_eq!(h.db.message_locations(*id).unwrap().len(), 1);
    }
}

#[test]
fn a_refused_batch_is_tried_one_by_one() {
    let h = Harness::imap().started();
    let ids = inbox_of(&h, 3);
    for id in &ids {
        crate::actions::set_read(&h.db, *id, true).unwrap();
    }
    h.server.clear_calls();
    h.server.on_next_call("store_flags", {
        let server = h.server.clone();
        move || server.fail_next(RemoteErrorKind::Protocol)
    });
    h.run(Command::ProcessQueue);
    assert_eq!(calls_to(&h, "store_flags"), 4, "{:?}", h.server.calls());
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
}

#[test]
fn a_held_message_goes_out_by_itself_when_its_time_comes() {
    let h = Harness::imap().started();
    let recipients = strings(&["b@x.com"]);
    h.db.enqueue_outgoing_at(&storage::NewOutgoing {
        account_id: h.account,
        sender: "me@example.com",
        recipients: &recipients,
        raw: b"raw",
        send_at: crate::worker::unix_now() + 2,
        ..Default::default()
    })
    .unwrap();
    let queued = std::time::Instant::now();
    h.engine.send(h.account, Command::ProcessQueue);
    h.wait_for("Sent", |e| matches!(e, SyncEvent::Sent { .. }));
    assert_eq!(h.connector.sender().sent().len(), 1);
    assert!(queued.elapsed().as_millis() > 500, "held");
}

#[test]
fn a_previous_worker_holding_the_account_lock_blocks_sending() {
    let h = Harness::imap().started();
    let lock = h.engine.account_lock(h.account);
    let guard = lock.lock().unwrap();
    h.db.enqueue_outgoing(
        h.account,
        "me@example.com",
        &strings(&["b@x.com"]),
        b"raw",
        None,
    )
    .unwrap();
    h.run(Command::ProcessQueue);
    assert!(h.connector.sender().sent().is_empty(), "old worker owns it");
    drop(guard);
    // The new worker retries on its own shortly after.
    h.wait_for("Sent", |e| matches!(e, SyncEvent::Sent { .. }));
    assert_eq!(h.connector.sender().sent().len(), 1);
}

#[test]
fn rows_claimed_by_a_dead_worker_become_maybe_sent() {
    let h = Harness::imap().started();
    let fresh =
        h.db.enqueue_outgoing(
            h.account,
            "me@example.com",
            &strings(&["b@x.com"]),
            b"1",
            None,
        )
        .unwrap();
    let stale =
        h.db.enqueue_outgoing(
            h.account,
            "me@example.com",
            &strings(&["c@x.com"]),
            b"2",
            None,
        )
        .unwrap();
    let now = crate::worker::unix_now();
    // Another (live) worker is sending `fresh`; `stale` was claimed by one
    // that died long ago.
    assert!(h.db.claim_outgoing(fresh, now).unwrap());
    assert!(h.db.claim_outgoing(stale, now - 3600).unwrap());
    h.sync();
    assert!(h.connector.sender().sent().is_empty());
    let rows = h.db.outbox(h.account).unwrap();
    assert_eq!(rows[0].state, storage::OutgoingState::Sending);
    assert_eq!(rows[1].state, storage::OutgoingState::MaybeSent);
}

#[test]
fn failed_sent_copy_is_retried_without_resending() {
    let h = Harness::imap().started();
    let raw = mail("outgoing", 9);
    h.db.enqueue_outgoing(
        h.account,
        "me@example.com",
        &strings(&["b@x.com"]),
        &raw,
        None,
    )
    .unwrap();
    h.server.on_next_call("append Sent", {
        let server = h.server.clone();
        move || server.fail_next(RemoteErrorKind::Protocol)
    });
    h.run(Command::ProcessQueue);
    assert_eq!(h.connector.sender().sent().len(), 1);
    assert!(h.server.messages("Sent").is_empty());
    let row = &h.db.outbox(h.account).unwrap()[0];
    assert_eq!(row.state, storage::OutgoingState::AppendPending);
    assert_eq!(h.db.outbox_count().unwrap(), 0, "already sent");
    h.run(Command::ProcessQueue);
    assert_eq!(h.server.messages("Sent").len(), 1);
    assert_eq!(h.connector.sender().sent().len(), 1, "not sent twice");
    assert!(h.db.outbox(h.account).unwrap().is_empty());
}

fn draft(version: u32) -> Vec<u8> {
    format!(
        "From: me@example.com\r\nTo: ann@example.com\r\nSubject: draft v{version}\r\n\
Message-ID: <draft-{version}@example.com>\r\nDate: {}\r\n\r\nText {version}\r\n",
        date(version)
    )
    .into_bytes()
}

#[test]
fn a_draft_is_on_the_server_once_whatever_its_versions() {
    let h = Harness::imap().started();
    let (id, _) = crate::drafts::save_draft(&h.db, h.account, None, &draft(1)).unwrap();
    h.process_queue_until_empty("first version");
    assert_eq!(h.server_subjects("Drafts"), strings(&["draft v1"]));
    assert!(h.server.messages("Drafts")[0].flags.draft);
    assert_eq!(h.db.message_locations(id).unwrap().len(), 1);

    crate::drafts::save_draft(&h.db, h.account, Some(id), &draft(2)).unwrap();
    h.process_queue_until_empty("second version");
    assert_eq!(h.server_subjects("Drafts"), strings(&["draft v2"]));
    h.sync();
    assert_eq!(h.subjects(system::DRAFTS), strings(&["draft v2"]));
    assert_eq!(h.id_of("draft v2"), id, "the same draft");

    crate::drafts::discard_draft(&h.db, id).unwrap();
    h.process_queue_until_empty("discarded");
    assert!(h.server.messages("Drafts").is_empty());
    h.sync();
    assert!(h.subjects(system::DRAFTS).is_empty());
}

#[test]
fn a_draft_saved_or_discarded_while_it_is_appended_leaves_no_copy() {
    let h = Harness::imap().started();
    let (id, _) = crate::drafts::save_draft(&h.db, h.account, None, &draft(1)).unwrap();
    h.server.on_next_call("append Drafts", {
        let path = h._file.path().to_path_buf();
        let account = h.account;
        move || {
            let db = Database::open(&path).unwrap();
            crate::drafts::save_draft(&db, account, Some(id), &draft(2)).unwrap();
        }
    });
    h.process_queue_until_empty("saved meanwhile");
    assert_eq!(h.server_subjects("Drafts"), strings(&["draft v2"]));

    crate::drafts::save_draft(&h.db, h.account, Some(id), &draft(3)).unwrap();
    h.server.on_next_call("append Drafts", {
        let path = h._file.path().to_path_buf();
        move || {
            let db = Database::open(&path).unwrap();
            crate::drafts::discard_draft(&db, id).unwrap();
        }
    });
    h.process_queue_until_empty("discarded meanwhile");
    assert!(h.server.messages("Drafts").is_empty());
}

#[test]
fn an_account_without_a_drafts_folder_gets_one() {
    let h = Harness::imap();
    h.server.remove_folder("Drafts");
    let h = h.started();
    crate::drafts::save_draft(&h.db, h.account, None, &draft(1)).unwrap();
    h.process_queue_until_empty("folder created");
    assert_eq!(h.server_subjects("Drafts"), strings(&["draft v1"]));
}

#[test]
fn a_refused_draft_stays_here_until_its_next_version() {
    let h = Harness::imap().started();
    let (id, _) = crate::drafts::save_draft(&h.db, h.account, None, &draft(1)).unwrap();
    for _ in 0..4 {
        h.server.on_next_call("append Drafts", {
            let server = h.server.clone();
            move || server.fail_next(RemoteErrorKind::Protocol)
        });
        h.run(Command::ProcessQueue);
    }
    h.sync();
    assert_eq!(h.subjects(system::DRAFTS), strings(&["draft v1"]));
    crate::drafts::save_draft(&h.db, h.account, Some(id), &draft(2)).unwrap();
    let _ = h.server.messages("Drafts");
    h.process_queue_until_empty("next version");
    assert_eq!(h.server_subjects("Drafts"), strings(&["draft v2"]));
}

#[test]
fn a_gmail_draft_leaves_nothing_in_the_trash() {
    let h = Harness::new(PROVIDER_GMAIL, "{}", test_options());
    h.server.set_capabilities(Capabilities {
        gmail: true,
        r#move: true,
        uidplus: true,
        ..Default::default()
    });
    let h = h.started();
    let (id, _) = crate::drafts::save_draft(&h.db, h.account, None, &draft(1)).unwrap();
    h.process_queue_until_empty("first");
    crate::drafts::save_draft(&h.db, h.account, Some(id), &draft(2)).unwrap();
    h.process_queue_until_empty("second");
    assert_eq!(h.server_subjects("Drafts"), strings(&["draft v2"]));
    assert!(h.server.messages("Trash").is_empty());
}

fn pop_harness(config_json: &str) -> Harness {
    let options = EngineOptions {
        max_message_body: 1000,
        ..test_options()
    };
    Harness::new(storage::PROVIDER_POP3, config_json, options)
}

#[test]
fn pop3_mail_is_downloaded_once_and_stays_until_deleted_here() {
    let h = pop_harness("{}");
    let mailbox = h.connector.pop();
    mailbox.deliver("1", &mail("old", 1));
    let h = h.started();
    assert_eq!(h.subjects(system::INBOX), ["old"]);

    mailbox.deliver("2", &mail("new", 2));
    let big = format!("Subject: big\r\n\r\n{}", "x".repeat(2000));
    mailbox.deliver("3", big.as_bytes());
    h.drain();
    let events = h.run(Command::SyncNow);
    assert_eq!(new_mail(&events), ["new"], "the first download is no news");
    assert_eq!(h.subjects(system::INBOX), ["new", "old"]);
    assert_eq!(mailbox.retrieved(), 3);

    // Flags, folders and the Trash are only here; deleting for good is for both.
    let id =
        h.db.messages_with_message_id(h.account, "old-1@example.com")
            .unwrap()[0];
    actions::set_read(&h.db, id, true).unwrap();
    actions::trash(&h.db, id).unwrap();
    assert!(h.db.pending_ops(h.account).unwrap().is_empty());
    h.run(Command::SyncNow);
    assert_eq!(h.subjects(system::TRASH), ["old"]);
    assert_eq!(mailbox.uidls(), ["1", "2", "3"]);
    actions::delete_permanently(&h.db, id).unwrap();
    h.run(Command::SyncNow);
    assert_eq!(mailbox.uidls(), ["2", "3"]);
    assert_eq!(h.subjects(system::TRASH), [""; 0]);
    assert_eq!(
        mailbox.retrieved(),
        3,
        "nothing twice, not even what is too big"
    );
    h.run(Command::SyncNow);
    let known: Vec<String> =
        h.db.pop_uidls(h.account)
            .unwrap()
            .into_iter()
            .map(|row| row.uidl)
            .collect();
    assert_eq!(known, ["2"]);
}

#[test]
fn pop3_mail_leaves_the_server_when_the_account_says_so() {
    let config = AccountConfig {
        delete_after_download: true,
        ..Default::default()
    };
    let h = pop_harness(&config.to_json());
    let mailbox = h.connector.pop();
    mailbox.deliver("1", &mail("one", 1));
    let big = format!("Subject: big\r\n\r\n{}", "x".repeat(2000));
    mailbox.deliver("2", big.as_bytes());
    mailbox.deliver("3", &mail("refused", 3));
    mailbox.set_failure("3", Some(RemoteErrorKind::Protocol));
    let h = h.started();
    assert_eq!(h.subjects(system::INBOX), ["one"]);
    // Only what is here now.
    assert_eq!(mailbox.uidls(), ["2", "3"]);
    mailbox.set_failure("3", None);
    h.run(Command::SyncNow);
    assert_eq!(h.subjects(system::INBOX), ["one", "refused"]);
    assert_eq!(mailbox.uidls(), ["2"]);
}

#[test]
fn a_pop3_connection_lost_keeps_what_came_and_goes_on_later() {
    let h = pop_harness("{}");
    let mailbox = h.connector.pop();
    for id in 1..=3 {
        mailbox.deliver(&id.to_string(), &mail(&format!("m{id}"), id));
    }
    mailbox.set_failure("2", Some(RemoteErrorKind::Network));
    h.start();
    h.wait_for("offline", |event| {
        matches!(
            event,
            SyncEvent::Status {
                status: AccountStatus::Offline { .. },
                ..
            }
        )
    });
    mailbox.set_failure("2", None);
    h.wait_idle();
    assert_eq!(h.subjects(system::INBOX), ["m1", "m2", "m3"]);
    assert_eq!(mailbox.retrieved(), 3);

    // Over the server's limit: skipped, and the rest comes.
    mailbox.deliver("4", &mail("m4", 4));
    mailbox.deliver("5", &mail("m5", 5));
    mailbox.set_failure("5", Some(RemoteErrorKind::TooLarge));
    h.run(Command::SyncNow);
    assert_eq!(h.subjects(system::INBOX), ["m1", "m2", "m3", "m4"]);
}

#[test]
fn a_pop3_account_keeps_its_sent_mail_and_drafts_here() {
    let h = pop_harness("{}").started();
    let raw = mail("outgoing", 9);
    h.db.enqueue_outgoing(
        h.account,
        "me@example.com",
        &strings(&["b@x.com"]),
        &raw,
        None,
    )
    .unwrap();
    h.run(Command::ProcessQueue);
    assert_eq!(h.subjects(system::SENT), ["outgoing"]);
    assert_eq!(h.db.outbox_count().unwrap(), 0);
    assert!(h.server.messages("Sent").is_empty());
    let (_, outcome) = crate::drafts::save_draft(&h.db, h.account, None, &mail("d", 1)).unwrap();
    assert!(!outcome.needs_sync);
    let inbox = h.db.list_folders(h.account).unwrap()[0].id;
    h.engine.send(h.account, Command::SyncFolder(inbox));
    h.run(Command::SyncNow);
    assert_eq!(h.subjects(system::DRAFTS), ["d"]);
}

/// What a search of `text` answers.
fn search(h: &Harness, text: &str) -> Vec<String> {
    h.drain();
    assert!(h.engine.send(h.account, Command::Search(text.into())));
    let seen = h.wait_for("the search", |event| {
        matches!(event, SyncEvent::SearchFound { .. })
    });
    let Some(SyncEvent::SearchFound {
        text: searched,
        message_ids,
        ..
    }) = seen.last()
    else {
        unreachable!()
    };
    assert_eq!(searched, text);
    let mut subjects: Vec<String> =
        h.db.messages_by_id(message_ids)
            .unwrap()
            .into_iter()
            .map(|m| m.subject)
            .collect();
    subjects.sort();
    subjects
}

#[test]
fn a_search_brings_the_mail_that_was_not_downloaded() {
    let config = AccountConfig {
        sync_window: 1,
        ..AccountConfig::default()
    };
    let h = Harness::new(PROVIDER_IMAP, &config.to_json(), test_options());
    h.server.deliver("INBOX", &mail("old contract", 1), seen());
    h.server.deliver("INBOX", &mail("old other", 2), seen());
    h.server.deliver("INBOX", &mail("new contract", 3), seen());
    h.server
        .deliver("Archive", &mail("old contract", 4), seen());
    h.server.deliver("Archive", &mail("newest", 5), seen());
    let h = h.started();
    assert_eq!(h.message_count(), 2);

    let found = search(&h, "contract");
    assert_eq!(found, ["new contract", "old contract", "old contract"]);
    assert_eq!(h.message_count(), 4);
    assert!(search(&h, "no such text").is_empty());

    // It stays, and what a sync hasn't got to is left to it.
    h.server
        .deliver("INBOX", &mail("latest contract", 6), unread());
    assert_eq!(search(&h, "contract").len(), 3);
    let events = h.sync();
    assert_eq!(h.message_count(), 5);
    assert!(events
        .iter()
        .any(|event| matches!(event, SyncEvent::NewMail { .. })));
    assert_eq!(search(&h, "contract").len(), 4);
}

#[test]
fn a_gmail_search_asks_all_mail_alone_once_it_is_synced() {
    let h = Harness::new(PROVIDER_GMAIL, "{}", test_options());
    h.server.set_capabilities(Capabilities {
        gmail: true,
        ..h.server.capabilities()
    });
    h.server.remove_folder("Archive");
    h.server.add_folder("[Gmail]/All Mail", &["\\All"]);
    h.server
        .deliver("[Gmail]/All Mail", &mail("filed contract", 1), seen());
    let inboxed = mail("inbox contract", 2);
    h.server.deliver("INBOX", &inboxed, seen());
    h.server.deliver("[Gmail]/All Mail", &inboxed, seen());
    h.server.deliver("Junk", &mail("spam contract", 3), seen());
    let h = h.started();
    let searches = |h: &Harness| {
        h.server
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("search "))
            .count()
    };

    h.server.clear_calls();
    assert_eq!(search(&h, "contract"), ["filed contract", "inbox contract"]);
    assert_eq!(searches(&h), 1, "one round trip");

    // All Mail not synced yet: each label is asked.
    let all_mail = h.folder_id(system::ARCHIVE);
    h.db.set_folder_sync_state(all_mail, &Default::default())
        .unwrap();
    h.server.clear_calls();
    assert_eq!(search(&h, "contract"), ["inbox contract", "spam contract"]);
    assert!(searches(&h) > 1);
}

#[test]
fn a_search_leaves_out_what_is_renumbered_and_goes_on_past_a_refusal() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("a contract", 1), seen());
    h.server.deliver("Sent", &mail("b contract", 2), seen());
    h.server.deliver("Archive", &mail("c contract", 3), seen());
    let h = h.started();
    h.server.reset_uid_validity("Archive");
    let server = h.server.clone();
    h.server.on_next_call("search INBOX", move || {
        server.fail_next(RemoteErrorKind::Other);
    });
    // The failure is of the call after the hook's, so Sent's, or INBOX's own.
    assert_eq!(search(&h, "contract").len(), 1);
    h.server.fail_next(RemoteErrorKind::Network);
    assert!(search(&h, "contract").is_empty(), "it still answers");
}

fn add_filter(h: &Harness, change: impl FnOnce(&mut storage::MailFilter)) {
    let mut filter = storage::MailFilter {
        account_id: Some(h.account),
        ..Default::default()
    };
    change(&mut filter);
    h.db.save_filter(&filter).unwrap();
}

#[test]
fn filters_act_on_what_arrives_and_only_on_that() {
    let h = Harness::imap();
    add_filter(&h, |f| {
        f.subject = "invoice".into();
        f.move_to = Some(system::ARCHIVE.into());
        f.star = true;
    });
    add_filter(&h, |f| {
        f.words = "body-of-5".into();
        f.mark_read = true;
    });
    h.server.deliver("INBOX", &mail("invoice old", 1), unread());
    let h = h.started();
    assert_eq!(h.subjects(system::INBOX), ["invoice old"]);

    h.server.deliver("INBOX", &mail("invoice new", 2), unread());
    h.server.deliver("INBOX", &mail("hello", 3), unread());
    let worded = b"From: A <a@x.test>\r\nSubject: plain\r\nMessage-ID: <w5@x>\r\n\r\nbody-of-5\r\n";
    h.server.deliver("INBOX", worded, unread());
    let events = h.sync();
    assert_eq!(new_mail(&events), ["hello"]);
    h.process_queue_until_empty("the filters reach the server");
    assert_eq!(h.subjects(system::ARCHIVE), ["invoice new"]);
    assert_eq!(h.server.messages("Archive").len(), 1);
    assert!(h.server.messages("Archive")[0].flags.flagged);
    let read = h.server.messages("INBOX");
    assert_eq!(read.iter().filter(|m| m.flags.seen).count(), 1);

    // Moved back by the user: it stays.
    let id = h.id_of("invoice new");
    actions::move_to_folder(&h.db, id, system::INBOX).unwrap();
    h.process_queue_until_empty("the move");
    h.sync();
    assert!(h
        .subjects(system::INBOX)
        .contains(&"invoice new".to_string()));
}

#[test]
fn filters_wait_for_a_lost_connection() {
    let h = Harness::imap().started();
    add_filter(&h, |f| {
        f.words = "contract".into();
        f.star = true;
    });
    h.server.deliver("INBOX", &mail("a contract", 1), unread());
    let server = h.server.clone();
    h.server.on_next_call("fetch_body", move || {
        server.fail_next(RemoteErrorKind::Network);
    });
    h.drain();
    h.engine.send(h.account, Command::SyncNow);
    let deadline = Instant::now() + WAIT;
    while !h
        .db
        .list_messages(&MailListQuery::Search("contract".into()))
        .unwrap()
        .iter()
        .any(|m| m.starred)
    {
        assert!(Instant::now() < deadline, "never filtered");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn pop3_mail_goes_through_the_filters() {
    let h = pop_harness("{}").started();
    add_filter(&h, |f| {
        f.from = "a@x.test".into();
        f.move_to = Some(system::TRASH.into());
    });
    h.connector.pop().deliver(
        "u1",
        b"From: A <a@x.test>\r\nSubject: filtered\r\nMessage-ID: <f@x>\r\n\r\nx\r\n",
    );
    let events = h.sync();
    assert!(new_mail(&events).is_empty());
    assert_eq!(h.subjects(system::TRASH), ["filtered"]);
}

/// Holds the next call starting with `prefix` (on whichever worker makes it) until the
/// returned sender is used or dropped; the receiver says when it got there.
fn hold_next_call(
    server: &FakeRemote,
    prefix: &str,
) -> (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (reached, arrived) = std::sync::mpsc::channel::<()>();
    server.on_next_call(prefix, move || {
        let _ = reached.send(());
        let _ = held.recv_timeout(WAIT);
    });
    (release, arrived)
}

fn deliver_many(server: &FakeRemote, folder: &str, subject: &str, count: u32) {
    for n in 0..count {
        server.deliver(folder, &mail(subject, 1000 + n), seen());
    }
}

#[test]
fn the_inbox_and_sending_never_wait_for_a_large_folder() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("hello", 1), unread());
    deliver_many(&h.server, "Junk", "spam", 250);
    let (release, arrived) = hold_next_call(&h.server, "fetch_headers Junk");
    h.start();
    arrived
        .recv_timeout(WAIT)
        .expect("the background reaches Junk");

    // Junk is still being read: the account is up to date with its Inbox all the same.
    let events = h.wait_idle();
    assert_eq!(h.subjects(system::INBOX), strings(&["hello"]));
    assert!(h.subjects(system::JUNK).is_empty());
    // The background worker never speaks for the account.
    assert!(!events.iter().any(|event| matches!(
        event,
        SyncEvent::Status { status: AccountStatus::Syncing { folder, .. }, .. } if folder == "Junk"
    )));

    // And mail goes out meanwhile.
    let outbox_id =
        h.db.enqueue_outgoing(
            h.account,
            "me@example.com",
            &strings(&["b@x.com"]),
            &mail("outgoing", 9),
            None,
        )
        .unwrap();
    assert!(h.engine.send(h.account, Command::ProcessQueue));
    h.wait_for(
        "Sent",
        |event| matches!(event, SyncEvent::Sent { outbox_id: id, .. } if *id == outbox_id),
    );

    drop(release);
    h.wait_for("FoldersSynced", |event| {
        matches!(event, SyncEvent::FoldersSynced { .. })
    });
    assert_eq!(h.subjects(system::JUNK).len(), 250);
}

#[test]
fn a_folder_the_user_opens_goes_ahead_of_the_background_pass() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("hello", 1), unread());
    deliver_many(&h.server, "Junk", "spam", 250);
    h.server.deliver("Trash", &mail("binned", 2), seen());
    let (release, arrived) = hold_next_call(&h.server, "fetch_headers Junk");
    h.start();
    arrived
        .recv_timeout(WAIT)
        .expect("the background reaches Junk");
    h.wait_idle();

    // Trash comes after Junk in the pass; the user opens it.
    assert!(h
        .engine
        .send(h.account, Command::SyncFolder(h.folder_id(system::TRASH))));
    // Commands are taken in order: once this is served, the main worker has handed the
    // folder over.
    assert!(h
        .engine
        .send(h.account, Command::FetchBody(h.id_of("hello"))));
    h.wait_for("BodyReady", |event| {
        matches!(event, SyncEvent::BodyReady { .. })
    });
    drop(release);
    h.wait_for("FoldersSynced", |event| {
        matches!(event, SyncEvent::FoldersSynced { .. })
    });

    assert_eq!(h.subjects(system::TRASH), strings(&["binned"]));
    assert_eq!(h.subjects(system::JUNK).len(), 250);
    let calls = h.server.calls();
    let trash = calls.iter().position(|c| c == "uids Trash").unwrap();
    let last_junk_batch = calls
        .iter()
        .rposition(|c| c.starts_with("fetch_headers Junk"))
        .unwrap();
    assert!(trash < last_junk_batch, "Trash between Junk's batches");
    assert_eq!(
        calls.iter().filter(|c| *c == "uids Trash").count(),
        1,
        "not synced again when its turn comes"
    );
}

#[test]
fn a_folder_asked_for_while_it_syncs_is_synced_again_after() {
    let h = Harness::imap();
    h.server.deliver("INBOX", &mail("hello", 1), unread());
    // Two batches: the request comes while Sent is still in progress.
    deliver_many(&h.server, "Sent", "earlier", 150);
    let (release, arrived) = hold_next_call(&h.server, "fetch_headers Sent");
    h.start();
    arrived
        .recv_timeout(WAIT)
        .expect("the background is in Sent");
    h.wait_idle();

    // A copy filed after that sync was planned (a mail just sent), and the request for it.
    h.server.deliver("Sent", &mail("just sent", 3), seen());
    assert!(h
        .engine
        .send(h.account, Command::SyncFolder(h.folder_id(system::SENT))));
    assert!(h
        .engine
        .send(h.account, Command::FetchBody(h.id_of("hello"))));
    h.wait_for("BodyReady", |event| {
        matches!(event, SyncEvent::BodyReady { .. })
    });
    drop(release);
    h.wait_for("FoldersSynced", |event| {
        matches!(event, SyncEvent::FoldersSynced { .. })
    });
    let sent = h.subjects(system::SENT);
    assert_eq!(sent.len(), 151);
    assert!(sent.contains(&"just sent".to_string()));
}

#[test]
fn mail_is_sent_between_batches_of_a_large_inbox() {
    let h = Harness::imap();
    deliver_many(&h.server, "INBOX", "old", 250);
    let (release, arrived) = hold_next_call(&h.server, "fetch_headers INBOX");
    h.start();
    arrived.recv_timeout(WAIT).expect("the Inbox is being read");
    h.db.enqueue_outgoing(
        h.account,
        "me@example.com",
        &strings(&["b@x.com"]),
        &mail("outgoing", 9),
        None,
    )
    .unwrap();
    assert!(h.engine.send(h.account, Command::ProcessQueue));
    drop(release);

    let events = h.wait_idle();
    let sent = events
        .iter()
        .position(|event| matches!(event, SyncEvent::Sent { .. }))
        .expect("sent during the first sync");
    let last_batch = events
        .iter()
        .rposition(|event| {
            matches!(
                event,
                SyncEvent::Status { status: AccountStatus::Syncing { done, total, .. }, .. }
                    if done == total && *total == 250
            )
        })
        .unwrap();
    assert!(sent < last_batch, "before the Inbox was done");
}

#[test]
fn a_failure_of_the_background_connection_is_retried_without_a_word() {
    let h = Harness::imap().started();
    // Something to sync: an unchanged folder stops at its SELECT.
    h.server.deliver("Junk", &mail("spam", 1), seen());
    let server = h.server.clone();
    h.server.on_next_call("uids Junk", move || {
        server.fail_next(RemoteErrorKind::Network)
    });
    let events = h.run_in_background(Command::SyncFolder(h.folder_id(system::JUNK)));
    assert!(!events.iter().any(|event| matches!(
        event,
        SyncEvent::Status {
            status: AccountStatus::Offline { .. } | AccountStatus::Error { .. },
            ..
        }
    )));
    assert!(
        h.server
            .calls()
            .iter()
            .filter(|call| *call == "uids Junk")
            .count()
            >= 2
    );
}

#[test]
fn the_background_pass_lists_every_folder_before_downloading_bodies() {
    let options = EngineOptions {
        body_prefetch: 5,
        ..test_options()
    };
    let h = Harness::new(PROVIDER_IMAP, "{}", options);
    h.server.deliver("INBOX", &mail("hello", 1), unread());
    for (folder, subject) in [("Sent", "sent"), ("Archive", "kept"), ("Trash", "binned")] {
        h.server.deliver(folder, &mail(subject, 2), seen());
    }
    let h = h.started();
    let calls = h.server.calls();
    let first_body = calls
        .iter()
        .position(|call| call.starts_with("fetch_body") && !call.contains("INBOX"))
        .expect("bodies of the other folders");
    let last_list = calls
        .iter()
        .rposition(|call| call.starts_with("uids ") && call != "uids INBOX")
        .unwrap();
    assert!(
        last_list < first_body,
        "every folder listed first: {calls:#?}"
    );
    for subject in ["sent", "kept", "binned"] {
        let message = h.db.get_message(h.id_of(subject)).unwrap().unwrap();
        assert_eq!(message.body_state, storage::BODY_STATE_FULL, "{subject}");
    }
}

#[test]
fn a_folder_opened_during_the_header_pass_gets_its_bodies_at_once() {
    let options = EngineOptions {
        body_prefetch: 5,
        ..test_options()
    };
    let h = Harness::new(PROVIDER_IMAP, "{}", options);
    h.server.deliver("INBOX", &mail("hello", 1), unread());
    deliver_many(&h.server, "Junk", "spam", 150);
    h.server.deliver("Trash", &mail("binned", 2), seen());
    let (release, arrived) = hold_next_call(&h.server, "fetch_headers Junk");
    h.start();
    arrived
        .recv_timeout(WAIT)
        .expect("the background reaches Junk");
    h.wait_idle();
    assert!(h
        .engine
        .send(h.account, Command::SyncFolder(h.folder_id(system::TRASH))));
    assert!(h
        .engine
        .send(h.account, Command::FetchBody(h.id_of("hello"))));
    h.wait_for("BodyReady", |event| {
        matches!(event, SyncEvent::BodyReady { .. })
    });
    drop(release);
    h.wait_for("FoldersSynced", |event| {
        matches!(event, SyncEvent::FoldersSynced { .. })
    });
    let calls = h.server.calls();
    let trash_body = calls
        .iter()
        .position(|call| call.starts_with("fetch_body Trash"))
        .unwrap();
    let last_junk_batch = calls
        .iter()
        .rposition(|call| call.starts_with("fetch_headers Junk"))
        .unwrap();
    assert!(
        trash_body < last_junk_batch,
        "with its headers, not after the pass"
    );
}
