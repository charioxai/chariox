use super::*;
use chariox_app_runtime::managed_state::Wake;
use std::cell::RefCell;

#[tokio::test]
async fn app_wake_planning_panic_is_reported_for_backoff() {
    use crate::{app::DaemonApp, runtime::router::CommandRouter, DaemonConfig};
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let router = CommandRouter::with_interactive_capacity(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        4,
    );
    let result = router
        .runtime_state()
        .plan_app_delivery(vec![()], 1, |_| panic!("injected planning panic"))
        .await;
    assert!(result.unwrap_err().is_panic());
}

fn due(installation: &str, id: &str) -> DueWake {
    DueWake {
        owner_id: "alice".into(),
        installation_id: installation.into(),
        wake: Wake {
            id: id.into(),
            due_at_ms: 1,
            revision: String::new(),
        },
        attempts: 0,
        counts_as_use: false,
    }
}

fn key(wake: &DueWake) -> (String, String) {
    (wake.owner_id.clone(), wake.installation_id.clone())
}

#[test]
fn stopped_installations_start_once_per_pass_and_waiting_wakes_step_aside() {
    let starts = RefCell::new(Vec::new());
    let (deliver, records, _) = plan(
        vec![due("stopped", "a"), due("live", "b"), due("stopped", "c")],
        100,
        key,
        |wake| wake.installation_id == "live",
        |wake| {
            starts.borrow_mut().push(wake.installation_id.clone());
            Start::Pending
        },
    );
    assert_eq!(starts.into_inner(), ["stopped"]);
    assert_eq!(deliver.len(), 1);
    assert_eq!(deliver[0].wake.id, "b");
    assert_eq!(records.len(), 2);
    assert!(records
        .iter()
        .all(|(_, settle)| *settle == Settle::Postponed(100 + START_WAIT_MS)));
}

#[test]
fn wakes_at_the_live_limit_wait_without_spending_attempts() {
    let starts = RefCell::new(0);
    let (deliver, records, _) = plan(
        vec![due("dormant", "a"), due("dormant", "b")],
        100,
        key,
        |_| false,
        |_| {
            *starts.borrow_mut() += 1;
            Start::AtLiveLimit
        },
    );
    assert_eq!(starts.into_inner(), 1);
    assert!(deliver.is_empty());
    assert!(records
        .iter()
        .all(|(_, settle)| *settle == Settle::Postponed(100 + START_WAIT_MS)));
}

#[tokio::test]
async fn both_delivery_pages_finish_before_a_blocked_eviction() {
    use std::sync::{Arc, Mutex};
    let served = Arc::new(Mutex::new(Vec::new()));
    let wake_served = served.clone();
    let inbox_served = served.clone();
    let (shutdown_started, mut shutdown_observed) = tokio::sync::mpsc::channel(1);
    let (release_shutdown, shutdown_gate) = tokio::sync::oneshot::channel();
    let mut shutdown_gate = Some(shutdown_gate);
    let pump = tokio::spawn(async move {
        deliver_before_eviction(
            async {
                wake_served.lock().unwrap().push("wake");
                (false, BTreeSet::from([("alice".into(), "dormant".into())]))
            },
            async {
                inbox_served.lock().unwrap().push("inbox");
                (false, BTreeSet::from([("alice".into(), "dormant".into())]))
            },
            move |_, _| {
                let started = shutdown_started.clone();
                let gate = shutdown_gate.take().expect("duplicate eviction");
                async move {
                    started.send(()).await.unwrap();
                    gate.await.unwrap();
                }
            },
        )
        .await;
    });
    tokio::time::timeout(Duration::from_secs(2), shutdown_observed.recv())
        .await
        .unwrap()
        .unwrap();
    // Shutdown is still blocked. Both live pages must already have run.
    assert_eq!(*served.lock().unwrap(), ["wake", "inbox"]);
    assert!(!pump.is_finished());
    release_shutdown.send(()).unwrap();
    pump.await.unwrap();
}

