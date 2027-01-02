// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

#[tokio::test]
async fn refused_schedule_trigger_settlement_releases_claim_without_immediate_refire() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("refused-sched-settle");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let owner = session.owner_user_id();
    let agent = session.agents()[0].id();
    let (trigger, _) = runtime
        .create_agent_schedule_trigger(
            id,
            agent,
            owner,
            crate::session::AgentSchedule::interval(60, crate::session::AgentTriggerRepeat::Every),
            crate::session::AgentTriggerBusyPolicy::Queue,
            Some("check status".into()),
        )
        .unwrap();
    let due_at = trigger.next_run_at_ms();
    let dispatches = runtime
        .owned
        .session_store
        .write()
        .claim_due_agent_triggers(due_at);
    assert_eq!(dispatches.len(), 1);
    let dispatch = dispatches.into_iter().next().unwrap();

    let connection =
        install_durable_event_failure(&runtime, "fail_sched_settle", "session.updated");
    runtime.settle_agent_trigger_firing(
        &dispatch,
        Ok(
            chariox_kernel_state::runtime::state::agent_trigger_runtime_state::AgentTriggerFiring::Fired {
                prompt_id: "prompt-refused-save".into(),
                outcome: crate::session::AgentTriggerOutcome::Queued,
                steer_refusal: None,
            },
        ),
        due_at,
    );
    connection
        .execute_batch("DROP TRIGGER fail_sched_settle;")
        .unwrap();
    drop(connection);

    let after = runtime.owned.session_store.get_session(id).unwrap();
    let live = after
        .agent_triggers()
        .iter()
        .find(|t| t.id() == trigger.id())
        .unwrap();
    assert!(
        !live.dispatch_in_flight(),
        "refused settlement save must release dispatch_in_flight in memory"
    );
    assert!(
        runtime
            .owned
            .session_store
            .write()
            .claim_due_agent_triggers(due_at)
            .is_empty(),
        "releasing a failed settlement save must not re-fire the same occurrence immediately"
    );
    let next_due = live.next_run_at_ms();
    assert!(next_due > due_at);
    let next_claims = runtime
        .owned
        .session_store
        .write()
        .claim_due_agent_triggers(next_due);
    assert_eq!(
        next_claims.len(),
        1,
        "trigger must remain claimable on its next due run"
    );
}

#[tokio::test]
async fn refused_http_trigger_settlement_releases_claim() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("refused-http-settle");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let owner = session.owner_user_id();
    let agent = session.agents()[0].id().to_owned();
    let run = runtime
        .with_app_side_effect(|app| {
            app.launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    id, "dev-stub", "default", "default", "model",
                )
                .with_agent_id(&agent),
            )
        })
        .await
        .unwrap();
    runtime.owned.provider_run_projection.update(run.clone());
    assert_ne!(run.state(), crate::provider::ProviderRunState::Ended);
    assert!(runtime.trigger_agent_online(id, &agent));
    let trigger = runtime
        .owned
        .session_store
        .change_room(
            &runtime.owned.durable_state_store,
            id,
            "agent_trigger_created",
            |sessions| {
                sessions.create_agent_http_trigger(
                    id,
                    &agent,
                    owner,
                    std::num::NonZeroU16::new(41234).unwrap(),
                    crate::session::AgentHttpOptions::from_request(
                        crate::session::AgentHttpOptionsRequest::default(),
                    )
                    .unwrap(),
                    crate::session::AgentTriggerBusyPolicy::Queue,
                    Some("handle webhook".into()),
                )
            },
        )
        .unwrap();

    let connection = install_durable_event_failure(&runtime, "fail_http_settle", "session.updated");
    let err = runtime
        .invoke_agent_trigger(
            crate::local::InvokeAgentTriggerRequest {
                session_id: id.into(),
                trigger_id: trigger.id().into(),
                input: serde_json::json!({"ok": true}),
                http: None,
                visitor: None,
            },
            owner,
        )
        .await;
    connection
        .execute_batch("DROP TRIGGER fail_http_settle;")
        .unwrap();
    drop(connection);
    assert!(err.is_err(), "save refusal must surface an error");

    let after = runtime.owned.session_store.get_session(id).unwrap();
    let live = after
        .agent_triggers()
        .iter()
        .find(|t| t.id() == trigger.id())
        .unwrap();
    assert!(
        !live.dispatch_in_flight(),
        "refused HTTP trigger settlement save must release dispatch_in_flight"
    );
    assert!(
        runtime
            .owned
            .session_store
            .write()
            .claim_input_agent_trigger(
                id,
                trigger.id(),
                crate::session::TriggerInputKind::Http,
                serde_json::json!({"retry": true}),
            )
            .unwrap()
            .is_some(),
        "HTTP trigger must be claimable again after refused save"
    );
}

