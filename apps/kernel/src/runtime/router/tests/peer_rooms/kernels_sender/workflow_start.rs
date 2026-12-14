//! Row 845: an agent on machine A starts a workflow on machine B of the same owner and receives
//! its run id; refusals on B come back with B's reason; same-machine workflow starts stay
//! unchanged.
use super::*;

async fn create_runnable_workflow_on(k: &Kernel, alias: &str, endpoint_alias: &str) {
    let created = k
        .command(format!("workflow new {alias}"))
        .await
        .expect("workflow should be created");
    let workflow_id = created["response"]["workflow"]["id"]
        .as_str()
        .expect("workflow id")
        .to_string();
    let node_added = k
        .command(format!("workflow node add {workflow_id} {}", k.agent.id()))
        .await
        .expect("node should be added");
    let node_id = node_added["response"]["node"]["id"]
        .as_str()
        .expect("node id")
        .to_string();
    k.command(format!(
        "workflow endpoint new {workflow_id} {node_id} {endpoint_alias}"
    ))
    .await
    .expect("endpoint should be created");
}

#[test]
fn row845_agent_on_machine_a_starts_workflow_on_machine_b_and_gets_run_id() {
    run_peer_test("row845-cross-machine-start", || async {
        let a = kernel("kernel-a", AgentPermissionLevel::Yolo, true);
        let b = kernel("kernel-b", AgentPermissionLevel::Yolo, true);
        link(&b);
        create_runnable_workflow_on(&b, "deploy", "default").await;

        let started = a
            .command(format!(
                "workflow run deploy default \"ship release\" --room {} --kernel {}",
                b.room, b.id
            ))
            .await
            .expect("agent on A should start workflow on B");
        let run_id = started["response"]["workflow_run_id"]
            .as_str()
            .expect("workflow_run_id returned to caller")
            .to_string();
        assert!(!run_id.is_empty(), "{started:?}");
        assert_eq!(started["response"]["kernel"], b.id);
        assert_eq!(started["response"]["duplicate"], false);

        // Verify the run actually exists on machine B.
        let listed = b
            .command("workflow runs deploy".into())
            .await
            .expect("workflow runs on B");
        let runs = listed["response"]["workflow_runs"]
            .as_array()
            .expect("workflow_runs array");
        assert!(
            runs.iter().any(|run| run["id"].as_str() == Some(&run_id)),
            "run {run_id} must exist on B: {runs:?}"
        );

        // Retrying the exact same call within the same turn is idempotent (lands once on B).
        let retry = a
            .command(format!(
                "workflow run deploy default \"ship release\" --room {} --kernel {}",
                b.room, b.id
            ))
            .await
            .expect("idempotent retry should return original run id");
        assert_eq!(
            retry["response"]["workflow_run_id"].as_str(),
            Some(run_id.as_str())
        );
        assert_eq!(retry["response"]["duplicate"], true);

        // Also works when addressing B by machine name (`--machine`).
        let via_machine = a
            .command(format!(
                "workflow run deploy default \"ship release 2\" --room {} --machine {}",
                b.room, b.name
            ))
            .await
            .expect("agent on A should start workflow on B via --machine");
        let run_id_2 = via_machine["response"]["workflow_run_id"]
            .as_str()
            .expect("second workflow_run_id");
        assert_ne!(run_id_2, run_id);
        assert_eq!(via_machine["response"]["duplicate"], false);
        peer_agent_link_for_tests::unregister(&b.id);
    });
}

#[test]
fn row845_refusal_on_machine_b_returns_b_reason() {
    run_peer_test("row845-cross-machine-refusal", || async {
        let a = kernel("kernel-a", AgentPermissionLevel::Yolo, true);
        let b = kernel("kernel-b", AgentPermissionLevel::Yolo, true);
        link(&b);
        create_runnable_workflow_on(&b, "deploy", "default").await;

        let missing_workflow = a
            .command(format!(
                "workflow run missing-flow default \"go\" --room {} --kernel {}",
                b.room, b.id
            ))
            .await
            .expect_err("unknown workflow on B must be refused");
        assert!(
            missing_workflow.contains("workflow_start_refused")
                && missing_workflow.contains("missing-flow"),
            "refusal must include B's exact reason: {missing_workflow}"
        );

        let missing_endpoint = a
            .command(format!(
                "workflow run deploy missing-endpoint \"go\" --room {} --kernel {}",
                b.room, b.id
            ))
            .await
            .expect_err("unknown endpoint on B must be refused");
        assert!(
            missing_endpoint.contains("workflow_start_refused")
                && missing_endpoint.contains("missing-endpoint"),
            "refusal must include B's exact endpoint reason: {missing_endpoint}"
        );

        let missing_room = a
            .command(format!(
                "workflow run deploy default \"go\" --room no-such-room --kernel {}",
                b.id
            ))
            .await
            .expect_err("unknown room on B must be refused");
        assert!(
            missing_room.contains("room_unavailable"),
            "unknown room must return room_unavailable: {missing_room}"
        );

        let missing_room_flag = a
            .command(format!(
                "workflow run deploy default \"go\" --kernel {}",
                b.id
            ))
            .await
            .expect_err("--kernel without --room must fail with usage");
        assert!(
            missing_room_flag.contains("usage: workflow run"),
            "{missing_room_flag}"
        );
        peer_agent_link_for_tests::unregister(&b.id);
    });
}

