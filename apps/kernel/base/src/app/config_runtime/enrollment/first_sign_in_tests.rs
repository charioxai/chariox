//! Row 1902: the first sign-in hands everything over or nothing, and only once.
use super::*;
use crate::durable_state::local_ui_state::desks_scope;
use crate::durable_state::{DurableKernelStateStore, StoredNotice, StoredSmsRecord};
use crate::local::{
    InboxCardChange, MessagesRules, PersonInboxNoticeAction, PersonInboxOrigin,
    PersonInboxPriority, SmsDeliveryState, SmsDirection, SmsSenderKind, UsageAlertTarget,
    UsageAlertUnit,
};
use crate::messages::normalize::thread_id_for_peer;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const PERSON: &str = "enrolled-person";
const NUMBER: &str = "+15550000101";

fn text(owner: &str, id: &str, at_ms: u64) -> StoredSmsRecord {
    StoredSmsRecord {
        message_id: id.into(),
        thread_id: thread_id_for_peer(owner, NUMBER),
        owner_user_id: owner.into(),
        peer: NUMBER.into(),
        can_reply: true,
        direction: SmsDirection::Inbound,
        state: SmsDeliveryState::Received,
        body: id.into(),
        timestamp_ms: at_ms,
        read_at_ms: None,
        sent_by: SmsSenderKind::Peer,
        agent_id: None,
        session_id: None,
        modem_sms_path: None,
        error_code: None,
        error_message: None,
    }
}

fn notice(card_id: String, session_id: &str, agent_id: &str, link: Option<String>) -> StoredNotice {
    StoredNotice {
        card_id,
        owner_user_id: DEFAULT_LOCAL_USER_ID.into(),
        session_id: session_id.into(),
        agent_id: agent_id.into(),
        title: "Made before".into(),
        body: None,
        link,
        priority: PersonInboxPriority::High,
        created_at_ms: crate::session::unix_epoch_ms(),
        read: false,
        seen_at_ms: None,
        folded: 0,
    }
}

fn text_notice(thread: &str) -> StoredNotice {
    let action = PersonInboxNoticeAction::OpenMessages {
        kernel_id: "kernel".into(),
        thread_id: thread.into(),
        label: "Open message".into(),
    };
    let link = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&action).unwrap());
    notice(
        format!("sms:{DEFAULT_LOCAL_USER_ID}:{thread}"),
        "",
        &format!("sms:{thread}"),
        Some(format!("chariox://open-messages/{link}#older")),
    )
}