#[tokio::test]
async fn refused_notification_trigger_settlement_releases_claim() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("refused-notif-settle");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let owner = session.owner_user_id();
    let agent = session.agents()[0].id().to_owned();
    let run = runtime
        .with_app_side_effect(|app| {
            app.launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    id, "dev-stub", "default", "default", "model",
                )
                .with_agent_id(&agent),
            )
        })
        .await
        .unwrap();
    runtime.owned.provider_run_projection.update(run.clone());
    assert_ne!(run.state(), crate::provider::ProviderRunState::Ended);
    let trigger = runtime
        .owned
        .session_store
        .change_room(
            &runtime.owned.durable_state_store,
            id,
            "agent_trigger_created",
            |sessions| {
                sessions.create_agent_notification_trigger(
                    id,
                    &agent,
                    owner,
                    crate::session::AgentTriggerNotificationSource::Workflow {
                        source_id: "src-refused".into(),
                    },
                    "sub-refused".into(),
                    "Refused source".into(),
                    Some("handle notice".into()),
                    crate::session::AgentTriggerBusyPolicy::Queue,
                )
            },
        )
        .unwrap();

    let payload = serde_json::json!({
        "occurrence_id": "occ-refused-1",
        "subscription_id": "sub-refused",
        "deadline_ms": crate::session::unix_epoch_ms() + 60_000,
    });
    let operation_id = crate::durable_state::workflow_notifications::agent_lineage::operation_id(
        trigger.id(),
        &payload,
    )
    .unwrap();
    let notification = crate::session::QueuedNotification {
        title: "Notice".into(),
        source: "Refused source".into(),
        sequence: 1,
        arrived_at_ms: Some(crate::session::unix_epoch_ms()),
        batch_instruction: None,
        operation_id: operation_id.clone(),
    };

    let connection =
        install_durable_event_failure(&runtime, "fail_notif_settle", "session.updated");
    let err = runtime
        .admit_agent_notification(
            id,
            &agent,
            trigger.id(),
            "receipt-refused-1",
            payload,
            (notification, &operation_id),
        )
        .await;
    connection
        .execute_batch("DROP TRIGGER fail_notif_settle;")
        .unwrap();
    drop(connection);
    assert!(err.is_err(), "save refusal must surface an error");

    let after = runtime.owned.session_store.get_session(id).unwrap();
    let live = after
        .agent_triggers()
        .iter()
        .find(|t| t.id() == trigger.id())
        .unwrap();
    assert!(
        !live.dispatch_in_flight(),
        "refused notification trigger settlement save must release dispatch_in_flight"
    );
    assert!(
        runtime
            .owned
            .session_store
            .write()
            .claim_input_agent_trigger(
                id,
                trigger.id(),
                crate::session::TriggerInputKind::Notification,
                serde_json::json!({"occurrence_id": "occ-next"}),
            )
            .unwrap()
            .is_some(),
        "notification trigger must be claimable again after refused save"
    );
}