#[test]
fn row845_same_machine_workflow_start_unchanged() {
    run_peer_test("row845-same-machine-unchanged", || async {
        let b = kernel("kernel-b", AgentPermissionLevel::Yolo, true);
        create_runnable_workflow_on(&b, "deploy", "default").await;

        // Plain same-room start (no --room / --kernel flags) stays on the original path.
        let local = b
            .command("workflow run deploy default \"local run\"".into())
            .await
            .expect("plain same-room workflow run must succeed");
        let local_run_id = local["response"]["workflow_run"]["id"]
            .as_str()
            .or_else(|| local["response"]["workflow_run_id"].as_str())
            .expect("local run id");
        assert!(!local_run_id.is_empty(), "{local:?}");

        // Explicit --room naming self kernel also runs locally on the same machine.
        let self_placed = b
            .command(format!(
                "workflow run deploy default \"self placed\" --room {} --kernel {}",
                b.room, b.id
            ))
            .await
            .expect("self-kernel placed workflow run must succeed locally");
        let self_run_id = self_placed["response"]["workflow_run"]["id"]
            .as_str()
            .or_else(|| self_placed["response"]["workflow_run_id"].as_str())
            .expect("self placed run id");
        assert!(
            !self_run_id.is_empty() && self_run_id != local_run_id,
            "{self_placed:?}"
        );

        // Same-machine cross-room `--room <other_room>` also works for another room of the same owner.
        let other_room = {
            let mut app = b.app.lock().await;
            create_room(&mut app, "kernel-b-other-room", Some(OWNER))
        };
        let other_agent = {
            let mut app = b.app.lock().await;
            owned_agent(
                &mut app,
                &other_room,
                "other-worker",
                OWNER,
                AgentPermissionLevel::Yolo,
            )
        };
        let (other_token, _other_prompt) = {
            let mut app = b.app.lock().await;
            running_turn(&mut app, &other_room, other_agent.id())
        };
        let cross_room_local = b
            .router
            .dispatch_meta_run_command(
                &other_token,
                serde_json::json!({
                    "command": format!(
                        "workflow run deploy default \"cross room local\" --room {}",
                        b.room
                    ),
                }),
            )
            .await
            .expect("same-machine cross-room workflow run should return a tool result");
        assert!(
            cross_room_local.ok,
            "same-machine cross-room workflow run must succeed: {:?}",
            cross_room_local.payload
        );
        let cross_room_run_id = cross_room_local.payload["response"]["workflow_run"]["id"]
            .as_str()
            .or_else(|| cross_room_local.payload["response"]["workflow_run_id"].as_str())
            .expect("cross-room run id");
        assert!(
            !cross_room_run_id.is_empty()
                && cross_room_run_id != local_run_id
                && cross_room_run_id != self_run_id,
            "{:?}",
            cross_room_local.payload
        );
    });
}

#[test]
fn row845_retry_recovers_original_run_when_peer_answer_record_is_missing() {
    run_peer_test("row845-crash-recovery-missing-answer", || async {
        let a = kernel("kernel-a", AgentPermissionLevel::Yolo, true);
        let b = kernel("kernel-b", AgentPermissionLevel::Yolo, true);
        link(&b);
        create_runnable_workflow_on(&b, "deploy", "default").await;

        let command = format!(
            "workflow run deploy default \"ship once\" --room {} --kernel {}",
            b.room, b.id
        );
        let started = a
            .command(command.clone())
            .await
            .expect("initial cross-machine start should succeed");
        let run_id = started["response"]["workflow_run_id"]
            .as_str()
            .expect("workflow_run_id")
            .to_string();
        assert_eq!(started["response"]["duplicate"], false);

        // Simulate a crash after workflow admission committed and before
        // `remember_peer_agent_request_answer` persisted `peer_agent_requests`.
        let deleted = b
            .router
            .runtime_state()
            .durable_state_store()
            .delete_all_peer_agent_request_answers_for_kernel_for_tests(&a.id)
            .expect("clearing peer_agent_requests succeeds");
        assert!(deleted >= 1, "expected saved answer row to be removed");

        // Retry the exact same request from A: B must recover the original run
        // from its admission-atomic provenance instead of starting a second run.
        let recovered = a
            .command(command)
            .await
            .expect("retry after missing peer answer must recover original run");
        assert_eq!(
            recovered["response"]["workflow_run_id"].as_str(),
            Some(run_id.as_str()),
            "{recovered:?}"
        );
        assert_eq!(recovered["response"]["duplicate"], true, "{recovered:?}");

        let listed = b
            .command("workflow runs deploy".into())
            .await
            .expect("workflow runs on B");
        let runs = listed["response"]["workflow_runs"]
            .as_array()
            .expect("workflow_runs array");
        assert_eq!(
            runs.len(),
            1,
            "recovery retry must not start a second workflow run: {runs:?}"
        );
        assert_eq!(runs[0]["id"].as_str(), Some(run_id.as_str()));
        peer_agent_link_for_tests::unregister(&b.id);
    });
}