/// Every row of every table, as text.
fn contents(path: &Path) -> BTreeMap<String, Vec<String>> {
    let db = rusqlite::Connection::open(path).unwrap();
    let tables = db
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    tables
        .into_iter()
        .map(|table| {
            let mut statement = db.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
            let columns = statement.column_count();
            let mut rows = statement
                .query_map([], |row| {
                    (0..columns)
                        .map(|i| Ok(format!("{:?}", row.get_ref(i)?)))
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .unwrap()
                .map(|row| row.unwrap().join("|"))
                .collect::<Vec<_>>();
            rows.sort();
            (table, rows)
        })
        .collect()
}

fn count(path: &Path, sql: &str) -> i64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

fn run_sql(path: &Path, sql: &str) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch(sql)
        .unwrap();
}

/// A kernel nobody has signed in on, with one record of every kind the person made.
struct Computer {
    root: crate::test_support::TestWorktree,
    app: DaemonApp,
    room: String,
    agent: String,
}

impl Computer {
    fn with_work(label: &str) -> Self {
        let root = crate::test_support::TestWorktree::new(label);
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        config.user_config.history.operational.path =
            Some(root.path().join("kernel/history.db").display().to_string());
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(root.session_request())
            .unwrap();
        app.save_durable_state_snapshot().unwrap();
        let (room, agent) = (session.id().to_owned(), agent.id().to_owned());
        let store = &app.durable_state;
        let local = DEFAULT_LOCAL_USER_ID;
        crate::durable_state::app_state::fixture_inbox_installation(store, local);
        store.record_sms_message(text(local, "before", 10)).unwrap();
        store
            .set_sms_rules(local, MessagesRules::default(), 1)
            .unwrap();
        let sms = text_notice(&thread_id_for_peer(local, NUMBER));
        let snoozed = vec![sms.card_id.clone()];
        store.record_person_notice(sms).unwrap();
        store
            .record_person_notice(notice("room-notice".into(), &room, &agent, None))
            .unwrap();
        store
            .record_person_notice(notice(
                format!("phone:{local}:call"),
                "",
                "phone:call",
                None,
            ))
            .unwrap();
        store
            .record_person_notice(notice(
                format!("app:{local}:org.example.mail:item"),
                "",
                "app:org.example.mail",
                None,
            ))
            .unwrap();
        let now = crate::session::unix_epoch_ms();
        store
            .set_person_inbox_card_state(
                local,
                snoozed,
                InboxCardChange::Snooze {
                    until_ms: Some(now + 3_600_000),
                },
                now,
            )
            .unwrap();
        store
            .set_person_inbox_mute(
                local,
                PersonInboxOrigin {
                    session_id: room.clone(),
                    agent_id: agent.clone(),
                },
                true,
            )
            .unwrap();
        store
            .set_usage_alert_rule(
                local,
                UsageAlertTarget::Agent {
                    session_id: room.clone(),
                    agent_id: agent.clone(),
                },
                UsageAlertUnit::PercentPerHour,
                5.0,
                1,
            )
            .unwrap();
        store
            .save_local_ui_state(&desks_scope(local), 0, "{}".into(), 1)
            .unwrap();
        store.revoke_owner_view("realm", local, "agent").unwrap();
        // An index whose first build is over, as on a computer in use.
        run_sql(
            &root.path().join("kernel/history.db"),
            &format!(
                "UPDATE public_history_build SET complete=1;
                 INSERT INTO public_history VALUES(900001,'ref','{local}','{room}','{agent}',
                 'user_prompt','findme','{{\"owner_user_id\":\"{local}\"}}')"
            ),
        );
        Self {
            root,
            app,
            room,
            agent,
        }
    }

    fn state(&self) -> std::path::PathBuf {
        self.root.path().join("kernel/state.db")
    }

    fn history(&self) -> std::path::PathBuf {
        self.root.path().join("kernel/history.db")
    }

    fn sign_in(&mut self) -> Result<(), DaemonError> {
        let profile = crate::config::PersistedCloudRelayProfile {
            user_id: PERSON.into(),
            account_id: "account".into(),
            realm_id: "realm".into(),
            kernel_id: Some(self.app.config.daemon_id.clone()),
            ..Default::default()
        };
        self.app.persist_cloud_relay_profile(Some(profile))
    }

    fn start_again(self) -> Self {
        let Self {
            root,
            app,
            room,
            agent,
        } = self;
        let config = app.config.clone();
        drop(app);
        Self {
            app: DaemonApp::bootstrap(config).unwrap(),
            root,
            room,
            agent,
        }
    }

    fn owners_in_memory(&self) -> [String; 3] {
        let session = self.app.sessions.get_session(&self.room).unwrap();
        let project = self.app.sessions.get_project(session.project_id()).unwrap();
        [
            session.owner_user_id().into(),
            project.owner_user_id().into(),
            self.app
                .agents
                .get_agent(&self.agent)
                .unwrap()
                .owner_user_id()
                .into(),
        ]
    }

    /// How many records of each kind `owner` holds.
    fn held_by(&self, owner: &str) -> Vec<(&'static str, i64)> {
        let scope = desks_scope(owner);
        let of = |table: &str, column: &str, owner: &str| {
            count(
                &self.state(),
                &format!("SELECT count(*) FROM {table} WHERE {column}='{owner}'"),
            )
        };
        vec![
            ("Apps", of("app_installations", "owner_id", owner)),
            ("texts", of("sms_messages", "owner_user_id", owner)),
            ("threads", of("sms_threads", "owner_user_id", owner)),
            ("text rules", of("sms_rules", "owner_user_id", owner)),
            (
                "notices",
                of("person_inbox_notices", "owner_user_id", owner),
            ),
            (
                "snoozes",
                of("person_inbox_snoozes", "owner_user_id", owner),
            ),
            ("mutes", of("person_inbox_mutes", "owner_user_id", owner)),
            ("alerts", of("usage_alert_rules", "owner_user_id", owner)),
            ("views", of("owner_view_revocations", "owner_id", owner)),
            ("desks", of("local_ui_state", "owner_scope", &scope)),
        ]
    }

    fn searchable_of(&self, owner: &str) -> i64 {
        count(
            &self.history(),
            &format!(
                "SELECT count(*) FROM public_history JOIN public_history_fts f ON f.rowid=sequence
                 WHERE owner_user_id='{owner}' AND f.text MATCH 'findme'
                   AND json_extract(document_json,'$.owner_user_id')='{owner}'"
            ),
        )
    }

    fn assert_all_moved(&self) {
        assert_eq!(self.owners_in_memory(), [PERSON; 3]);
        assert_eq!(
            self.held_by(PERSON),
            [
                ("Apps", 1),
                ("texts", 1),
                ("threads", 1),
                ("text rules", 1),
                ("notices", 4),
                ("snoozes", 1),
                ("mutes", 1),
                ("alerts", 1),
                ("views", 1),
                ("desks", 1),
            ]
        );
        assert!(
            self.held_by(DEFAULT_LOCAL_USER_ID)
                .iter()
                .all(|(_, left)| *left == 0),
            "{:?}",
            self.held_by(DEFAULT_LOCAL_USER_ID)
        );
    }
}

/// The write stops at each part in turn. Whatever was already written in that sign-in
/// must be gone again, on disk and in memory.
#[test]
fn row1902_a_first_sign_in_that_stops_in_the_middle_moves_nothing_and_the_next_start_moves_all() {
    crate::test_support::isolated_env_test!();
    let mut computer = Computer::with_work("row1902-stopped");
    let before = contents(&computer.state());
    for write in [
        "INSERT ON durable_state_events",
        "UPDATE ON app_installations",
        "DELETE ON owner_view_revocations",
        "UPDATE ON sms_messages",
        "UPDATE ON sms_rules",
        "UPDATE ON person_inbox_notices",
        "UPDATE ON person_inbox_snoozes",
        "UPDATE ON person_inbox_mutes",
        "UPDATE ON usage_alert_rules",
        "UPDATE ON local_ui_state",
    ] {
        run_sql(
            &computer.state(),
            &format!(
                "CREATE TRIGGER stop_here BEFORE {write}
                 BEGIN SELECT RAISE(ABORT, 'stopped here'); END;"
            ),
        );
        let stopped = computer.sign_in().unwrap_err().to_string();
        run_sql(&computer.state(), "DROP TRIGGER stop_here;");
        assert!(stopped.contains("stopped here"), "{write}: {stopped}");
        assert_eq!(contents(&computer.state()), before, "stopped at {write}");
        assert_eq!(
            computer.owners_in_memory(),
            [DEFAULT_LOCAL_USER_ID; 3],
            "stopped at {write}"
        );
        assert_eq!(computer.searchable_of(DEFAULT_LOCAL_USER_ID), 1);
    }

    let computer = computer.start_again();
    computer.assert_all_moved();
    assert_eq!(computer.searchable_of(PERSON), 1);
}

#[test]
fn row1902_a_second_start_after_the_first_sign_in_changes_nothing() {
    crate::test_support::isolated_env_test!();
    let mut computer = Computer::with_work("row1902-second-start");
    computer.sign_in().unwrap();
    computer.assert_all_moved();
    assert_eq!(computer.searchable_of(PERSON), 1);

    let (state, history) = (contents(&computer.state()), contents(&computer.history()));
    computer.app.enroll_existing_local_state().unwrap();
    assert_eq!(contents(&computer.state()), state);
    assert_eq!(contents(&computer.history()), history);

    let computer = computer.start_again();
    computer.assert_all_moved();
    assert_eq!(computer.searchable_of(PERSON), 1);
    let enrolled = "SELECT count(*) FROM durable_state_events
        WHERE kind='session.updated' AND payload_json LIKE '%cloud_owner_enrolled%'";
    assert_eq!(
        count(&computer.state(), enrolled),
        1,
        "handed over exactly once"
    );
}

/// Searchable history has its own file, so it cannot share the transaction. The sign-in
/// itself stands, and the next start finishes the history.
#[test]
fn row1902_searchable_history_that_could_not_follow_does_so_at_the_next_start() {
    crate::test_support::isolated_env_test!();
    let mut computer = Computer::with_work("row1902-history-later");
    run_sql(
        &computer.history(),
        "CREATE TRIGGER stop_here BEFORE UPDATE OF owner_user_id ON public_history
         BEGIN SELECT RAISE(ABORT, 'stopped here'); END;",
    );
    computer.sign_in().unwrap();
    computer.assert_all_moved();
    assert_eq!(computer.searchable_of(DEFAULT_LOCAL_USER_ID), 1);
    run_sql(&computer.history(), "DROP TRIGGER stop_here;");

    let computer = computer.start_again();
    assert_eq!(computer.searchable_of(PERSON), 1);
    assert_eq!(computer.searchable_of(DEFAULT_LOCAL_USER_ID), 0);
}

/// A person who signed in with an earlier version has texts under both names.
#[test]
fn row1902_texts_with_one_number_become_one_thread_and_the_persons_own_rules_win() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("row1902-threads");
    let path = root.path().join("kernel/state.db");
    let store = DurableKernelStateStore::open(path.clone()).unwrap();
    let local = DEFAULT_LOCAL_USER_ID;
    let own_thread = thread_id_for_peer(PERSON, NUMBER);
    store.record_sms_message(text(local, "older", 10)).unwrap();
    store.record_sms_message(text(PERSON, "newer", 20)).unwrap();
    let mut own_rules = MessagesRules::default();
    own_rules.default_rule.instruction = "mine".into();
    store
        .set_sms_rules(local, MessagesRules::default(), 1)
        .unwrap();
    store.set_sms_rules(PERSON, own_rules.clone(), 2).unwrap();
    store
        .record_person_notice(text_notice(&thread_id_for_peer(local, NUMBER)))
        .unwrap();
    for card in ["device:battery", "provider-account:example"] {
        store
            .record_person_notice(notice(card.into(), "", "machine", None))
            .unwrap();
    }

    store
        .enroll_owner(OwnerEnrollment::new(local, PERSON))
        .unwrap();

    let threads = store.list_sms_threads(PERSON, 10, None).unwrap();
    assert_eq!(threads.len(), 1, "{threads:?}");
    assert_eq!(threads[0].thread_id, own_thread);
    assert_eq!(threads[0].last_message_preview, "newer");
    assert_eq!(threads[0].unread_count, 2);
    assert!(store.list_sms_threads(local, 10, None).unwrap().is_empty());
    assert_eq!(store.sms_rules(PERSON).unwrap(), own_rules);

    let now = crate::session::unix_epoch_ms();
    let notices = store.person_inbox_state(PERSON, now).unwrap().notices;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].card_id, format!("sms:{PERSON}:{own_thread}"));
    assert_eq!(notices[0].agent_id, format!("sms:{own_thread}"));
    let link = notices[0].link.as_deref().unwrap();
    let (link, text) = link.split_once('#').unwrap();
    assert_eq!(text, "older", "the notification still names its text");
    assert!(notices[0].body.is_some(), "and shows its words");
    let action = URL_SAFE_NO_PAD
        .decode(link.strip_prefix("chariox://open-messages/").unwrap())
        .unwrap();
    assert!(
        matches!(serde_json::from_slice(&action).unwrap(),
            PersonInboxNoticeAction::OpenMessages { thread_id, .. } if thread_id == own_thread),
        "the notification opens the thread the text is in now"
    );
    let left = store.person_inbox_state(local, now).unwrap().notices;
    assert_eq!(left.len(), 2, "the machine's own notices stay: {left:?}");

    let after = contents(&path);
    store
        .enroll_owner(OwnerEnrollment::new(local, PERSON))
        .unwrap();
    assert_eq!(contents(&path), after, "a second pass changes nothing");
}

