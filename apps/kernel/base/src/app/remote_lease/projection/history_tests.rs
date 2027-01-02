// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{app::DaemonApp, config::DaemonConfig};

#[test]
fn leased_projection_compacts_finalized_output_keys_and_survives_store_restart() {
    let (mut app, leased) = worker_lease();
    for index in 0..200 {
        let merge_key = format!("message-{index}");
        app.terminal_mut().fan_out_output(
            &leased.backing_session_id,
            "run",
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some(merge_key.clone()),
            vec![leased.backing_attachment_id.clone()],
            b"streamed output",
        );
        let first = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased.id, "run", false)
            .unwrap()
            .unwrap();
        let RelayPeerEvent::LeasedRuntimeProjection { output_chunks, .. } = first.1;
        assert_eq!(output_chunks.len(), 1);
        app.append_history_entry(
            &leased.backing_session_id,
            crate::history::SessionHistoryEntry::provider_output(
                &leased.backing_session_id,
                "run",
                Some(&leased.backing_agent_id),
                TerminalOutputKind::ProviderOutput,
                Some(merge_key),
                "streamed output".to_string(),
            ),
        );
        assert!(RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased.id, "run", false)
            .unwrap()
            .is_none());
        assert!(RemoteLeaseRuntime::new(&mut app)
            .leased_agent_snapshot_for_test(&leased.id)
            .unwrap()
            .projected_output_history_keys
            .is_empty());
    }
    // Reopen the worker's durable store, retaining only normal lease identity.
    let path = app.operational_history_store().path().to_path_buf();
    app.operational_history = crate::history::OperationalHistoryStore::open(path).unwrap();
    assert!(RemoteLeaseRuntime::new(&mut app)
        .drain_leased_runtime_projection(&leased.id, "run", false)
        .unwrap()
        .is_none());
    // A duplicated finalized transcript must also remain suppressed after reopen.
    app.append_history_entry(
        &leased.backing_session_id,
        crate::history::SessionHistoryEntry::provider_output(
            &leased.backing_session_id,
            "run",
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("message-0".into()),
            "streamed output".to_string(),
        ),
    );
    assert!(RemoteLeaseRuntime::new(&mut app)
        .drain_leased_runtime_projection(&leased.id, "run", false)
        .unwrap()
        .is_none());
    RemoteLeaseRuntime::new(&mut app)
        .destroy_leased_agent(&leased.id)
        .unwrap();
}

#[test]
fn leased_projection_compacts_cumulative_tool_snapshots_across_restart() {
    let (mut app, leased) = worker_lease();
    let mut output = String::new();
    let mut first_snapshot = None;
    let mut last_snapshot = None;
    for index in 0..1000 {
        output.push_str(&format!("line-{index}\n"));
        let bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "id": "tool", "status": "running", "output": output,
        }))
        .unwrap();
        let record = crate::app::provider_output_fanout::ProviderOutputFanout::new(&app)
            .fan_out_for_agent(
                &leased.backing_session_id,
                "run",
                Some(&leased.backing_agent_id),
                TerminalOutputKind::ProviderTool,
                Some("tool".into()),
                vec![leased.backing_attachment_id.clone()],
                &bytes,
            );
        if index == 1 {
            first_snapshot = Some(record.bytes.clone());
        }
        last_snapshot = Some(record.bytes);
        let projection = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased.id, "run", false)
            .unwrap()
            .unwrap();
        let RelayPeerEvent::LeasedRuntimeProjection { output_chunks, .. } = projection.1;
        assert_eq!(
            output_chunks.len(),
            1,
            "each changed tool update must project"
        );
        assert_eq!(
            app.operational_history_store()
                .pending_leased_projection_counts(),
            (0, 0)
        );
    }
    let path = app.operational_history_store().path().to_path_buf();
    app.operational_history = crate::history::OperationalHistoryStore::open(path).unwrap();
    // A replay of the latest snapshot is a duplicate. A newly delivered shorter
    // snapshot can be a provider reset, and its immediate replay is a duplicate.
    for (duplicate, projects) in [
        (last_snapshot.unwrap(), false),
        (first_snapshot.as_ref().unwrap().clone(), true),
        (first_snapshot.unwrap(), false),
    ] {
        app.terminal_mut().fan_out_output(
            &leased.backing_session_id,
            "run",
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderTool,
            Some("tool".into()),
            vec![leased.backing_attachment_id.clone()],
            &duplicate,
        );
        let projection = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased.id, "run", false)
            .unwrap();
        assert_eq!(projection.is_some(), projects);
        if let Some((_, RelayPeerEvent::LeasedRuntimeProjection { output_chunks, .. })) = projection
        {
            assert_eq!(output_chunks.len(), 1);
            assert_eq!(output_chunks[0].bytes, duplicate);
        }
    }
    assert_eq!(
        app.operational_history_store()
            .pending_leased_projection_counts(),
        (0, 0)
    );
    RemoteLeaseRuntime::new(&mut app)
        .destroy_leased_agent(&leased.id)
        .unwrap();
}

pub fn worker_lease() -> (DaemonApp, LeasedAgent) {
    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease("home", "session", "agent", false, "user")
        .unwrap();
    let leased = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    (app, leased)
}

/// Stores one piece of an answer and returns the sequence of its row. The live record of the
/// row follows on its own: `send_live`.
fn store_answer(app: &DaemonApp, leased: &LeasedAgent, text: &str) -> u64 {
    app.operational_history_store()
        .append_transcript(
            &crate::history::SessionHistoryEntry::provider_output(
                &leased.backing_session_id,
                "run",
                Some(&leased.backing_agent_id),
                TerminalOutputKind::ProviderOutput,
                None,
                text.to_string(),
            ),
            crate::history::HistoryEventTurnContext::default(),
        )
        .unwrap()
        .sequence
}

fn send_live(app: &mut DaemonApp, leased: &LeasedAgent, sequence: u64, text: &str) {
    app.terminal_mut()
        .fan_out_outputs(vec![crate::terminal::TerminalOutputAppend {
            session_id: leased.backing_session_id.clone(),
            provider_run_id: "run".into(),
            agent_id: Some(leased.backing_agent_id.clone()),
            prompt_id: None,
            prompt_origin: None,
            source_attachment_id: None,
            kind: TerminalOutputKind::ProviderOutput,
            merge_key: None,
            sequence: Some(sequence),
            recipient_attachment_ids: vec![leased.backing_attachment_id.clone()].into(),
            bytes: text.as_bytes().to_vec(),
            replaces: false,
            continues_replacement: false,
        }]);
}

