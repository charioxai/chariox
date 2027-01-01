// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::app::RemoteLeaseRuntime;
use std::time::Duration;

/// What one drain of the home gets: the answer in it, and whether the turn is over.
async fn drain(app: Arc<Mutex<DaemonApp>>, leased_agent_id: String, run: String) -> (String, bool) {
    drain_locked(&mut *app.lock().await, &leased_agent_id, &run)
}

fn drain_locked(app: &mut DaemonApp, leased_agent_id: &str, run: &str) -> (String, bool) {
    match RemoteLeaseRuntime::new(app)
        .drain_leased_runtime_projection(leased_agent_id, run, true)
        .expect("the worker answers the home")
    {
        Some((
            _,
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                output_chunks,
                completions,
                ..
            },
        )) => (
            output_chunks
                .iter()
                .map(|chunk| String::from_utf8_lossy(&chunk.bytes).into_owned())
                .collect(),
            !completions.is_empty(),
        ),
        _ => (String::new(), false),
    }
}

/// A turn of the home whose program has answered. Nothing has read the answer yet.
fn answered_turn() -> (DaemonApp, crate::execution_lease::LeasedAgent, String) {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap");
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease("home-kernel", "home-room", "home-agent", false, "home-user")
        .expect("execution lease");
    let leased = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            Some("terminal-echo-a".into()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .expect("leased agent");
    // The home hears of the end by its own turn, whoever on the worker ends it.
    RemoteLeaseRuntime::new(&mut app)
        .begin_leased_prompt_receipt(&leased.id, "home-turn")
        .expect("the worker takes the home's turn");
    let (run, _) = RemoteLeaseRuntime::new(&mut app)
        .submit_leased_prompt_with_workflow_context(
            &leased.id,
            "say it",
            Vec::new(),
            None,
            Some(crate::transport::relay_peer::RemoteGitTurnContext {
                home_session_id: "home-room".into(),
                home_agent_id: "home-agent".into(),
                home_prompt_id: "home-turn".into(),
                home_turn_id: "home-turn".into(),
                source_attachment_id: None,
                workspace_live_sync_mode: None,
                for_a_guest: None,
                prompt_origin: None,
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                prompt_summary: "say it".into(),
            }),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
        )
        .expect("leased prompt");
    app.pty_mut()
        .write_input(&run, b"the answer\n")
        .expect("the program answers");
    (app, leased, run)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_1850_a_turn_does_not_end_while_its_answer_is_being_stored() {
    let (app, leased, run) = answered_turn();
    let app = Arc::new(Mutex::new(app));
    let _cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.clone(),
    };
    let runtime = owned_runtime_state(&app).await;

    // A busy disk: whatever is stored now waits.
    let append_lock = Arc::clone(&runtime.owned.transcript_history_append_lock);
    let (busy, release) = std::sync::mpsc::channel::<()>();
    let (held, is_held) = tokio::sync::oneshot::channel();
    let disk = std::thread::spawn(move || {
        let _busy = append_lock.lock().unwrap();
        held.send(()).unwrap();
        let _ = release.recv();
    });
    is_held.await.unwrap();
    let pump = tokio::spawn({
        let (runtime, leased, run) = (runtime.clone(), leased.clone(), run.clone());
        async move {
            let mut stored = String::new();
            while !stored.contains("the answer") {
                let records = runtime
                    .pump_owned_provider_output(
                        &leased.backing_session_id,
                        &run,
                        vec![leased.backing_attachment_id.clone()],
                        false,
                    )
                    .await
                    .expect("the worker reads its program");
                stored.extend(
                    records
                        .iter()
                        .map(|record| String::from_utf8_lossy(&record.bytes).into_owned()),
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !runtime.owned.prompt_has_response_content(&run) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the worker takes the answer from its program");

    // Longer than the silence that ends such a turn.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let ask = || tokio::spawn(drain(Arc::clone(&app), leased.id.clone(), run.clone()));
    let mut asked = ask();
    // Home hears at once that the turn is still open. A turn that ended now would store something
    // too, so its end would only arrive once the disk is free again.
    let mut heard = tokio::time::timeout(Duration::from_millis(500), &mut asked)
        .await
        .ok();
    drop(busy);
    disk.join().unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(10), async {
        let mut answer = String::new();
        loop {
            let (text, over) = match heard.take() {
                Some(heard) => heard,
                None => asked.await,
            }
            .unwrap();
            answer.push_str(&text);
            if over {
                return answer;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            asked = ask();
        }
    })
    .await
    .expect("the turn ends");
    assert!(
        answer.contains("the answer"),
        "the turn is over, but home does not have its answer: {answer:?}"
    );
    tokio::time::timeout(Duration::from_secs(10), pump)
        .await
        .expect("the answer is stored")
        .unwrap();
}

/// The worker is held up right after it took the answer from its program, and the home asks
/// meanwhile. A turn that ended then would leave the answer without a turn, and it would be
/// thrown away.
#[tokio::test]
async fn an_answer_taken_before_the_silence_ends_its_turn_is_not_lost() {
    let (app, leased, run) = answered_turn();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // All of the answer is there before the first look.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let asked_meanwhile = Arc::new(std::sync::Mutex::new(None));
    super::super::provider_output_runtime::AFTER_PTY_OUTPUT_TAKEN.with(|hook| {
        let (app, leased, run) = (Arc::clone(&app), leased.id.clone(), run.clone());
        let asked_meanwhile = Arc::clone(&asked_meanwhile);
        *hook.borrow_mut() = Some(Box::new(move || {
            // Longer than the silence that ends such a turn.
            std::thread::sleep(Duration::from_millis(200));
            let mut app = app
                .try_lock()
                .expect("the worker stores output without the app");
            *asked_meanwhile.lock().unwrap() = Some(drain_locked(&mut app, &leased, &run).1);
        }));
    });

    let answer = tokio::time::timeout(Duration::from_secs(10), async {
        let mut answer = String::new();
        loop {
            runtime
                .pump_owned_provider_output(
                    &leased.backing_session_id,
                    &run,
                    vec![leased.backing_attachment_id.clone()],
                    false,
                )
                .await
                .expect("the worker reads its program");
            let Some(over_meanwhile) = *asked_meanwhile.lock().unwrap() else {
                tokio::time::sleep(Duration::from_millis(5)).await;
                continue;
            };
            let (text, over) = drain(Arc::clone(&app), leased.id.clone(), run.clone()).await;
            answer.push_str(&text);
            if over || over_meanwhile {
                return answer;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the turn ends");
    assert!(
        answer.contains("the answer"),
        "the turn is over and its answer is lost: {answer:?}"
    );
    let _ = app.lock().await.pty_mut().remove_process_retrying(&run);
}
