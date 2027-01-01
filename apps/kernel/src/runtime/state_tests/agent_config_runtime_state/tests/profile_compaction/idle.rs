// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2497_an_idle_assistant_shortens_a_long_conversation_after_55_minutes() {
    crate::test_support::isolated_env_test!();
    let (root, _app, runtime, _room, _agent, run, _) = compact_session_fixture(false, true).await;
    let marker = root.path().join("started");
    std::fs::write(root.path().join("release"), b"").unwrap();
    let idle_cutoff = run.last_output_at_ms() + 3_300_000;
    // An attached client keeps polling a quiet provider.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let providers = &runtime.owned.provider_store;
    providers.enqueue_structured_output_poll(run.id()).unwrap();
    let polled = providers.get_run(run.id()).unwrap();
    assert!(polled.last_activity_at_ms() > run.last_output_at_ms() + 1);
    assert_eq!(polled.last_output_at_ms(), run.last_output_at_ms());
    runtime
        .reap_idle_provider_processes(idle_cutoff - 1)
        .await
        .unwrap();
    assert!(!marker.exists(), "keep the warm conversation");
    assert!(runtime
        .owned
        .idle_compaction_attempts
        .lock()
        .unwrap()
        .is_empty());
    runtime
        .reap_idle_provider_processes(idle_cutoff + 1)
        .await
        .unwrap();
    wait_for_compaction_marker(&marker).await;
    assert!(std::fs::read_to_string(marker)
        .unwrap()
        .contains("/compact"));
}

