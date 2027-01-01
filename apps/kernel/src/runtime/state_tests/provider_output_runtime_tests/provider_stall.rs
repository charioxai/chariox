// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::child_finished::{family, team_with};
use crate::runtime::state::ChildDecisionStatus;

#[tokio::test]
async fn row2982_only_the_assistants_hidden_room_reports_its_provider_stall_to_the_person() {
    use crate::runtime::state::decision_holder::DecisionHolder;

    for (label, assistant) in [("assistant-stall", true), ("hidden-worker-stall", false)] {
        let team = family(label, 0, None, true).await;
        let owned = &team.runtime.owned;
        let mut room = owned.session_store.get_session(&team.room).unwrap();
        room.set_hidden(true);
        if assistant {
            room.set_assistant(Some(crate::session::SessionAssistant::new(
                "Assistant".into(),
            )));
        }
        owned.session_store.restore_session(room);
        owned.note_prompt_started(&team.parent_run);
        let now = crate::session::unix_epoch_ms();
        for minutes in [1, 15, 16] {
            team.runtime
                .sweep_agent_lifecycle_at_for_test(now + minutes * 60_000)
                .await
                .unwrap();
            let room = owned.session_store.get_session(&team.room).unwrap();
            let alerts = stall_cards(&room, &team.parent);
            if !assistant || minutes == 1 {
                assert!(alerts.is_empty());
                continue;
            }
            assert_eq!(alerts.len(), 1);
            let alert = alerts[0];
            assert!(alert.is_pane_status());
            assert!(alert.choice("resume").is_some());
            assert!(alert.choice("cancel").is_some());
            assert_eq!(
                owned
                    .pending_interactions
                    .write()
                    .get(alert.id())
                    .unwrap()
                    .holder,
                DecisionHolder::User
            );
        }
    }
}

#[tokio::test]
async fn provider_stall_reaches_the_parent_once_with_recovery_actions() {
    let team = family("provider-stall", 2, None, true).await;
    let now = crate::session::unix_epoch_ms();
    let stalled_at = now + 10 * 60 * 1000 + 5_000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(now)
        .await
        .unwrap();
    assert!(team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap()
        .active_interactions()
        .is_empty());

    for now in [stalled_at, stalled_at + 1_000] {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(now)
            .await
            .unwrap();
    }
    let room = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let inbox = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap();
    assert_eq!(
        inbox
            .iter()
            .filter(|event| event.kind == "child_decision")
            .count(),
        2
    );
    for kid in team.kids {
        let cards = stall_cards(&room, &kid.child);
        assert_eq!(cards.len(), 1);
        let card = cards[0];
        assert!(card.is_pane_status());
        assert!(
            card.card_type().is_empty(),
            "a provider stall is never a card"
        );
        assert_eq!(
            card.level(),
            crate::session::RuntimeInteractionLevel::Critical
        );
        assert_eq!(card.shown_in_agent_id(), Some(kid.child.as_str()));
        assert!(card.message().contains("child"));
        assert!(card.message().contains("10 minutes"));
        assert!(card.message().contains("provider"));
        for choice in ["resume", "cancel", "start_fresh"] {
            assert!(card.choice(choice).is_some(), "missing {choice}");
        }
        let event = inbox
            .iter()
            .find(|event| event.payload["interaction_id"] == card.id())
            .unwrap();
        assert_eq!(event.payload["child_agent_id"], kid.child);
        assert_eq!(event.payload["detail"], card.message());
    }
}

#[tokio::test]
async fn provider_stall_clears_when_tool_output_returns() {
    let team = team_with("provider-stall-progress", None, true).await;
    let now = crate::session::unix_epoch_ms();
    let stalled_at = now + 10 * 60 * 1000 + 100;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(stalled_at)
        .await
        .unwrap();
    let before = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    assert_eq!(stall_cards(&before, &team.child).len(), 1);

    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("long-running-tool".into()),
                    bytes:
                        br#"{"id":"long-running-tool","status":"running","output":"first part"}"#
                            .to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // Time has passed the original quiet deadline. The tool update is the
    // only reason the notice clears even though the turn is still running.
    for at in [stalled_at, stalled_at + 100] {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(at)
            .await
            .unwrap();
    }
    let after = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(stall_cards(&after, &team.child).is_empty());
    let activity = team.runtime.agent_activity_for_session(&after);
    assert!(!activity[&team.child].liveness.stalled);
    assert!(activity[&team.child].busy);
    let inbox = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap();
    assert_eq!(
        inbox
            .iter()
            .filter(|event| event.kind == "child_decision")
            .count(),
        1
    );
}

#[tokio::test]
async fn provider_stall_cancel_settles_the_exact_turn() {
    let team = team_with("provider-stall-cancel", None, true).await;
    let stalled_at = crate::session::unix_epoch_ms() + 10 * 60 * 1000 + 5_000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(stalled_at)
        .await
        .unwrap();
    let room = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let cards = stall_cards(&room, &team.child);
    assert_eq!(cards.len(), 1);
    let card = cards[0];
    team.runtime
        .resolve_terminal_runtime_interaction(
            &team.room,
            card.id(),
            "cancel",
            None,
            Some(room.owner_user_id()),
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let revision = team
                .runtime
                .session_projection_session_change_sequence(&team.room);
            let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
            if room.active_prompt_for_agent(&team.child).is_none() {
                break;
            }
            team.runtime
                .wait_for_session_projection_session_change_after(&team.room, revision)
                .await;
        }
    })
    .await
    .expect("stall Cancel settles the stopped turn");
    let room = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    assert!(stall_cards(&room, &team.child).is_empty());
}

/// The provider reports a tool row for the child's turn, as a real dispatch sees it.
async fn child_tool(team: &super::child_finished::Team, id: &str, tool: &str, status: &str) {
    if !team
        .runtime
        .owned
        .prompt_activity
        .read()
        .contains_key(&team.child_run)
    {
        // What a real dispatch records when the provider takes the prompt.
        team.runtime.owned.note_prompt_started(&team.child_run);
    }
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some(id.into()),
                    bytes: serde_json::to_vec(&serde_json::json!({
                        "id": id, "tool": tool, "status": status, "input": {"command": "sleep 1200"},
                    }))
                    .unwrap(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
}

/// Row 36 (g): a 20-minute tool call is work. It raises no stall card, tells the parent nothing,
/// and the agent's row says it is running that tool since the tool started.
#[tokio::test]
async fn row36_g_a_long_tool_call_raises_no_card_and_shows_running_its_tool() {
    let team = team_with("row36-g-long-tool", None, true).await;
    let before = crate::session::unix_epoch_ms();
    child_tool(&team, "long-build", "Bash", "running").await;
    let after = crate::session::unix_epoch_ms();
    for at in [after + 20 * 60 * 1000, after + 20 * 60 * 1000 + 1_000] {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(at)
            .await
            .unwrap();
    }
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(
        stall_cards(&room, &team.child).is_empty(),
        "a running tool call raised a stall card"
    );
    let inbox = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap();
    assert!(inbox.iter().all(|event| event.kind != "child_decision"));
    let activity = team.runtime.agent_activity_for_session(&room);
    let liveness = &activity[&team.child].liveness;
    assert!(!liveness.stalled);
    let on = liveness
        .waiting_on
        .as_ref()
        .expect("the row names what runs");
    assert_eq!(serde_json::to_value(on.kind).unwrap(), "tool");
    assert_eq!(on.detail, "Bash");
    assert!(
        (before..=after).contains(&on.since_ms),
        "the row carries the tool's start time"
    );
    assert_eq!(liveness.wait_line().as_deref(), Some("running Bash"));
}

/// Row 36 (h): once the tool has ended, a provider that stays silent is a real hang: the card
/// is raised and the parent is told once.
#[tokio::test]
async fn row36_h_a_provider_hang_after_its_tool_ended_still_raises_the_card() {
    let team = team_with("row36-h-hang", None, true).await;
    child_tool(&team, "short-tool", "Bash", "running").await;
    child_tool(&team, "short-tool", "Bash", "completed").await;
    let stalled_at = crate::session::unix_epoch_ms() + 10 * 60 * 1000 + 5_000;
    for at in [stalled_at, stalled_at + 1_000] {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(at)
            .await
            .unwrap();
    }
    let room = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    assert_eq!(stall_cards(&room, &team.child).len(), 1);
    let inbox = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap();
    assert_eq!(
        inbox
            .iter()
            .filter(|event| event.kind == "child_decision")
            .count(),
        1
    );
}

/// Row 36 (i): the parent holds its child's stall card and answers it with the owner's
/// authority; a sibling that does not hold it cannot.
#[tokio::test]
async fn row36_i_the_parent_answers_its_childs_stall_card_and_a_sibling_cannot() {
    let family = super::child_finished::family("row36-i-parent", 2, None, true).await;
    let stalled_at = crate::session::unix_epoch_ms() + 10 * 60 * 1000 + 5_000;
    family
        .runtime
        .sweep_agent_lifecycle_at_for_test(stalled_at)
        .await
        .unwrap();
    let room = family
        .runtime
        .owned
        .session_store
        .get_session(&family.room)
        .unwrap();
    let (first, second) = (&family.kids[0].child, &family.kids[1].child);
    let card = stall_cards(&room, first)[0].id().to_owned();
    let refused = family
        .runtime
        .answer_child_decision(&family.room, second, &card, "cancel")
        .await;
    assert!(
        !matches!(refused, Ok(ChildDecisionStatus::Answered)),
        "a sibling answered a card it does not hold: {refused:?}"
    );
    let status = family
        .runtime
        .answer_child_decision(&family.room, &family.parent, &card, "cancel")
        .await
        .unwrap();
    assert_eq!(status, ChildDecisionStatus::Answered);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let revision = family
                .runtime
                .session_projection_session_change_sequence(&family.room);
            let room = family.runtime.owned.session_snapshot(&family.room).unwrap();
            if room.active_prompt_for_agent(first).is_none() {
                break;
            }
            family
                .runtime
                .wait_for_session_projection_session_change_after(&family.room, revision)
                .await;
        }
    })
    .await
    .expect("the parent's Cancel stops the stalled turn");
    let audit = family
        .runtime
        .owned
        .durable_state_store
        .load_subject_events_by_kind(&card, "interaction.answered", 10)
        .unwrap();
    assert_eq!(audit[0].payload["answered_by_agent"], family.parent);
}