/// Desks and text rules are private. When the person who signs in has their own, the older
/// ones must not wait under `local` for whoever signs in next.
#[test]
fn row1902_the_next_person_gets_nothing_the_first_one_left_behind() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("row1902-next-person");
    let store = DurableKernelStateStore::open(root.path().join("kernel/state.db")).unwrap();
    let local = DEFAULT_LOCAL_USER_ID;
    let mut private = MessagesRules::default();
    private.default_rule.instruction = "private".into();
    store.set_sms_rules(local, private, 1).unwrap();
    store
        .set_sms_rules(PERSON, MessagesRules::default(), 2)
        .unwrap();
    let state = root.path().join("kernel/state.db");
    let desks = |scope: &str, at_ms: u64| {
        run_sql(
            &state,
            &format!("INSERT INTO local_ui_state VALUES('{scope}',1,'{{}}',{at_ms})"),
        );
    };
    desks(&desks_scope(local), 1);
    desks(&desks_scope(PERSON), 2);

    for person in [PERSON, "next-person"] {
        store
            .enroll_owner(OwnerEnrollment::new(local, person))
            .unwrap();
    }

    let left = |table: &str| count(&state, &format!("SELECT count(*) FROM {table}"));
    assert_eq!((left("local_ui_state"), left("sms_rules")), (1, 1));
    assert_eq!(
        count(
            &state,
            &format!(
                "SELECT count(*) FROM local_ui_state d JOIN sms_rules r
                 WHERE d.owner_scope='{}' AND d.updated_at_ms=2 AND r.owner_user_id='{PERSON}'",
                desks_scope(PERSON)
            )
        ),
        1
    );
}

