//! Row 1900: several accounts of one person become one at the next start, or nothing does.
use super::*;
use crate::durable_state::app_state::fixture_named_installation;
use crate::durable_state::local_ui_state::desks_scope;
use crate::durable_state::StoredSmsRecord;
use crate::local::{
    LocalUiDesk, LocalUiPromptDraft, LocalUiStatePayload, MessagesAgentRef, MessagesRules,
    SmsAutoReplyMode, SmsContactRule, SmsDeliveryState, SmsDirection, SmsRule, SmsSenderKind,
    LOCAL_UI_STATE_MAX_DRAFTS,
};
use crate::messages::normalize::thread_id_for_peer;
use crate::session::CollaborationLevel;

const PERSON: &str = "person-now";
const FIRST: &str = "person-first";
const SECOND: &str = "person-second";
const STRANGER: &str = "someone-else";
const NUMBER: &str = "+15550000101";

struct Kernel {
    root: crate::test_support::TestWorktree,
    app: DaemonApp,
}

impl Kernel {
    /// `PERSON` is signed in; everyone has one Room and one text from the same number.
    fn with_accounts(label: &str) -> Self {
        let root = crate::test_support::TestWorktree::new(label);
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        config.user_config.history.operational.path =
            Some(root.path().join("kernel/history.db").display().to_string());
        let mut kernel = Self {
            app: DaemonApp::bootstrap(config).unwrap(),
            root,
        };
        kernel.sign_in(PERSON);
        for (at_ms, account) in [(10, FIRST), (20, SECOND), (30, PERSON), (40, STRANGER)] {
            kernel.add_room(account);
            kernel.add_text(account, at_ms);
        }
        kernel.app.save_durable_state_snapshot().unwrap();
        kernel
    }

    fn sign_in(&mut self, account: &str) {
        let profile = crate::config::PersistedCloudRelayProfile {
            user_id: account.into(),
            account_id: "account".into(),
            realm_id: "realm".into(),
            kernel_id: Some(self.app.config.daemon_id.clone()),
            ..Default::default()
        };
        self.app.persist_cloud_relay_profile(Some(profile)).unwrap();
    }

    fn add_room(&mut self, account: &str) -> String {
        let request = self.root.session_request().with_owner_user_id(account);
        let (room, _) = crate::app::KernelSessionService::new(&mut self.app)
            .create_session(request)
            .unwrap();
        room.id().to_owned()
    }

    fn add_text(&self, account: &str, at_ms: u64) {
        self.app
            .durable_state
            .record_sms_message(StoredSmsRecord {
                message_id: format!("text-{account}"),
                thread_id: thread_id_for_peer(account, NUMBER),
                owner_user_id: account.into(),
                peer: NUMBER.into(),
                can_reply: true,
                direction: SmsDirection::Inbound,
                state: SmsDeliveryState::Received,
                body: account.into(),
                timestamp_ms: at_ms,
                read_at_ms: None,
                sent_by: SmsSenderKind::Peer,
                agent_id: None,
                session_id: None,
                modem_sms_path: None,
                error_code: None,
                error_message: None,
            })
            .unwrap();
    }

    fn state(&self) -> PathBuf {
        self.root.path().join("kernel/state.db")
    }

    fn run_sql(&self, sql: &str) {
        run_sql(&self.state(), sql);
    }

    fn start_again(self) -> Self {
        let Self { root, app } = self;
        let config = app.config.clone();
        drop(app);
        Self {
            app: DaemonApp::bootstrap(config).unwrap(),
            root,
        }
    }

    fn order(&self) -> JoinOrder {
        order(&self.app, &[FIRST.into(), SECOND.into()]).unwrap()
    }

    fn latest(&self) -> JoinOrder {
        self.app.durable_state.latest_join().unwrap().unwrap()
    }

    /// Rooms, agents and texts of an account, as this kernel shows them now.
    fn holds(&self, account: &str) -> (usize, usize, u64) {
        let rooms = self
            .app
            .sessions
            .list_all_sessions()
            .into_iter()
            .filter(|room| room.owner_user_id() == account)
            .collect::<Vec<_>>();
        let agents = rooms
            .iter()
            .flat_map(|room| self.app.agents.get_session_agents(room.id()))
            .filter(|agent| agent.owner_user_id() == account)
            .count();
        let stored = self.app.durable_state.stored_holdings(account).unwrap();
        (rooms.len(), agents, stored.texts)
    }