/// Row 36 (j): Resume from the parent is acted on: the stalled turn is stopped so its request can
/// be sent again. The resend itself needs a provider that starts again, which this fixture's run
/// does not; the live drill proves it (the child's turns go cancelled, then a new one opens).
#[tokio::test]
async fn row36_j_the_parents_resume_stops_the_stalled_turn() {
    let team = team_with("row36-j-resume", None, true).await;
    let stalled_at = crate::session::unix_epoch_ms() + 10 * 60 * 1000 + 5_000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(stalled_at)
        .await
        .unwrap();
    // A sub-agent's prompts live with the prompt owner, as the stall card's own checks read them.
    let child_prompt = |team: &super::child_finished::Team| {
        let room = team
            .runtime
            .owned
            .session_store
            .get_session(&team.room)
            .unwrap();
        team.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&room, &team.child)
            .map(|prompt| prompt.id().to_owned())
    };
    let original = team.child_prompt.id().to_owned();
    assert_eq!(child_prompt(&team).as_deref(), Some(original.as_str()));
    let room = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let card = stall_cards(&room, &team.child)[0].id().to_owned();
    let status = team
        .runtime
        .answer_child_decision(&team.room, &team.parent, &card, "resume")
        .await
        .unwrap();
    assert_eq!(status, ChildDecisionStatus::Answered);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while child_prompt(&team).as_deref() == Some(original.as_str()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the parent's Resume did not stop the stalled turn"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Row 818: a Claude turn whose prompt was written right after the kernel stopped the turn
/// before it, and which runs one foreground command for 15 minutes, is running that command: no
/// card, and the row names the command. The batches are Claude's stream through the kernel's
/// own parser.
#[cfg(unix)]
#[tokio::test]
async fn row818_a_claude_command_running_15_minutes_after_a_stopped_turn_is_its_wait() {
    let team = team_with("row818-long-command", None, true).await;
    // What a real dispatch records when the provider takes the prompt.
    team.runtime.owned.note_prompt_started(&team.child_run);
    let (_fixture, batches) = crate::provider::turn_after_a_stopped_one("row818-claude-stream");
    for batch in batches {
        team.runtime
            .apply_owned_structured_output_batch(&team.room, &team.child_run, Vec::new(), batch)
            .await
            .unwrap();
    }
    let at = crate::session::unix_epoch_ms() + 15 * 60 * 1000;
    for at in [at, at + 1_000] {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(at)
            .await
            .unwrap();
    }
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(
        stall_cards(&room, &team.child).is_empty(),
        "a running command raised a stall card"
    );
    let activity = team.runtime.agent_activity_for_session_at(&room, None, at);
    let liveness = &activity[&team.child].liveness;
    assert!(!liveness.stalled);
    let on = liveness
        .waiting_on
        .as_ref()
        .expect("the row names what runs");
    assert_eq!(serde_json::to_value(on.kind).unwrap(), "tool");
    assert_eq!(on.detail, "Bash");
}

/// Row 818: a turn whose provider says nothing for 15 minutes with no tool running is still a
/// stalled provider: the card is raised.
#[tokio::test]
async fn row818_a_provider_silent_15_minutes_without_a_tool_still_raises_the_card() {
    let team = team_with("row818-silent", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);
    let at = crate::session::unix_epoch_ms() + 15 * 60 * 1000;
    for at in [at, at + 1_000] {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(at)
            .await
            .unwrap();
    }
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert_eq!(stall_cards(&room, &team.child).len(), 1);
    let activity = team.runtime.agent_activity_for_session_at(&room, None, at);
    let liveness = &activity[&team.child].liveness;
    assert!(liveness.stalled);
    let on = liveness
        .waiting_on
        .as_ref()
        .expect("it waits on its provider");
    assert_eq!(serde_json::to_value(on.kind).unwrap(), "provider");
}

/// Row 931: a provider-stall decision is not a payment or a secret; a granted external
/// coordinator (local or forwarded via gateway) resolves it and settles the stalled turn,
/// while real payments, secrets, passkey/sudo/access-grant cards, critical non-stall cards,
/// forged stall IDs, and revoked grants remain strictly refused.
#[tokio::test]
async fn row931_granted_external_agent_answers_provider_stall_and_keeps_human_only_cards_refused() {
    use crate::local::{
        KernelConnectionClass, LocalDaemonRequest, OnBehalfOf, RespondToInteractionRequest,
    };
    use crate::runtime::command::{KernelCaller, KernelCallerKind};
    use crate::runtime::kernel_access::Refusal;
    use crate::session::{
        RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionCustomChoice,
        RuntimeInteractionKind, RuntimeInteractionLevel,
    };

    let fam = family("row931-stall-external", 2, None, true).await;
    let stalled_child = &fam.kids[0].child;
    let sibling = &fam.kids[1].child;
    let stalled_at = crate::session::unix_epoch_ms() + 10 * 60 * 1000 + 5_000;
    fam.runtime
        .sweep_agent_lifecycle_at_for_test(stalled_at)
        .await
        .unwrap();
    let room = fam
        .runtime
        .owned
        .session_store
        .get_session(&fam.room)
        .unwrap();
    let owner = room.owner_user_id().to_owned();
    let stall_id = stall_cards(&room, stalled_child)[0].id().to_owned();
    let grant = fam.runtime.insert_access_grant_for_test(&fam.room);

    let respond = |id: &str, choice: &str| {
        LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
            session_id: fam.room.clone(),
            interaction_id: id.to_owned(),
            choice_id: choice.to_owned(),
            custom_reply: None,
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        })
    };
    let on_behalf_of = OnBehalfOf {
        origin_kernel: "mac-coordinator".into(),
        origin_name: Some("Mac".into()),
        grant_id: grant.clone(),
        harness: "codex".into(),
        assistant: false,
        person_asked: false,
        owners_consent: None,
        agent_id: None,
    };

    assert!(
        fam.runtime
            .list_owner_interactions(&owner)
            .iter()
            .any(|card| card.interaction_id == stall_id),
        "the owner can discover a stalled child even when its parent holds the decision"
    );

    // Every recovery choice is admitted locally and across the gateway.
    for choice in ["resume", "cancel", "start_fresh"] {
        let req = respond(&stall_id, choice);
        fam.runtime
            .authorize_external_request(&grant, &req)
            .unwrap_or_else(|err| {
                panic!("granted external agent must be allowed to answer provider-stall ({choice}): {err}")
            });
        fam.runtime
            .authorize_on_behalf_of_request(&on_behalf_of, &req)
            .unwrap_or_else(|err| {
                panic!("gateway-forwarded coordinator must be allowed to answer provider-stall ({choice}): {err}")
            });
    }

    // Revoked / unknown grant is still refused.
    assert!(
        fam.runtime
            .authorize_external_request("access-revoked", &respond(&stall_id, "cancel"))
            .is_err(),
        "an unknown or revoked grant must not answer provider-stall"
    );

    // Negative controls: real human-only cards and forged stall IDs remain strictly refused
    // for the exact same granted external agent.
    let payment_id = "vault-card-row931";
    let _rx_payment = fam
        .runtime
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &fam.room,
            &owner,
            RuntimeInteraction::for_kernel_operation(
                payment_id,
                payment_id,
                "Approve card payment",
                "Charge $10",
                vec![
                    RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
                    RuntimeInteractionChoice::new("approve", "Pay", "approve", None)
                        .requiring_passkey(),
                ],
            ),
        )
        .await
        .unwrap();

    let secret_id = "secret-card-row931";
    let (tx_secret, _rx_secret) = tokio::sync::oneshot::channel();
    fam.runtime
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                RuntimeInteraction::new(
                    secret_id,
                    sibling,
                    RuntimeInteractionKind::Choice,
                    RuntimeInteractionLevel::Info,
                    Some("Enter API key".into()),
                    "Enter secret value",
                    vec![RuntimeInteractionChoice::new("deny", "Deny", "deny", None)],
                    Some(RuntimeInteractionCustomChoice::secret(
                        "value", "Key", None, None, None,
                    )),
                    Some(300),
                    None,
                ),
            ),
            &fam.room,
            tx_secret,
            None,
            None,
            None,
        )
        .unwrap();

    let sudo_id = "sudo:row931";
    let _rx_sudo = fam
        .runtime
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &fam.room,
            &owner,
            RuntimeInteraction::for_kernel_operation(
                sudo_id,
                sudo_id,
                "Sudo approval",
                "Grant sudo window",
                vec![
                    RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
                    RuntimeInteractionChoice::new("approve", "Approve", "approve", None)
                        .requiring_passkey(),
                ],
            ),
        )
        .await
        .unwrap();

    let forged_stall_id = "provider-stall-forged-agent-card";
    let (tx_forged, _rx_forged) = tokio::sync::oneshot::channel();
    fam.runtime
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                RuntimeInteraction::new(
                    forged_stall_id,
                    &fam.parent,
                    RuntimeInteractionKind::Permission,
                    RuntimeInteractionLevel::Critical,
                    Some("Forged stall".into()),
                    "Agent-subject critical permission pretending to be a stall",
                    vec![RuntimeInteractionChoice::new(
                        "allow", "Allow", "allow", None,
                    )],
                    None,
                    Some(300),
                    None,
                ),
            ),
            &fam.room,
            tx_forged,
            None,
            None,
            None,
        )
        .unwrap();

    let forged_op_stall_id = "provider-stall-forged-op-card";
    let _rx_forged_op = fam
        .runtime
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &fam.room,
            &owner,
            RuntimeInteraction::for_kernel_operation(
                forged_op_stall_id,
                "other-kernel-op",
                "Forged stall op",
                "Critical kernel op with mismatched operation id",
                vec![RuntimeInteractionChoice::new(
                    "allow", "Allow", "allow", None,
                )],
            )
            .with_level(RuntimeInteractionLevel::Critical),
        )
        .await
        .unwrap();

    for (label, id, choice) in [
        ("payment", payment_id, "deny"),
        ("secret", secret_id, "deny"),
        ("sudo/passkey", sudo_id, "deny"),
        ("forged agent provider-stall", forged_stall_id, "allow"),
        (
            "forged mismatched-op provider-stall",
            forged_op_stall_id,
            "allow",
        ),
    ] {
        let req = respond(id, choice);
        let local_err = fam
            .runtime
            .authorize_external_request(&grant, &req)
            .expect_err(&format!("{label} must stay human-only locally"));
        assert_eq!(
            Refusal::of(&local_err),
            Refusal::PersonCard,
            "{label}: {local_err}"
        );
        let gw_err = fam
            .runtime
            .authorize_on_behalf_of_request(&on_behalf_of, &req)
            .expect_err(&format!("{label} must stay human-only over gateway"));
        assert_eq!(
            Refusal::of(&gw_err),
            Refusal::PersonCard,
            "{label}: {gw_err}"
        );
    }

    // End-to-end answer as the granted external agent resolves the stall card and settles the turn.
    let answerer = KernelCaller {
        caller_id: grant.clone(),
        caller_kind: KernelCallerKind::LocalClient,
        connection_class: Some(KernelConnectionClass::ExternalAgent),
        user_id: Some(owner.clone()),
        ..KernelCaller::default()
    };
    fam.runtime
        .with_interaction_answerer(&answerer)
        .answer_terminal_runtime_interaction(
            &fam.room,
            &stall_id,
            "cancel",
            None,
            Some(&owner),
            None,
            None,
            Some(KernelConnectionClass::ExternalAgent),
        )
        .await
        .expect("granted external agent answer settles provider-stall");

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let revision = fam
                .runtime
                .session_projection_session_change_sequence(&fam.room);
            let room = fam.runtime.owned.session_snapshot(&fam.room).unwrap();
            if room.active_prompt_for_agent(stalled_child).is_none() {
                break;
            }
            fam.runtime
                .wait_for_session_projection_session_change_after(&fam.room, revision)
                .await;
        }
    })
    .await
    .expect("external agent Cancel settles the stalled turn");

    let room = fam
        .runtime
        .owned
        .session_store
        .get_session(&fam.room)
        .unwrap();
    assert!(stall_cards(&room, stalled_child).is_empty());
    let audit = fam
        .runtime
        .owned
        .durable_state_store
        .load_subject_events_by_kind(&stall_id, "interaction.answered", 10)
        .unwrap();
    assert!(
        audit[0].payload["answered_for_owner_by"].is_string(),
        "audit must attribute the delegated owner answer: {:?}",
        audit[0].payload
    );
}