/// Earlier versions named the realm and the account in the key of the Desks.
#[test]
fn row1902_desks_an_earlier_version_stored_are_found_and_the_newest_own_set_stays() {
    crate::test_support::isolated_env_test!();
    let earlier = format!("paired:realm:account:{PERSON}");
    let (own, before) = (desks_scope(PERSON), desks_scope(DEFAULT_LOCAL_USER_ID));
    let other = "paired:realm:account:someone-else";
    for (sets, stays) in [
        (vec![(earlier.as_str(), 1)], 1),
        (vec![(earlier.as_str(), 2), (own.as_str(), 1)], 2),
        (vec![(earlier.as_str(), 1), (own.as_str(), 2)], 2),
        (vec![(before.as_str(), 9), (earlier.as_str(), 1)], 1),
        (vec![(before.as_str(), 3)], 3),
    ] {
        let root = crate::test_support::TestWorktree::new("row1902-earlier-desks");
        let state = root.path().join("kernel/state.db");
        let store = DurableKernelStateStore::open(state.clone()).unwrap();
        for (scope, at_ms) in sets.iter().chain(&[(other, 5)]) {
            run_sql(
                &state,
                &format!("INSERT INTO local_ui_state VALUES('{scope}',1,'{{}}',{at_ms})"),
            );
        }
        store
            .enroll_owner(OwnerEnrollment::new(DEFAULT_LOCAL_USER_ID, PERSON))
            .unwrap();
        let of = |scope: &str| {
            count(
                &state,
                &format!(
                    "SELECT coalesce(sum(updated_at_ms),0) FROM local_ui_state
                     WHERE owner_scope='{scope}'"
                ),
            )
        };
        assert_eq!((of(&own), of(other)), (stays, 5), "{sets:?}");
        assert_eq!(count(&state, "SELECT count(*) FROM local_ui_state"), 2);
    }
}

