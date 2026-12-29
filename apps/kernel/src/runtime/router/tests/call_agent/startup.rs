//! A refused provider launch must be distinguishable from ordinary startup on the phone.
use super::*;
use crate::account_profile::ProviderAccountAuthState;

const OWNER: &str = crate::session::DEFAULT_LOCAL_USER_ID;
const CLAUDE: (&str, &str) = ("claude", "claude-fable-5");

fn select(harness: &LocalRouterTestHarness, provider: &str, model: &str, profile: String) {
    harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: policy_with(crate::calls::CallAgentChoice {
                provider: provider.into(),
                model: model.into(),
                account_id: Some(profile),
                system_prompt_additions: None,
            }),
        }))
        .unwrap();
    let state = harness.runtime_state();
    harness.block_on_test_task(state.reconcile_calls(ModemSignal::Modems));
}

fn reason(harness: &LocalRouterTestHarness) -> String {
    let LocalDaemonResponse::Call {
        result: CallResult::Status { status },
    } = harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: CallCommand::Status,
        }))
        .unwrap()
    else {
        panic!("phone status")
    };
    unavailable_reason(&status)
}

#[test]
fn locked_start_names_the_phone_and_keeps_the_existing_unlock_action() {
    crate::test_support::isolated_env_test!();
    let dir = crate::test_support::TestTempDir::new("phone-startup");
    let vault = dir.path().join("vault.json");
    let mut config = phone_config();
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    config.user_config.credential_vault.unlock_policy =
        crate::config::CredentialVaultUnlockPolicy::Always;
    let harness = LocalRouterTestHarness::with_config(config.clone());
    let registry = harness.with_app(|app| app.provider_account_profile_registry());
    let profile = registry.create_managed(OWNER, "claude", "Private").unwrap();
    crate::secret::unlock_chariox_encrypted_vault(
        &vault,
        &format!("test-{}", rand::random::<u64>()),
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .unwrap();
    crate::provider::store_provider_account_credential(
        &config,
        OWNER,
        "claude",
        &profile.profile_id,
        "test-only",
        false,
    )
    .unwrap();
    crate::test_support::authenticate_provider_account(
        &registry,
        OWNER,
        "claude",
        &profile.profile_id,
    )
    .unwrap();
    select(&harness, "claude", "claude-fable-5", profile.profile_id);
    crate::secret::lock_chariox_encrypted_vault(&vault).unwrap();
    crate::secret::clear_vault_secret_process_cache().unwrap();

    let state = harness.runtime_state();
    let bound = state.calls().call_agent_ref().unwrap();
    let warm = harness.spawn_test_task(async move { state.warm_call_agent(None).await });
    let deadline = Instant::now() + Duration::from_secs(8);
    let interaction_id = loop {
        let LocalDaemonResponse::PersonInbox { cards, .. } = harness
            .dispatch(LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest))
            .unwrap()
        else {
            panic!("expected the owner's inbox");
        };
        if let Some(request) = cards.iter().find(|card| {
            card.session_id == bound.session_id
                && matches!(&card.body, PersonInboxCardBody::NeedsYou { interaction }
                    if interaction.card_type() == "vault_unlock" && interaction.choice("unlock_kernel").is_some())
        }) {
            break request.card_id.clone();
        }
        assert!(
            !warm.is_finished() && Instant::now() < deadline,
            "missing owner action: {}",
            reason(&harness)
        );
        harness.block_on_test_task(async { tokio::time::sleep(Duration::from_millis(10)).await });
    };
    let expected = "Unlock the Vault on this phone to start the call agent.";
    assert_eq!(reason(&harness), expected);
    harness
        .dispatch(LocalDaemonRequest::RespondToInteraction(
            RespondToInteractionRequest {
                session_id: bound.session_id,
                interaction_id,
                choice_id: "cancel".into(),
                custom_reply: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            },
        ))
        .unwrap();
    assert!(harness.block_on_test_task(warm).unwrap().is_err());
    assert_eq!(reason(&harness), expected);
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault)
            .unwrap()
            .unlocked
    );
}