#[tokio::test]
async fn concurrent_non_claim_save_keeps_released_claim_and_disable_clears_racing_claim() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("trigger-install-race");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let owner = session.owner_user_id();
    let agent = session.agents()[0].id();
    let (trigger, _) = runtime
        .create_agent_schedule_trigger(
            id,
            agent,
            owner,
            crate::session::AgentSchedule::interval(60, crate::session::AgentTriggerRepeat::Every),
            crate::session::AgentTriggerBusyPolicy::Queue,
            Some("initial".into()),
        )
        .unwrap();
    let due_at = trigger.next_run_at_ms();
    let dispatches = runtime
        .owned
        .session_store
        .write()
        .claim_due_agent_triggers(due_at);
    assert_eq!(dispatches.len(), 1);

    // Part 1: defer_agent_trigger releases the claim directly during a non-claim save
    // (prompt update); installing the save must not put the old in_flight=true back.
    let store = runtime.owned.session_store.clone();
    let key = id.to_owned();
    let tid = trigger.id().to_owned();
    crate::agent::agent_write_hook::before_next_write(id, move || {
        store
            .write()
            .defer_agent_trigger(&key, &tid, due_at)
            .unwrap();
    });
    runtime
        .update_agent_trigger(
            crate::local::UpdateAgentTriggerRequest {
                session_id: id.into(),
                trigger_id: trigger.id().into(),
                busy_policy: None,
                prompt: Some("updated prompt".into()),
                enabled: None,
                new_key: false,
                visitor_access: None,
            },
            owner,
        )
        .await
        .unwrap();
    let after_prompt = runtime.owned.session_store.get_session(id).unwrap();
    let live = after_prompt
        .agent_triggers()
        .iter()
        .find(|t| t.id() == trigger.id())
        .unwrap();
    assert_eq!(live.prompt(), "updated prompt");
    assert!(
        !live.dispatch_in_flight(),
        "non-claim save must not restore stale dispatch_in_flight=true"
    );

    // Part 2: turning a trigger off while a firing claims it during the save must not
    // leave dispatch_in_flight=true on the disabled trigger.
    let next_due = live.next_run_at_ms();
    let store = runtime.owned.session_store.clone();
    let (gen_tx, gen_rx) = std::sync::mpsc::channel();
    crate::agent::agent_write_hook::before_next_write(id, move || {
        let claimed = store.write().claim_due_agent_triggers(next_due);
        assert_eq!(claimed.len(), 1);
        gen_tx.send(claimed[0].claim_generation).unwrap();
    });
    runtime
        .update_agent_trigger(
            crate::local::UpdateAgentTriggerRequest {
                session_id: id.into(),
                trigger_id: trigger.id().into(),
                busy_policy: None,
                prompt: None,
                enabled: Some(false),
                new_key: false,
                visitor_access: None,
            },
            owner,
        )
        .await
        .unwrap();
    let racing_gen = gen_rx.try_recv().unwrap();
    let after_disable = runtime.owned.session_store.get_session(id).unwrap();
    let disabled = after_disable
        .agent_triggers()
        .iter()
        .find(|t| t.id() == trigger.id())
        .unwrap();
    assert!(!disabled.enabled());
    assert!(
        !disabled.dispatch_in_flight(),
        "disabling a trigger must never leave dispatch_in_flight=true from a racing claim"
    );
    assert!(
        !disabled.matches_dispatch_claim(racing_gen),
        "racing claim taken during disable save must no longer match"
    );
}