/// The same rule as `every_owner_keyed_table_is_classified_for_enrollment`, for the
/// tables that name the owner's column differently.
#[test]
fn row1902_every_table_of_a_person_is_handed_over_or_named_here() {
    crate::test_support::isolated_env_test!();
    let root = crate::test_support::TestWorktree::new("row1902-tables");
    let path = root.path().join("kernel/state.db");
    drop(DurableKernelStateStore::open(path.clone()).unwrap());
    let found = rusqlite::Connection::open(&path)
        .unwrap()
        .prepare(
            "SELECT m.name || '.' || c.name FROM sqlite_master m
             JOIN pragma_table_info(m.name) c WHERE m.type='table'
             AND c.name IN ('owner_user_id','owner','owner_scope','user_id')",
        )
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<BTreeSet<_>, _>>()
        .unwrap();
    const HANDED_OVER: &[&str] = &[
        "durable_browser_import.user_id",
        "local_ui_state.owner_scope",
        "peer_agent_followers.owner",
        "peer_agent_outbox.owner",
        "person_inbox_mutes.owner_user_id",
        "person_inbox_notices.owner_user_id",
        "person_inbox_snoozes.owner_user_id",
        "sms_messages.owner_user_id",
        "sms_rules.owner_user_id",
        "sms_threads.owner_user_id",
        "usage_alert_rules.owner_user_id",
    ];
    // Belongs to this machine's own owner, as its provider accounts do.
    const STAYS_WITH_THE_MACHINE: &[&str] = &[
        "event_connection_imports.owner_user_id",
        "person_inbox_app_rules.owner_user_id",
    ];
    let named = HANDED_OVER
        .iter()
        .chain(STAYS_WITH_THE_MACHINE)
        .map(|name| name.to_string())
        .collect::<BTreeSet<_>>();
    assert_eq!(found, named, "decide what the first sign-in does with it");
}