/// Row 931: an owner's Room agent acting through reach can also resolve a provider-stall
/// decision via RespondToInteraction, while human-only cards stay person-only.
#[tokio::test]
async fn row931_owners_reach_agent_answers_provider_stall_decision() {
    use crate::local::{LocalDaemonRequest, RespondToInteractionRequest};
    use crate::runtime::kernel_access::Refusal;
    use crate::session::{
        RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionCustomChoice,
        RuntimeInteractionKind, RuntimeInteractionLevel,
    };

    let fam = family("row931-stall-reach", 1, None, true).await;
    let stalled_at = crate::session::unix_epoch_ms() + 10 * 60 * 1000 + 5_000;
    fam.runtime
        .sweep_agent_lifecycle_at_for_test(stalled_at)
        .await
        .unwrap();
    let room = fam
        .runtime
        .owned
        .session_store
        .get_session(&fam.room)
        .unwrap();
    let child = &fam.kids[0].child;
    let stall_id = stall_cards(&room, child)[0].id().to_owned();
    let reach_id = format!("reach:{}", fam.parent_run);

    let stall_answer = RespondToInteractionRequest {
        session_id: fam.room.clone(),
        interaction_id: stall_id.clone(),
        choice_id: "cancel".into(),
        custom_reply: None,
        username: None,
        passkey: None,
        passkey_remember_minutes: None,
        files: None,
    };
    assert!(
        !fam.runtime.reach_answer_person_only(&stall_answer),
        "provider-stall must not be person-only for reach callers"
    );
    fam.runtime
        .authorize_reach_request(
            &reach_id,
            &LocalDaemonRequest::RespondToInteraction(stall_answer),
        )
        .expect("owner reach agent may answer provider-stall");

    // Negative control: real secret card remains person-only for the same reach caller.
    let secret_id = "secret-card-reach-row931";
    let (tx_secret, _rx_secret) = tokio::sync::oneshot::channel();
    fam.runtime
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                RuntimeInteraction::new(
                    secret_id,
                    &fam.parent,
                    RuntimeInteractionKind::Choice,
                    RuntimeInteractionLevel::Info,
                    Some("Secret".into()),
                    "Enter secret",
                    vec![RuntimeInteractionChoice::new("deny", "Deny", "deny", None)],
                    Some(RuntimeInteractionCustomChoice::secret(
                        "value", "Secret", None, None, None,
                    )),
                    Some(300),
                    None,
                ),
            ),
            &fam.room,
            tx_secret,
            None,
            None,
            None,
        )
        .unwrap();
    let secret_answer = RespondToInteractionRequest {
        session_id: fam.room.clone(),
        interaction_id: secret_id.into(),
        choice_id: "deny".into(),
        custom_reply: None,
        username: None,
        passkey: None,
        passkey_remember_minutes: None,
        files: None,
    };
    assert!(fam.runtime.reach_answer_person_only(&secret_answer));
    let refused = fam
        .runtime
        .authorize_reach_request(
            &reach_id,
            &LocalDaemonRequest::RespondToInteraction(secret_answer),
        )
        .expect_err("secret card must remain human-only for reach callers");
    assert_eq!(Refusal::of(&refused), Refusal::PersonCard);
}