fn failed_start(
    (provider, model): (&str, &str),
    auth: Option<ProviderAccountAuthState>,
    check: impl FnOnce(&str),
) {
    let harness = LocalRouterTestHarness::with_config(phone_config());
    let registry = harness.with_app(|app| app.provider_account_profile_registry());
    let profile = registry.create_managed(OWNER, provider, "Private").unwrap();
    let id = &profile.profile_id;
    crate::test_support::authenticate_provider_account(&registry, OWNER, provider, id).unwrap();
    select(&harness, provider, model, id.clone());
    match auth {
        None => {
            registry.remove_registration(OWNER, provider, id).unwrap();
        }
        Some(ProviderAccountAuthState::Authenticated) => {
            crate::test_support::exhaust_provider_account(
                &registry,
                OWNER,
                provider,
                id,
                crate::session::unix_epoch_ms() + 600_000,
            )
            .unwrap();
        }
        Some(state) => {
            registry
                .update_observation(OWNER, provider, id, state, None, None, None, None)
                .unwrap();
        }
    }
    let runtime = harness.runtime_state();
    let seen = runtime.calls().changes().sequence();
    assert!(harness
        .block_on_test_task(runtime.warm_call_agent(None))
        .is_err());
    check(&reason(&harness));
    assert!(runtime.calls().changes().sequence() > seen);
    harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: policy_with(stub_choice()),
        }))
        .unwrap();
    assert!(reason(&harness).contains("getting ready"));
}

#[test]
fn removed_account() {
    crate::test_support::isolated_env_test!();
    failed_start(CLAUDE, None, |got| {
        assert_eq!(
            got,
            "The selected account is unavailable. Choose another account in Phone settings."
        );
    });
}

#[test]
fn unverified_account() {
    crate::test_support::isolated_env_test!();
    failed_start(CLAUDE, Some(ProviderAccountAuthState::Unknown), |got| {
        assert_eq!(
            got,
            "The selected account hasn’t been verified. Check it in Accounts."
        );
    });
}

#[test]
fn expired_sign_in() {
    crate::test_support::isolated_env_test!();
    failed_start(CLAUDE, Some(ProviderAccountAuthState::Expired), |got| {
        assert_eq!(
            got,
            "Its account Private needs sign-in. Sign in to it or choose another account for the call agent in Phone settings."
        );
    });
}

#[test]
fn exhausted_allowance() {
    crate::test_support::isolated_env_test!();
    // Claude also draws credits, so only Codex is blocked by the one exhausted allowance the fixture sets.
    failed_start(
        ("codex", "gpt-6.1-sol"),
        Some(ProviderAccountAuthState::Authenticated),
        |got| {
            assert!(
                got.starts_with("Its account Private reached its usage limit until ")
                    && got.ends_with(
                        " UTC. Choose another account for the call agent in Phone settings."
                    ),
                "unexpected refusal reason: {got}"
            );
        },
    );
}

#[test]
fn repeated_discovery_failure_is_not_progress() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::before_discovery();
    let runtime = rig.harness.runtime_state();
    let run = rig
        .harness
        .block_on_test_task(runtime.warm_call_agent(None))
        .unwrap()
        .unwrap();
    assert!(unavailable_reason(&rig.status()).contains("getting ready"));
    let _retry = rig
        .harness
        .block_on_test_task(runtime.warm_call_agent(Some(&run)));
    assert_eq!(
        unavailable_reason(&rig.status()),
        "The call agent couldn’t connect to Phone. Try setting it up again."
    );
}

#[test]
fn a_start_that_works_after_a_failure_clears_the_cause() {
    use crate::calls::CallAgentStartBlock::AccountUnverified;
    crate::test_support::isolated_env_test!();
    let rig = Rig::before_discovery();
    let runtime = rig.harness.runtime_state();
    // The earlier run is gone and the account was the problem; then the account works again.
    rig.harness
        .with_app_mut(|app| app.end_agent_provider_run(&rig.session_id, &rig.agent_id))
        .unwrap();
    runtime.calls().set_start_block(Some(AccountUnverified));
    assert_eq!(
        unavailable_reason(&rig.status()),
        "The selected account hasn’t been verified. Check it in Accounts."
    );
    rig.harness
        .block_on_test_task(runtime.warm_call_agent(None))
        .unwrap();
    assert!(unavailable_reason(&rig.status()).contains("getting ready"));
}