/// The agents are read before the transaction. A rename that is stored in between lies
/// before the handed-over agent in the log and must still be there after a restart.
#[test]
fn row1902_a_rename_during_the_sign_in_is_kept_after_a_restart() {
    crate::test_support::isolated_env_test!();
    let computer = Computer::with_work("row1902-renamed");
    let (agents, store) = (&computer.app.agents, &computer.app.durable_state);
    let store_agent = |agent: &crate::agent::AgentInstance| {
        store
            .append_event(
                "agent.updated",
                Some(agent.id().to_owned()),
                serde_json::json!({ "agent": agent }),
            )
            .unwrap();
    };
    let mut handed_over = agents.get_agent(&computer.agent).unwrap();
    handed_over.set_owner_user_id(PERSON);
    let renamed = agents
        .alias_agent(&computer.agent, Some("renamed".into()))
        .unwrap();
    store_agent(&renamed);
    store_agent(&handed_over);

    let events = "SELECT count(*) FROM durable_state_events WHERE kind='agent.updated'";
    let before = count(&computer.state(), events);
    for _ in 0..2 {
        let current = agents.get_agent(&computer.agent).unwrap();
        let stored = if current.owner_user_id() == PERSON {
            &current
        } else {
            &handed_over
        };
        agents
            .enroll_agent_owner(store, DEFAULT_LOCAL_USER_ID, stored)
            .unwrap();
        assert_eq!(
            count(&computer.state(), events),
            before + 1,
            "stored once more, and only because it had changed"
        );
    }

    let computer = computer.start_again();
    let agent = computer.app.agents.get_agent(&computer.agent).unwrap();
    assert_eq!(agent.alias(), Some("renamed"));
    assert_eq!(agent.owner_user_id(), PERSON);
}