/// Row 818 Seam 1a: a working parent with running sub-agents sitting in the build queue for 15 min
/// must NOT receive a false Agent stalled card.
#[tokio::test]
async fn row818_working_parent_with_running_subagent_raises_no_stall_card() {
    let team = team_with("row818-parent-running-child", None, true).await;
    // The child is actively running a long Bash build in the queue.
    child_tool(&team, "child-cargo", "Bash", "running").await;
    let at = crate::session::unix_epoch_ms() + 15 * 60 * 1000;
    for at in [at, at + 1_000] {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(at)
            .await
            .unwrap();
    }
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(
        stall_cards(&room, &team.child).is_empty(),
        "running child build must not raise a stall card"
    );
    assert!(
        stall_cards(&room, &team.parent).is_empty(),
        "working lead with a running helper must not raise a false stall card"
    );
    let activity = team.runtime.agent_activity_for_session_at(&room, None, at);
    assert!(
        !activity[&team.parent].liveness.stalled,
        "working lead waiting on active helper must not be flagged stalled"
    );
}

/// Row 818 Seam 1b: a turn with an active background tool (`background: true, finished_at_ms: null`)
/// or an in-flight runtime MCP tool call (`RuntimeToolCallActivity`) must NOT raise a stall card.
#[tokio::test]
async fn row818_background_tool_and_runtime_tool_call_raise_no_stall_card() {
    let team = team_with("row818-bg-and-mcp", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);
    // Simulate a background tool / Antigravity invoke_subagent / Claude run_in_background launch
    // whose RPC returned status=completed while leaving background=true, finished_at_ms=null.
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("bg-helper-1".into()),
                    bytes: serde_json::to_vec(&serde_json::json!({
                        "id": "bg-helper-1",
                        "tool": "invoke_subagent",
                        "status": "completed",
                        "background": true,
                        "finished_at_ms": null,
                    }))
                    .unwrap(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let at = crate::session::unix_epoch_ms() + 15 * 60 * 1000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(at)
        .await
        .unwrap();
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(
        stall_cards(&room, &team.child).is_empty(),
        "an active background launch in an open turn must not raise a stall card"
    );
    let activity = team.runtime.agent_activity_for_session_at(&room, None, at);
    assert!(!activity[&team.child].liveness.stalled);

    // Finish the background tool, then hold an in-flight Chariox runtime MCP tool call instead.
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("bg-helper-1".into()),
                    bytes: serde_json::to_vec(&serde_json::json!({
                        "id": "bg-helper-1",
                        "tool": "invoke_subagent",
                        "status": "completed",
                        "background": true,
                        "finished_at_ms": at,
                    }))
                    .unwrap(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let _in_flight_mcp = team
        .runtime
        .owned
        .runtime_tool_call_activity
        .hold_for_test(&team.child_run);
    let later = at + 15 * 60 * 1000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(later)
        .await
        .unwrap();
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(
        stall_cards(&room, &team.child).is_empty(),
        "an in-flight runtime MCP tool call must not raise a stall card"
    );
    let activity = team
        .runtime
        .agent_activity_for_session_at(&room, None, later);
    assert!(!activity[&team.child].liveness.stalled);
}

/// Row 818 (review P2 @ 91a4d311f6): an Antigravity ACP background launch (`ephemeral_background`)
/// survives the batch that records it and the metadata-only ACP updates that trail it, so it keeps
/// the stall card away; only the provider's next real turn progress clears it.
#[tokio::test]
async fn row818_antigravity_ephemeral_background_launch_survives_its_batch_until_turn_progress() {
    let team = team_with("row818-ephemeral-bg", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);
    let started_at_ms = crate::session::unix_epoch_ms();
    let tool = |status: &str, background: bool| {
        let mut payload = serde_json::json!({
            "id": "call_sub_1",
            "tool": "invoke_subagent",
            "status": status,
            "title": "Spawn helper",
            "input": {"Role": "Builder", "Prompt": "run cargo test"},
            "output": null,
            "started_at_ms": started_at_ms,
        });
        if background {
            // What `antigravity_runtime::events::emit_tool_update` sends for the finished launch RPC.
            payload["output"] = serde_json::json!({"conversationId": "sub-conv-1"});
            payload["background"] = serde_json::json!(true);
            payload["ephemeral_background"] = serde_json::json!(true);
            payload["finished_at_ms"] = serde_json::Value::Null;
        }
        crate::provider::ProviderPromptChunk {
            kind: crate::terminal::TerminalOutputKind::ProviderTool,
            merge_key: Some("antigravity-tool:call_sub_1".into()),
            bytes: serde_json::to_vec(&payload).unwrap(),
        }
    };
    let holds_launch = || {
        team.runtime
            .owned
            .prompt_activity
            .read()
            .get(&team.child_run)
            .is_some_and(|state| {
                state
                    .active_background_tools
                    .get("call_sub_1")
                    .is_some_and(|tool| tool.ephemeral)
            })
    };
    // The ACP `tool_call` and its `tool_call_update` arrive in one batch, and every ACP
    // `session/update` also marks provider activity.
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![tool("in_progress", false), tool("completed", true)],
                provider_activity: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(
        holds_launch(),
        "the background launch must survive the batch that records it"
    );
    // A metadata-only ACP update (usage_update / config_option_update) is not turn progress.
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                provider_activity: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(
        holds_launch(),
        "a metadata-only ACP update must not clear the background launch"
    );
    let at = crate::session::unix_epoch_ms() + 15 * 60 * 1000;
    for at in [at, at + 1_000] {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(at)
            .await
            .unwrap();
    }
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(
        stall_cards(&room, &team.child).is_empty(),
        "an Antigravity background launch waiting in its open turn must not raise a stall card"
    );
    assert!(
        !team.runtime.agent_activity_for_session_at(&room, None, at)[&team.child]
            .liveness
            .stalled
    );
    // The provider resumes the turn: its text is progress and the launch no longer holds it open.
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: None,
                    bytes: b"The helper finished; the tests pass.".to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(
        !holds_launch(),
        "turn progress after the launch clears the ephemeral background entry"
    );
}

/// Row 1389: when an Antigravity `run_command` backgrounds in `status: "in_progress"` and is
/// reconciled (on subsequent model output or `continuation-paused` Stop), `ActivePromptState`
/// clears its active tool so `AgentLiveness.stalled` and the kernel provider-stall decision card
/// fire if the turn then sits silent past `STALLED_AFTER_MS`.
#[tokio::test]
async fn row1389_reconciled_antigravity_background_command_allows_provider_stall_card() {
    let team = team_with("row1389-bg-stall-card", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);
    let started_at_ms = crate::session::unix_epoch_ms();

    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("antigravity-tool:call_cat_3180".into()),
                    bytes: serde_json::to_vec(&serde_json::json!({
                        "id": "call_cat_3180",
                        "tool": "run_command",
                        "status": "in_progress",
                        "title": "cat",
                        "input": {"CommandLine": "cat", "WaitMsBeforeAsync": 5000},
                        "output": null,
                        "started_at_ms": started_at_ms,
                    }))
                    .unwrap(),
                }],
                provider_activity: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let reconciled_at_ms = started_at_ms + 3_000;
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![
                    crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderTool,
                        merge_key: Some("antigravity-tool:call_cat_3180".into()),
                        bytes: serde_json::to_vec(&serde_json::json!({
                            "id": "call_cat_3180",
                            "tool": "run_command",
                            "status": "completed",
                            "background": true,
                            "title": "cat",
                            "input": {"CommandLine": "cat", "WaitMsBeforeAsync": 5000},
                            "output": null,
                            "started_at_ms": started_at_ms,
                            "finished_at_ms": reconciled_at_ms,
                        }))
                        .unwrap(),
                    },
                    crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                        merge_key: None,
                        bytes: b"PUBLISHED_C1624_YIELDING".to_vec(),
                    },
                ],
                provider_activity: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let stalled_at = crate::session::unix_epoch_ms() + 11 * 60 * 1000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(stalled_at)
        .await
        .unwrap();
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    let activity = team
        .runtime
        .agent_activity_for_session_at(&room, None, stalled_at);
    assert!(
        activity[&team.child].liveness.stalled,
        "turn silent after reconciled backgrounded run_command must flag stalled"
    );
    assert_eq!(
        stall_cards(&room, &team.child).len(),
        1,
        "provider-stall decision card must be raised"
    );
}