async fn wait_for_compaction_marker(marker: &std::path::Path) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Claude should have received /compact");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2497_only_the_bound_call_agent_after_the_call_and_tools_finish() {
    crate::test_support::isolated_env_test!();
    let (root, _app, runtime, room, agent, run) = compact_fixture().await;
    let marker = root.path().join("started");
    std::fs::write(root.path().join("release"), b"").unwrap();
    let now = run.last_activity_at_ms() + 3_600_001;
    let skip = || async {
        runtime.reap_idle_provider_processes(now).await.unwrap();
        assert!(runtime
            .owned
            .idle_compaction_attempts
            .lock()
            .unwrap()
            .is_empty());
        assert!(!marker.exists());
    };
    skip().await;
    let calls = runtime.calls();
    calls
        .update_policy_and_call_agent(
            crate::calls::CallPolicy::default(),
            Some(crate::calls::CallAgentRef {
                session_id: room,
                agent_id: agent,
            }),
        )
        .unwrap();
    calls.watch_modem().await;
    let (modem, _) = calls.test_parts();
    let call = modem.simulate_incoming_call("0", "+15550123").unwrap();
    let ringing = calls.reconcile(0).await.unwrap().pop().unwrap();
    assert!(calls.call_open());
    skip().await;
    calls
        .answer(
            &ringing.call_id,
            crate::local::CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap();
    skip().await;
    modem.remote_hangup("0", &call.id).unwrap();
    calls.reconcile(0).await.unwrap();
    assert!(!calls.call_open());
    let tool = runtime
        .owned
        .runtime_tool_call_activity
        .begin([run.id().to_owned()], Default::default());
    skip().await;
    drop(tool);
    let usage = run.usage();
    let set = |context_tokens| {
        runtime
            .owned
            .provider_store
            .record_observed_usage(
                run.id(),
                ProviderRunTokenUsage {
                    context_tokens,
                    ..usage
                },
            )
            .unwrap()
    };
    set(Some(100_000));
    skip().await;
    set(None);
    skip().await;
    set(Some(100_001));
    runtime.reap_idle_provider_processes(now).await.unwrap();
    wait_for_compaction_marker(&marker).await;
    let mailbox = runtime.owned.provider_store.run_actor_mailbox();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while mailbox.structured_prompt_io_in_flight(run.id()) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    std::fs::remove_file(&marker).unwrap();
    runtime
        .reap_idle_provider_processes(now + 3_600_000)
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !marker.exists(),
        "stale usage must not cause another compact"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2497_queue_or_turn_takes_priority() {
    crate::test_support::isolated_env_test!();
    let (root, app, runtime, room, agent, run, _) = compact_session_fixture(false, true).await;
    let now = run.last_activity_at_ms() + 3_600_001;
    sync_active_prompt(&app, &room, &agent).await;
    runtime.reap_idle_provider_processes(now).await.unwrap();
    assert!(runtime
        .owned
        .idle_compaction_attempts
        .lock()
        .unwrap()
        .is_empty());
    let snapshot = runtime.owned.session_store.get_session(&room).unwrap();
    runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(
            &snapshot,
            crate::session::PromptQueueItem::new(
                "waiting",
                "fixture",
                &agent,
                "waiting",
                crate::session::PromptStatus::Queued,
            ),
            true,
        )
        .unwrap();
    app.lock()
        .await
        .prompt_owner_sync_external_active_prompt(&room, &agent, None)
        .unwrap();
    runtime.reap_idle_provider_processes(now).await.unwrap();
    assert!(runtime
        .owned
        .idle_compaction_attempts
        .lock()
        .unwrap()
        .is_empty());
    assert!(!root.path().join("started").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2497_ringing_interrupts_compaction_before_its_reply() {
    crate::test_support::isolated_env_test!();
    let (root, _app, runtime, _, _, run, _) = compact_session_fixture(false, true).await;
    runtime
        .reap_idle_provider_processes(run.last_activity_at_ms() + 3_600_001)
        .await
        .unwrap();
    wait_for_compaction_marker(&root.path().join("started")).await;
    let calls = runtime.calls();
    calls.watch_modem().await;
    let (modem, _) = calls.test_parts();
    modem.simulate_incoming_call("0", "+15550123").unwrap();
    calls.reconcile(0).await.unwrap();
    assert!(calls.call_open());
    let mailbox = runtime.owned.provider_store.run_actor_mailbox();
    tokio::time::timeout(std::time::Duration::from_millis(1500), async {
        while mailbox.structured_prompt_io_in_flight(run.id()) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("ring must interrupt the three-second stand-in");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2497_new_prompt_interrupts_compaction_and_reaches_the_provider() {
    crate::test_support::isolated_env_test!();
    let (root, app, runtime, room, agent, run, _) = compact_session_fixture(false, true).await;
    runtime
        .reap_idle_provider_processes(run.last_activity_at_ms() + 3_600_001)
        .await
        .unwrap();
    wait_for_compaction_marker(&root.path().join("started")).await;
    sync_active_prompt(&app, &room, &agent).await;
    let receipt = runtime
        .owned
        .provider_store
        .enqueue_structured_prompt_submit(
            room,
            run.id().to_owned(),
            agent,
            "active-prompt".into(),
            "active-prompt",
            &run,
            "surviving queued request",
            "",
            &[],
            crate::prompt_assembly::PromptAssemblyMode::NormalProviderTurn,
            None,
            false,
            None,
        )
        .unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_millis(1500), receipt)
        .await
        .expect("prompt should preempt the three-second stand-in")
        .unwrap();
    assert!(matches!(
        result,
        crate::provider::ProviderPromptSubmitReceipt::Accepted
    ));
    let submitted = root.path().join("surviving-submitted");
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while !submitted.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    std::fs::write(root.path().join("release"), b"").unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_3205_read_aloud_does_not_block_idle_compaction() {
    crate::test_support::isolated_env_test!();
    let (root, _app, runtime, room, agent, run, _) = compact_session_fixture(false, true).await;
    let marker = root.path().join("started");
    std::fs::write(root.path().join("release"), b"").unwrap();
    let read_aloud = runtime
        .voice_conversations()
        .start_read_aloud(crate::voice::conversation::NewReadAloud {
            owner_id: run.owner_user_id().to_owned(),
            from_device_screen: true,
            target: crate::local::VoiceConversationTarget {
                session_id: room.clone(),
                agent_id: agent.clone(),
            },
            agent_name: "Assistant".to_owned(),
            voice: runtime.voice_service(),
            vault: None,
            vault_open: None,
        })
        .await
        .unwrap();
    assert!(!runtime
        .voice_conversations()
        .list(run.owner_user_id())
        .is_empty());
    assert!(!runtime
        .voice_conversations()
        .has_live_conversation(run.owner_user_id()));
    runtime
        .reap_idle_provider_processes(run.last_output_at_ms() + 3_600_001)
        .await
        .unwrap();
    wait_for_compaction_marker(&marker).await;
    let _ = runtime
        .voice_conversations()
        .end(run.owner_user_id(), &read_aloud.conversation_id, "test")
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_3205_talk_press_interrupts_compaction_before_its_reply() {
    crate::test_support::isolated_env_test!();
    let (root, _app, runtime, _, _, run, _) = compact_session_fixture(false, true).await;
    runtime
        .reap_idle_provider_processes(run.last_activity_at_ms() + 3_300_001)
        .await
        .unwrap();
    wait_for_compaction_marker(&root.path().join("started")).await;
    runtime
        .owned
        .device
        .show_talk(Some(crate::local::LockTalk::new(
            crate::local::LockTalkState::Listening,
        )));
    assert!(runtime.owned.device.talk().is_some());
    let mailbox = runtime.owned.provider_store.run_actor_mailbox();
    tokio::time::timeout(std::time::Duration::from_millis(1500), async {
        while mailbox.structured_prompt_io_in_flight(run.id()) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("double-press talk must interrupt the three-second stand-in");
    runtime.owned.device.show_talk(None);
}
