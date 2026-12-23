// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::app::RemoteLeaseRuntime;
use std::time::Duration;

/// What one drain of the home gets: the answer in it, and whether the turn is over.
async fn drain(app: &Mutex<DaemonApp>, leased_agent_id: &str, run: &str) -> (String, bool) {
    let mut app = app.lock().await;
    match RemoteLeaseRuntime::new(&mut app)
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_1850_a_turn_does_not_end_while_its_answer_is_being_stored() {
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
    let (run, _) = RemoteLeaseRuntime::new(&mut app)
        .submit_leased_prompt(&leased.id, "say it", Vec::new())
        .expect("leased prompt");
    app.pty_mut()
        .write_input(&run, b"the answer\n")
        .expect("the program answers");
    let app = Arc::new(Mutex::new(app));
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
    assert_eq!(
        drain(&app, &leased.id, &run).await,
        (String::new(), false),
        "the turn is not over before its answer is stored"
    );

    drop(busy);
    disk.join().unwrap();
    tokio::time::timeout(Duration::from_secs(10), pump)
        .await
        .expect("the answer is stored")
        .unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(10), async {
        let mut answer = String::new();
        loop {
            let (text, over) = drain(&app, &leased.id, &run).await;
            answer.push_str(&text);
            if over {
                return answer;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the turn ends");
    assert!(
        answer.contains("the answer"),
        "the home has the answer before the end of its turn: {answer:?}"
    );
    let _ = app.lock().await.pty_mut().remove_process_retrying(&run);
}