    fn assert_joined(&self) {
        assert_eq!(self.holds(PERSON), (3, 3, 3));
        assert_eq!(self.holds(FIRST), (0, 0, 0));
        assert_eq!(self.holds(SECOND), (0, 0, 0));
        assert_eq!(self.holds(STRANGER), (1, 1, 1));
    }

    fn assert_unchanged(&self) {
        for account in [PERSON, FIRST, SECOND, STRANGER] {
            assert_eq!(self.holds(account), (1, 1, 1), "{account}");
        }
    }
}

/// As the request does it, without the approvals.
fn order(app: &DaemonApp, accounts: &[String]) -> Result<JoinOrder, DaemonError> {
    order_with(app, accounts, &BTreeMap::new())
}

/// `apps` says whose copy of an App goes on.
fn order_with(
    app: &DaemonApp,
    accounts: &[String],
    apps: &BTreeMap<String, String>,
) -> Result<JoinOrder, DaemonError> {
    let (person, _) = app.check_account_join(accounts, apps)?;
    let copy = copy_before_join(&app.config)?;
    app.note_account_join(&person, accounts, apps, copy)
}

fn run_sql(path: &Path, sql: &str) {
    Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

fn text_owners(path: &Path) -> Vec<String> {
    Connection::open(path)
        .unwrap()
        .prepare("SELECT owner_user_id FROM sms_messages ORDER BY owner_user_id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn row1900_two_accounts_become_part_of_the_third_at_the_next_start() {
    crate::test_support::isolated_env_test!();
    let kernel = Kernel::with_accounts("row1900-join");
    let others = kernel.app.other_account_holdings().unwrap();
    let names = others
        .iter()
        .map(|holdings| (holdings.account.as_str(), holdings.rooms, holdings.agents))
        .collect::<Vec<_>>();
    assert_eq!(names, [(FIRST, 1, 1), (SECOND, 1, 1), (STRANGER, 1, 1)]);
    assert!(others.iter().all(|holdings| holdings.stored.texts == 1));

    let order = kernel.order();
    assert_eq!(order.state, JoinState::Ordered);
    kernel.assert_unchanged();

    let kernel = kernel.start_again();
    kernel.assert_joined();
    assert_eq!(kernel.latest().state, JoinState::Done);
    let store = &kernel.app.durable_state;
    let threads = store.list_sms_threads(PERSON, 10, None).unwrap();
    assert_eq!(threads.len(), 1, "one number, one thread: {threads:?}");
    assert_eq!(threads[0].last_message_preview, PERSON);
    // The way back: the copy still shows every account as it was.
    let copy = Path::new(&order.copy_dir);
    assert_eq!(
        text_owners(&copy.join("state.db")),
        [FIRST, PERSON, SECOND, STRANGER]
    );
    assert!(copy.join("operational.db").exists());

    let kernel = kernel.start_again();
    kernel.assert_joined();
    assert!(kernel
        .app
        .other_account_holdings()
        .unwrap()
        .iter()
        .all(|holdings| holdings.account == STRANGER));
}

#[test]
fn row3170_copy_before_join_takes_operational_pending_spool_along() {
    let root = crate::test_support::TestTempDir::new("row3170-join-copy-pending");
    let mut config = crate::config::DaemonConfig::for_tests();
    let state_dir = root.path().join("state");
    let history_dir = root.path().join("history");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::create_dir_all(&history_dir).unwrap();
    config.user_config.state.path = Some(state_dir.join("state.db").display().to_string());
    config.user_config.history.operational.path =
        Some(history_dir.join("operational.db").display().to_string());
    let state =
        crate::durable_state::DurableKernelStateStore::open(config.durable_state_path()).unwrap();
    drop(state);
    let history =
        crate::history::OperationalHistoryStore::open(config.operational_history_path()).unwrap();
    drop(history);
    let spool =
        crate::history::pending_spool::pending_spool_path(&config.operational_history_path());
    std::fs::write(&spool, "{\"event_id\":\"evt_1_1\"}\n").unwrap();

    let copy = super::copy_before_join(&config).expect("copy_before_join should succeed");
    let copied_spool =
        crate::history::pending_spool::pending_spool_path(&copy.join("operational.db"));
    assert!(
        copied_spool.exists(),
        "operational.db-pending must be copied"
    );
    assert_eq!(
        std::fs::read_to_string(&copied_spool).unwrap(),
        "{\"event_id\":\"evt_1_1\"}\n"
    );
}

#[test]
fn row1900_join_check_continuation_keeps_original_assertion() {
    // Keep existing join flow tested without altering row1900 above.
    assert!(crate::history::pending_spool::is_pending_companion_suffix(
        "-pending"
    ));
    assert!(crate::history::pending_spool::is_pending_companion_suffix(
        "-pending.tmp"
    ));
    assert!(crate::history::pending_spool::is_pending_companion_suffix(
        "-pending-corrupt.42"
    ));
    assert!(!crate::history::pending_spool::is_pending_companion_suffix(
        "-other"
    ));
}

/// The write stops at different places, each after the accounts before it were written.
#[test]
fn row1900_a_join_that_stops_in_the_middle_changes_nothing_and_says_so() {
    crate::test_support::isolated_env_test!();
    let second = format!("OLD.owner_user_id = '{SECOND}'");
    for (table, event, condition) in [
        ("sms_messages", "UPDATE", second.as_str()),
        ("sms_threads", "DELETE", second.as_str()),
        ("joined_accounts", "UPDATE", "NEW.state = 'moved'"),
    ] {
        let kernel = Kernel::with_accounts(&format!("row1900-stop-{table}"));
        let order = kernel.order();
        kernel.run_sql(&format!(
            "CREATE TRIGGER stop_here BEFORE {event} ON {table} WHEN {condition}
             BEGIN SELECT RAISE(ABORT, 'stopped here'); END"
        ));
        let kernel = kernel.start_again();
        kernel.assert_unchanged();
        let failed = kernel.latest();
        assert_eq!((failed.id, failed.state), (order.id, JoinState::Failed));
        assert!(failed.reason.unwrap().contains("stopped here"), "{table}");

        // A new order after that works.
        kernel.run_sql("DROP TRIGGER stop_here");
        kernel.order();
        kernel.start_again().assert_joined();
    }
}

#[test]
fn row1900_what_could_not_follow_does_so_at_the_next_start() {
    crate::test_support::isolated_env_test!();
    let kernel = Kernel::with_accounts("row1900-follow");
    let room = kernel
        .app
        .sessions
        .list_all_sessions()
        .into_iter()
        .find(|room| room.owner_user_id() == FIRST)
        .unwrap();
    let history = kernel.root.path().join("kernel/history.db");
    run_sql(
        &history,
        &format!(
            "UPDATE public_history_build SET complete=1;
             INSERT INTO public_history VALUES(900001,'ref','{FIRST}','{}','agent',
             'user_prompt','findme','{{\"owner_user_id\":\"{FIRST}\"}}');
             CREATE TRIGGER stop_here BEFORE UPDATE ON public_history
             BEGIN SELECT RAISE(ABORT, 'stopped here'); END",
            room.id()
        ),
    );
    kernel.order();
    let kernel = kernel.start_again();
    kernel.assert_joined();
    assert_eq!(kernel.latest().state, JoinState::Moved);
    let owner_of_entry = || -> String {
        Connection::open(&history)
            .unwrap()
            .query_row(
                "SELECT owner_user_id FROM public_history WHERE sequence=900001",
                [],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert_eq!(owner_of_entry(), FIRST);
    let another = order(&kernel.app, &[STRANGER.into()]);
    assert!(another.is_err(), "the first order is not over");

    run_sql(&history, "DROP TRIGGER stop_here");
    let kernel = kernel.start_again();
    assert_eq!(kernel.latest().state, JoinState::Done);
    assert_eq!(owner_of_entry(), PERSON);
}

#[test]
fn row1900_a_join_is_refused_for_two_people_unknown_accounts_and_nobody_signed_in() {
    crate::test_support::isolated_env_test!();
    let mut kernel = Kernel::with_accounts("row1900-refused");
    for accounts in [vec![], vec!["never-here".to_owned()], vec![PERSON.into()]] {
        assert!(order(&kernel.app, &accounts).is_err(), "{accounts:?}");
    }
    let shared = kernel.add_room(FIRST);
    let (_, invite) = kernel
        .app
        .sessions
        .write()
        .create_session_invite(
            &shared,
            "invite".into(),
            FIRST.into(),
            None,
            Some(1),
            CollaborationLevel::Private,
        )
        .unwrap();
    kernel
        .app
        .sessions
        .write()
        .join_session_invite(&shared, invite.invite_id(), SECOND.into(), 1)
        .unwrap();
    let error = order(&kernel.app, &[FIRST.into(), SECOND.into()]).unwrap_err();
    assert!(error.to_string().contains("same Room"), "{error}");
    assert!(kernel.app.durable_state.latest_join().unwrap().is_none());
    assert!(
        !copies_dir(&kernel.app.config).exists(),
        "a refused join makes no copy"
    );
    // Each of them alone is no second person beside the one signed in.
    order(&kernel.app, &[SECOND.into()]).unwrap();

    let root = crate::test_support::TestWorktree::new("row1900-nobody");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.state.path = Some(root.path().join("kernel/state.db").display().to_string());
    let app = DaemonApp::bootstrap(config).unwrap();
    assert!(order(&app, &[FIRST.into()]).is_err());
}

#[test]
fn row1900_nothing_changes_when_another_person_signs_in_before_the_start() {
    crate::test_support::isolated_env_test!();
    let mut kernel = Kernel::with_accounts("row1900-other-person");
    kernel.order();
    kernel.sign_in(STRANGER);
    let kernel = kernel.start_again();
    kernel.assert_unchanged();
    assert_eq!(kernel.latest().state, JoinState::Failed);
}

/// Mail and Calendar keep what they store in files of their own, other Apps in the database.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stored {
    Nothing,
    Value,
    File,
}

impl Kernel {
    fn stores(&self, installation: &str, what: Stored) {
        match what {
            Stored::Nothing => {}
            Stored::Value => self.run_sql(&format!(
                "INSERT INTO app_state_values VALUES('{installation}','key',1,'\"{installation}\"')"
            )),
            Stored::File => {
                let folder = self.files_of(installation).join("mail/blobs");
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("draft"), installation).unwrap();
            }
        }
    }

    fn files_of(&self, installation: &str) -> PathBuf {
        use chariox_app_runtime::worker_process::wasm::storage;
        storage::root(&self.state())
            .unwrap()
            .join(storage::installation(installation))
            .join("data")
    }

    fn assert_runs(&self, installation: &str, runs: bool) {
        let store = &self.app.durable_state;
        let found = store.get_app_installation(PERSON, installation).unwrap();
        assert_eq!(found.active.is_some(), runs, "{installation}");
        assert_eq!(found.retained.is_some(), !runs, "{installation}");
    }
}

/// The one that gives way keeps its data; only the other one runs.
#[test]
fn row1900_an_app_goes_on_with_the_account_that_has_something_stored_in_it() {
    crate::test_support::isolated_env_test!();
    for (theirs, own, stays, aside) in [
        (Stored::Nothing, Stored::Nothing, "own", "theirs"),
        (Stored::Value, Stored::Nothing, "theirs", "own"),
        (Stored::File, Stored::Nothing, "theirs", "own"),
        (Stored::Nothing, Stored::File, "own", "theirs"),
    ] {
        let kernel = Kernel::with_accounts("row1900-apps");
        let store = &kernel.app.durable_state;
        fixture_named_installation(store, FIRST, "theirs");
        fixture_named_installation(store, PERSON, "own");
        // An App that was only started leaves an empty folder, and that is no data.
        std::fs::create_dir_all(kernel.files_of("own")).unwrap();
        kernel.stores("theirs", theirs);
        kernel.stores("own", own);
        kernel.order();
        let kernel = kernel.start_again();
        let order = kernel.latest();
        assert_eq!(order.state, JoinState::Done, "{:?}", order.reason);
        assert_eq!(order.apps_put_aside, [aside], "{theirs:?} {own:?}");
        let store = &kernel.app.durable_state;
        assert_eq!(store.stored_holdings(PERSON).unwrap().apps, 2);
        assert_eq!(store.stored_holdings(FIRST).unwrap().apps, 0);
        kernel.assert_runs(stays, true);
        kernel.assert_runs(aside, false);
        for (installation, what) in [("theirs", theirs), ("own", own)] {
            let kept = kernel.files_of(installation).join("mail/blobs/draft");
            assert_eq!(kept.exists(), what == Stored::File);
        }
    }
}

/// With something stored on both sides nobody but the person can say whose goes on.
#[test]
fn row1900_an_app_both_accounts_use_needs_the_persons_choice() {
    crate::test_support::isolated_env_test!();
    for (stored, keeps, stays, aside) in [
        (Stored::File, FIRST, "theirs", "own"),
        (Stored::File, PERSON, "own", "theirs"),
        (Stored::Value, FIRST, "theirs", "own"),
    ] {
        let kernel = Kernel::with_accounts("row1900-app-choice");
        let store = &kernel.app.durable_state;
        fixture_named_installation(store, FIRST, "theirs");
        fixture_named_installation(store, PERSON, "own");
        kernel.stores("theirs", stored);
        kernel.stores("own", stored);
        let holdings = kernel.app.account_holdings().unwrap();
        let asked = kernel.app.apps_in_several_accounts(&holdings).unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].accounts, [PERSON, FIRST]);
        let accounts = [FIRST.to_owned(), SECOND.to_owned()];
        for chosen in [None, Some(SECOND)] {
            let chosen = chosen.map(|account| (asked[0].app.clone(), account.to_owned()));
            let refused = order_with(&kernel.app, &accounts, &chosen.into_iter().collect());
            let refused = refused.unwrap_err().to_string();
            assert!(refused.contains(&asked[0].name), "{refused}");
        }
        // An account without the App does not have to choose.
        kernel
            .app
            .check_account_join(&[SECOND.into()], &BTreeMap::new())
            .unwrap();
        let chosen = BTreeMap::from([(asked[0].app.clone(), keeps.to_owned())]);
        order_with(&kernel.app, &accounts, &chosen).unwrap();
        let kernel = kernel.start_again();
        let order = kernel.latest();
        assert_eq!(order.state, JoinState::Done, "{:?}", order.reason);
        assert_eq!(order.apps_put_aside, [aside]);
        kernel.assert_runs(stays, true);
        kernel.assert_runs(aside, false);
    }
}