/// Row 818 Seam 1c: an open ProviderTool chunk observed even when prompt_activity has no entry yet
/// (e.g. after a hot reload or native bridge race) must still record the running tool and prevent a stall.
#[tokio::test]
async fn row818_open_tool_without_prior_prompt_activity_still_prevents_stall() {
    let team = team_with("row818-no-prior-activity", None, true).await;
    // Simulate a hot reload or pre-start race where prompt_activity has no entry for the run.
    team.runtime
        .owned
        .prompt_activity
        .write()
        .remove(&team.child_run);
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("late-tool".into()),
                    bytes: br#"{"id":"late-tool","tool":"Bash","status":"running"}"#.to_vec(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let at = crate::session::unix_epoch_ms() + 15 * 60 * 1000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(at)
        .await
        .unwrap();
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(
        stall_cards(&room, &team.child).is_empty(),
        "running tool row must not be dropped when prompt_activity had no entry yet"
    );
    let activity = team.runtime.agent_activity_for_session_at(&room, None, at);
    assert!(!activity[&team.child].liveness.stalled);
}

/// Row 818 Seam 2: an owner grant holder (both local AND cross-kernel via gateway) can answer a
/// `provider-stall-*` card without hitting `kernel_access_human_only`, while human-only cards stay refused.
#[tokio::test]
async fn row818_owner_grant_and_cross_kernel_gateway_can_answer_provider_stall_card() {
    let team = team_with("row818-cross-kernel-stall", None, true).await;
    let stalled_at = crate::session::unix_epoch_ms() + 10 * 60 * 1000 + 5_000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(stalled_at)
        .await
        .unwrap();
    let room = team
        .runtime
        .owned
        .session_store
        .get_session(&team.room)
        .unwrap();
    let card = stall_cards(&room, &team.child)[0];
    let answer = crate::local::RespondToInteractionRequest {
        session_id: team.room.clone(),
        interaction_id: card.id().to_owned(),
        choice_id: "resume".into(),
        custom_reply: None,
        username: None,
        passkey: None,
        passkey_remember_minutes: None,
        files: None,
    };
    let request = crate::local::LocalDaemonRequest::RespondToInteraction(answer.clone());

    assert!(
        !team.runtime.interaction_person_only(&answer),
        "provider-stall card must not be classified person_only"
    );
    assert!(
        !team.runtime.answers_a_person_only_card(&request),
        "provider-stall RespondToInteraction must not trigger person_only refusal"
    );

    // Cross-kernel via gateway (e.g. coordinator on 20A7 with owner grant answering AEE8 stall card):
    for grant_id in ["owner-grant-20a7", "reach:coord-run-1"] {
        let on_behalf_of = crate::local::OnBehalfOf {
            origin_kernel: "kernel-20a7".into(),
            origin_name: Some("20A7".into()),
            grant_id: grant_id.into(),
            harness: "coordinator".into(),
            assistant: false,
            person_asked: false,
            owners_consent: None,
            agent_id: None,
        };
        team.runtime
            .authorize_on_behalf_of_request(&on_behalf_of, &request)
            .unwrap_or_else(|error| {
                panic!("cross-kernel {grant_id} must be allowed to answer provider-stall card: {error}")
            });
    }

    // Delegated card lookup (used when an owner grant holder answers a card) must allow the stall card.
    team.runtime
        .delegated_card(Some("local"), card.id())
        .expect("delegated_card must allow owner grant holder to answer provider-stall card");

    // Local access grant holder (authorize_external_request) must also be allowed.
    let holder = crate::runtime::kernel_access::process::inspect(std::process::id())
        .unwrap()
        .0;
    team.runtime
        .owned
        .kernel_access
        .lock()
        .unwrap()
        .grants
        .insert(
            "local-owner-grant".into(),
            crate::runtime::kernel_access::Grant {
                covered: Vec::new(),
                summary: crate::local::KernelAccessGrant {
                    covered: Vec::new(),
                    covered_jobs: Vec::new(),
                    grant_id: "local-owner-grant".into(),
                    owner_user_id: "local".into(),
                    holder_pid: holder.pid,
                    holder_executable: holder.executable.clone(),
                    holder_harness: None,
                    term: crate::local::KernelAccessTerm::UntilHolderExits,
                    expires_at_ms: None,

                    durable_identity_id: None,
                },
                holder,
                adopted: Vec::new(),
                covered_jobs: Vec::new(),
                clock: None,
            },
        );
    team.runtime
        .authorize_external_request("local-owner-grant", &request)
        .expect("local owner grant holder must be allowed to answer provider-stall card");

    // Other Critical / secret / payment cards must stay human-only.
    let critical_interaction = crate::session::RuntimeInteraction::for_kernel_operation(
        "non-stall-critical-card",
        "non-stall-critical-card",
        "Dangerous action",
        "Confirm irreversible action",
        vec![crate::session::RuntimeInteractionChoice::new(
            "confirm", "Confirm", "confirm", None,
        )],
    )
    .with_level(crate::session::RuntimeInteractionLevel::Critical);
    let _rx = team
        .runtime
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::PaneStatus,
            &team.room,
            "local",
            critical_interaction,
        )
        .await
        .unwrap();
    let critical_answer = crate::local::RespondToInteractionRequest {
        session_id: team.room.clone(),
        interaction_id: "non-stall-critical-card".into(),
        choice_id: "confirm".into(),
        custom_reply: None,
        username: None,
        passkey: None,
        passkey_remember_minutes: None,
        files: None,
    };
    let critical_request =
        crate::local::LocalDaemonRequest::RespondToInteraction(critical_answer.clone());
    assert!(
        team.runtime.interaction_person_only(&critical_answer),
        "non-stall Critical card must remain person_only"
    );
    let on_behalf_of = crate::local::OnBehalfOf {
        origin_kernel: "kernel-20a7".into(),
        origin_name: Some("20A7".into()),
        grant_id: "owner-grant-20a7".into(),
        harness: "coordinator".into(),
        assistant: false,
        person_asked: false,
        owners_consent: None,
        agent_id: None,
    };
    let err = team
        .runtime
        .authorize_on_behalf_of_request(&on_behalf_of, &critical_request)
        .expect_err("non-stall Critical card must remain refused with kernel_access_human_only");
    assert_eq!(
        crate::runtime::kernel_access::Refusal::of(&err),
        crate::runtime::kernel_access::Refusal::PersonCard
    );
}