fn answer_sent_home(app: &mut DaemonApp, leased: &LeasedAgent) -> String {
    RemoteLeaseRuntime::new(app)
        .drain_leased_runtime_projection(&leased.id, "run", false)
        .unwrap()
        .map(|(_, event)| {
            let RelayPeerEvent::LeasedRuntimeProjection { output_chunks, .. } = event;
            output_chunks
                .iter()
                .map(|chunk| String::from_utf8_lossy(&chunk.bytes).into_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn row_1850_an_answer_sent_from_history_is_not_sent_again_live() {
    let (mut app, leased) = worker_lease();
    // The home asks between the two: the row is stored, its live record is not out yet.
    let row = store_answer(&app, &leased, "the answer");
    assert_eq!(answer_sent_home(&mut app, &leased), "the answer");
    send_live(&mut app, &leased, row, "the answer");
    assert_eq!(answer_sent_home(&mut app, &leased), "");
    // The same words again are a new row, and new text.
    let row = store_answer(&app, &leased, "the answer");
    send_live(&mut app, &leased, row, "the answer");
    assert_eq!(answer_sent_home(&mut app, &leased), "the answer");
    assert_eq!(answer_sent_home(&mut app, &leased), "");
}

#[test]
fn row_1850_a_live_record_of_several_rows_loses_only_the_row_sent_from_history() {
    let (mut app, leased) = worker_lease();
    let first = store_answer(&app, &leased, "ha");
    assert_eq!(answer_sent_home(&mut app, &leased), "ha");
    let second = store_answer(&app, &leased, "ha");
    let third = store_answer(&app, &leased, "!");
    assert_eq!(second, first + 1);
    // Rows in succession go out as one live record.
    send_live(&mut app, &leased, first, "ha");
    send_live(&mut app, &leased, second, "ha");
    send_live(&mut app, &leased, third, "!");
    assert_eq!(answer_sent_home(&mut app, &leased), "ha!");
    assert_eq!(answer_sent_home(&mut app, &leased), "");
}

#[test]
fn leased_projection_separates_json_tool_identities_without_merge_keys() {
    let (mut app, leased) = worker_lease();
    let mut deltas = Vec::new();
    for (field, id, length) in [
        ("id", "x", 4000),
        ("call_id", "y", 5),
        ("id", "x", 4001),
        ("call_id", "y", 6),
    ] {
        let bytes = serde_json::to_vec(
            &serde_json::json!({field: id, "status": "running", "output": "a".repeat(length)}),
        )
        .unwrap();
        let record = crate::app::provider_output_fanout::ProviderOutputFanout::new(&app)
            .fan_out_for_agent(
                &leased.backing_session_id,
                "run",
                Some(&leased.backing_agent_id),
                TerminalOutputKind::ProviderTool,
                None,
                vec![leased.backing_attachment_id.clone()],
                &bytes,
            );
        let projection = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased.id, "run", false)
            .unwrap()
            .unwrap();
        let RelayPeerEvent::LeasedRuntimeProjection { output_chunks, .. } = projection.1;
        assert_eq!(
            output_chunks.len(),
            1,
            "independent tools must not share offsets"
        );
        if length == 4001 || length == 6 {
            deltas.push(record.bytes);
        }
        assert_eq!(
            app.operational_history_store()
                .pending_leased_projection_counts(),
            (0, 0)
        );
    }
    let path = app.operational_history_store().path().to_path_buf();
    app.operational_history = crate::history::OperationalHistoryStore::open(path).unwrap();
    for duplicate in deltas {
        app.terminal_mut().fan_out_output(
            &leased.backing_session_id,
            "run",
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderTool,
            None,
            vec![leased.backing_attachment_id.clone()],
            &duplicate,
        );
        assert!(RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased.id, "run", false)
            .unwrap()
            .is_none());
    }
    RemoteLeaseRuntime::new(&mut app)
        .destroy_leased_agent(&leased.id)
        .unwrap();
}

// MP-08 / MP-10 / MP-11: reused worker snapshots must not donate counters to a rejection.
#[test]
fn mp08_mp10_mp11_leased_reused_run_preserves_unmeasured_rejection() {
    let worktree = crate::test_support::TestWorktree::new("mp08-leased-reused-usage");
    let mut home = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut home)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut home)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client",
            crate::attachment::ClientCapabilityLevel::InteractiveStructured,
        ))
        .unwrap();
    let mut config = DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let lease = RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease("home", session.id(), agent.id(), false, "user")
        .unwrap();
    let leased = RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let bind_home_worker = |home: &DaemonApp, run_id: Option<&str>| {
        home.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel".into(),
                    worker_machine_id: "worker-machine".into(),
                    execution_lease_id: lease.id.clone(),
                    leased_agent_id: leased.id.clone(),
                    active_worker_provider_run_id: run_id.map(str::to_string),
                    worker_worktree_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                },
            )
            .unwrap();
    };
    bind_home_worker(&home, None);
    let measured = crate::usage_accounting::codex_usage(&serde_json::json!({
        "inputTokens": 30, "cachedInputTokens": 10, "outputTokens": 7
    }))
    .unwrap();
    let mut first_run = None;
    for (instruction, counters) in [
        ("measured first turn", Some(measured)),
        ("unmeasured rejection", None),
    ] {
        let (outcome, _) = crate::app::KernelAgentService::new(&mut home)
            .submit_prompt_holding_dispatch(
                session.id(),
                attachment.id(),
                Some(agent.id()),
                instruction,
                "",
                crate::session::PromptOrigin::Chariox,
                Vec::new(),
                Default::default(),
                None,
                false,
            )
            .unwrap();
        let PromptSubmissionOutcome::Started {
            prompt: home_prompt_item,
        } = outcome
        else {
            panic!("home prompt starts")
        };
        let home_prompt = home_prompt_item.id();
        RemoteLeaseRuntime::new(&mut app)
            .begin_leased_prompt_receipt(&leased.id, home_prompt)
            .unwrap();
        let context = crate::transport::relay_peer::RemoteGitTurnContext {
            home_session_id: session.id().into(),
            home_agent_id: agent.id().into(),
            home_prompt_id: home_prompt.into(),
            home_turn_id: home_prompt.into(),
            source_attachment_id: None,
            workspace_live_sync_mode: None,
            for_a_guest: None,
            prompt_origin: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            prompt_summary: home_prompt.into(),
        };
        let (run_id, outcome) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt_with_workflow_context(
                &leased.id,
                home_prompt,
                Vec::new(),
                None,
                Some(context),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
            )
            .unwrap();
        let PromptSubmissionOutcome::Started { .. } = outcome else {
            panic!("prompt starts")
        };
        if let Some(first) = first_run.as_ref() {
            assert_eq!(&run_id, first, "worker run must be reused");
        } else {
            first_run = Some(run_id.clone());
        }
        RemoteLeaseRuntime::new(&mut app)
            .update_leased_prompt_receipt(
                &leased.id,
                home_prompt,
                crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted,
                Some(&run_id),
            )
            .unwrap();
        let batch = crate::provider::ProviderPromptSignalBatch {
            resolved_usage: counters.map(|u| crate::provider::ProviderRunTokenUsage {
                accounting: Some(u),
                turn_accounting: Some(u),
                ..Default::default()
            }),
            terminal_failure: counters.is_none().then(|| "turn/start rejected".into()),
            prompt_completed: true,
            ..Default::default()
        };
        crate::app::provider_output::ProviderOutputPump::new(&mut app)
            .apply_structured_output_metadata_for_tests(&leased.backing_session_id, &run_id, batch)
            .unwrap();
        // Reopen receipts to prove the home/worker prompt mapping is durable.
        app.worker_prompt_receipts =
            crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptStore::restore(
                app.durable_state.clone(),
            )
            .unwrap();
        assert_eq!(
            app.providers
                .get_run(&run_id)
                .unwrap()
                .usage()
                .turn_accounting,
            Some(measured),
            "rejection leaves the old provider snapshot cached"
        );
        RemoteLeaseRuntime::new(&mut app)
            .complete_leased_prompt(&leased.id, home_prompt, &run_id)
            .unwrap();
        let (_, event) = RemoteLeaseRuntime::new(&mut app)
            .drain_leased_runtime_projection(&leased.id, &run_id, false)
            .unwrap()
            .expect("completed turn projects");
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run,
            completions,
            ..
        } = &event;
        assert!(completions
            .iter()
            .any(|c| c.home_prompt_id.as_deref() == Some(home_prompt)));
        let usage = provider_run.as_ref().unwrap().usage();
        assert_eq!(
            usage.turn_accounting, counters,
            "accounting belongs to the completed worker prompt"
        );
        assert_eq!(
            usage.accounting, counters,
            "unmeasured rejection has no current counters"
        );
        bind_home_worker(&home, Some(&run_id));
        RemoteLeaseRuntime::new(&mut home)
            .project_remote_runtime_projection(
                crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
                event,
            )
            .unwrap();
        let report =
            crate::usage_accounting::report::load(&home.operational_history, session.id()).unwrap();
        let projected_run_id =
            crate::provider::projected_leased_provider_run_id(&leased.id, &run_id);
        let turn = report
            .turns
            .iter()
            .find(|t| t.prompt_id == home_prompt && t.provider_run_id == projected_run_id)
            .expect("home accounting persisted");
        assert!(turn.completed);
        assert_eq!(turn.usage, counters);
        assert_eq!(turn.provider_counters, counters);
        assert_eq!(
            report
                .turns
                .iter()
                .filter(|t| t.provider_run_id == projected_run_id && t.usage == Some(measured))
                .count(),
            1,
            "only the first turn is measured"
        );
    }
    settle_exact_leased_fixture_cleanup(
        &mut app,
        &leased,
        first_run
            .as_deref()
            .expect("the measured turn launched its worker run"),
    );
}