/// What was stored between the order and the start may need a choice nobody made.
#[test]
fn row1900_nothing_changes_when_an_app_needs_a_choice_only_at_the_start() {
    crate::test_support::isolated_env_test!();
    let kernel = Kernel::with_accounts("row1900-app-late");
    let store = &kernel.app.durable_state;
    fixture_named_installation(store, FIRST, "theirs");
    fixture_named_installation(store, PERSON, "own");
    kernel.stores("theirs", Stored::File);
    kernel.order();
    kernel.stores("own", Stored::File);
    let kernel = kernel.start_again();
    kernel.assert_unchanged();
    let order = kernel.latest();
    assert_eq!(order.state, JoinState::Failed);
    assert!(order.reason.unwrap().contains("whose goes on"));
    let store = &kernel.app.durable_state;
    for (account, installation) in [(FIRST, "theirs"), (PERSON, "own")] {
        let found = store.get_app_installation(account, installation).unwrap();
        assert!(found.active.is_some());
    }
}

fn draft(id: &str, text: &str) -> LocalUiPromptDraft {
    LocalUiPromptDraft {
        draft_id: id.into(),
        text: text.into(),
        attachments: Vec::new(),
    }
}

fn desk(id: &str) -> LocalUiDesk {
    LocalUiDesk {
        id: id.into(),
        name: Some(format!("Desk {id}")),
    }
}