#[tokio::test]
async fn end_session_finishes_runs_and_agents_when_browser_download_cleanup_fails() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("end-download-fail");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let owner = session.owner_user_id();
    let agent_id = session.agents()[0].id().to_owned();

    let run = runtime
        .with_app_side_effect(|app| {
            app.launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    id, "dev-stub", "default", "default", "model",
                )
                .with_agent_id(&agent_id),
            )
        })
        .await
        .unwrap();
    assert_ne!(run.state(), crate::provider::ProviderRunState::Ended);
    assert!(!runtime.owned.agent_store.get_session_agents(id).is_empty());

    runtime.owned.kernel_browser_host.install_fixture_backend(
        owner,
        std::path::Path::new("/nonexistent/browser-controller.sh"),
        tree.path(),
    );
    runtime
        .owned
        .kernel_browser_host
        .inner
        .lock()
        .unwrap()
        .download_sessions
        .entry(id.into())
        .or_default()
        .insert(owner.into());

    let err = runtime.end_session(id).await;
    assert!(
        err.is_err(),
        "failing browser download cleanup must still be reported"
    );
    assert!(
        runtime.owned.agent_store.get_session_agents(id).is_empty(),
        "no agent of the ended Room may remain after download cleanup failure"
    );
    let active_runs: Vec<_> = runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .filter(|run| {
            run.session_id() == id && run.state() != crate::provider::ProviderRunState::Ended
        })
        .collect();
    assert!(
        active_runs.is_empty(),
        "no active provider run may remain after download cleanup failure: {active_runs:?}"
    );
}

#[tokio::test]
async fn delete_session_finishes_runs_and_agents_when_project_delete_or_download_cleanup_fails() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("delete-cleanup-fail");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let owner = session.owner_user_id();
    let agent_id = session.agents()[0].id().to_owned();

    let run = runtime
        .with_app_side_effect(|app| {
            app.launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    id, "dev-stub", "default", "default", "model",
                )
                .with_agent_id(&agent_id),
            )
        })
        .await
        .unwrap();
    assert_ne!(run.state(), crate::provider::ProviderRunState::Ended);

    runtime.owned.kernel_browser_host.install_fixture_backend(
        owner,
        std::path::Path::new("/nonexistent/browser-controller.sh"),
        tree.path(),
    );
    runtime
        .owned
        .kernel_browser_host
        .inner
        .lock()
        .unwrap()
        .download_sessions
        .entry(id.into())
        .or_default()
        .insert(owner.into());
    let connection = install_durable_event_failure(&runtime, "fail_del_proj", "project.deleted");

    let err = runtime.delete_session_id(id).await;
    connection
        .execute_batch("DROP TRIGGER fail_del_proj;")
        .unwrap();
    drop(connection);
    assert!(
        err.is_err(),
        "failing project delete / download cleanup must still be reported"
    );
    assert!(
        runtime.owned.agent_store.get_session_agents(id).is_empty(),
        "no agent of the deleted Room may remain after post-commit cleanup failure"
    );
    let active_runs: Vec<_> = runtime
        .owned
        .provider_store
        .list_runs()
        .into_iter()
        .filter(|run| {
            run.session_id() == id && run.state() != crate::provider::ProviderRunState::Ended
        })
        .collect();
    assert!(
        active_runs.is_empty(),
        "no active provider run may remain after post-commit cleanup failure: {active_runs:?}"
    );
}