#[test]
fn mp08_mp10_mp11_replay_accepted_receipt_binds_worker_prompt_usage() {
    let (mut app, leased) = worker_lease();
    let home_prompt = "home-prompt-replayed";
    let context = crate::transport::relay_peer::RemoteGitTurnContext {
        home_session_id: "session".into(),
        home_agent_id: "agent".into(),
        home_prompt_id: home_prompt.into(),
        home_turn_id: home_prompt.into(),
        source_attachment_id: None,
        workspace_live_sync_mode: None,
        for_a_guest: None,
        prompt_origin: None,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        prompt_summary: home_prompt.into(),
    };
    // The worker prompt is active, but its admission receipt was never recorded.
    let (run_id, _) = RemoteLeaseRuntime::new(&mut app)
        .submit_leased_prompt_with_workflow_context(
            &leased.id,
            "replayed turn",
            Vec::new(),
            None,
            Some(context.clone()),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
        )
        .unwrap();
    assert!(RemoteLeaseRuntime::new(&mut app)
        .begin_leased_prompt_receipt(&leased.id, home_prompt)
        .unwrap()
        .is_none());
    let (replayed_run, _) = RemoteLeaseRuntime::new(&mut app)
        .replay_and_accept_leased_prompt(&leased.id, Some(&context), true)
        .unwrap()
        .expect("active prompt replays");
    assert_eq!(replayed_run, run_id);
    app.worker_prompt_receipts =
        crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptStore::restore(
            app.durable_state.clone(),
        )
        .unwrap();
    let receipt = app
        .worker_prompt_receipts
        .get(&leased.id, home_prompt)
        .cloned()
        .unwrap();
    assert_eq!(
        receipt.receipt.phase,
        crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted,
    );
    let backing = app
        .prompt_owner_active_prompt_for_agent(&leased.backing_session_id, &leased.backing_agent_id)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.backing_prompt_id.as_deref(), Some(backing.id()));
    assert_eq!(
        receipt.receipt.worker_provider_run_id.as_deref(),
        Some(run_id.as_str())
    );
    let measured = crate::usage_accounting::codex_usage(&serde_json::json!({
        "inputTokens": 30, "cachedInputTokens": 10, "outputTokens": 7
    }))
    .unwrap();
    let batch = crate::provider::ProviderPromptSignalBatch {
        resolved_usage: Some(crate::provider::ProviderRunTokenUsage {
            accounting: Some(measured),
            turn_accounting: Some(measured),
            ..Default::default()
        }),
        prompt_completed: true,
        ..Default::default()
    };
    crate::app::provider_output::ProviderOutputPump::new(&mut app)
        .apply_structured_output_metadata_for_tests(&leased.backing_session_id, &run_id, batch)
        .unwrap();
    RemoteLeaseRuntime::new(&mut app)
        .complete_leased_prompt(&leased.id, home_prompt, &run_id)
        .unwrap();
    let (_, event) = RemoteLeaseRuntime::new(&mut app)
        .drain_leased_runtime_projection(&leased.id, &run_id, false)
        .unwrap()
        .expect("completed turn projects");
    let RelayPeerEvent::LeasedRuntimeProjection { provider_run, .. } = &event;
    assert_eq!(
        provider_run.as_ref().unwrap().usage().turn_accounting,
        Some(measured),
        "replay-accepted receipt keeps the measured worker turn"
    );
    settle_exact_leased_fixture_cleanup(&mut app, &leased, &run_id);
}