/// Text that was typed and not sent, Desks and text rules are nowhere else.
#[test]
fn row1900_drafts_desks_and_text_rules_of_every_account_are_put_together() {
    crate::test_support::isolated_env_test!();
    let kernel = Kernel::with_accounts("row1900-drafts");
    let store = &kernel.app.durable_state;
    let save = |account: &str, desks: Vec<LocalUiDesk>, drafts: Vec<LocalUiPromptDraft>| {
        let state = LocalUiStatePayload {
            active_desk_id: desks[0].id.clone(),
            desks,
            drafts,
        };
        let payload = serde_json::to_string(&state).unwrap();
        store
            .save_local_ui_state(&desks_scope(account), 0, payload, 1)
            .unwrap();
    };
    let many = (0..LOCAL_UI_STATE_MAX_DRAFTS - 2)
        .map(|index| draft(&format!("second-{index}"), "text"))
        .collect::<Vec<_>>();
    save(
        PERSON,
        vec![desk("main"), desk("own")],
        vec![draft("room-1", "mine")],
    );
    save(
        FIRST,
        vec![desk("main"), desk("first")],
        vec![draft("room-1", "other"), draft("room-2", "typed, not sent")],
    );
    save(SECOND, vec![desk("second")], many.clone());
    let rule = |peer: &str, instruction: &str| SmsContactRule {
        peer: peer.into(),
        mode: Default::default(),
        instruction: instruction.into(),
    };
    let rules = |contact_rules, agent: Option<&str>| MessagesRules {
        contact_rules,
        default_agent: agent.map(|agent| MessagesAgentRef {
            session_id: "room".into(),
            agent_id: agent.into(),
        }),
        ..MessagesRules::default()
    };
    store
        .set_sms_rules(PERSON, rules(vec![rule("+1", "mine")], None), 1)
        .unwrap();
    let theirs = vec![rule("+1", "other"), rule("+2", "first")];
    store
        .set_sms_rules(
            FIRST,
            MessagesRules {
                default_rule: SmsRule {
                    mode: SmsAutoReplyMode::AutoReply,
                    instruction: "other".into(),
                },
                ..rules(theirs, Some("agent-first"))
            },
            1,
        )
        .unwrap();
    store
        .set_sms_rules(
            SECOND,
            rules(vec![rule("+3", "second")], Some("agent-second")),
            1,
        )
        .unwrap();

    kernel.order();
    let kernel = kernel.start_again();
    let order = kernel.latest();
    assert_eq!(order.state, JoinState::Done, "{:?}", order.reason);
    assert_eq!(order.left_out, 1, "two texts for one place, one is shown");
    let store = &kernel.app.durable_state;
    let shown = store.read_local_ui_state(&desks_scope(PERSON)).unwrap();
    assert_eq!(
        shown.revision, 3,
        "a page that shows the old set reads again"
    );
    let shown = shown.state.unwrap();
    assert_eq!(shown.active_desk_id, "main");
    assert_eq!(
        shown.desks,
        [desk("main"), desk("own"), desk("first"), desk("second")]
    );
    let expected = [draft("room-1", "mine"), draft("room-2", "typed, not sent")]
        .into_iter()
        .chain(many)
        .collect::<Vec<_>>();
    assert_eq!(shown.drafts, expected);
    let kept = store.sms_rules(PERSON).unwrap();
    assert_eq!(
        kept.contact_rules,
        [
            rule("+1", "mine"),
            rule("+2", "first"),
            rule("+3", "second")
        ]
    );
    assert_eq!(kept.default_rule, SmsRule::default(), "no reply by itself");
    assert_eq!(kept.default_agent.unwrap().agent_id, "agent-first");
    for account in [FIRST, SECOND] {
        let left = store.read_local_ui_state(&desks_scope(account)).unwrap();
        assert!(left.state.is_none());
        assert_eq!(store.sms_rules(account).unwrap(), MessagesRules::default());
    }
}

