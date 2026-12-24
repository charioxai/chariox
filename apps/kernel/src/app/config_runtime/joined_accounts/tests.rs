//! Row 1900: several accounts of one person become one at the next start, or nothing does.
use super::*;
use crate::durable_state::app_state::fixture_named_installation;
use crate::durable_state::StoredSmsRecord;
use crate::local::{SmsDeliveryState, SmsDirection, SmsSenderKind};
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
    let (person, _) = app.check_account_join(accounts)?;
    let copy = copy_before_join(&app.config)?;
    app.note_account_join(&person, accounts, copy)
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

/// The one that gives way keeps its data; only the other one runs.
#[test]
fn row1900_an_app_of_both_accounts_runs_once_and_keeps_both_sets_of_data() {
    crate::test_support::isolated_env_test!();
    for (with_values, stays, aside) in [
        (vec![], "own", "theirs"),
        (vec!["theirs"], "theirs", "own"),
        (vec!["theirs", "own"], "own", "theirs"),
    ] {
        let kernel = Kernel::with_accounts("row1900-apps");
        let store = &kernel.app.durable_state;
        fixture_named_installation(store, FIRST, "theirs");
        fixture_named_installation(store, PERSON, "own");
        for installation in &with_values {
            kernel.run_sql(&format!(
                "INSERT INTO app_state_values VALUES('{installation}','key',1,'\"{installation}\"')"
            ));
        }
        kernel.order();
        let kernel = kernel.start_again();
        let order = kernel.latest();
        assert_eq!(order.state, JoinState::Done, "{:?}", order.reason);
        assert_eq!(order.apps_put_aside, [aside]);
        let store = &kernel.app.durable_state;
        assert_eq!(store.stored_holdings(PERSON).unwrap().apps, 2);
        assert_eq!(store.stored_holdings(FIRST).unwrap().apps, 0);
        assert!(store
            .get_app_installation(PERSON, stays)
            .unwrap()
            .active
            .is_some());
        let kept = store.get_app_installation(PERSON, aside).unwrap();
        assert!(kept.active.is_none() && kept.retained.is_some());
        let values: i64 = Connection::open(kernel.state())
            .unwrap()
            .query_row("SELECT count(*) FROM app_state_values", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(values as usize, with_values.len());
    }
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