/// Row 1389: a cold-restarted `Running` prompt whose pre-boot `updated_at_ms` is older than
/// `STALLED_AFTER_MS` and whose live provider run was cleared on restart (`provider_run == None`)
/// must NOT fire a false "Agent stalled" card right after boot while restart recovery is launching
/// its continuation, and `begin_active_prompt_recovery` must refresh `updated_at_ms`. If the turn
/// still has no live run past `STALLED_AFTER_MS` *after* boot/recovery, a real stall card fires.
#[tokio::test]
async fn row1389_cold_restarted_running_prompt_without_live_provider_run_does_not_false_stall() {
    let worktree = crate::test_support::TestWorktree::new("row1389-cold-restart-no-false-stall");
    let mut app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap");
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("recovered-lane"),
        )
        .expect("agent");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let app = std::sync::Arc::new(tokio::sync::Mutex::new(app));
    let runtime =
        crate::runtime::state::provider_launch_owned_state::owned_runtime_state(&app).await;
    let boot_ms = runtime.owned.agent_wakes.started_at_ms;
    let pre_boot_ms = boot_ms.saturating_sub(38 * 60 * 1000);

    let prompt = crate::session::PromptQueueItem::new(
        "prompt-cold-restarted",
        "attachment-old",
        &agent_id,
        "continue active work",
        crate::session::PromptStatus::Running,
    );
    let session_before = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session");
    runtime
        .owned
        .prompt_state_owner
        .activate_prompt(&session_before, prompt)
        .expect("activate prompt");
    let mut snap = runtime.owned.session_snapshot(&session_id).expect("snap");
    let mut raw_session = serde_json::to_value(&snap).expect("serialize session");
    raw_session["prompt_states"][&agent_id]["active_prompt"]["created_at_ms"] =
        serde_json::json!(pre_boot_ms);
    raw_session["prompt_states"][&agent_id]["active_prompt"]["updated_at_ms"] =
        serde_json::json!(pre_boot_ms);
    snap = serde_json::from_value(raw_session).expect("deserialize pre-boot session");
    let _ = snap.reconcile_after_kernel_restart();
    runtime
        .owned
        .prompt_state_owner
        .restore_session_state(&snap);
    runtime.owned.session_store.restore_session(snap);

    // 5 seconds after boot (before restart recovery finishes launching the fresh provider run):
    let right_after_boot = boot_ms + 5_000;
    runtime
        .sweep_agent_lifecycle_at_for_test(right_after_boot)
        .await
        .unwrap();
    let room = runtime.owned.session_snapshot(&session_id).unwrap();
    assert!(
        stall_cards(&room, &agent_id).is_empty(),
        "cold-restarted Running prompt with pre-boot updated_at_ms must not false-fire Agent stalled right after boot"
    );
    let activity = runtime.agent_activity_for_session_at(&room, None, right_after_boot);
    assert!(
        !activity[&agent_id].liveness.stalled,
        "liveness.stalled must be false while recovering right after cold boot"
    );
    let status_activity = runtime.agent_activity_status_for_session(&room);
    assert!(
        !status_activity[&agent_id].liveness.stalled,
        "agent_activity_status_for_session must floor pre-boot provider waits when provider_run is None"
    );
    let snapshot_projection = {
        let mut app_guard = app.lock().await;
        crate::runtime::projection::SessionSnapshotProjection::from_daemon_app_for_user(
            &mut app_guard,
            &session_id,
            0,
            None,
        )
        .expect("session snapshot projection should build")
    };
    assert!(
        !snapshot_projection.agent_activity[&agent_id]
            .liveness
            .stalled,
        "SessionSnapshotProjection::from_daemon_app_for_user must floor pre-boot provider waits when provider_run is None"
    );

    // Starting durable prompt recovery must also refresh updated_at_ms so recovery gets a fresh
    // STALLED_AFTER_MS window even if Vault unlock delays recovery past boot + 10 min.
    let recovered = runtime
        .owned
        .begin_active_prompt_recovery(&session_id, &agent_id, "prompt-cold-restarted")
        .expect("begin recovery");
    assert!(
        recovered.updated_at_ms() >= boot_ms,
        "begin_active_prompt_recovery must refresh updated_at_ms (got {}, boot {boot_ms})",
        recovered.updated_at_ms()
    );

    // If recovery itself truly hangs without launching a provider run for > STALLED_AFTER_MS after
    // recovery started, the real stall card still fires.
    let genuinely_stalled_at = recovered.updated_at_ms() + 11 * 60 * 1000;
    runtime
        .sweep_agent_lifecycle_at_for_test(genuinely_stalled_at)
        .await
        .unwrap();
    let room = runtime.owned.session_snapshot(&session_id).unwrap();
    assert_eq!(
        stall_cards(&room, &agent_id).len(),
        1,
        "real post-boot silence past STALLED_AFTER_MS must still raise Agent stalled"
    );
}

/// Row 1389: an Antigravity turn that emits real model progress after a reconciled backgrounded
/// `run_command` must NOT false-fire "Agent stalled" when swept 30 s after fresh progress.
#[tokio::test]
async fn row1389_active_antigravity_progress_after_reconciled_background_command_does_not_false_stall(
) {
    let team = team_with("row1389-active-progress-no-stall", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);
    let started_at_ms = crate::session::unix_epoch_ms();

    // Background command followed by model progress (reconciling the backgrounded tool).
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![
                    crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderTool,
                        merge_key: Some("antigravity-tool:call_bg_push".into()),
                        bytes: serde_json::to_vec(&serde_json::json!({
                            "id": "call_bg_push",
                            "tool": "run_command",
                            "status": "completed",
                            "background": true,
                            "title": "git push",
                            "started_at_ms": started_at_ms,
                            "finished_at_ms": started_at_ms + 2_000,
                        }))
                        .unwrap(),
                    },
                    crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                        merge_key: None,
                        bytes: b"Pushed commit; continuing verification.".to_vec(),
                    },
                ],
                provider_activity: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Sweep shortly after fresh progress — must NOT fire "Agent stalled".
    let active_now = crate::session::unix_epoch_ms() + 30_000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(active_now)
        .await
        .unwrap();
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(
        stall_cards(&room, &team.child).is_empty(),
        "active turn emitting progress after reconciled background tool must not false-fire Agent stalled"
    );
    let activity = team
        .runtime
        .agent_activity_for_session_at(&room, None, active_now);
    assert!(!activity[&team.child].liveness.stalled);
}