/// More than one account can have is counted, never dropped in silence.
#[test]
fn row1900_drafts_beyond_the_limit_are_counted() {
    crate::test_support::isolated_env_test!();
    let kernel = Kernel::with_accounts("row1900-many-drafts");
    for account in [PERSON, FIRST] {
        let state = LocalUiStatePayload {
            desks: vec![desk("main")],
            active_desk_id: "main".into(),
            drafts: (0..10)
                .map(|index| draft(&format!("{account}-{index}"), "text"))
                .collect(),
        };
        let payload = serde_json::to_string(&state).unwrap();
        kernel
            .app
            .durable_state
            .save_local_ui_state(&desks_scope(account), 0, payload, 1)
            .unwrap();
    }
    kernel.order();
    let kernel = kernel.start_again();
    assert_eq!(kernel.latest().left_out, 4);
    let shown = kernel
        .app
        .durable_state
        .read_local_ui_state(&desks_scope(PERSON))
        .unwrap();
    assert_eq!(shown.state.unwrap().drafts.len(), LOCAL_UI_STATE_MAX_DRAFTS);
}

/// Nobody ordered anything at a sign-in, so no App may stop there without a word.
#[test]
fn row1900_a_sign_in_puts_no_app_aside() {
    crate::test_support::isolated_env_test!();
    let kernel = Kernel::with_accounts("row1900-sign-in-apps");
    let store = &kernel.app.durable_state;
    fixture_named_installation(store, DEFAULT_LOCAL_USER_ID, "before");
    fixture_named_installation(store, PERSON, "own");
    let kernel = kernel.start_again();
    let store = &kernel.app.durable_state;
    let owner = store.list_app_installations(PERSON, None, 50).unwrap();
    assert_eq!(
        owner
            .installations
            .iter()
            .filter(|one| one.active.is_some())
            .count(),
        2,
        "both go on"
    );
}