#[test]
fn a_cause_found_for_a_replaced_call_agent_is_not_recorded() {
    use crate::calls::CallAgentStartBlock::Failed;
    crate::test_support::isolated_env_test!();
    let rig = Rig::before_discovery();
    let runtime = rig.harness.runtime_state();
    let chosen = runtime.calls().policy().call_agent;
    rig.harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: policy_with(crate::calls::CallAgentChoice {
                model: "another-model".into(),
                ..stub_choice()
            }),
        }))
        .unwrap();
    // A warm that began before the change reports its failure afterwards.
    runtime.record_start_block(&chosen, Failed);
    assert_eq!(runtime.calls().start_block(), None);
}

#[test]
fn row_2836_old_call_words_and_brief_survive_kernel_restarts_and_explicit_delete_removes_them() {
    use crate::history::{
        AgentHandoffBrief, HistoryEventTurnContext, OperationalHistoryStore, SessionHistoryEntry,
    };
    use crate::local::{
        DeleteSessionRequest, GetSessionHistoryOutlineRequest, SearchRecallRequest,
    };
    use crate::terminal::TerminalOutputKind;

    crate::test_support::isolated_env_test!();
    let config = phone_config();
    let (session_id, agent_id) = {
        let harness = LocalRouterTestHarness::with_config(config.clone());
        harness
            .dispatch(LocalDaemonRequest::Call(CallRequest {
                command: policy_with(stub_choice()),
            }))
            .unwrap();
        let bound = harness
            .runtime_state()
            .calls()
            .call_agent_ref()
            .expect("call agent bound");
        let store = OperationalHistoryStore::open(config.operational_history_path()).unwrap();
        let turn = |prompt: Option<&str>| HistoryEventTurnContext {
            prompt_id: prompt.map(str::to_owned),
            ..Default::default()
        };
        let old_prompt =
            "Phone call from Mia Berg (call call-7). Ask about CEDARNOTE_2836.\n\nCEDARNOTE_2836 \
             Friday.\n\nYou are on the call now. Speak.";
        store
            .append_transcript(
                &SessionHistoryEntry::user_prompt(
                    &bound.session_id,
                    "a-1",
                    &bound.agent_id,
                    old_prompt,
                ),
                turn(Some("p-old-call")),
            )
            .unwrap();
        store
            .append_transcript(
                &SessionHistoryEntry::provider_output(
                    &bound.session_id,
                    "run-old",
                    Some(&bound.agent_id),
                    TerminalOutputKind::ProviderOutput,
                    None,
                    "She confirmed CEDARNOTE_2836 for Friday.".to_owned(),
                ),
                turn(Some("p-old-call")),
            )
            .unwrap();
        store
            .append_transcript(
                &SessionHistoryEntry::provider_output(
                    &bound.session_id,
                    "run-old",
                    Some(&bound.agent_id),
                    TerminalOutputKind::ProviderOutput,
                    None,
                    "Follow-up summary: CEDARNOTE_2836.".to_owned(),
                ),
                turn(None),
            )
            .unwrap();
        store
            .save_agent_handoff_brief(
                &bound.session_id,
                &bound.agent_id,
                &AgentHandoffBrief {
                    brief: "Earlier call with Mia Berg covered CEDARNOTE_2836.".to_owned(),
                    covered_through_sequence: 100,
                },
            )
            .unwrap();
        (bound.session_id, bound.agent_id)
    };

    // Restart twice through the real call-agent startup loop (`keep_call_agent_ready` with a Watching modem).
    for start in 1..=2 {
        let harness = LocalRouterTestHarness::with_config(config.clone());
        let state = harness.runtime_state();
        harness.block_on_test_task(state.reconcile_calls(ModemSignal::Modems));
        assert!(
            matches!(
                state.calls().modem_state(),
                crate::local::CallModemState::Watching { .. }
            ),
            "start {start}: fake modem must enter Watching state"
        );
        let ready_state = state.clone();
        let ready_task =
            harness.spawn_test_task(async move { ready_state.keep_call_agent_ready().await });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let warmed = harness.with_app(|app| {
                app.providers()
                    .get_run_for_agent(&session_id, &agent_id)
                    .is_some()
            });
            if warmed {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "start {start}: keep_call_agent_ready did not warm call agent in time"
            );
            harness
                .block_on_test_task(async { tokio::time::sleep(Duration::from_millis(10)).await });
        }
        ready_task.abort();

        let LocalDaemonResponse::RecallEvents { events, .. } = harness
            .dispatch(LocalDaemonRequest::SearchRecall(SearchRecallRequest {
                query: "CEDARNOTE_2836".into(),
                session_id: Some(session_id.clone()),
                agent_id: None,
                provider: None,
                model: None,
                workflow_id: None,
                machine_id: None,
                repo_root: None,
                worktree_path: None,
                kind: None,
                after_sequence: None,
                limit: Some(20),
            }))
            .unwrap()
        else {
            panic!("expected RecallEvents");
        };
        let contents: Vec<&str> = events
            .iter()
            .filter_map(|event| event.content.as_deref())
            .collect();
        assert!(
            contents
                .iter()
                .any(|text| text.contains("Ask about CEDARNOTE_2836")),
            "start {start}: old call prompt must stay intact and searchable, got {contents:?}"
        );
        assert!(
            contents
                .iter()
                .any(|text| text.contains("She confirmed CEDARNOTE_2836 for Friday.")),
            "start {start}: old call answer must stay intact and searchable, got {contents:?}"
        );
        assert!(
            contents
                .iter()
                .any(|text| text.contains("Follow-up summary: CEDARNOTE_2836.")),
            "start {start}: old call summary must stay intact and searchable, got {contents:?}"
        );

        let LocalDaemonResponse::SessionHistoryOutline { agents, .. } = harness
            .dispatch(LocalDaemonRequest::GetSessionHistoryOutline(
                GetSessionHistoryOutlineRequest {
                    session_id: session_id.clone(),
                    agent_ids: Some(vec![agent_id.clone()]),
                    latest_prompt_count: Some(10),
                    cursor: None,
                    after_sequence: None,
                    include_prefetched_content: true,
                },
            ))
            .unwrap()
        else {
            panic!("expected SessionHistoryOutline");
        };
        let outline_json = serde_json::to_string(&agents).unwrap();
        assert!(
            outline_json.contains("Ask about CEDARNOTE_2836")
                && outline_json.contains("She confirmed CEDARNOTE_2836 for Friday."),
            "start {start}: old call words must remain readable in session outline: {outline_json}"
        );

        let store = OperationalHistoryStore::open(config.operational_history_path()).unwrap();
        let brief = store
            .load_agent_handoff_brief(&session_id, &agent_id)
            .unwrap()
            .expect("handoff brief must stay intact across restarts");
        assert!(
            brief.brief.contains("CEDARNOTE_2836"),
            "start {start}: handoff brief content lost: {:?}",
            brief.brief
        );

        if start == 2 {
            // After restart, a new call started for another caller must not receive CEDARNOTE_2836
            // from stored Room history or the stored handoff brief.
            let run = harness.with_app(|app| {
                app.providers()
                    .get_run_for_agent(&session_id, &agent_id)
                    .expect("warmed call agent run")
                    .clone()
            });
            let token = run
                .runtime_mcp_auth_token()
                .expect("call agent MCP token")
                .to_string();
            harness.list_mcp_tools(&token);

            let (modem, _) = state.calls().test_parts();
            modem.simulate_incoming_call("0", "+491709990000").unwrap();
            harness.block_on_test_task(state.reconcile_calls(ModemSignal::Calls));
            let LocalDaemonResponse::Call {
                result: CallResult::Status { status },
            } = harness
                .dispatch(LocalDaemonRequest::Call(CallRequest {
                    command: CallCommand::Status,
                }))
                .unwrap()
            else {
                panic!("expected phone status");
            };
            let new_call = status
                .open_calls
                .into_iter()
                .map(|open| open.call)
                .find(|call| call.number.as_deref() == Some("+491709990000"))
                .expect("new incoming call ringing");
            harness
                .dispatch(LocalDaemonRequest::Call(CallRequest {
                    command: CallCommand::Answer {
                        call_id: new_call.call_id.clone(),
                        handler: CallHandlerChoice::Agent {
                            instruction: "Take a message for Jonas.".into(),
                        },
                    },
                }))
                .unwrap();

            let call_deadline = Instant::now() + Duration::from_secs(10);
            let call_prompt = loop {
                if let Some(prompt) = harness.with_app(|app| {
                    app.sessions()
                        .get_session(&session_id)
                        .ok()
                        .and_then(|session| session.active_prompt_for_agent(&agent_id).cloned())
                }) {
                    break prompt;
                }
                assert!(
                    Instant::now() < call_deadline,
                    "new call did not start a call-agent turn in time"
                );
                harness.block_on_test_task(async {
                    tokio::time::sleep(Duration::from_millis(10)).await
                });
            };
            assert!(
                state.owned.calls.is_call_turn(call_prompt.id())
                    || call_prompt.id().starts_with("phone-call-"),
                "expected kernel phone-call turn id, got {}",
                call_prompt.id()
            );
            assert!(
                call_prompt
                    .text_for_provider()
                    .contains("Take a message for Jonas."),
                "new call prompt missing instruction: {}",
                call_prompt.text_for_provider()
            );
            assert!(
                !call_prompt.text_for_provider().contains("CEDARNOTE_2836"),
                "new call prompt leaked old call words: {}",
                call_prompt.text_for_provider()
            );
            assert!(
                state
                    .owned
                    .context_handoff_for_dispatch(
                        &session_id,
                        &agent_id,
                        &run,
                        call_prompt.id(),
                        false,
                    )
                    .unwrap()
                    .is_none(),
                "new phone-call turn must not receive a context handoff from prior Room history"
            );
            let dispatched_call_prompt = state
                .owned
                .prompt_with_pending_context_handoff(
                    &session_id,
                    &agent_id,
                    &run,
                    call_prompt.id(),
                    call_prompt.text_for_provider(),
                    false,
                )
                .unwrap();
            assert_eq!(
                dispatched_call_prompt,
                call_prompt.text_for_provider(),
                "dispatched phone-call turn must not have prior Room history injected"
            );
            assert!(
                !dispatched_call_prompt.contains("CEDARNOTE_2836"),
                "dispatched phone-call turn leaked old call words: {dispatched_call_prompt}"
            );
            // Provider acceptance of a withheld phone-call turn must neither mark the run as
            // holding Room history nor consume any pending handoff.
            state.owned.consume_pending_context_handoff(
                &session_id,
                &agent_id,
                Some(call_prompt.id()),
                &run,
            );
            state.owned.consume_delivered_turn_context(
                &session_id,
                &agent_id,
                call_prompt.id(),
                &run,
            );
            crate::app::NativePromptHandoffPolicy::accepted(
                &state.owned,
                &session_id,
                &agent_id,
                run.id(),
                Some(call_prompt.id()),
            )
            .unwrap();
            crate::app::NativePromptHandoffPolicy::accepted(
                &state.owned,
                &session_id,
                &agent_id,
                run.id(),
                None,
            )
            .unwrap();
            assert!(
                !state
                    .owned
                    .pending_agent_context_handoffs
                    .run_holds_conversation(&session_id, &agent_id, &run),
                "accepting a withheld phone-call turn must not mark the run as holding Room history"
            );

            harness
                .dispatch(LocalDaemonRequest::Call(CallRequest {
                    command: CallCommand::Hangup {
                        call_id: new_call.call_id,
                    },
                }))
                .unwrap();
            let hangup_deadline = Instant::now() + Duration::from_secs(10);
            while state
                .owned
                .calls
                .active_agent_call_of(&session_id, &agent_id)
                .is_some()
            {
                assert!(
                    Instant::now() < hangup_deadline,
                    "new call did not clear active call state after Hangup"
                );
                harness.block_on_test_task(async {
                    tokio::time::sleep(Duration::from_millis(10)).await
                });
            }
            // Even a late acceptance callback arriving after Hangup for the call turn ID must not
            // mark the run as holding Room history.
            state.owned.consume_pending_context_handoff(
                &session_id,
                &agent_id,
                Some(call_prompt.id()),
                &run,
            );
            assert!(
                !state
                    .owned
                    .pending_agent_context_handoffs
                    .run_holds_conversation(&session_id, &agent_id, &run),
                "late phone-call acceptance after Hangup must not mark the run as holding Room history"
            );

            // Control check: once off the call, stored Room history/brief IS still delivered to
            // this same run on an ordinary Room turn, and only ordinary-turn acceptance marks the
            // run as holding conversation.
            let non_call_injected = state
                .owned
                .prompt_with_pending_context_handoff(
                    &session_id,
                    &agent_id,
                    &run,
                    "prompt-person-followup",
                    "Follow up on Mia's call",
                    false,
                )
                .unwrap();
            assert!(
                non_call_injected.contains("CEDARNOTE_2836"),
                "control check expected stored CEDARNOTE_2836 in non-call handoff: {non_call_injected}"
            );
            state.owned.consume_pending_context_handoff(
                &session_id,
                &agent_id,
                Some("prompt-person-followup"),
                &run,
            );
            assert!(
                state
                    .owned
                    .pending_agent_context_handoffs
                    .run_holds_conversation(&session_id, &agent_id, &run),
                "accepting an ordinary Room turn must mark the run as holding Room history"
            );

            // End the first call's active prompt so the agent is idle for the second call.
            harness.with_app_mut(|app| {
                app.prompt_owner_complete_active_prompt_only(&session_id, &agent_id)
                    .expect("first call turn should complete");
            });

            // A pre-existing explicit pending handoff must also stay pending across an accepted
            // phone call and still be delivered to the next ordinary Room turn after Hangup.
            state
                .owned
                .prepare_agent_fork_context_handoff(&run, &agent_id, &run);
            assert!(
                state
                    .owned
                    .pending_agent_context_handoffs
                    .peek_matching(&session_id, &agent_id, &run)
                    .is_some(),
                "expected pre-existing explicit pending handoff"
            );
            modem.simulate_incoming_call("0", "+491709990001").unwrap();
            harness.block_on_test_task(state.reconcile_calls(ModemSignal::Calls));
            let LocalDaemonResponse::Call {
                result: CallResult::Status { status },
            } = harness
                .dispatch(LocalDaemonRequest::Call(CallRequest {
                    command: CallCommand::Status,
                }))
                .unwrap()
            else {
                panic!("expected phone status for second call");
            };
            let second_call = status
                .open_calls
                .into_iter()
                .map(|open| open.call)
                .find(|call| call.number.as_deref() == Some("+491709990001"))
                .expect("second incoming call ringing");
            harness
                .dispatch(LocalDaemonRequest::Call(CallRequest {
                    command: CallCommand::Answer {
                        call_id: second_call.call_id.clone(),
                        handler: CallHandlerChoice::Agent {
                            instruction: "Take a message for Lena.".into(),
                        },
                    },
                }))
                .unwrap();
            let second_deadline = Instant::now() + Duration::from_secs(10);
            let second_call_prompt = loop {
                if let Some(prompt) = harness.with_app(|app| {
                    app.sessions()
                        .get_session(&session_id)
                        .ok()
                        .and_then(|session| {
                            session
                                .active_prompt_for_agent(&agent_id)
                                .into_iter()
                                .chain(
                                    session
                                        .queued_prompts_for_agent(&agent_id)
                                        .into_iter()
                                        .flatten(),
                                )
                                .find(|prompt| {
                                    prompt
                                        .text_for_provider()
                                        .contains("Take a message for Lena.")
                                })
                                .cloned()
                        })
                }) {
                    break prompt;
                }
                assert!(
                    Instant::now() < second_deadline,
                    "second call did not start a call-agent turn in time"
                );
                harness.block_on_test_task(async {
                    tokio::time::sleep(Duration::from_millis(10)).await
                });
            };
            assert!(
                state
                    .owned
                    .context_handoff_for_dispatch(
                        &session_id,
                        &agent_id,
                        &run,
                        second_call_prompt.id(),
                        false,
                    )
                    .unwrap()
                    .is_none(),
                "phone-call turn must withhold pre-existing pending handoff"
            );
            state.owned.consume_pending_context_handoff(
                &session_id,
                &agent_id,
                Some(second_call_prompt.id()),
                &run,
            );
            crate::app::NativePromptHandoffPolicy::accepted(
                &state.owned,
                &session_id,
                &agent_id,
                run.id(),
                Some(second_call_prompt.id()),
            )
            .unwrap();
            assert!(
                state
                    .owned
                    .pending_agent_context_handoffs
                    .peek_matching(&session_id, &agent_id, &run)
                    .is_some(),
                "accepting a phone-call turn must preserve a pre-existing pending handoff"
            );
            harness
                .dispatch(LocalDaemonRequest::Call(CallRequest {
                    command: CallCommand::Hangup {
                        call_id: second_call.call_id,
                    },
                }))
                .unwrap();
            let second_hangup_deadline = Instant::now() + Duration::from_secs(10);
            while state
                .owned
                .calls
                .active_agent_call_of(&session_id, &agent_id)
                .is_some()
            {
                assert!(
                    Instant::now() < second_hangup_deadline,
                    "second call did not clear active call state after Hangup"
                );
                harness.block_on_test_task(async {
                    tokio::time::sleep(Duration::from_millis(10)).await
                });
            }
            let after_second_call = state
                .owned
                .prompt_with_pending_context_handoff(
                    &session_id,
                    &agent_id,
                    &run,
                    "prompt-person-after-second-call",
                    "Follow up after Lena's call",
                    false,
                )
                .unwrap();
            assert!(
                after_second_call.contains("CEDARNOTE_2836"),
                "preserved pending handoff must be delivered after Hangup: {after_second_call}"
            );
            state.owned.consume_pending_context_handoff(
                &session_id,
                &agent_id,
                Some("prompt-person-after-second-call"),
                &run,
            );
            assert!(
                state
                    .owned
                    .pending_agent_context_handoffs
                    .peek_matching(&session_id, &agent_id, &run)
                    .is_none(),
                "accepting the post-Hangup ordinary turn must consume the pending handoff"
            );

            // Explicit deletion by the person must still delete every word and handoff brief completely.
            harness
                .dispatch(LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                    session_ref: session_id.clone(),
                    workspace_id: None,
                }))
                .unwrap();
            let LocalDaemonResponse::RecallEvents { events, .. } = harness
                .dispatch(LocalDaemonRequest::SearchRecall(SearchRecallRequest {
                    query: "CEDARNOTE_2836".into(),
                    session_id: None,
                    agent_id: None,
                    provider: None,
                    model: None,
                    workflow_id: None,
                    machine_id: None,
                    repo_root: None,
                    worktree_path: None,
                    kind: None,
                    after_sequence: None,
                    limit: Some(20),
                }))
                .unwrap()
            else {
                panic!("expected RecallEvents after delete");
            };
            assert!(
                events.is_empty(),
                "explicit DeleteSession must remove all old call words from search: {events:?}"
            );
            assert!(
                store
                    .load_agent_handoff_brief(&session_id, &agent_id)
                    .unwrap()
                    .is_none(),
                "explicit DeleteSession must remove handoff brief"
            );
            let history_dir = config
                .operational_history_path()
                .parent()
                .unwrap()
                .to_path_buf();
            for entry in std::fs::read_dir(&history_dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_file() {
                    let bytes = std::fs::read(&path).unwrap();
                    assert!(
                        !bytes.windows(14).any(|chunk| chunk == b"CEDARNOTE_2836"),
                        "explicit DeleteSession left deleted words in {}",
                        path.display()
                    );
                }
            }
        }
    }
}