/// Row 1421: a 10+ minute quiet Antigravity command (`run_command` running `cargo`/`rsync`) keeps
/// the active turn alive without kernel policing or raising a stall card, and completes cleanly
/// once the provider finishes.
#[tokio::test]
async fn row1421_ten_minute_quiet_antigravity_command_keeps_turn_alive_and_completes_cleanly() {
    let team = team_with("row1421-ten-min-quiet-cmd", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);
    let started_at_ms = crate::session::unix_epoch_ms();

    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("antigravity-tool:call_long_cargo".into()),
                    bytes: serde_json::to_vec(&serde_json::json!({
                        "id": "call_long_cargo",
                        "tool": "run_command",
                        "status": "running",
                        "title": "cargo test",
                        "started_at_ms": started_at_ms,
                    }))
                    .unwrap(),
                }],
                provider_activity: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Sweep at +10 min and +11 min simulated time: the quiet command must keep the turn alive.
    for at in [
        started_at_ms + 10 * 60 * 1000,
        started_at_ms + 11 * 60 * 1000,
    ] {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(at)
            .await
            .unwrap();
        let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
        assert!(
            stall_cards(&room, &team.child).is_empty(),
            "10+ min quiet running command must not raise a stall card"
        );
        let activity = team.runtime.agent_activity_for_session_at(&room, None, at);
        assert!(
            !activity[&team.child].liveness.stalled,
            "10+ min quiet running command must stay non-stalled"
        );
        assert_eq!(
            activity[&team.child].liveness.wait_line().as_deref(),
            Some("running run_command")
        );
    }

    // Once the command completes and the provider finishes the turn, it settles cleanly.
    team.runtime
        .apply_owned_structured_output_batch(
            &team.room,
            &team.child_run,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![
                    crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderTool,
                        merge_key: Some("antigravity-tool:call_long_cargo".into()),
                        bytes: serde_json::to_vec(&serde_json::json!({
                            "id": "call_long_cargo",
                            "tool": "run_command",
                            "status": "completed",
                            "title": "cargo test",
                            "started_at_ms": started_at_ms,
                            "finished_at_ms": started_at_ms + 11 * 60 * 1000 + 5_000,
                        }))
                        .unwrap(),
                    },
                    crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                        merge_key: None,
                        bytes: b"cargo test passed".to_vec(),
                    },
                ],
                provider_activity: true,
                prompt_completed: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(stall_cards(&room, &team.child).is_empty());
}

/// Row 2252: an Antigravity agent whose `run_command` backgrounds after `WaitMsBeforeAsync`,
/// emits brief text (or zero text), and pauses on `Stop` (`fullyIdle: false, continuationActive: true`)
/// must NOT raise "Agent stalled" while its own command runs; once the command finishes and the
/// turn resumes, a genuine provider stall afterward still raises "Agent stalled".
#[tokio::test]
async fn row2252_antigravity_continuation_paused_long_command_raises_no_agent_stalled_card() {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let team = team_with("row2252-agy-cont-paused", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);

    let dir = crate::test_temp_dir::TestTempDir::new("row2252-stall-integration");
    let script = dir.path().join("mock-acp-r2252-stall.py");
    let gate_file = dir.path().join("release.gate");
    let body = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, time

session_id = "ag-r2252-stall-1"
gate_path = {gate_path:?}

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    req_id = msg.get("id")
    method = msg.get("method")
    params = msg.get("params") or {{}}
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"protocolVersion": 1, "agentCapabilities": {{"loadSession": True}}}}}})
    elif method in ("session/new", "session/resume"):
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": [{{"id": "mode", "currentValue": "default"}}]}}}})
    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": params.get("configId"), "currentValue": params.get("value")}}]}}}})
    elif method == "session/prompt":
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_build_2252", "name": "run_command", "status": "in_progress", "args": {{"CommandLine": "./build.sh", "WaitMsBeforeAsync": 5000}}}}}}}})
        time.sleep(0.05)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "WAITING_FOR_BUILD"}}}}}}}})
        deadline = time.time() + 10.0
        while not os.path.exists(gate_path) and time.time() < deadline:
            time.sleep(0.02)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": " RESUMED_AFTER_BUILD"}}}}}}}})
        time.sleep(10.0)
"#,
        gate_path = gate_file.display().to_string()
    );
    std::fs::write(&script, body).expect("write mock script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    let request = crate::provider::LaunchProviderRequest::new(
        &team.room,
        "antigravity",
        "antigravity",
        "default",
        "",
    )
    .with_working_directory(dir.path().to_path_buf())
    .with_execution_mode(crate::provider::AgentExecutionMode::Build)
    .with_permission_level(crate::provider::AgentPermissionLevel::Yolo);
    let mut launch = crate::provider::ProviderLaunchResult {
        endpoint_mode: crate::provider::AgentEndpointMode::Managed,
        process_label: "antigravity:acp".to_string(),
        pty_target: None,
        pty_program: Some(script.display().to_string()),
        pty_args: Vec::new(),
        pty_env: std::collections::BTreeMap::new(),
        pty_env_remove: Vec::new(),
        working_directory: Some(dir.path().to_path_buf()),
        structured_endpoint: Some("stdio://antigravity".to_string()),
    };
    let mut hook_guard =
        crate::provider::antigravity_runtime::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
    let hook_root = hook_guard.path().to_path_buf();
    hook_guard.persist_for_launch();

    let agy_run = crate::provider::RuntimeProviderRun::new(&team.child_run, &request, launch);
    let mut binding =
        crate::provider::antigravity_runtime::initialize_antigravity_runtime(&agy_run)
            .expect("init");
    let turn = crate::prompt_assembly::PromptEnvelope::new(
        "RUN_LONG_BUILD",
        "",
        Vec::new(),
        Default::default(),
    );
    crate::provider::antigravity_runtime::submit_antigravity_prompt(
        &agy_run,
        &mut binding.state,
        &turn,
    )
    .expect("submit");

    // Drain tool_call + WAITING_FOR_BUILD into the kernel runtime state.
    let mut saw_waiting = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline && !saw_waiting {
        let batch = crate::provider::antigravity_runtime::drain_antigravity_events(
            &agy_run,
            &mut binding.state,
            None,
        )
        .expect("drain");
        if batch.chunks.iter().any(|chunk| {
            chunk.kind == crate::terminal::TerminalOutputKind::ProviderOutput
                && String::from_utf8_lossy(&chunk.bytes).contains("WAITING_FOR_BUILD")
        }) {
            saw_waiting = true;
        }
        if !batch.chunks.is_empty() || batch.provider_activity {
            team.runtime
                .apply_owned_structured_output_batch(&team.room, &team.child_run, Vec::new(), batch)
                .await
                .unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(saw_waiting);

    // Fire non-final Stop hook (`continuationActive: true`), writing `continuation-paused`.
    let mut hook_child = Command::new("node")
        .arg("./chariox-steer-hook.mjs")
        .current_dir(hook_root.join(".agents"))
        .env(
            crate::provider::antigravity_runtime::ANTIGRAVITY_STEER_HOOK_DIR_ENV,
            &hook_root,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn steer hook");
    hook_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(
            br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
        )
        .unwrap();
    let out = hook_child.wait_with_output().expect("hook output");
    assert!(out.status.success(), "hook failed: {:?}", out.stderr);

    // Drain the continuation-paused lifecycle batch into the kernel.
    let paused_batch = crate::provider::antigravity_runtime::drain_antigravity_events(
        &agy_run,
        &mut binding.state,
        None,
    )
    .expect("drain paused");
    if !paused_batch.chunks.is_empty() || paused_batch.provider_activity {
        team.runtime
            .apply_owned_structured_output_batch(
                &team.room,
                &team.child_run,
                Vec::new(),
                paused_batch,
            )
            .await
            .unwrap();
    }

    // Sweep 11 minutes later while the command is still running: must NOT raise "Agent stalled".
    let eleven_min = crate::session::unix_epoch_ms() + 11 * 60 * 1000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(eleven_min)
        .await
        .unwrap();
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert!(
        stall_cards(&room, &team.child).is_empty(),
        "continuation-paused Antigravity turn waiting on its own run_command must not raise Agent stalled"
    );
    let activity = team
        .runtime
        .agent_activity_for_session_at(&room, None, eleven_min);
    assert!(!activity[&team.child].liveness.stalled);
    let wait = activity[&team.child]
        .liveness
        .waiting_on
        .as_ref()
        .expect("liveness must name the running tool");
    assert_eq!(wait.kind, crate::runtime::projection::AgentWaitKind::Tool);

    // Release gate: command completes and model resumes with text, then genuinely goes silent.
    std::fs::write(&gate_file, "go").expect("release gate");
    let mut saw_resumed = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline && !saw_resumed {
        let batch = crate::provider::antigravity_runtime::drain_antigravity_events(
            &agy_run,
            &mut binding.state,
            None,
        )
        .expect("drain resumed");
        if batch.chunks.iter().any(|chunk| {
            chunk.kind == crate::terminal::TerminalOutputKind::ProviderOutput
                && String::from_utf8_lossy(&chunk.bytes).contains("RESUMED_AFTER_BUILD")
        }) {
            saw_resumed = true;
        }
        if !batch.chunks.is_empty() || batch.provider_activity {
            team.runtime
                .apply_owned_structured_output_batch(&team.room, &team.child_run, Vec::new(), batch)
                .await
                .unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(saw_resumed);

    let later_stall = crate::session::unix_epoch_ms() + 11 * 60 * 1000;
    team.runtime
        .sweep_agent_lifecycle_at_for_test(later_stall)
        .await
        .unwrap();
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    assert_eq!(
        stall_cards(&room, &team.child).len(),
        1,
        "a genuine post-command provider silence must still raise Agent stalled"
    );
    drop(binding);
}

fn stall_cards<'a>(
    room: &'a crate::session::RuntimeSession,
    agent: &str,
) -> Vec<&'a crate::session::RuntimeInteraction> {
    room.active_interactions()
        .iter()
        .filter(|card| {
            card.title() == Some("Agent stalled") && card.related_agent_id() == Some(agent)
        })
        .collect()
}

fn still_command_notices<'a>(
    room: &'a crate::session::RuntimeSession,
    agent: &str,
) -> Vec<&'a crate::session::RuntimeInteraction> {
    room.active_interactions()
        .iter()
        .filter(|card| {
            card.title() == Some("Command stands still") && card.related_agent_id() == Some(agent)
        })
        .collect()
}