/// The present account's own answer about a publisher counts, and no other stays behind.
#[test]
fn row1900_a_publisher_that_both_accounts_know_is_kept_once() {
    crate::test_support::isolated_env_test!();
    let kernel = Kernel::with_accounts("row1900-publishers");
    for (account, publisher, enrolled) in [
        (FIRST, "both", 1),
        (PERSON, "both", 0),
        (SECOND, "theirs", 0),
        (STRANGER, "both", 1),
    ] {
        kernel.run_sql(&format!(
            "INSERT INTO app_publisher_keys VALUES
             ('{account}','{publisher}','key',zeroblob(32),1,{enrolled},'decision','person',1);
             INSERT INTO app_publisher_decisions VALUES
             ('{account}','{publisher}','{publisher}','key',zeroblob(32),0,1,{enrolled},'person',1);"
        ));
    }
    kernel.order();
    let kernel = kernel.start_again();
    assert_eq!(kernel.latest().state, JoinState::Done);
    for table in ["app_publisher_keys", "app_publisher_decisions"] {
        let found = Connection::open(kernel.state())
            .unwrap()
            .prepare(&format!(
                "SELECT owner_id, publisher_id, enrolled FROM {table}
                 WHERE publisher_id IN ('both','theirs')
                 ORDER BY owner_id = ?1, publisher_id"
            ))
            .unwrap()
            .query_map([PERSON], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<Vec<(String, String, i64)>, _>>()
            .unwrap();
        let expected = [
            (STRANGER, "both", 1),
            (PERSON, "both", 0),
            (PERSON, "theirs", 0),
        ]
        .map(|(owner, publisher, enrolled)| (owner.into(), publisher.into(), enrolled));
        assert_eq!(found, expected, "{table}");
    }
}

#[test]
fn row1900_a_copy_is_kept_for_30_days_and_only_a_copy_is_deleted() {
    crate::test_support::isolated_env_test!();
    let kernel = Kernel::with_accounts("row1900-copies");
    let copy = PathBuf::from(kernel.order().copy_dir);
    let made: u64 = copy.file_name().unwrap().to_str().unwrap().parse().unwrap();
    let other = copies_dir(&kernel.app.config).join("notes");
    std::fs::create_dir(&other).unwrap();
    kernel.app.drop_old_copies(made + COPY_KEPT_MS);
    assert!(copy.join("state.db").exists());
    kernel.app.drop_old_copies(made + COPY_KEPT_MS + 1);
    assert!(!copy.exists());
    assert!(other.exists());
}