#[test]
fn acknowledged_accounting_failure_repairs_settled_home_usage_without_output_or_settlement_replay()
{
    use crate::usage_accounting::report::{self, TurnUsage};
    let worktree = crate::test_support::TestWorktree::new("settled-home-accounting-backfill");
    let config = |name: &str, worker: bool| {
        let dir = worktree.path().join(name);
        let mut config = DaemonConfig::for_tests().with_session_history_root(dir.join("history"));
        config.accept_remote_leases = worker;
        config.user_config_path = dir.join("config.toml");
        config.user_config.history.operational.path =
            Some(dir.join("history.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(dir.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(dir.join("artifacts.db").display().to_string());
        config.user_config.state.path = Some(dir.join("state.db").display().to_string());
        config
    };
    let mut home = DaemonApp::bootstrap(config("home", false)).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut home)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut home)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client",
            crate::attachment::ClientCapabilityLevel::InteractiveStructured,
        ))
        .unwrap();
    let mut worker = DaemonApp::bootstrap(config("worker", true)).unwrap();
    let lease = RemoteLeaseRuntime::new(&mut worker)
        .create_execution_lease("home", session.id(), agent.id(), false, "user")
        .unwrap();
    let leased = RemoteLeaseRuntime::new(&mut worker)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let binding = crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-kernel".into(),
        worker_machine_id: "worker-machine".into(),
        execution_lease_id: lease.id.clone(),
        leased_agent_id: leased.id.clone(),
        active_worker_provider_run_id: None,
        worker_worktree_id: None,
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
    };
    home.agents
        .bind_remote_execution(agent.id(), binding)
        .unwrap();
    let (outcome, _) = crate::app::KernelAgentService::new(&mut home)
        .submit_prompt_holding_dispatch(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "accounted work",
            "",
            crate::session::PromptOrigin::Chariox,
            Vec::new(),
            Default::default(),
            None,
            false,
        )
        .unwrap();
    let PromptSubmissionOutcome::Started {
        prompt: home_prompt,
    } = outcome
    else {
        panic!("Home prompt starts");
    };
    let home_prompt_id = home_prompt.id().to_string();
    let context = crate::transport::relay_peer::RemoteGitTurnContext {
        home_session_id: session.id().into(),
        home_agent_id: agent.id().into(),
        home_prompt_id: home_prompt_id.clone(),
        home_turn_id: home_prompt_id.clone(),
        source_attachment_id: None,
        workspace_live_sync_mode: None,
        for_a_guest: None,
        prompt_origin: None,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        prompt_summary: "accounted work".into(),
    };
    RemoteLeaseRuntime::new(&mut worker)
        .begin_leased_prompt_receipt(&leased.id, &home_prompt_id)
        .unwrap();
    let (run_id, outcome) = RemoteLeaseRuntime::new(&mut worker)
        .submit_leased_prompt_with_workflow_context(
            &leased.id,
            "accounted work",
            Vec::new(),
            None,
            Some(context),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
        )
        .unwrap();
    let PromptSubmissionOutcome::Started {
        prompt: worker_prompt,
    } = outcome
    else {
        panic!("worker prompt starts");
    };
    RemoteLeaseRuntime::new(&mut worker)
        .update_leased_prompt_receipt(
            &leased.id,
            &home_prompt_id,
            crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted,
            Some(&run_id),
        )
        .unwrap();
    let selected = worker.providers.get_run(&run_id).unwrap();
    home.agents
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            selected.provider(),
            Some(selected.model().into()),
            None,
            Some("default".into()),
            Default::default(),
        )
        .unwrap();
    home.agents
        .set_remote_execution_active_worker_provider_run_id(agent.id(), Some(run_id.clone()))
        .unwrap();
    worker.append_history_entry(
        &leased.backing_session_id,
        crate::history::SessionHistoryEntry::provider_output(
            &leased.backing_session_id,
            &run_id,
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("backfill-output".into()),
            "output delivered before accounting recovery",
        ),
    );
    RemoteLeaseRuntime::new(&mut worker)
        .complete_leased_prompt(&leased.id, &home_prompt_id, &run_id)
        .unwrap();
    let write_usage = |app: &DaemonApp, prompt: &str, value: serde_json::Value| {
        app.operational_history_store()
            .append_operational_event(
                crate::history::HistoryEventKind::ProviderStatus,
                None,
                None,
                std::collections::BTreeMap::from([(report::METADATA_KEY.into(), value)]),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(leased.backing_session_id.clone()),
                    agent_id: Some(leased.backing_agent_id.clone()),
                    prompt_id: Some(prompt.into()),
                    provider_run_id: Some(run_id.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
    };
    write_usage(
        &worker,
        worker_prompt.id(),
        serde_json::json!({"malformed":true}),
    );
    let first = RemoteLeaseRuntime::new(&mut worker)
        .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, false, true, 0)
        .unwrap()
        .expect("worker delivers output and completion despite read failure");
    let first_sequence = first.sequence;
    let serialized = serde_json::to_value(&first.event).unwrap();
    assert_eq!(
        serialized["provider_run"]["turn_accounting_pending"],
        home_prompt_id
    );
    let event = serde_json::from_value(serialized).unwrap();
    let applied = RemoteLeaseRuntime::new(&mut home)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            event,
        )
        .unwrap();
    assert!(applied.accepted);
    assert_eq!(applied.completions.len(), 1);
    assert_eq!(applied.completions[0].completed.id(), home_prompt_id);
    assert!(home
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .unwrap()
        .is_none());
    let projected_run = crate::provider::projected_leased_provider_run_id(&leased.id, &run_id);
    let unknown = report::latest(
        &home.operational_history_store(),
        session.id(),
        &home_prompt_id,
        &projected_run,
    )
    .unwrap()
    .unwrap();
    assert!(unknown.completed);
    assert_eq!(unknown.usage, None);
    assert_eq!(unknown.provider_counters, None);
    let delivered = home
        .terminal
        .drain_output_records(session.id(), attachment.id());
    assert_eq!(
        delivered
            .iter()
            .filter(|chunk| chunk.merge_key.as_deref() == Some("backfill-output"))
            .flat_map(|chunk| chunk.bytes.clone())
            .collect::<Vec<_>>(),
        b"output delivered before accounting recovery"
    );
    let _ = home
        .terminal
        .drain_completion_records(session.id(), attachment.id());
    home.operational_history_store()
        .save_remote_projection_acknowledgement(
            &format!("worker-kernel:{}", leased.id),
            first_sequence,
        )
        .unwrap();
    let history_path = home.operational_history_store().path().to_path_buf();
    // The retry survives closing/reopening its durable Home store with no active prompt.
    home.operational_history = crate::history::OperationalHistoryStore::open(history_path).unwrap();
    let (retry_binding, pending) = RemoteLeaseRuntime::new(&mut home)
        .pending_leased_accounting_target(session.id(), agent.id())
        .unwrap()
        .expect("settled Home prompt must retain a durable accounting retry target");
    assert_eq!(pending.home_prompt_id, home_prompt_id);
    assert_eq!(pending.provider_run_id, run_id);
    assert_eq!(pending.execution_lease_id, lease.id);
    assert_eq!(
        home.operational_history_store()
            .pending_leased_accounting_agents()
            .unwrap(),
        vec![(session.id().into(), agent.id().into())]
    );
    let mut rebound = retry_binding.clone();
    rebound.execution_lease_id = "unrelated-replacement-lease".into();
    home.agents
        .bind_remote_execution(agent.id(), rebound)
        .unwrap();
    assert!(
        RemoteLeaseRuntime::new(&mut home)
            .pending_leased_accounting_target(session.id(), agent.id())
            .unwrap()
            .is_none(),
        "a replacement lease must not inherit the settled turn retry"
    );
    home.agents
        .bind_remote_execution(agent.id(), retry_binding.clone())
        .unwrap();
    let before_recovery = report::load(&home.operational_history_store(), session.id()).unwrap();
    let unavailable = RemoteLeaseRuntime::new(&mut worker)
        .leased_turn_accounting(&leased.id, &home_prompt_id, &run_id, first_sequence)
        .unwrap_err();
    assert!(
        unavailable.to_string().contains("decode provider usage"),
        "{unavailable}"
    );
    assert_eq!(
        report::load(&home.operational_history_store(), session.id()).unwrap(),
        before_recovery
    );
    assert!(RemoteLeaseRuntime::new(&mut home)
        .pending_leased_accounting_target(session.id(), agent.id())
        .unwrap()
        .is_some());
    let measured = crate::usage_accounting::codex_usage(
        &serde_json::json!({"inputTokens":30,"cachedInputTokens":10,"outputTokens":7}),
    )
    .unwrap();
    let later = crate::usage_accounting::codex_usage(
        &serde_json::json!({"inputTokens":300,"cachedInputTokens":100,"outputTokens":70}),
    )
    .unwrap();
    let turn = |prompt: &str, model: &str, usage| TurnUsage {
        session_id: leased.backing_session_id.clone(),
        agent_id: leased.backing_agent_id.clone(),
        parent_agent_id: None,
        prompt_id: prompt.into(),
        provider_run_id: run_id.clone(),
        provider: selected.provider().into(),
        model: model.into(),
        completed: true,
        usage: Some(usage),
        provider_counters: Some(usage),
    };
    write_usage(
        &worker,
        worker_prompt.id(),
        serde_json::to_value(turn(
            worker_prompt.id(),
            "measured-original-model",
            measured,
        ))
        .unwrap(),
    );
    // Same provider-run identity, later prompt: a run-wide latest lookup would donate this row.
    write_usage(
        &worker,
        "different-later-prompt",
        serde_json::to_value(turn(
            "different-later-prompt",
            "different-later-model",
            later,
        ))
        .unwrap(),
    );
    assert!(RemoteLeaseRuntime::new(&mut worker)
        .leased_turn_accounting(&leased.id, "missing-home-prompt", &run_id, first_sequence)
        .is_err());
    assert!(RemoteLeaseRuntime::new(&mut worker)
        .leased_turn_accounting(&leased.id, &home_prompt_id, "foreign-run", first_sequence)
        .is_err());
    let accounting = RemoteLeaseRuntime::new(&mut worker)
        .leased_turn_accounting(&leased.id, &home_prompt_id, &run_id, first_sequence)
        .unwrap();
    assert_eq!(accounting.model.as_deref(), Some("measured-original-model"));
    assert_eq!(accounting.usage, Some(measured));
    assert_eq!(accounting.provider_counters, Some(measured));
    let response =
        crate::transport::relay_peer::RelayPeerResponse::LeasedTurnAccountingRead { accounting };
    let response = serde_json::from_value(serde_json::to_value(response).unwrap()).unwrap();
    let crate::transport::relay_peer::RelayPeerResponse::LeasedTurnAccountingRead { accounting } =
        response
    else {
        panic!("typed accounting response");
    };
    let authorized = || {
        let mut authority =
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel");
        authority.expected_binding = Some(retry_binding.clone());
        authority
    };
    assert!(!RemoteLeaseRuntime::new(&mut home)
        .apply_settled_leased_accounting(
            crate::runtime::relay_peer_authority::test_projection_authority("foreign-worker"),
            &pending,
            accounting.clone()
        )
        .unwrap());
    let mut wrong_lease = pending.clone();
    wrong_lease.execution_lease_id = "another-lease".into();
    assert!(!RemoteLeaseRuntime::new(&mut home)
        .apply_settled_leased_accounting(authorized(), &wrong_lease, accounting.clone())
        .unwrap());
    let mut wrong_run = accounting.clone();
    wrong_run.provider_run_id = "unrelated-run".into();
    assert!(!RemoteLeaseRuntime::new(&mut home)
        .apply_settled_leased_accounting(authorized(), &pending, wrong_run)
        .unwrap());
    let mut wrong_prompt = accounting.clone();
    wrong_prompt.home_prompt_id = "other-home-turn".into();
    assert!(!RemoteLeaseRuntime::new(&mut home)
        .apply_settled_leased_accounting(authorized(), &pending, wrong_prompt)
        .unwrap());
    assert_eq!(
        report::load(&home.operational_history_store(), session.id()).unwrap(),
        before_recovery
    );
    assert!(
        RemoteLeaseRuntime::new(&mut home)
            .apply_settled_leased_accounting(authorized(), &pending, accounting.clone())
            .unwrap(),
        "acknowledged settled Home usage must be repaired by its admitted accounting response"
    );
    let repaired = report::latest(
        &home.operational_history_store(),
        session.id(),
        &home_prompt_id,
        &projected_run,
    )
    .unwrap()
    .unwrap();
    assert!(repaired.completed);
    assert_eq!(repaired.model, "measured-original-model");
    assert_eq!(repaired.usage, Some(measured));
    assert_eq!(repaired.provider_counters, Some(measured));
    assert_eq!(
        home.agents.get_agent(agent.id()).unwrap().model(),
        Some(selected.model())
    );
    assert!(home
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .unwrap()
        .is_none());
    assert!(home
        .terminal
        .drain_output_records(session.id(), attachment.id())
        .is_empty());
    assert!(home
        .terminal
        .drain_completion_records(session.id(), attachment.id())
        .is_empty());
    assert!(RemoteLeaseRuntime::new(&mut home)
        .pending_leased_accounting_target(session.id(), agent.id())
        .unwrap()
        .is_none());
    let after = report::load(&home.operational_history_store(), session.id()).unwrap();
    assert!(!RemoteLeaseRuntime::new(&mut home)
        .apply_settled_leased_accounting(authorized(), &pending, accounting)
        .unwrap());
    assert_eq!(
        report::load(&home.operational_history_store(), session.id()).unwrap(),
        after
    );
    // The accounting RPC acknowledged the first delivery without asking for its output again.
    assert!(RemoteLeaseRuntime::new(&mut worker)
        .drain_acknowledged_leased_runtime_projection(
            &leased.id,
            &run_id,
            false,
            false,
            first_sequence
        )
        .unwrap()
        .is_none());
    // Physical descendant settlement is nonblocking and retains this exact lease for retry.
    // Use the same cleanup bound/cadence as the PTY provider-restart fixture.
    let cleanup_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match RemoteLeaseRuntime::new(&mut worker).destroy_leased_agent(&leased.id) {
            Ok(()) => break,
            Err(crate::error::DaemonError::AgentWorkerCleanup { agent_id, source })
                if agent_id == leased.id
                    && matches!(source.as_ref(), crate::error::DaemonError::PtyCleanup {
                        provider_run_id, message
                    } if provider_run_id == &run_id
                        && message == "provider descendants have not exited; ownership retained for retry")
                    && std::time::Instant::now() < cleanup_deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => panic!("the exact leased worker cleanup must complete: {result:?}"),
        }
    }
    assert!(RemoteLeaseRuntime::new(&mut worker)
        .leased_agent_snapshot_for_test(&leased.id)
        .is_none());
}