#[test]
fn row845_gated_retry_recovers_original_entry_when_peer_answer_record_is_missing() {
    run_peer_test("row845-gated-crash-recovery-missing-answer", || async {
        use crate::durable_state::workflow_gate::{Operation, Outcome};
        use chariox_app_runtime::workflow_gate as gate;

        let a = kernel("kernel-a", AgentPermissionLevel::Yolo, true);
        let b = kernel("kernel-b", AgentPermissionLevel::Yolo, true);
        link(&b);
        create_runnable_workflow_on(&b, "gated", "default").await;

        let component = b"row845-gated-peer-recovery-component";
        let digest = gate::sha256(component);
        let (workflow_id, endpoint_owner) = {
            let session = b
                .router
                .runtime_state()
                .session_snapshot(&b.room)
                .await
                .expect("B session snapshot");
            let wf = session
                .workflows()
                .iter()
                .find(|w| w.alias() == Some("gated"))
                .expect("gated workflow");
            let ep = wf.endpoints().first().expect("default endpoint");
            (wf.id().to_string(), ep.owner_user_id().to_string())
        };
        assert_ne!(
            endpoint_owner, b.id,
            "endpoint owner must differ from kernel id so metadata namespace mismatch is caught"
        );
        assert!(matches!(
            b.router
                .runtime_state()
                .durable_state_store()
                .gate(Operation::Put {
                    owner: endpoint_owner,
                    digest: digest.clone(),
                    component: component.to_vec(),
                })
                .expect("put gate component"),
            Outcome::Unit
        ));
        let gated_session = {
            let app = b.app.lock().await;
            let mut sessions = app.sessions_mut();
            let mut session = sessions.get_session(&b.room).expect("get B session");
            session
                .workflow_mut(&workflow_id)
                .expect("gated workflow mut")
                .set_gate(Some(gate::Definition {
                    abi: gate::ABI.into(),
                    module_sha256: digest,
                    config: Default::default(),
                    config_sha256: gate::sha256(b"{}"),
                }));
            sessions.restore_session(session)
        };
        b.router
            .runtime_state()
            .durable_state_store()
            .persist_workflow_runtime_transition(&gated_session, "row845_gated_setup")
            .expect("persist gated workflow");

        let command = format!(
            "workflow run gated default \"ship gated once\" --room {} --kernel {}",
            b.room, b.id
        );
        let started = a
            .command(command.clone())
            .await
            .expect("initial gated cross-machine start should succeed");
        let entry_id = started["response"]["workflow_run_id"]
            .as_str()
            .expect("gate entry_id")
            .to_string();
        assert!(!entry_id.is_empty(), "{started:?}");
        assert_eq!(started["response"]["disposition"], "entry_accepted");
        assert_eq!(started["response"]["duplicate"], false);

        // Simulate crash after gate admission committed and before `peer_agent_requests` saved.
        let deleted = b
            .router
            .runtime_state()
            .durable_state_store()
            .delete_all_peer_agent_request_answers_for_kernel_for_tests(&a.id)
            .expect("clearing peer_agent_requests succeeds");
        assert!(deleted >= 1, "expected saved answer row to be removed");

        // Remove the gate before retrying: if recovery misses the GateEntry
        // provenance record, retry would fall through and enqueue a new run.
        let ungated_session = {
            let app = b.app.lock().await;
            let mut sessions = app.sessions_mut();
            let mut session = sessions.get_session(&b.room).expect("get B session");
            session
                .workflow_mut(&workflow_id)
                .expect("gated workflow mut")
                .set_gate(None);
            sessions.restore_session(session)
        };
        b.router
            .runtime_state()
            .durable_state_store()
            .persist_workflow_runtime_transition(&ungated_session, "row845_gate_removed")
            .expect("persist gate removal");

        let recovered = a
            .command(command)
            .await
            .expect("gated retry after missing peer answer must recover original entry");
        assert_eq!(
            recovered["response"]["workflow_run_id"].as_str(),
            Some(entry_id.as_str()),
            "{recovered:?}"
        );
        assert_eq!(
            recovered["response"]["disposition"], "entry_accepted",
            "{recovered:?}"
        );
        assert_eq!(recovered["response"]["duplicate"], true, "{recovered:?}");

        let listed = b
            .command("workflow runs gated".into())
            .await
            .expect("workflow runs on B");
        let runs = listed["response"]["workflow_runs"]
            .as_array()
            .expect("workflow_runs array");
        assert!(
            runs.is_empty(),
            "gated recovery retry must not start a non-gated workflow run: {runs:?}"
        );
        peer_agent_link_for_tests::unregister(&b.id);
    });
}