#[tokio::test]
async fn sync_agent_notification_trigger_availability_skips_closing_room_and_updates_later_rooms() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree1 = crate::test_support::TestWorktree::new("avail-room-1");
    let tree2 = crate::test_support::TestWorktree::new("avail-room-2");
    let s1 = room(&runtime, &tree1).await;
    let s2 = room(&runtime, &tree2).await;
    // Order by ID (matching list_sessions() BTreeMap order) so the closing Room comes first.
    let (closing_room, later_room) = if s1.id() < s2.id() {
        (s1, s2)
    } else {
        (s2, s1)
    };
    for s in [&closing_room, &later_room] {
        runtime
            .owned
            .session_store
            .change_room(
                &runtime.owned.durable_state_store,
                s.id(),
                "agent_trigger_created",
                |sessions| {
                    sessions.create_agent_notification_trigger(
                        s.id(),
                        s.agents()[0].id(),
                        s.owner_user_id(),
                        crate::session::AgentTriggerNotificationSource::Workflow {
                            source_id: "missing-source".into(),
                        },
                        format!("sub-{}", s.id()),
                        "Missing source".into(),
                        Some("notice".into()),
                        crate::session::AgentTriggerBusyPolicy::Queue,
                    )
                },
            )
            .unwrap();
    }
    // Hold ClosingRoom on the first Room in list_sessions() order while it is still listed.
    let (closing_guard, ()) = runtime
        .owned
        .session_store
        .save_ended_room(
            &runtime.owned.durable_state_store,
            closing_room.id(),
            |_| {
                Ok((
                    runtime.owned.session_end_snapshot(closing_room.id())?,
                    serde_json::json!({"reason": "runtime_end_session"}),
                    (),
                ))
            },
        )
        .unwrap();

    runtime
        .sync_agent_notification_trigger_availability()
        .expect("sync must skip closing Room and continue to later Rooms");
    drop(closing_guard);

    let updated = runtime
        .owned
        .session_store
        .get_session(later_room.id())
        .unwrap();
    let trigger = &updated.agent_triggers()[0];
    assert!(
        matches!(
            trigger.source(),
            crate::session::AgentTriggerSource::Notification {
                source_available: false,
                ..
            }
        ),
        "later Room's notification trigger must have source_available updated to false: {trigger:?}"
    );
}

#[tokio::test]
async fn trigger_delivery_move_to_resent_during_save_is_kept_in_memory() {
    let (_app, runtime) = open(crate::config::DaemonConfig::for_tests());
    let tree = crate::test_support::TestWorktree::new("delivery-resent-race");
    let session = room(&runtime, &tree).await;
    let id = session.id();
    let owner = session.owner_user_id();
    let agent = session.agents()[0].id();
    let (trigger, _) = runtime
        .create_agent_schedule_trigger(
            id,
            agent,
            owner,
            crate::session::AgentSchedule::interval(60, crate::session::AgentTriggerRepeat::Every),
            crate::session::AgentTriggerBusyPolicy::Steer,
            Some("check".into()),
        )
        .unwrap();
    let first_delivery = crate::session::TriggerDelivery::not_confirmed(
        "prompt-1",
        trigger.id(),
        agent,
        crate::session::PromptOrigin::Schedule,
        "check",
        crate::session::AgentTriggerBusyPolicy::Steer,
        1_000,
    );
    runtime
        .owned
        .settle_steered_firing(id, None, "prompt-1", Some(first_delivery))
        .unwrap();

    // During a save that appends a second unconfirmed delivery, move prompt-1 to Resent directly.
    let store = runtime.owned.session_store.clone();
    let key = id.to_owned();
    crate::agent::agent_write_hook::before_next_write(id, move || {
        let moved = store
            .write()
            .move_trigger_delivery(
                &key,
                "prompt-1",
                crate::session::TriggerDeliveryState::NotConfirmed,
                crate::session::TriggerDeliveryState::Resent,
            )
            .unwrap();
        assert!(moved.is_some());
    });
    let second_delivery = crate::session::TriggerDelivery::not_confirmed(
        "prompt-2",
        trigger.id(),
        agent,
        crate::session::PromptOrigin::Schedule,
        "check",
        crate::session::AgentTriggerBusyPolicy::Steer,
        2_000,
    );
    runtime
        .owned
        .settle_steered_firing(id, None, "prompt-2", Some(second_delivery))
        .unwrap();

    let after = runtime.owned.session_store.get_session(id).unwrap();
    let p1 = after
        .trigger_deliveries()
        .iter()
        .find(|d| d.prompt_id() == "prompt-1")
        .unwrap();
    let p2 = after
        .trigger_deliveries()
        .iter()
        .find(|d| d.prompt_id() == "prompt-2")
        .unwrap();
    assert_eq!(
        p1.state(),
        crate::session::TriggerDeliveryState::Resent,
        "concurrent move to Resent during save must not be overwritten in memory"
    );
    assert_eq!(
        p2.state(),
        crate::session::TriggerDeliveryState::NotConfirmed
    );
}