#[test]
fn a_ready_later_settled_home_turn_repairs_while_the_earlier_turn_stays_unavailable() {
    use crate::usage_accounting::report::{self, TurnUsage};
    let worktree = crate::test_support::TestWorktree::new("settled-home-accounting-backfill");
    let config = |name: &str, worker: bool| {
        let dir = worktree.path().join(name);
        let mut config = DaemonConfig::for_tests().with_session_history_root(dir.join("history"));
        config.accept_remote_leases = worker;
        config.user_config_path = dir.join("config.toml");
        config.user_config.history.operational.path =
            Some(dir.join("history.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(dir.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(dir.join("artifacts.db").display().to_string());
        config.user_config.state.path = Some(dir.join("state.db").display().to_string());
        config
    };
    let mut home = DaemonApp::bootstrap(config("home", false)).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut home)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut home)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client",
            crate::attachment::ClientCapabilityLevel::InteractiveStructured,
        ))
        .unwrap();
    let mut worker = DaemonApp::bootstrap(config("worker", true)).unwrap();
    let lease = RemoteLeaseRuntime::new(&mut worker)
        .create_execution_lease("home", session.id(), agent.id(), false, "user")
        .unwrap();
    let leased = RemoteLeaseRuntime::new(&mut worker)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let binding = crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-kernel".into(),
        worker_machine_id: "worker-machine".into(),
        execution_lease_id: lease.id.clone(),
        leased_agent_id: leased.id.clone(),
        active_worker_provider_run_id: None,
        worker_worktree_id: None,
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
    };
    home.agents
        .bind_remote_execution(agent.id(), binding)
        .unwrap();
    let (outcome, _) = crate::app::KernelAgentService::new(&mut home)
        .submit_prompt_holding_dispatch(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "accounted work",
            "",
            crate::session::PromptOrigin::Chariox,
            Vec::new(),
            Default::default(),
            None,
            false,
        )
        .unwrap();
    let PromptSubmissionOutcome::Started {
        prompt: home_prompt,
    } = outcome
    else {
        panic!("Home prompt starts");
    };
    let home_prompt_id = home_prompt.id().to_string();
    let context = crate::transport::relay_peer::RemoteGitTurnContext {
        home_session_id: session.id().into(),
        home_agent_id: agent.id().into(),
        home_prompt_id: home_prompt_id.clone(),
        home_turn_id: home_prompt_id.clone(),
        source_attachment_id: None,
        workspace_live_sync_mode: None,
        for_a_guest: None,
        prompt_origin: None,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        prompt_summary: "accounted work".into(),
    };
    RemoteLeaseRuntime::new(&mut worker)
        .begin_leased_prompt_receipt(&leased.id, &home_prompt_id)
        .unwrap();
    let (run_id, outcome) = RemoteLeaseRuntime::new(&mut worker)
        .submit_leased_prompt_with_workflow_context(
            &leased.id,
            "accounted work",
            Vec::new(),
            None,
            Some(context),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
        )
        .unwrap();
    let PromptSubmissionOutcome::Started {
        prompt: worker_prompt,
    } = outcome
    else {
        panic!("worker prompt starts");
    };
    RemoteLeaseRuntime::new(&mut worker)
        .update_leased_prompt_receipt(
            &leased.id,
            &home_prompt_id,
            crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted,
            Some(&run_id),
        )
        .unwrap();
    let selected = worker.providers.get_run(&run_id).unwrap();
    home.agents
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            selected.provider(),
            Some(selected.model().into()),
            None,
            Some("default".into()),
            Default::default(),
        )
        .unwrap();
    home.agents
        .set_remote_execution_active_worker_provider_run_id(agent.id(), Some(run_id.clone()))
        .unwrap();
    worker.append_history_entry(
        &leased.backing_session_id,
        crate::history::SessionHistoryEntry::provider_output(
            &leased.backing_session_id,
            &run_id,
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("backfill-output".into()),
            "output delivered before accounting recovery",
        ),
    );
    RemoteLeaseRuntime::new(&mut worker)
        .complete_leased_prompt(&leased.id, &home_prompt_id, &run_id)
        .unwrap();
    let write_usage = |app: &DaemonApp, prompt: &str, value: serde_json::Value| {
        app.operational_history_store()
            .append_operational_event(
                crate::history::HistoryEventKind::ProviderStatus,
                None,
                None,
                std::collections::BTreeMap::from([(report::METADATA_KEY.into(), value)]),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(leased.backing_session_id.clone()),
                    agent_id: Some(leased.backing_agent_id.clone()),
                    prompt_id: Some(prompt.into()),
                    provider_run_id: Some(run_id.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
    };
    write_usage(
        &worker,
        worker_prompt.id(),
        serde_json::json!({"malformed":true}),
    );
    let first = RemoteLeaseRuntime::new(&mut worker)
        .drain_acknowledged_leased_runtime_projection(&leased.id, &run_id, false, true, 0)
        .unwrap()
        .expect("worker delivers output and completion despite read failure");
    let first_sequence = first.sequence;
    let serialized = serde_json::to_value(&first.event).unwrap();
    assert_eq!(
        serialized["provider_run"]["turn_accounting_pending"],
        home_prompt_id
    );
    let event = serde_json::from_value(serialized).unwrap();
    let applied = RemoteLeaseRuntime::new(&mut home)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            event,
        )
        .unwrap();
    assert!(applied.accepted);
    assert_eq!(applied.completions.len(), 1);
    assert_eq!(applied.completions[0].completed.id(), home_prompt_id);
    assert!(home
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .unwrap()
        .is_none());
    let projected_run = crate::provider::projected_leased_provider_run_id(&leased.id, &run_id);
    let unknown = report::latest(
        &home.operational_history_store(),
        session.id(),
        &home_prompt_id,
        &projected_run,
    )
    .unwrap()
    .unwrap();
    assert!(unknown.completed);
    assert_eq!(unknown.usage, None);
    assert_eq!(unknown.provider_counters, None);
    let delivered = home
        .terminal
        .drain_output_records(session.id(), attachment.id());
    assert_eq!(
        delivered
            .iter()
            .filter(|chunk| chunk.merge_key.as_deref() == Some("backfill-output"))
            .flat_map(|chunk| chunk.bytes.clone())
            .collect::<Vec<_>>(),
        b"output delivered before accounting recovery"
    );
    let _ = home
        .terminal
        .drain_completion_records(session.id(), attachment.id());
    home.operational_history_store()
        .save_remote_projection_acknowledgement(
            &format!("worker-kernel:{}", leased.id),
            first_sequence,
        )
        .unwrap();
    let history_path = home.operational_history_store().path().to_path_buf();
    // The retry survives closing/reopening its durable Home store with no active prompt.
    home.operational_history = crate::history::OperationalHistoryStore::open(history_path).unwrap();
    let (_, first_pending) = RemoteLeaseRuntime::new(&mut home)
        .pending_leased_accounting_target(session.id(), agent.id())
        .unwrap()
        .expect("settled Home prompt must retain a durable accounting retry target");

    let (second, _) = crate::app::KernelAgentService::new(&mut home)
        .submit_prompt_holding_dispatch(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "second accounted work",
            "",
            crate::session::PromptOrigin::Chariox,
            Vec::new(),
            Default::default(),
            None,
            false,
        )
        .unwrap();
    let PromptSubmissionOutcome::Started {
        prompt: second_home,
    } = second
    else {
        panic!("second Home prompt starts");
    };
    let second_context = crate::transport::relay_peer::RemoteGitTurnContext {
        home_session_id: session.id().into(),
        home_agent_id: agent.id().into(),
        home_prompt_id: second_home.id().into(),
        home_turn_id: second_home.id().into(),
        source_attachment_id: None,
        workspace_live_sync_mode: None,
        for_a_guest: None,
        prompt_origin: None,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        prompt_summary: "second accounted work".into(),
    };
    RemoteLeaseRuntime::new(&mut worker)
        .begin_leased_prompt_receipt(&leased.id, second_home.id())
        .unwrap();
    let (second_run, second) = RemoteLeaseRuntime::new(&mut worker)
        .submit_leased_prompt_with_workflow_context(
            &leased.id,
            "second accounted work",
            Vec::new(),
            None,
            Some(second_context),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
        )
        .unwrap();
    assert_eq!(
        second_run, run_id,
        "the two Home turns reuse the same actual worker run"
    );
    let PromptSubmissionOutcome::Started {
        prompt: second_worker,
    } = second
    else {
        panic!("second worker prompt starts");
    };
    RemoteLeaseRuntime::new(&mut worker)
        .update_leased_prompt_receipt(
            &leased.id,
            second_home.id(),
            crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted,
            Some(&second_run),
        )
        .unwrap();
    home.agents
        .set_remote_execution_active_worker_provider_run_id(agent.id(), Some(second_run.clone()))
        .unwrap();
    RemoteLeaseRuntime::new(&mut worker)
        .complete_leased_prompt(&leased.id, second_home.id(), &second_run)
        .unwrap();
    worker
        .operational_history_store()
        .append_operational_event(
            crate::history::HistoryEventKind::ProviderStatus,
            None,
            None,
            std::collections::BTreeMap::from([(
                report::METADATA_KEY.into(),
                serde_json::json!({"malformed":true}),
            )]),
            crate::history::HistoryEventTurnContext {
                session_id: Some(leased.backing_session_id.clone()),
                agent_id: Some(leased.backing_agent_id.clone()),
                prompt_id: Some(second_worker.id().into()),
                provider_run_id: Some(second_run.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    let second_delivery = RemoteLeaseRuntime::new(&mut worker)
        .drain_acknowledged_leased_runtime_projection(
            &leased.id,
            &second_run,
            false,
            true,
            first_sequence,
        )
        .unwrap()
        .expect("second unavailable turn still delivers completion");
    let second_sequence = second_delivery.sequence;
    let applied = RemoteLeaseRuntime::new(&mut home)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            second_delivery.event,
        )
        .unwrap();
    assert!(applied.accepted);
    assert_eq!(applied.completions.len(), 1);
    assert_eq!(applied.completions[0].completed.id(), second_home.id());
    home.operational_history_store()
        .save_remote_projection_acknowledgement(
            &format!("worker-kernel:{}", leased.id),
            second_sequence,
        )
        .unwrap();
    let _ = home
        .terminal
        .drain_output_records(session.id(), attachment.id());
    let _ = home
        .terminal
        .drain_completion_records(session.id(), attachment.id());
    assert!(home
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .unwrap()
        .is_none());
    let targets = RemoteLeaseRuntime::new(&mut home)
        .pending_leased_accounting_targets(session.id(), agent.id())
        .unwrap();
    assert_eq!(
        targets.len(),
        2,
        "both settled pending turns must be exposed to the serial retry path"
    );
    assert_eq!(
        targets[0].1, first_pending,
        "the unavailable earlier admission stays first"
    );
    assert_eq!(targets[1].1.home_prompt_id, second_home.id());
    let (second_binding, second_pending) = targets[1].clone();
    let second_measured = crate::usage_accounting::codex_usage(&serde_json::json!({
        "inputTokens":90,"cachedInputTokens":20,"outputTokens":17
    }))
    .unwrap();
    let second_turn = TurnUsage {
        session_id: leased.backing_session_id.clone(),
        agent_id: leased.backing_agent_id.clone(),
        parent_agent_id: None,
        prompt_id: second_worker.id().into(),
        provider_run_id: second_run.clone(),
        provider: selected.provider().into(),
        model: "measured-second-model".into(),
        completed: true,
        usage: Some(second_measured),
        provider_counters: Some(second_measured),
    };
    worker
        .operational_history_store()
        .append_operational_event(
            crate::history::HistoryEventKind::ProviderStatus,
            None,
            None,
            std::collections::BTreeMap::from([(
                report::METADATA_KEY.into(),
                serde_json::to_value(second_turn).unwrap(),
            )]),
            crate::history::HistoryEventTurnContext {
                session_id: Some(leased.backing_session_id.clone()),
                agent_id: Some(leased.backing_agent_id.clone()),
                prompt_id: Some(second_worker.id().into()),
                provider_run_id: Some(second_run.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    let unavailable = RemoteLeaseRuntime::new(&mut worker)
        .leased_turn_accounting(
            &leased.id,
            &targets[0].1.home_prompt_id,
            &targets[0].1.provider_run_id,
            second_sequence,
        )
        .unwrap_err();
    assert!(
        unavailable.to_string().contains("decode provider usage"),
        "{unavailable}"
    );
    let accounting = RemoteLeaseRuntime::new(&mut worker)
        .leased_turn_accounting(
            &leased.id,
            &second_pending.home_prompt_id,
            &second_pending.provider_run_id,
            second_sequence,
        )
        .unwrap();
    assert_eq!(accounting.model.as_deref(), Some("measured-second-model"));
    let authorized = || {
        let mut authority =
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel");
        authority.expected_binding = Some(second_binding.clone());
        authority
    };
    assert!(
        !RemoteLeaseRuntime::new(&mut home)
            .apply_settled_leased_accounting(authorized(), &first_pending, accounting.clone())
            .unwrap(),
        "second turn counters cannot repair the earlier pending identity"
    );
    assert!(
        RemoteLeaseRuntime::new(&mut home)
            .apply_settled_leased_accounting(authorized(), &second_pending, accounting.clone())
            .unwrap(),
        "the ready later settled turn must repair while the first pending row remains unavailable"
    );
    let first_report = report::latest(
        &home.operational_history_store(),
        session.id(),
        &home_prompt_id,
        &projected_run,
    )
    .unwrap()
    .unwrap();
    assert_eq!(first_report.usage, None);
    assert_eq!(first_report.provider_counters, None);
    let second_projected_run =
        crate::provider::projected_leased_provider_run_id(&leased.id, &second_run);
    let repaired = report::latest(
        &home.operational_history_store(),
        session.id(),
        second_home.id(),
        &second_projected_run,
    )
    .unwrap()
    .unwrap();
    assert!(repaired.completed);
    assert_eq!(repaired.model, "measured-second-model");
    assert_eq!(repaired.usage, Some(second_measured));
    assert_eq!(repaired.provider_counters, Some(second_measured));
    let remaining = RemoteLeaseRuntime::new(&mut home)
        .pending_leased_accounting_targets(session.id(), agent.id())
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].1, first_pending);
    let repaired_report = report::load(&home.operational_history_store(), session.id()).unwrap();
    assert!(!RemoteLeaseRuntime::new(&mut home)
        .apply_settled_leased_accounting(authorized(), &second_pending, accounting)
        .unwrap());
    assert_eq!(
        report::load(&home.operational_history_store(), session.id()).unwrap(),
        repaired_report
    );
    assert!(home
        .terminal
        .drain_output_records(session.id(), attachment.id())
        .is_empty());
    assert!(home
        .terminal
        .drain_completion_records(session.id(), attachment.id())
        .is_empty());
    assert!(home
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .unwrap()
        .is_none());
    assert_eq!(
        home.agents.get_agent(agent.id()).unwrap().model(),
        Some(selected.model())
    );
    settle_exact_leased_fixture_cleanup(&mut worker, &leased, &run_id);
}

#[test]
fn row2735_leased_agent_with_recording_off_streams_without_sequence_zero_and_marks_unread() {
    let worktree = crate::test_support::TestWorktree::new("row2735-leased-recording-off");
    let mut home_config = DaemonConfig::for_tests();
    home_config.user_config.history.operational.enabled = false;
    let mut home = DaemonApp::bootstrap(home_config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut home)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let owner_user_id = session.owner_user_id().to_string();
    let attachment = crate::app::KernelSessionService::new(&mut home)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client",
            crate::attachment::ClientCapabilityLevel::InteractiveStructured,
        ))
        .unwrap();

    let mut worker_config = DaemonConfig::for_tests();
    worker_config.accept_remote_leases = true;
    let mut worker = DaemonApp::bootstrap(worker_config).unwrap();
    let lease = RemoteLeaseRuntime::new(&mut worker)
        .create_execution_lease("home", session.id(), agent.id(), false, "user")
        .unwrap();
    let leased = RemoteLeaseRuntime::new(&mut worker)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    home.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-kernel".into(),
                worker_machine_id: "worker-machine".into(),
                execution_lease_id: lease.id.clone(),
                leased_agent_id: leased.id.clone(),
                active_worker_provider_run_id: Some("worker-run".into()),
                worker_worktree_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
            },
        )
        .unwrap();

    let mut collected_text = String::new();
    let mut collected_sequences = Vec::new();
    for piece in ["One ", "two ", "three."] {
        worker.terminal_mut().fan_out_output(
            &leased.backing_session_id,
            "worker-run",
            Some(&leased.backing_agent_id),
            TerminalOutputKind::ProviderOutput,
            Some("msg-row2735".into()),
            vec![leased.backing_attachment_id.clone()],
            piece.as_bytes(),
        );
        let (_, event) = RemoteLeaseRuntime::new(&mut worker)
            .drain_leased_runtime_projection(&leased.id, "worker-run", false)
            .unwrap()
            .expect("worker output projects");
        RemoteLeaseRuntime::new(&mut home)
            .project_remote_runtime_projection(
                crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
                event,
            )
            .unwrap();
        let records = home
            .terminal
            .drain_output_records(session.id(), attachment.id());
        assert!(
            !records.is_empty(),
            "projected chunk {piece:?} must reach live clients"
        );
        for record in records {
            collected_sequences.push(record.sequence);
            collected_text.push_str(&String::from_utf8_lossy(&record.bytes));
        }
    }

    assert_eq!(collected_text, "One two three.");
    assert!(
        collected_sequences.iter().all(Option::is_none),
        "with recording off, live leased chunks must carry sequence None (never Some(0)); got {collected_sequences:?}"
    );

    let projected_run_id =
        crate::provider::projected_leased_provider_run_id(&leased.id, "worker-run");
    crate::app::provider_output_fanout::ProviderOutputFanout::new(&home)
        .record_notice_for_agent_with_kind(
            session.id(),
            Some(&projected_run_id),
            Some(agent.id()),
            vec![attachment.id().to_string()],
            crate::history::RuntimeNoticeKind::Status,
            "recording off notice",
        );
    let notices = home
        .terminal
        .pending_notice_records(session.id(), attachment.id());
    assert_eq!(notices.len(), 1);
    assert_eq!(
        notices[0].0, None,
        "with recording off, live notices must carry history_sequence None (never Some(0))"
    );

    assert!(
        home.sessions
            .get_session(session.id())
            .unwrap()
            .agent_has_unread_output(&owner_user_id, agent.id()),
        "leased agent output must still mark the agent unread when history capture is disabled"
    );

    let mut acknowledged = home.sessions.get_session(session.id()).unwrap();
    assert!(acknowledged.acknowledge_agent_output_seen(&owner_user_id, agent.id()));
    home.sessions.restore_session(acknowledged);
    assert!(
        !home
            .sessions
            .get_session(session.id())
            .unwrap()
            .agent_has_unread_output(&owner_user_id, agent.id()),
        "acknowledging output seen must clear the unsequenced unread mark"
    );

    worker.terminal_mut().fan_out_output(
        &leased.backing_session_id,
        "worker-run",
        Some(&leased.backing_agent_id),
        TerminalOutputKind::ProviderOutput,
        Some("msg-row2735-next".into()),
        vec![leased.backing_attachment_id.clone()],
        b"four.",
    );
    let (_, event) = RemoteLeaseRuntime::new(&mut worker)
        .drain_leased_runtime_projection(&leased.id, "worker-run", false)
        .unwrap()
        .expect("follow-up worker output projects");
    RemoteLeaseRuntime::new(&mut home)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            event,
        )
        .unwrap();
    let follow_up_records = home
        .terminal
        .drain_output_records(session.id(), attachment.id());
    assert!(follow_up_records
        .iter()
        .all(|record| record.sequence.is_none()));
    assert!(
        home.sessions
            .get_session(session.id())
            .unwrap()
            .agent_has_unread_output(&owner_user_id, agent.id()),
        "later unsequenced output must set the unread mark again"
    );
    assert!(
        home.operational_history_store()
            .load_session_events(session.id(), None)
            .unwrap()
            .is_empty(),
        "disabled capture must not persist history rows"
    );

    RemoteLeaseRuntime::new(&mut worker)
        .destroy_leased_agent(&leased.id)
        .unwrap();
}