#[tokio::test]
async fn delivery_before_eviction_preserves_either_pages_backlog_request() {
    for (wakes, inbox) in [(false, false), (true, false), (false, true)] {
        let rerun = deliver_before_eviction(
            async { (wakes, BTreeSet::new()) },
            async { (inbox, BTreeSet::new()) },
            |_, _| async { panic!("no eviction requested") },
        )
        .await;
        assert_eq!(rerun, wakes || inbox);
    }
}

#[test]
fn eviction_requests_are_deduplicated_and_live_work_stays_deliverable() {
    let (deliver, records, at_live_limit) = plan(
        vec![
            due("dormant", "a"),
            due("live", "b"),
            due("dormant", "c"),
            due("busy", "d"),
        ],
        100,
        key,
        |wake| wake.installation_id == "live",
        |wake| {
            if wake.installation_id == "dormant" {
                Start::AtLiveLimit
            } else {
                Start::Pending
            }
        },
    );
    assert_eq!(
        at_live_limit,
        BTreeSet::from([("alice".into(), "dormant".into())])
    );
    assert_eq!(deliver.len(), 1);
    assert_eq!(deliver[0].wake.id, "b");
    assert_eq!(records.len(), 3);
    assert!(records
        .iter()
        .all(|(_, settle)| *settle == Settle::Postponed(100 + START_WAIT_MS)));
}

#[test]
fn after_an_idle_stop_every_due_wake_starts_its_app_on_time() {
    // The App's own wake and a tool-armed one plan alike: each stopped
    // worker starts on demand and its wake is delivered on the next pass,
    // spending no attempt. Only use differs once delivered.
    let own = due("own", "a");
    let mut armed = due("armed", "b");
    armed.counts_as_use = true;
    let starts = RefCell::new(Vec::new());
    let (deliver, records, _) = plan(
        vec![own, armed],
        100,
        key,
        |_| false,
        |wake| {
            starts.borrow_mut().push(wake.installation_id.clone());
            Start::Pending
        },
    );
    assert_eq!(starts.into_inner(), ["own", "armed"]);
    assert!(deliver.is_empty());
    assert!(records
        .iter()
        .all(|(_, settle)| *settle == Settle::Postponed(100 + START_WAIT_MS)));
}

#[test]
fn user_stopped_apps_keep_their_wakes_without_spending_attempts() {
    let (_, records, _) = plan(
        vec![due("stopped", "a")],
        100,
        key,
        |_| false,
        |_| Start::UserStopped,
    );
    assert_eq!(records[0].1, Settle::Postponed(100 + STOPPED_WAIT_MS));
}

#[test]
fn refused_starts_consume_bounded_attempts_instead_of_restarting() {
    let (deliver, records, _) = plan(
        vec![due("user-stopped", "a"), due("user-stopped", "b")],
        100,
        key,
        |_| false,
        |_| Start::Refused,
    );
    assert!(deliver.is_empty());
    assert_eq!(records.len(), 2);
    assert!(records.iter().all(|(_, settle)| *settle == Settle::Failed));
    assert!(matches!(
        wake_record(
            due("a", "w"),
            Settle::Failed,
            100,
            "the App could not start"
        ),
        AppWakeOperation::Failed { now_ms: 100, .. }
    ));
}

#[test]
fn only_a_full_page_that_delivered_asks_for_another_pass() {
    assert!(page_wants_rerun(PAGE, 1));
    assert!(page_wants_rerun(PAGE, PAGE));
    // Everything waited (a worker starting, an update held it): no spin.
    assert!(!page_wants_rerun(PAGE, 0));
    // A short page was the whole backlog.
    assert!(!page_wants_rerun(PAGE - 1, PAGE - 1));
    assert!(!page_wants_rerun(0, 0));
}

#[test]
fn work_interrupted_by_an_update_waits_without_spending_an_attempt() {
    assert_eq!(after_delivery(true, false, 10), Settle::Delivered);
    assert_eq!(
        after_delivery(false, true, 10),
        Settle::Postponed(10 + START_WAIT_MS)
    );
    assert_eq!(after_delivery(false, false, 10), Settle::Failed);
}