/// Row 2820: a turn hung in a command that never finishes raises exactly one PaneStatus notice to
/// the agent above it (never a blocking card in the person's way), leaves the command running,
/// stays silent after "Keep waiting" even if the command shifts between quiet-still and dead-still,
/// and raises nothing for an agent waiting on purpose (yielded timer).
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn row2820_hung_command_notifies_parent_once_leaves_command_running_and_honors_keep_waiting()
{
    use crate::runtime::process_resources::QUIET_AFTER_MS;
    use std::process::Stdio;

    let team = team_with("row2820-hung-command", None, false).await;
    let owned = &team.runtime.owned;

    // Arm a deliberate timer wake on the parent (settled/waiting on purpose) — must never raise a
    // stall notice while waiting on purpose.
    let now = crate::session::unix_epoch_ms();
    let timer_wake: crate::durable_state::agent_lifecycle::AgentWake =
        serde_json::from_value(serde_json::json!({
            "id": "wake-parent-deliberate",
            "task_id": "parent-wait-task",
            "room_id": team.room,
            "agent_id": team.parent,
            "registration_id": "completion-wake-parent-deliberate",
            "kind": "timer",
            "label": "intentional timer wait",
            "state": "scheduled",
            "created_at_ms": now,
            "verified_at_ms": now,
            "next_due_ms": now + 3_600_000,
            "interval_ms": null,
            "command": [],
            "match_text": null,
            "matched_at_ms": null,
            "pid": null,
            "exit_code": null,
            "fire_count": 0,
            "missed_fires": 0,
            "last_fired_at_ms": null,
            "last_sequence": null,
            "last_delivery": null,
            "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null,
            "alerted_sequence": null,
        }))
        .unwrap();
    owned
        .durable_state_store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: "owner".into(),
            room: team.room.clone(),
            agent: team.parent.clone(),
            prompt: "parent-wait-task".into(),
            run: None,
            now,
        })
        .unwrap();
    owned
        .durable_state_store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::CreateWake {
                task: "parent-wait-task".into(),
                prompt: "parent-wait-task".into(),
                wake: timer_wake,
            },
        )
        .unwrap();

    // Child starts a real hung command that ticks gently and never ends.
    let mut provider = crate::process_spawn::command("sh")
        .args(["-c", "sh -c 'while :; do sleep 0.05; done'"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let domain = crate::runtime::process_resources::PreparedDomain::for_tests()
        .start(provider.id())
        .unwrap();
    domain.bind_key(&team.child_run);
    owned.note_prompt_started(&team.child_run);
    owned.note_prompt_tool_output(
        &team.child_run,
        Some("toolu-browser-check"),
        br#"{"id":"toolu-browser-check","tool":"Bash","status":"running","input":{"command":"browser-check.sh"},"output":"22:46:25Z waiting for page\n"}"#,
    );

    let later = crate::session::unix_epoch_ms() + QUIET_AFTER_MS + 60_000;
    for _ in 0..100 {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(later)
            .await
            .unwrap();
        let room = owned.session_store.get_session(&team.room).unwrap();
        if !still_command_notices(&room, &team.child).is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // Repeated sweeps while nobody answers must keep one PaneStatus notice and send exactly one
    // child_decision to the parent — even if the command later shifts between quiet-still and
    // dead-still (simulated by mutating the published notice's quiet_since_ms / still details).
    if let Some(published) = owned.provider_stalls.lock().unwrap().get_mut(&team.child) {
        published.notice.quiet_since_ms = published.notice.quiet_since_ms.saturating_sub(1_000);
        if let Some(still) = published.notice.still.as_mut() {
            still.quiet_without_output = !still.quiet_without_output;
            still.command = "sh -c 'different-child-argv'".into();
        }
    }
    for at in [later + 30_000, later + 60_000] {
        team.runtime
            .sweep_agent_lifecycle_at_for_test(at)
            .await
            .unwrap();
    }

    let room = owned.session_store.get_session(&team.room).unwrap();
    assert!(
        stall_cards(&room, &team.parent).is_empty()
            && still_command_notices(&room, &team.parent).is_empty(),
        "agent waiting on purpose (timer) must raise nothing"
    );
    let notices = still_command_notices(&room, &team.child);
    assert_eq!(notices.len(), 1, "exactly one still-command notice");
    let notice = notices[0];
    assert!(notice.is_pane_status(), "never a blocking person card");
    assert!(notice.card_type().is_empty());
    assert!(notice.message().contains("22:46:25Z waiting for page"));
    let inbox = owned
        .durable_state_store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap();
    let parent_events = inbox
        .iter()
        .filter(|event| {
            event.kind == "child_decision" && event.payload["interaction_id"] == notice.id()
        })
        .count();
    assert_eq!(
        parent_events, 1,
        "parent must receive exactly one child_decision notice for the hung command"
    );
    assert!(
        provider.try_wait().unwrap().is_none(),
        "hung command must never be stopped by itself"
    );

    // Parent chooses Keep waiting: command stays running, and even if the command briefly wakes
    // (dropping provider_stalls) and goes quiet again, the parent is not notified again for it.
    let notice_id = notice.id().to_owned();
    let status = team
        .runtime
        .answer_child_decision(&team.room, &team.parent, &notice_id, "keep_waiting")
        .await
        .unwrap();
    assert_eq!(status, ChildDecisionStatus::Answered);
    for _ in 0..50 {
        if !owned.silenced_still_commands.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !owned.silenced_still_commands.lock().unwrap().is_empty(),
        "Keep waiting must silence this command for the rest of the turn"
    );
    owned.provider_stalls.lock().unwrap().remove(&team.child);
    team.runtime
        .sweep_agent_lifecycle_at_for_test(later + 120_000)
        .await
        .unwrap();
    let room_after = owned.session_store.get_session(&team.room).unwrap();
    assert!(
        still_command_notices(&room_after, &team.child).is_empty(),
        "silenced command must not raise a second notice after Keep waiting"
    );
    let parent_events_after = owned
        .durable_state_store
        .agent_inbox(&team.room, &team.parent, 0)
        .unwrap()
        .iter()
        .filter(|event| event.kind == "child_decision")
        .count();
    assert_eq!(parent_events_after, 1, "no second notice to parent");
    assert!(
        provider.try_wait().unwrap().is_none(),
        "Keep waiting leaves the command running"
    );

    domain.unbind_key(&team.child_run);
    drop(domain);
    let _ = provider.kill();
    let _ = provider.wait();
}