#[test]
fn row2735_provider_output_fanout_refused_background_update_falls_back_to_append() {
    let worktree = crate::test_support::TestWorktree::new("row2735-fanout-update-fallback");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client",
            crate::attachment::ClientCapabilityLevel::InteractiveStructured,
        ))
        .unwrap();

    let launched = serde_json::json!({
        "id": "toolu_bg",
        "tool": "Bash",
        "status": "completed",
        "background": true,
        "finished_at_ms": null,
        "output": "running"
    })
    .to_string();
    let launch_event = app
        .operational_history_store()
        .append_transcript(
            &crate::history::SessionHistoryEntry::provider_output(
                session.id(),
                "run-bg",
                Some(agent.id()),
                TerminalOutputKind::ProviderTool,
                Some("toolu_bg".into()),
                launched,
            ),
            crate::history::HistoryEventTurnContext {
                session_id: Some(session.id().to_string()),
                agent_id: Some(agent.id().to_string()),
                provider_run_id: Some("run-bg".into()),
                prompt_id: Some("prompt-launch".into()),
                ..Default::default()
            },
        )
        .unwrap();

    let db = rusqlite::Connection::open(app.operational_history_store().path()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER row2735_fanout_refuse_update BEFORE UPDATE ON history_events \
         BEGIN SELECT RAISE(ABORT, 'simulated refused update'); END;",
    )
    .unwrap();

    let finished = serde_json::json!({
        "id": "toolu_bg",
        "tool": "Bash",
        "status": "completed",
        "background": true,
        "finished_at_ms": 1793700040000_i64,
        "output": "finished"
    })
    .to_string();
    let record = crate::app::provider_output_fanout::ProviderOutputFanout::new(&app)
        .fan_out_for_agent(
            session.id(),
            "run-bg",
            Some(agent.id()),
            TerminalOutputKind::ProviderTool,
            Some("toolu_bg".into()),
            vec![attachment.id().to_string()],
            finished.as_bytes(),
        );

    db.execute_batch("DROP TRIGGER row2735_fanout_refuse_update;")
        .unwrap();

    assert_eq!(
        record.sequence,
        Some(launch_event.sequence + 1),
        "when in-place UPDATE is refused, ProviderOutputFanout must fall back to appending the completion row"
    );
    let stored = app
        .operational_history_store()
        .load_session_events(session.id(), None)
        .unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[1].sequence, launch_event.sequence + 1);
    assert!(
        stored[1]
            .content
            .as_deref()
            .is_some_and(|content| content.contains("\"finished_at_ms\":1793700040000")),
        "fallback appended row must hold the completion payload: {:?}",
        stored[1].content
    );
}
