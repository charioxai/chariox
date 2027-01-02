// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
};

pub(super) const PASSKEY: &str = "sudo fixture passkey";

// MP-08 / MP-09 / MP-10 / MP-11: agents cannot exhaust owner elevation capacity.
#[tokio::test]
async fn a12_owner_sudo_reaches_passkey_when_agent_decisions_fill_the_cap() {
    let f = fixture();
    let mut receivers = Vec::new();
    for index in 0..8 {
        let id = format!("agent-filled-cap-{index}");
        receivers.push(
            f.state
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                    &f.request.session_id,
                    "local",
                    RuntimeInteraction::for_kernel_operation(
                        &id,
                        &id,
                        "Agent decision",
                        "Choose an action",
                        vec![RuntimeInteractionChoice::new(
                            "cancel", "Cancel", "cancel", None,
                        )],
                    )
                    .with_timeout_sec(900),
                )
                .await
                .unwrap(),
        );
    }
    let state = f.state.clone();
    let mut request = f.request.clone();
    request.prompt = "/sudo protected task".into();
    let pending = tokio::spawn(async move {
        state
            .submit_sudo_prompt(request, "local", "sudo-terminal")
            .await
    });
    let prompt = tokio::time::timeout(Duration::from_secs(2), popup(&f.state)).await;
    assert!(
        prompt.is_ok(),
        "owner elevation must reach the passkey even with eight live agent decisions; finished={}",
        pending.is_finished()
    );
    let prompt = prompt.unwrap();
    f.state
        .owned
        .timeout_runtime_interaction(&prompt.session_id, &prompt.interaction_id)
        .unwrap();
    assert!(pending.await.unwrap().is_err());
    f.state.owned.sweep_kernel_operation_interactions(true);
    drop(receivers);
}

#[tokio::test]
async fn a12_external_sudo_still_asks_the_owner_with_many_agent_decisions_pending() {
    for cards in [7, 8, 40] {
        let f = fixture();
        let mut receivers = Vec::new();
        for index in 0..cards {
            let id = format!("agent-cap-control-{index}");
            receivers.push(
                f.state
                    .create_kernel_operation_interaction(
                        crate::runtime::state::InteractionSurface::named(
                            "provider_native_permission",
                        ),
                        &f.request.session_id,
                        "local",
                        RuntimeInteraction::for_kernel_operation(
                            &id,
                            &id,
                            "Agent decision",
                            "Choose an action",
                            vec![RuntimeInteractionChoice::new(
                                "cancel", "Cancel", "cancel", None,
                            )],
                        )
                        .with_timeout_sec(900),
                    )
                    .await
                    .unwrap(),
            );
        }
        let grant = f.state.insert_access_grant_for_test(&f.request.session_id);
        let request = external_request(&f);
        let state = f.state.clone();
        let pending = tokio::spawn(async move { state.request_kernel_sudo(&grant, request).await });
        let prompt = popup(&f.state).await;
        f.state
            .answer_terminal_runtime_interaction(
                &prompt.session_id,
                &prompt.interaction_id,
                "refuse",
                None,
                Some("local"),
                None,
                None,
                Some(KernelConnectionClass::Terminal),
            )
            .await
            .unwrap();
        assert!(
            pending.await.unwrap().is_err(),
            "the real owner refusal settles the request"
        );
        assert!(f.state.passkey_prompts_for("local").is_empty());
        assert!(f.state.list_sudo_turns("local").is_empty());
        f.state.owned.sweep_kernel_operation_interactions(true);
        drop(receivers);
    }
}

// MP-08/MP-11: even an owner-authorized sudo turn cannot perform owner review.
#[tokio::test]
async fn mp08_mp11_owner_context_review_rejects_sudo_agent_approval() {
    owner_context_review_rejects_sudo().await;
}

async fn owner_context_review_rejects_sudo() {
    let f = fixture();
    let turn = running(&f);
    let worktree = crate::test_support::TestWorktree::new("sudo-owner-context-review");
    let (session, _) = crate::app::KernelSessionService::new(&mut *f.app.lock().await)
        .create_session(worktree.session_request())
        .unwrap();
    let mut config = f.state.owned.config_projection.snapshot();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: session.owner_user_id().into(),
        ..Default::default()
    });
    f.state.owned.config_projection.update(config);
    let development = crate::managed_context::package::ManagedContextDevelopmentSelection::Empty;
    let reviewer = f.state.clone();
    let task = tokio::spawn(async move {
        reviewer
            .review_credential_free_owner_context(
                &development,
                "sudo-owner-review",
                "Owner target machine",
            )
            .await
    });
    let id = "owner-context:sudo-owner-review";
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if f.state
                .session_snapshot(session.id())
                .await
                .unwrap()
                .active_interactions()
                .iter()
                .any(|i| i.id() == id)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        f.state
            .authorize_sudo_request(
                &turn.entry_id,
                &LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
                    session_id: session.id().into(),
                    interaction_id: id.into(),
                    choice_id: "continue".into(),
                    custom_reply: None,
                    username: None,
                    passkey: None,
                    passkey_remember_minutes: None,
                    files: None,
                })
            )
            .is_err(),
        "MP-11 sudo agent must not approve source owner review"
    );
    // MP-11: an owner ID and verified flag alone are not a terminal answer.
    assert!(f
        .state
        .owned
        .resolve_runtime_interaction(
            session.id(),
            id,
            "continue",
            None,
            Some(session.owner_user_id()),
            true,
        )
        .is_err());
    assert!(!task.is_finished());
    f.state
        .resolve_terminal_runtime_interaction(
            session.id(),
            id,
            "cancel",
            None,
            Some(session.owner_user_id()),
        )
        .await
        .unwrap();
    assert!(task.await.unwrap().is_err());
}

pub(super) struct Fixture {
    _worktree: crate::test_support::TestWorktree,
    pub(super) state: KernelRuntimeState,
    pub(super) app: Arc<Mutex<crate::app::DaemonApp>>,
    pub(super) router: crate::runtime::router::CommandRouter,
    pub(super) request: SubmitPromptRequest,
    pub(super) run: RuntimeProviderRun,
}

pub(super) fn fixture() -> Fixture {
    fixture_with_provider(None)
}

pub(super) fn fixture_with_provider(script: Option<&str>) -> Fixture {
    fixture_with_options(script, false)
}

pub(super) fn fixture_with_options(script: Option<&str>, room_tools: bool) -> Fixture {
    fixture_with_run_profile(script, room_tools, "dev-stub", "dev-stub")
}

// MP-08/MP-10/MP-11: metadata-only warm catalog-caching run. Its agent
// remains dev-stub; no real provider credentials or processes are used.
pub(super) fn fixture_with_catalog_reload() -> Fixture {
    fixture_with_run_profile(None, true, "codex", "sudo-relaunch-fixture")
}

pub(super) fn fixture_with_run_profile(
    script: Option<&str>,
    room_tools: bool,
    adapter: &str,
    provider: &str,
) -> Fixture {
    fixture_with_run_endpoint(script, room_tools, adapter, provider, None)
}

pub(super) fn fixture_with_run_endpoint(
    script: Option<&str>,
    room_tools: bool,
    adapter: &str,
    provider: &str,
    endpoint: Option<String>,
) -> Fixture {
    fixture_for_owner(script, room_tools, adapter, provider, endpoint, "local")
}

pub(super) fn fixture_for_owner(
    script: Option<&str>,
    room_tools: bool,
    adapter: &str,
    provider: &str,
    endpoint: Option<String>,
    owner: &str,
) -> Fixture {
    let worktree = crate::test_support::TestWorktree::new("sudo-turn");
    let vault = worktree.path().join(".vault").join("test-vault.json");
    crate::secret::create_chariox_encrypted_vault_for_test(&vault, PASSKEY).unwrap();
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.providers.default = Some("dev-stub".into());
    config.room_agent_tools = room_tools;
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault.display().to_string();
    let mut app = crate::test_support::bootstrap_authenticated_app(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_owner_user_id(owner))
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::for_user(
            session.id(),
            "sudo-terminal",
            ClientCapabilityLevel::FullTerminal,
            owner,
        ))
        .unwrap();
    let launch = LaunchProviderRequest::new(session.id(), adapter, provider, "default", "default")
        .with_agent_id(agent.id());
    let mut run = RuntimeProviderRun::new(
        "sudo-fixture-run",
        &launch,
        ProviderLaunchResult {
            endpoint_mode: if script.is_some() {
                AgentEndpointMode::Managed
            } else {
                AgentEndpointMode::External
            },
            process_label: "metadata-only".into(),
            pty_target: None,
            pty_program: script.map(|_| "/bin/bash".into()),
            pty_args: script
                .map(|script| vec!["-c".into(), script.into()])
                .unwrap_or_default(),
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: Some(worktree.path().to_owned()),
            structured_endpoint: endpoint.clone(),
        },
    );
    if endpoint.is_none() {
        run.mark_running();
    }
    run.set_runtime_mcp_auth_token(Some("sudo-fixture-bearer".into()));
    // The kernel must admit the current run before its process can launch.
    app.providers_mut().insert_run_for_test(run.clone());
    if script.is_some() {
        crate::app::ProviderLaunchProcessRuntime::new(&mut app)
            .spawn_for_launch(&run)
            .unwrap();
    }
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "dev-stub",
            Some("default".into()),
            Some("default".into()),
            Some("default".into()),
            run.resume_state().clone(),
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(app.clone(), 32);
    let state = router.runtime_state();
    state.owned.provider_run_projection.update(run.clone());
    Fixture {
        _worktree: worktree,
        state,
        app,
        router,
        request: SubmitPromptRequest {
            session_id: session.id().into(),
            attachment_id: attachment.id().into(),
            target_agent_id: Some(agent.id().into()),
            prompt: "/sudo protected task".into(),
            attachments: vec![],
        },
        run,
    }
}

// MP-08 / MP-11, P2: exercise the actual MCP router with room tools enabled.
#[tokio::test]
async fn sudo_room_tools_keep_approvals_and_elevation_with_the_person() {
    let f = fixture_with_options(Some("exec /bin/cat"), true);
    assert!(
        f.router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox_kernel_request",
                serde_json::json!({"request":{"ListSessions":null}}),
            )
            .await
            .is_ok_and(|result| result.ok),
        "row 405: the owner's agent needs no window"
    );
    let turn = running(&f);
    let other = crate::session::RuntimeSession::new(
        "sudo-room-tools-other",
        crate::session::ProjectId::test(),
        None,
        "w",
        "wt",
        "m",
        "k",
    );
    f.state
        .owned
        .session_store
        .write()
        .restore_session(other.clone());
    let responder = f
        .state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            other.id(),
            "local",
            RuntimeInteraction::for_kernel_operation(
                "sudo-room-tools-critical",
                "payment",
                "Payment",
                "Fixture only",
                vec![
                    RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
                    RuntimeInteractionChoice::new("approve", "Approve", "approve", None)
                        .requiring_passkey(),
                ],
            ),
        )
        .await
        .unwrap();
    let answer = serde_json::json!({"RespondToInteraction": {
        "session_id":other.id(), "interaction_id":"sudo-room-tools-critical",
        "choice_id":"approve", "custom_reply":null, "passkey":null,
        "passkey_remember_minutes":null,
    }});
    assert!(
        f.router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox_kernel_request",
                serde_json::json!({"request":answer}),
            )
            .await
            .is_err(),
        "approvals belong to the user, even for an elevated agent"
    );
    drop(responder);
    let peer = {
        let mut app = f.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&turn.session_id, "dev-stub")
                    .with_alias("sudo-room-peer"),
            )
            .unwrap()
    };
    for request in [
        serde_json::json!({"AliasAgent":{"session_id":turn.session_id,
            "agent_id":peer.id(),"alias":"sudo-renamed-peer"}}),
        serde_json::json!({"DestroyAgent":{"session_id":turn.session_id,
            "agent_id":peer.id()}}),
        serde_json::json!({"EndSession":{"session_id":other.id()}}),
    ] {
        assert!(
            f.router
                .dispatch_authenticated_runtime_tool_call(
                    "sudo-fixture-bearer",
                    "chariox_kernel_request",
                    serde_json::json!({"request":request}),
                )
                .await
                .is_ok_and(|result| result.ok),
            "row 405: the owner's agent manages any of the owner's agents and Rooms"
        );
    }
    // An agent still never elevates itself.
    for request in [serde_json::json!({"SubmitPrompt":f.request})] {
        assert!(f
            .router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox_kernel_request",
                serde_json::json!({"request":request}),
            )
            .await
            .is_err());
    }
    assert_eq!(
        f.state
            .revoke_sudo(Some("local"), Some(&turn.entry_id), "explicit_revoke")
            .unwrap(),
        1
    );
    assert!(f.state.list_sudo_turns("local").is_empty());
    // The revoked window admits nothing more.
    assert!(f
        .state
        .authorize_sudo_request(
            &turn.entry_id,
            &LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest)
        )
        .is_err());
    // Revocation stops the bound owned run, and its token with it.
    assert_revoked_run_refused(&f, &turn, serde_json::json!({"ListSessions":null})).await;
    let next_run = launch_next_run(&f, &turn).await;
    // The same agent keeps ordinary owner authority on a fresh run of its own, without the window.
    let result = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            next_run.runtime_mcp_auth_token().unwrap(),
            "chariox_kernel_request",
            serde_json::json!({"request":{"ListSessions":null}}),
        )
        .await;
    assert!(
        result.as_ref().is_ok_and(|result| result.ok),
        "row 405: revoking a window leaves the owner's authority: {result:?}"
    );
}

// Row 405 (PA8): the owner's agent archives and deletes a Project as the owner does.
#[tokio::test]
async fn an_owners_agent_archives_and_deletes_a_project() {
    let f = fixture_with_options(None, true);
    let turn = running(&f);
    // The turn's own Project has a running prompt, so it is never idle; archive another one.
    let other_room = {
        let mut app = f.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "other-workspace",
                "other-worktree",
            ))
            .unwrap()
            .0
    };
    let project_id = other_room.project_id().to_string();
    assert_ne!(
        project_id,
        f.state
            .owned
            .session_store
            .get_session(&turn.session_id)
            .unwrap()
            .project_id()
    );
    let control = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({"request":{"ListSessions":null}}),
        )
        .await;
    assert!(control.is_ok(), "the sudo window is live: {control:?}");
    for request in [
        serde_json::json!({"ArchiveProject":{"project_id":project_id}}),
        serde_json::json!({"DeleteProject":{"project_id":project_id}}),
    ] {
        let result = f
            .router
            .dispatch_authenticated_runtime_tool_call(
                "sudo-fixture-bearer",
                "chariox_kernel_request",
                serde_json::json!({"request":request}),
            )
            .await;
        // Row 405: archiving and deleting a Project are the owner's ordinary actions.
        assert!(
            result.is_ok(),
            "the owner's agent could not run {request}: {result:?}"
        );
    }
    assert!(f
        .state
        .owned
        .session_store
        .get_project(&project_id)
        .is_err());
}

/// Revocation settles the cancelled turn and ends its run; then, and only then, the stopped
/// run's bearer is refused as a token without a running turn, before any authority check.
pub(super) async fn assert_revoked_run_refused(
    f: &Fixture,
    turn: &KernelSudoTurn,
    request: serde_json::Value,
) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let session = f
                .state
                .owned
                .session_store
                .get_session(&turn.session_id)
                .unwrap();
            if f.state
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &turn.agent_id)
                .is_none()
                && f.state
                    .owned
                    .provider_store
                    .get_run(f.run.id())
                    .unwrap()
                    .state()
                    == crate::provider::ProviderRunState::Ended
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("revocation should settle the cancelled turn and end its run");
    let stopped = tokio::time::timeout(
        Duration::from_secs(5),
        f.router.dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({ "request": request }),
        ),
    )
    .await
    .expect("the stopped run's bearer is refused at once")
    .unwrap_err();
    assert!(
        matches!(&stopped, DaemonError::LocalTransport { operation: "kernel access", message }
            if message == "kernel_request needs the agent's own running turn"),
        "the stopped run loses its token: {stopped}"
    );
}

/// The same agent's next run, which carries no window.
pub(super) async fn launch_next_run(f: &Fixture, turn: &KernelSudoTurn) -> RuntimeProviderRun {
    let mut app = f.app.lock().await;
    let next = app
        .launch_provider(
            LaunchProviderRequest::new(
                &turn.session_id,
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(&turn.agent_id),
        )
        .unwrap();
    app.update_provider_run_projection(next.clone());
    assert_ne!(next.id(), f.run.id());
    next
}

pub(super) fn running(f: &Fixture) -> KernelSudoTurn {
    let agent = f.request.target_agent_id.as_deref().unwrap();
    let session = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    let prompt = PromptQueueItem::new(
        "sudo-exact-turn",
        &f.request.attachment_id,
        agent,
        "protected task",
        PromptStatus::Queued,
    );
    f.state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(&session, prompt, false, false)
        .unwrap();
    let turn = KernelSudoTurn {
        limit_grant: None,
        entry_id: "sudo:fixture".into(),
        session_id: session.id().into(),
        agent_id: agent.into(),
        owner_user_id: session.owner_user_id().into(),
        terminal_id: "sudo-terminal".into(),
        requester: None,
        prompt_id: Some("sudo-exact-turn".into()),
        provider_run_id: Some(f.run.id().into()),
        task_id: None,
        duration_minutes: 60,
        expires_at_ms: Some(crate::session::unix_epoch_ms() + 3_600_000),
        revision: 1,
        warning_sent: false,
        deadline: Some(std::time::Instant::now() + Duration::from_secs(3600)),
        placement: None,
    };
    assert!(f.state.owned.prompt_state_owner.bind_sudo_turn(
        &session,
        agent,
        "sudo-exact-turn",
        &turn.entry_id
    ));
    f.state
        .owned
        .sudo_turns
        .lock()
        .unwrap()
        .insert(turn.entry_id.clone(), turn.clone());
    turn
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Ok(mut app) = self.app.try_lock() {
            let _ = app.pty_mut().remove_process_retrying(self.run.id());
            let _ = crate::app::ProviderProcessTracker::new(&mut app).remove_run(self.run.id());
        }
    }
}

pub(super) async fn popup(state: &KernelRuntimeState) -> PasskeyPrompt {
    popup_for(state, "local").await
}

pub(super) async fn popup_for(state: &KernelRuntimeState, owner: &str) -> PasskeyPrompt {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(prompt) = state
                .passkey_prompts_for(owner)
                .into_iter()
                .find(|p| p.kind == PasskeyPromptKind::Sudo)
            {
                return prompt;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn sudo_without_durable_tasks_ends_with_its_turn() {
    let f = fixture();
    let turn = running(&f);
    assert_eq!(
        f.state.sudo_for_auth_token("sudo-fixture-bearer").unwrap(),
        turn
    );
    assert!(f.state.sudo_for_auth_token("sibling-bearer").is_err());
    assert!(f
        .state
        .authorize_sudo_request(
            &turn.entry_id,
            &LocalDaemonRequest::ListSessions(ListSessionsRequest)
        )
        .is_ok());
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .cancel_active_prompt_only(&session, &turn.agent_id)
        .unwrap();
    let next = PromptQueueItem::new(
        "ordinary-next-turn",
        &f.request.attachment_id,
        &turn.agent_id,
        "ordinary",
        PromptStatus::Queued,
    );
    f.state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(&session, next, false, false)
        .unwrap();
    assert!(f.state.sudo_for_auth_token("sudo-fixture-bearer").is_err());
    assert!(f
        .state
        .authorize_sudo_request(
            &turn.entry_id,
            &LocalDaemonRequest::ListSessions(ListSessionsRequest)
        )
        .is_err());
    assert!(f.state.list_sudo_turns("local").is_empty());
}

#[tokio::test]
async fn sudo_cannot_mint_authority_answer_sudo_popup_or_submit_passkeys() {
    let f = fixture();
    let turn = running(&f);
    // Row 405: revoking access only reduces authority; it is an ordinary owner action.
    assert!(f
        .state
        .authorize_sudo_request(
            &turn.entry_id,
            &LocalDaemonRequest::RevokeKernelAccessGrant(RevokeKernelAccessGrantRequest {
                grant_id: None
            })
        )
        .is_ok());
    assert!(f
        .state
        .authorize_sudo_request(
            &turn.entry_id,
            &LocalDaemonRequest::SubmitPrompt(f.request.clone())
        )
        .is_err());
    let _responder = f
        .state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &turn.session_id,
            "local",
            RuntimeInteraction::for_kernel_operation(
                "second-sudo",
                "sudo:second",
                "Sudo",
                "Another request",
                vec![
                    RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
                    RuntimeInteractionChoice::new("approve", "Approve", "approve", None)
                        .requiring_passkey(),
                ],
            ),
        )
        .await
        .unwrap();
    let answer = RespondToInteractionRequest {
        session_id: turn.session_id.clone(),
        interaction_id: "second-sudo".into(),
        choice_id: "approve".into(),
        custom_reply: None,
        username: None,
        passkey: None,
        passkey_remember_minutes: None,
        files: None,
    };
    assert!(f
        .state
        .authorize_sudo_request(
            &turn.entry_id,
            &LocalDaemonRequest::RespondToInteraction(answer)
        )
        .is_err());
}

#[tokio::test]
async fn sudo_cannot_pair_invite_or_read_or_replace_relay_identity() {
    let f = fixture();
    let turn = running(&f);
    let pairing_requests = [
        serde_json::json!({"CreatePairingInvite":{"intent":"client"}}),
        serde_json::json!({"JoinPairingInvite":{"invite_token":"fixture"}}),
        serde_json::json!({"CreateTerminalPairingLink":{}}),
        serde_json::json!({"JoinTerminalPairingLink":{"pairing_link":"fixture"}}),
        serde_json::json!({"RecordPairedClient":{"client_id":"fixture","public_key_thumbprint":"fixture"}}),
    ];
    let invite_and_relay_requests = [
        serde_json::json!({"CreateSessionInvite":{"session_id":"fixture"}}),
        serde_json::json!({"JoinSessionInvite":{"invite_token":"fixture","user_id":"fixture"}}),
        serde_json::json!({"ConfigureRelay":{"relay_url":"wss://fixture.invalid","relay_token":"fixture"}}),
    ];
    for value in pairing_requests.iter().chain(&invite_and_relay_requests) {
        let request: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
        assert!(
            f.state
                .authorize_sudo_request(&turn.entry_id, &request)
                .is_err(),
            "sudo admitted {value}"
        );
    }
    // Row 2823: on the owner's live agent turn asked directly by the person, session invites and
    // relay reconfiguration remain refused through chariox_kernel_request.
    for value in &invite_and_relay_requests {
        assert!(
            f.router
                .dispatch_authenticated_runtime_tool_call(
                    "sudo-fixture-bearer",
                    "chariox_kernel_request",
                    serde_json::json!({"request": value}),
                )
                .await
                .is_err(),
            "chariox_kernel_request admitted {value}"
        );
    }
    // Row 2823 counter-tests: pairing via chariox_kernel_request is refused on another agent's
    // words, as a helper, on a timer (unasked turn), or on a schedule / background job.
    f.state
        .note_someone_writes(
            &turn.session_id,
            &turn.agent_id,
            Ok((crate::session::PromptWriter::Agent, None)),
        )
        .expect("turn is live");
    for value in &pairing_requests {
        assert!(
            f.router
                .dispatch_authenticated_runtime_tool_call(
                    "sudo-fixture-bearer",
                    "chariox_kernel_request",
                    serde_json::json!({"request": value}),
                )
                .await
                .is_err(),
            "pairing must be refused on another agent's words: {value}"
        );
    }
    // Helper (sub-agent) and background job / schedule: pairing is refused even when the owner
    // wrote in the parent turn.
    let helper_fixture = fixture();
    let helper_room = helper_fixture.request.session_id.clone();
    let parent_id = helper_fixture
        .request
        .target_agent_id
        .as_deref()
        .unwrap()
        .to_string();
    let (helper_bearer, helper_run_id) = {
        let child = helper_fixture
            .state
            .owned
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&helper_room, "dev-stub")
                    .with_parent_agent_id(&parent_id),
            )
            .unwrap();
        let mut app = helper_fixture.app.lock().await;
        let run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    &helper_room,
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "default",
                )
                .with_agent_id(child.id()),
            )
            .unwrap();
        app.update_provider_run_projection(run.clone());
        (
            run.runtime_mcp_auth_token().unwrap().to_owned(),
            run.id().to_owned(),
        )
    };
    for value in &pairing_requests {
        // Timer / unasked turn on the parent agent (no PromptWriter::Person in turn).
        assert!(
            helper_fixture
                .router
                .dispatch_authenticated_runtime_tool_call(
                    "sudo-fixture-bearer",
                    "chariox_kernel_request",
                    serde_json::json!({"request": value}),
                )
                .await
                .is_err(),
            "pairing must be refused on a timer / unasked turn: {value}"
        );
        // Helper / sub-agent.
        assert!(
            helper_fixture
                .router
                .dispatch_authenticated_runtime_tool_call(
                    &helper_bearer,
                    "chariox_kernel_request",
                    serde_json::json!({"request": value}),
                )
                .await
                .is_err(),
            "pairing must be refused for a helper: {value}"
        );
        // Schedule / background job.
        let req: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
        let job_caller = crate::runtime::command::KernelCaller {
            caller_id: format!("reach:{helper_run_id}"),
            background_work: Some("schedule-job-1".into()),
            ..Default::default()
        };
        assert!(
            helper_fixture
                .state
                .refuse_owners_rights_to_guests_work(&job_caller, &req)
                .is_err(),
            "pairing must be refused on a schedule / background job: {value}"
        );
    }
    // Row #456: Cloud device sign-in/out are allowed under the single person-only rule; approval
    // happens separately in the person's browser session.
    for value in [
        serde_json::json!({"StartCloudRelayLogin":{"api_url":"https://fixture.invalid"}}),
        serde_json::json!({"PollCloudRelayLogin":{"api_url":"https://fixture.invalid","device_code":"fixture"}}),
        serde_json::json!({"LogoutCloudRelay":{}}),
        serde_json::json!({"ConnectCloudRelay":null}),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
        assert!(
            f.state
                .authorize_sudo_request(&turn.entry_id, &request)
                .is_ok(),
            "row #456: sudo must admit {value}"
        );
    }
}

/// Row 2776: with the Vault and with signing in and out, an outside agent that the owner accepted may
/// do exactly what the owner's own agent may. Both are asked the same table, so that they cannot
/// drift apart. A guest's outside agent and one whose acceptance ended change nothing.
#[tokio::test]
async fn row_2776_an_accepted_outside_agent_has_the_vault_and_sign_in_rights_of_the_owners_agent() {
    use crate::local::KernelConnectionClass;
    use crate::runtime::kernel_access::Refusal;
    let f = fixture();
    let own_agent = f.state.reach_caller_for_run(f.run.id()).unwrap().id;
    let accepted = f.state.insert_access_grant_for_test(&f.request.session_id);
    let guests_worktree = crate::test_support::TestWorktree::new("outside-agent-of-a-guest");
    let guests_room = {
        let mut app = f.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .create_session(
                guests_worktree
                    .session_request()
                    .with_owner_user_id("a-guest"),
            )
            .unwrap()
            .0
    };
    let of_a_guest = f.state.insert_access_grant_for_test(guests_room.id());

    // The whole answer of this kernel: the caller's rights, then the Vault, then signing in to Cloud.
    let here = |caller_id: &str, user: &str, request: &LocalDaemonRequest| {
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            "row-2776", None, None, request,
        );
        command.caller.caller_id = caller_id.into();
        command.caller.user_id = Some(user.into());
        command.caller.connection_class = Some(if caller_id == own_agent {
            KernelConnectionClass::KernelAgent
        } else {
            KernelConnectionClass::ExternalAgent
        });
        f.state.authorize_external_request(caller_id, request)?;
        f.state.ensure_vault_change_allowed(&command, request)?;
        f.state
            .ensure_cloud_sign_in_change_allowed(&command, request)
    };
    let on_another_machine = |caller_id: &str, owners_consent, request: &LocalDaemonRequest| {
        f.state.authorize_on_behalf_of_request(
            &crate::local::OnBehalfOf {
                origin_kernel: "origin-kernel".into(),
                origin_name: None,
                grant_id: caller_id.into(),
                harness: "fixture".into(),
                assistant: false,
                person_asked: false,
                owners_consent,
                agent_id: None,
            },
            request,
        )
    };
    let account = |name: &str| serde_json::json!({ name: { "provider": "opencode", "account_profile": "default" } });
    let slice_account = |name: &str| {
        serde_json::json!({
            name: { "slice_ref": "a-slice", "provider": "opencode", "account_profile": "default" }
        })
    };
    let request = |value: &serde_json::Value| {
        serde_json::from_value::<LocalDaemonRequest>(value.clone())
            .unwrap_or_else(|error| panic!("{value}: {error}"))
    };

    for value in [
        serde_json::json!({"DeleteCredentialSecret":{"key":"EXAMPLE_KEY"}}),
        serde_json::json!({"RegisterCredential":{"source_path":"credential.toml"}}),
        serde_json::json!({"RemoveCredential":{"id":"example"}}),
        serde_json::json!({"SendProviderLoginVaultEntry":{"login_id":"login-1","credential_id":"example"}}),
        account("StartProviderLogin"),
        account("LogoutProvider"),
        account("RemoveProviderAccountProfile"),
        slice_account("StartSliceProviderLogin"),
        slice_account("ImportSliceProviderAuth"),
        slice_account("RemoveSliceProviderAuth"),
        serde_json::json!({"StartCloudRelayLogin":{"api_url":"https://fixture.invalid"}}),
        serde_json::json!({"PollCloudRelayLogin":{"api_url":"https://fixture.invalid","device_code":"fixture"}}),
        serde_json::json!({"LogoutCloudRelay":{}}),
        serde_json::json!({"ConnectCloudRelay":null}),
    ] {
        let request = request(&value);
        for (who, id) in [("own agent", &own_agent), ("accepted", &accepted)] {
            here(id, "local", &request).unwrap_or_else(|error| panic!("{who}: {value}: {error}"));
            f.state
                .authorize_gateway_request(id, &request)
                .unwrap_or_else(|error| panic!("{who}, to another machine: {value}: {error}"));
        }
        on_another_machine(&own_agent, None, &request).unwrap();
        on_another_machine(&accepted, Some(true), &request).unwrap();

        assert!(here(&of_a_guest, "a-guest", &request).is_err(), "{value}");
        assert!(here("ended-grant", "local", &request).is_err(), "{value}");
    }

    // Unlocking and showing the Vault and accepting others stay with the person, for both alike.
    for value in [
        serde_json::json!({"OwnerVault":{"action":"reveal","id":"example"}}),
        serde_json::json!({"UnlockCredentialVault":{"passphrase":"dummy","duration":{"kind":"once"},"surface":"vault_window"}}),
        serde_json::json!({"GetCredential":{"id":"example"}}),
        serde_json::json!({"RequestKernelAccess":{}}),
    ] {
        let request = request(&value);
        for (who, id) in [("own agent", &own_agent), ("accepted", &accepted)] {
            for refusal in [
                f.state.authorize_external_request(id, &request),
                f.state.authorize_gateway_request(id, &request),
                on_another_machine(id, Some(true), &request),
            ] {
                let error = refusal.expect_err("the person's own");
                assert_eq!(Refusal::of(&error), Refusal::HumanOnly, "{who}: {value}");
            }
        }
    }

    // A value in plain text: the owner's own agent stores it with its tool, an outside agent has no
    // such tool and sends the request.
    let store = request(&serde_json::json!({
        "SetCredentialSecret": { "key": "EXAMPLE_KEY", "value": "dummy" }
    }));
    here(&accepted, "local", &store).unwrap();
    assert!(here(&of_a_guest, "a-guest", &store).is_err());

    // Another machine that does not say whether the owner accepted the agent, or says that a guest
    // did, signs nothing in or out here.
    for value in [
        slice_account("StartSliceProviderLogin"),
        slice_account("RemoveSliceProviderAuth"),
        serde_json::json!({"LogoutCloudRelay":{}}),
    ] {
        for owners_consent in [None, Some(false)] {
            let error = on_another_machine("grant-there", owners_consent, &request(&value))
                .expect_err("not known to act for the owner");
            assert_eq!(Refusal::of(&error), Refusal::HumanOnly, "{value}");
        }
    }

    f.state
        .revoke_kernel_access(Some("local"), Some(&accepted), "test_done")
        .unwrap();
    assert!(here(&accepted, "local", &store).is_err());
    assert!(here(
        &accepted,
        "local",
        &request(&serde_json::json!({"LogoutCloudRelay":{}}))
    )
    .is_err());
}

#[tokio::test]
async fn row_456_owners_agent_signs_in_out_deletes_room_and_unlinks_kernel_via_tool_and_cli() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let body = serde_json::json!({
        "deviceCode": "dev-456",
        "userCode": "ABCD-4567",
        "verificationUrl": format!("{origin}/activate?user_code=ABCD-4567"),
        "expiresAt": "2099-01-01T00:00:00Z",
        "intervalSeconds": 5,
    })
    .to_string();
    let server = tokio::spawn(async move {
        use chariox_kernel_base::test_support::http_fixture::{
            read_http_request_async, write_http_response_async,
        };
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let _ = read_http_request_async(&mut stream).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = write_http_response_async(&mut stream, response.as_bytes()).await;
        }
    });

    let f = fixture();
    let reach = f.state.reach_caller_for_run(f.run.id()).unwrap();

    // 1. Agent tool (chariox_kernel_request): StartCloudRelayLogin + LogoutCloudRelay + DeleteSession.
    let started = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({"request": {"StartCloudRelayLogin": {"api_url": origin}}}),
        )
        .await
        .expect("agent tool StartCloudRelayLogin must succeed");
    assert_eq!(
        started.payload["CloudRelayLoginStarted"]["login"]["user_code"],
        "ABCD-4567"
    );

    let logged_out = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({"request": {"LogoutCloudRelay": {}}}),
        )
        .await
        .expect("agent tool LogoutCloudRelay must succeed");
    assert_eq!(logged_out.payload, serde_json::json!("CloudRelayLoggedOut"));

    let room_workspace = crate::test_support::TestTempDir::new("row-456-room");
    let workspace_path = room_workspace.path().to_string_lossy().to_string();
    let created = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({"request": {"CreateSession": {
                "workspace_id": workspace_path,
                "worktree_id": workspace_path,
                "alias": "doomed-tool"
            }}}),
        )
        .await
        .expect("create second room for tool delete");
    let doomed_tool = created.payload["SessionCreated"]["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let deleted = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({"request": {"DeleteSession": {"session_ref": doomed_tool}}}),
        )
        .await
        .expect("agent tool DeleteSession must succeed");
    assert_eq!(
        deleted.payload["SessionDeleted"]["session"]["id"],
        doomed_tool
    );

    // 2. CLI reach path (authorize_reach_request + act_as_owner_agent -> router.dispatch):
    let cli_dispatch = |request: LocalDaemonRequest| {
        let state = f.state.clone();
        let router = f.router.clone();
        let reach = reach.clone();
        async move {
            state.authorize_reach_request(&reach.id, &request)?;
            let mut command = crate::runtime::command::KernelCommand::from_local_request(
                format!("cli-456:{}", rand::random::<u64>()),
                None,
                None,
                &request,
            );
            state.act_as_owner_agent(&reach, &mut command, &request);
            router.dispatch(command, request).await
        }
    };

    let cli_started = cli_dispatch(LocalDaemonRequest::StartCloudRelayLogin(
        crate::local::StartCloudRelayLoginRequest {
            api_url: origin.clone(),
            client_id: None,
            client_alias: None,
            machine_id: None,
        },
    ))
    .await
    .expect("CLI reach StartCloudRelayLogin must succeed");
    assert!(matches!(
        cli_started,
        LocalDaemonResponse::CloudRelayLoginStarted { ref login } if login.user_code == "ABCD-4567"
    ));

    let cli_out = cli_dispatch(LocalDaemonRequest::LogoutCloudRelay(
        crate::local::LogoutCloudRelayRequest {
            revoke_client: false,
            revoke_machine: false,
        },
    ))
    .await
    .expect("CLI reach LogoutCloudRelay must succeed");
    assert!(matches!(cli_out, LocalDaemonResponse::CloudRelayLoggedOut));

    let created_cli = cli_dispatch(LocalDaemonRequest::CreateSession(
        crate::session::CreateSessionRequest::new(workspace_path.as_str(), workspace_path.as_str()),
    ))
    .await
    .expect("create room for CLI delete");
    let doomed_cli = match created_cli {
        LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_owned(),
        other => panic!("expected SessionCreated, got {other:?}"),
    };
    let cli_deleted = cli_dispatch(LocalDaemonRequest::DeleteSession(
        crate::local::DeleteSessionRequest {
            session_ref: doomed_cli.clone(),
            workspace_id: None,
        },
    ))
    .await
    .expect("CLI reach DeleteSession must succeed");
    assert!(matches!(
        cli_deleted,
        LocalDaemonResponse::SessionDeleted { ref session } if session.id() == doomed_cli
    ));

    // Kernel unlink authorization via CLI reach passes authorize_reach_request and account_kernel_actor.
    let unlink =
        LocalDaemonRequest::CloudAccountKernels(crate::local::AccountKernelsRequest::Unlink {
            target_id: "target-456".into(),
        });
    f.state.authorize_reach_request(&reach.id, &unlink).unwrap();
    let mut unlink_cmd = crate::runtime::command::KernelCommand::from_local_request(
        "cli-unlink",
        None,
        None,
        &unlink,
    );
    f.state.act_as_owner_agent(&reach, &mut unlink_cmd, &unlink);
    assert_eq!(
        f.state.account_kernel_actor(&unlink_cmd),
        Some(reach.agent_id.clone())
    );

    server.abort();
}

#[tokio::test]
async fn sudo_busy_authorization_is_memory_only_and_revoke_all_prevents_dispatch() {
    let f = fixture();
    let running_turn = running(&f);
    f.state.owned.sudo_turns.lock().unwrap().clear(); // Ordinary busy turn.
    let state = f.state.clone();
    let request = f.request.clone();
    let task = tokio::spawn(async move {
        state
            .submit_sudo_prompt(request, "local", "sudo-terminal")
            .await
    });
    let prompt = popup(&f.state).await;
    let presentation = prompt
        .sudo_request
        .as_ref()
        .expect("typed sudo presentation");
    assert_eq!(presentation.task, "protected task");
    let target = f
        .state
        .owned
        .agent_store
        .get_agent(&running_turn.agent_id)
        .unwrap();
    assert_eq!(
        presentation.agent_name,
        target.alias().unwrap_or(target.agent_ref())
    );
    assert!(f
        .state
        .answer_terminal_runtime_interaction(
            &prompt.session_id,
            &prompt.interaction_id,
            "approve",
            None,
            Some("local"),
            None,
            None,
            Some(KernelConnectionClass::Terminal)
        )
        .await
        .is_err());
    f.state
        .answer_terminal_runtime_interaction(
            &prompt.session_id,
            &prompt.interaction_id,
            "approve",
            None,
            Some("local"),
            Some(&ApprovalPasskey::new(PASSKEY)),
            None,
            Some(KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let session = f
        .state
        .owned
        .session_store
        .get_session(&running_turn.session_id)
        .unwrap();
    assert!(f
        .state
        .owned
        .prompt_state_owner
        .state_parts(&session, &running_turn.agent_id)
        .1
        .is_empty());
    f.state
        .revoke_kernel_access(Some("local"), None, "explicit_revoke")
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .cancel_active_prompt_only(&session, &running_turn.agent_id)
        .unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    assert!(f
        .state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &running_turn.agent_id)
        .is_none());
    assert!(f.state.list_sudo_turns("local").is_empty());
}

#[tokio::test]
async fn sudo_guest_and_cancelled_request_leave_no_authorization() {
    let f = fixture();
    assert!(f
        .state
        .submit_sudo_prompt(f.request.clone(), "guest", "guest-terminal")
        .await
        .is_err());
    let state = f.state.clone();
    let request = f.request.clone();
    let task = tokio::spawn(async move {
        state
            .submit_sudo_prompt(request, "local", "sudo-terminal")
            .await
    });
    popup(&f.state).await;
    task.abort();
    let _ = task.await;
    assert!(f.state.list_sudo_turns("local").is_empty());
    assert!(f.state.passkey_prompts_for("local").is_empty());
}

#[tokio::test]
async fn sudo_interrupt_and_replayed_prompt_cannot_restore_elevation() {
    let f = fixture();
    let turn = running(&f);
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let old = f
        .state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &turn.agent_id)
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .begin_cancelling_active_prompt(&session, &turn.agent_id)
        .unwrap();
    assert!(!f.state.sudo_live(&turn));
    // A delayed delivery callback cannot re-elevate an interrupted prompt.
    f.state
        .owned
        .prompt_state_owner
        .mark_active_prompt_running(&session, &turn.agent_id)
        .unwrap();
    assert!(!f.state.sudo_live(&turn));
    f.state
        .owned
        .prompt_state_owner
        .cancel_active_prompt_only(&session, &turn.agent_id)
        .unwrap();
    // Deliberately restore the exact old id before a sweep. Its ephemeral
    // binding was consumed at yield, so even this stronger replay is refused.
    f.state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(&session, old, false, false)
        .unwrap();
    assert!(!f.state.sudo_live(&turn));
    assert!(f.state.sudo_for_auth_token("sudo-fixture-bearer").is_err());
}

#[tokio::test]
async fn sudo_revoke_interrupts_exact_turn_and_guest_cannot_revoke_it() {
    let f = fixture();
    let turn = running(&f);
    assert_eq!(
        f.state
            .revoke_kernel_access(Some("guest"), None, "explicit_revoke")
            .unwrap(),
        0
    );
    assert!(f.state.sudo_live(&turn));
    assert_eq!(
        f.state
            .revoke_kernel_access(Some("local"), Some(&turn.entry_id), "explicit_revoke")
            .unwrap(),
        1
    );
    assert!(f.state.sudo_for_auth_token("sudo-fixture-bearer").is_err());
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    let active = f
        .state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &turn.agent_id)
        .unwrap();
    assert_eq!(active.id(), turn.prompt_id.as_deref().unwrap());
    assert_eq!(active.status(), PromptStatus::Cancelling);
}

#[tokio::test]
async fn sudo_rotation_cancels_authorized_queue_before_idle_dispatch() {
    let f = fixture();
    let busy = running(&f);
    f.state.owned.sudo_turns.lock().unwrap().clear();
    let state = f.state.clone();
    let request = f.request.clone();
    let task = tokio::spawn(async move {
        state
            .submit_sudo_prompt(request, "local", "sudo-terminal")
            .await
    });
    let prompt = popup(&f.state).await;
    f.state
        .answer_terminal_runtime_interaction(
            &prompt.session_id,
            &prompt.interaction_id,
            "approve",
            None,
            Some("local"),
            Some(&ApprovalPasskey::new(PASSKEY)),
            None,
            Some(KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    f.state
        .change_vault_passphrase(
            "local",
            &f._worktree.path().join(".vault/test-vault.json"),
            zeroize::Zeroizing::new(PASSKEY.into()),
            zeroize::Zeroizing::new("rotated sudo fixture".into()),
        )
        .await
        .unwrap();
    let session = f
        .state
        .owned
        .session_store
        .get_session(&busy.session_id)
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .cancel_active_prompt_only(&session, &busy.agent_id)
        .unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    assert!(f
        .state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &busy.agent_id)
        .is_none());
}

#[tokio::test]
async fn sudo_restart_discards_queue_and_records_notice_without_prompt_content() {
    let f = fixture();
    let entry = KernelSudoTurn {
        limit_grant: None,
        entry_id: "sudo:restart-pending".into(),
        session_id: f.request.session_id.clone(),
        agent_id: f.request.target_agent_id.clone().unwrap(),
        owner_user_id: "local".into(),
        terminal_id: "sudo-terminal".into(),
        requester: None,
        prompt_id: None,
        provider_run_id: None,
        task_id: None,
        duration_minutes: 60,
        expires_at_ms: None,
        revision: 1,
        warning_sent: false,
        deadline: None,
        placement: None,
    };
    f.state.audit_sudo(&entry, "extended").unwrap();
    // Recover only the audit stream, as a new kernel does. It never creates
    // a live authorization or persists the queued prompt's text.
    f.state.recover_sudo_notices();
    assert!(f.state.list_sudo_turns("local").is_empty());
    let events = f
        .state
        .owned
        .durable_state_store
        .load_subject_events_by_kind(&entry.entry_id, "kernel_access.sudo", 10)
        .unwrap();
    assert!(events
        .iter()
        .any(|event| event.payload["outcome"] == "restart_dropped"));
    assert!(!serde_json::to_string(&events)
        .unwrap()
        .contains("protected task"));
}

#[tokio::test]
async fn sudo_cached_mcp_catalog_and_owner_authority() {
    let f = fixture();
    // MP-08/MP-11: window admission refreshes official-harness discovery.
    // Main advertises stable interfaces before native harnesses cache discovery.
    // MP-08/MP-10/MP-11: only a live authorized turn grants authority.
    let initial_catalog = f
        .router
        .runtime_tool_specs_for_auth_token("sudo-fixture-bearer");
    assert!(!f
        .router
        .runtime_tool_specs_for_auth_token("unknown-token")
        .iter()
        .any(|spec| spec.name == "chariox_kernel_request"));
    assert!(initial_catalog
        .iter()
        .any(|spec| spec.name == "chariox_kernel_request"));
    // Row 405: the owner's agent needs no window.
    assert!(f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({"request": {"ListSessions": null}})
        )
        .await
        .is_ok_and(|result| result.ok));
    let turn = running(&f);
    assert!(f
        .router
        .runtime_tool_specs_for_auth_token("sudo-fixture-bearer")
        .iter()
        .any(|spec| spec.name == "chariox_kernel_request"));
    let result = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({"request": {"ListSessions": null}}),
        )
        .await
        .unwrap();
    assert!(result.ok);
    assert!(result.payload.get("SessionsListed").is_some());
    let mut other = crate::session::RuntimeSession::new(
        "sudo-router-other",
        crate::session::ProjectId::test(),
        None,
        "w",
        "wt",
        "m",
        "k",
    );
    other.set_alias(Some("sudo-other-alias".into()));
    f.state
        .owned
        .session_store
        .write()
        .restore_session(other.clone());
    let resolved = tokio::time::timeout(
        Duration::from_secs(5),
        f.router.dispatch_authenticated_runtime_tool_call("sudo-fixture-bearer", "chariox_kernel_request", serde_json::json!({"request":{"ResolveSession":{"session_ref":"sudo-other-alias", "workspace_id":null}}})),
    )
    .await
    .expect("another session asked for consent again")
    .unwrap();
    assert_eq!(
        resolved.payload["SessionResolved"]["session"]["id"],
        other.id()
    );

    for path in [
        "kernel_access.request_timeout_minutes",
        "credential_vault.path",
        "relay.url",
        "relay.accept_remote_leases",
    ] {
        assert!(f
            .state
            .authorize_sudo_request(
                &turn.entry_id,
                &LocalDaemonRequest::SetUserConfigValue(SetUserConfigValueRequest {
                    path: path.into(),
                    value: "invalid".into()
                })
            )
            .is_err());
    }
    assert!(
        f.state
            .authorize_sudo_request(
                &turn.entry_id,
                &LocalDaemonRequest::SetUserConfigValue(SetUserConfigValueRequest {
                    path: "workflow.max_queues_per_workflow".into(),
                    value: "16".into()
                })
            )
            .is_ok(),
        "a live window covers every request the owner has not reserved"
    );
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .cancel_active_prompt_only(&session, &turn.agent_id)
        .unwrap();
    assert!(f
        .router
        .runtime_tool_specs_for_auth_token("sudo-fixture-bearer")
        .iter()
        .any(|spec| spec.name == "chariox_kernel_request"));
    // Row 405: the ended window takes nothing from the owner's agent.
    assert!(f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({"request": {"ListSessions": null}})
        )
        .await
        .is_ok_and(|result| result.ok));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sudo_waiting_for_its_provider_leaves_the_app_to_other_agents() {
    let f = fixture();
    let agent_id = f.request.target_agent_id.clone().unwrap();
    f.app
        .lock()
        .await
        .end_agent_provider_run(&f.request.session_id, &agent_id)
        .unwrap();
    let hold = crate::provider::ProviderInitializationHold::install(
        &agent_id,
        std::time::Duration::from_secs(5),
    );
    let (state, request) = (f.state.clone(), f.request.clone());
    let task = tokio::spawn(async move {
        state
            .submit_sudo_prompt(request, "local", "sudo-terminal")
            .await
    });
    let prompt = popup(&f.state).await;
    f.state
        .answer_terminal_runtime_interaction(
            &prompt.session_id,
            &prompt.interaction_id,
            "approve",
            None,
            Some("local"),
            Some(&ApprovalPasskey::new(PASSKEY)),
            None,
            Some(KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();

    assert!(
        f.state
            .another_agent_starts_during(&hold, &f.request.session_id)
            .await
    );
    assert!(matches!(
        task.await.unwrap().unwrap(),
        LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Started { .. },
            ..
        }
    ));
    f.state
        .revoke_sudo(
            Some("local"),
            Some(&prompt.interaction_id),
            "fixture_cleanup",
        )
        .unwrap();
}

#[tokio::test]
async fn sudo_fresh_popup_starts_one_separate_turn_through_normal_admission() {
    let f = fixture();
    let state = f.state.clone();
    let request = f.request.clone();
    let task = tokio::spawn(async move {
        state
            .submit_sudo_prompt(request, "local", "sudo-terminal")
            .await
    });
    let prompt = popup(&f.state).await;
    f.state
        .answer_terminal_runtime_interaction(
            &prompt.session_id,
            &prompt.interaction_id,
            "approve",
            None,
            Some("local"),
            Some(&ApprovalPasskey::new(PASSKEY)),
            None,
            Some(KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let LocalDaemonResponse::PromptSubmitted {
        outcome: PromptSubmissionOutcome::Started { prompt: started },
        ..
    } = response
    else {
        panic!("sudo should start separately");
    };
    assert_ne!(started.id(), prompt.interaction_id);
    let session = f.state.session_snapshot(&prompt.session_id).await.unwrap();
    let active = session
        .active_prompt_for_agent(started.target_agent_id())
        .unwrap();
    assert_eq!(active.id(), started.id());
    assert_eq!(active.prompt(), "protected task");
    let events = f
        .state
        .owned
        .durable_state_store
        .load_subject_events_by_kind(&prompt.interaction_id, "kernel_access.sudo", 10)
        .unwrap();
    assert!(events
        .iter()
        .any(|event| event.payload["outcome"] == "started"
            && event.payload["turn"]["prompt_id"] == started.id()));
    // The metadata-only run cannot execute effects. End any admitted fixture turn.
    f.state
        .revoke_sudo(
            Some("local"),
            Some(&prompt.interaction_id),
            "fixture_cleanup",
        )
        .unwrap();
}

pub(super) fn external_request(f: &Fixture) -> RequestKernelSudoRequest {
    RequestKernelSudoRequest {
        agent_id: f.request.target_agent_id.clone().unwrap(),
        prompt: "  external first line\nfull second line\t  \n".into(),
    }
}

#[test]
fn sudo_command_parser_shares_router_whitespace_and_token_boundaries() {
    for (text, expected) in [
        ("  /sudo task  ", Some("task")),
        ("/sudo\ntask", Some("task")),
        ("/sudo\ttask", Some("task")),
        ("\n/sudo\u{2003}task", Some("task")),
        ("/sudo", Some("")),
        ("/sudo \t\n", Some("")),
        ("/sudo-task", None),
        ("/sudotask", None),
        ("please /sudo task", None),
    ] {
        assert_eq!(policy::parse_sudo_prompt(text), expected, "{text:?}");
        assert_eq!(is_sudo_prompt(text), expected.is_some(), "{text:?}");
    }
}

async fn external_sudo_submit_prompt_whitespace_is_refusable(text: &str) {
    let f = fixture();
    let grant_id = f.state.insert_access_grant_for_test(&f.request.session_id);
    let mut request = f.request.clone();
    request.prompt = text.into();
    let request = LocalDaemonRequest::SubmitPrompt(request);
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "external-sudo-whitespace",
        None,
        None,
        &request,
    );
    command.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
    command.caller.caller_id = grant_id;
    let router = f.router.clone();
    let task = tokio::spawn(async move { router.dispatch(command, request).await });
    let prompt = popup(&f.state).await;
    let presentation = prompt
        .sudo_request
        .as_ref()
        .expect("typed external sudo presentation");
    assert_eq!(presentation.task, "protected task\nfull second line");
    assert_eq!(presentation.requester_name, "An external agent");
    f.state
        .answer_sudo_entry_from_terminal(
            "local",
            "sudo-terminal",
            &RespondToInteractionRequest {
                session_id: prompt.session_id.clone(),
                interaction_id: prompt.interaction_id.clone(),
                choice_id: "refuse".into(),
                custom_reply: None,
                username: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            },
        )
        .await
        .unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err()
        .to_string()
        .contains("sudo request refused"));
    assert!(f.state.passkey_prompts_for("local").is_empty());
    assert!(f.state.list_sudo_turns("local").is_empty());
    let session = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    let (active, queued) = f
        .state
        .owned
        .prompt_state_owner
        .state_parts(&session, f.request.target_agent_id.as_deref().unwrap());
    assert!(active.is_none());
    assert!(queued.is_empty());
}

#[tokio::test]
async fn external_sudo_submit_prompt_whitespace_is_refusable_cases() {
    {
        eprintln!("case: external_sudo_submit_prompt_accepts_leading_whitespace");
        external_sudo_submit_prompt_whitespace_is_refusable(
            "  /sudo protected task\nfull second line  ",
        )
        .await;
    }
    {
        eprintln!("case: external_sudo_submit_prompt_accepts_newline_separator");
        external_sudo_submit_prompt_whitespace_is_refusable(
            "/sudo\nprotected task\nfull second line",
        )
        .await;
    }
    {
        eprintln!("case: external_sudo_submit_prompt_accepts_tab_separator");
        external_sudo_submit_prompt_whitespace_is_refusable(
            "/sudo\tprotected task\nfull second line",
        )
        .await;
    }
}

/// Before approval the card states, first, what sudo covers and until when, as this Room grants
/// it: with room agent tools the work keeps sudo across its waits; without, only its first turn.
#[tokio::test]
async fn the_sudo_card_states_scope_and_lifetime_for_each_room_configuration() {
    for (room_tools, lifetime) in [
        (
            false,
            "for this request's first turn only, until that turn ends,",
        ),
        (true, "for this request, until the work ends,"),
    ] {
        let f = fixture_with_options(None, room_tools);
        let grant_id = f.state.insert_access_grant_for_test(&f.request.session_id);
        let request = external_request(&f);
        let state = f.state.clone();
        let task = tokio::spawn(async move { state.request_kernel_sudo(&grant_id, request).await });
        let prompt = popup(&f.state).await;
        assert!(
            prompt.title.ends_with("run one request with sudo"),
            "{}",
            prompt.title
        );
        let (scope, request) = prompt.message.split_once("\n\n").unwrap();
        let agent_name = &prompt.sudo_request.as_ref().unwrap().agent_name;
        assert!(
            !scope.contains("critical approvals")
                && !scope.to_ascii_lowercase().contains("kernel")
                && !scope.to_ascii_lowercase().contains("owner")
                && scope.starts_with(&format!(
                    "Sudo lets {agent_name} run privileged commands on this machine "
                ))
                && scope.contains(lifetime)
                && scope.contains("the window runs out or you revoke it")
                && scope.ends_with("You still answer any other approval cards."),
            "room tools {room_tools}: {scope}"
        );
        assert!(request.starts_with("Agent: "), "{request}");
        task.abort();
    }
}

#[tokio::test]
async fn row_1092_sudo_approval_card_names_target_machine_when_configured() {
    let f = fixture();
    let mut cfg = f.state.owned.config_projection.snapshot();
    cfg.machine_name_for_tests = Some("b3".into());
    f.state.owned.config_projection.update(cfg);
    let grant_id = f.state.insert_access_grant_for_test(&f.request.session_id);
    let request = external_request(&f);
    let state = f.state.clone();
    let task = tokio::spawn(async move { state.request_kernel_sudo(&grant_id, request).await });
    let prompt = popup(&f.state).await;
    assert!(
        prompt.title.ends_with("run one request with sudo on b3"),
        "{}",
        prompt.title
    );
    let (scope, details) = prompt.message.split_once("\n\n").unwrap();
    assert!(scope.contains("run privileged commands on b3 "), "{scope}");
    assert!(details.starts_with("Machine: b3\nAgent: "), "{details}");
    task.abort();
}

#[tokio::test]
async fn external_sudo_popup_names_os_requester_target_session_and_full_prompt() {
    let f = fixture();
    let grant_id = f.state.insert_access_grant_for_test(&f.request.session_id);
    let request = external_request(&f);
    let state = f.state.clone();
    let id = grant_id.clone();
    let task = tokio::spawn(async move { state.request_kernel_sudo(&id, request).await });
    let prompt = popup(&f.state).await;
    // MP-08 / MP-10 / MP-11: legacy browsers retain only these fields.
    let value = serde_json::to_value(&prompt).unwrap();
    assert_eq!(
        value["sudo_request"]["task"],
        "  external first line\nfull second line\t  \n"
    );
    assert_eq!(
        value["sudo_request"]["task_summary"],
        "external first line full second line"
    );
    assert!(!value["sudo_request"]["agent_name"]
        .as_str()
        .unwrap()
        .is_empty());
    assert!(!value["sudo_request"]["session_name"]
        .as_str()
        .unwrap()
        .is_empty());
    assert_eq!(value["sudo_request"]["grant_id"], grant_id);
    assert_eq!(value["requester"]["pid"], std::process::id());
    assert!(!prompt.message.contains(&f.request.session_id));
    assert!(!prompt.message.contains("OS pid"));
    #[derive(serde::Deserialize)]
    struct LegacyBrowserPrompt {
        message: String,
    }
    let legacy: LegacyBrowserPrompt = serde_json::from_value(value.clone()).unwrap();
    assert!(legacy
        .message
        .contains("external first line full second line"));
    let presentation = prompt.sudo_request.as_ref().unwrap();
    assert!(legacy
        .message
        .contains(&format!("Agent: {}", presentation.agent_name)));
    assert!(legacy
        .message
        .contains(&format!("Room: {}", presentation.session_name)));
    assert!(!prompt.title.to_ascii_lowercase().contains("kernel"));
    assert!(!prompt.message.to_ascii_lowercase().contains("kernel"));
    // Before approval the card states what sudo covers and until when.
    assert!(
        prompt.title.ends_with("run one request with sudo"),
        "{}",
        prompt.title
    );
    assert!(f.state.passkey_prompts_for("guest").is_empty());
    let mut answer = RespondToInteractionRequest {
        session_id: prompt.session_id.clone(),
        interaction_id: prompt.interaction_id.clone(),
        choice_id: "approve".into(),
        custom_reply: None,
        username: None,
        passkey: Some(ApprovalPasskey::new(PASSKEY)),
        passkey_remember_minutes: None,
        files: None,
    };
    assert!(f
        .state
        .authorize_external_request(
            &grant_id,
            &LocalDaemonRequest::RespondToInteraction(answer.clone())
        )
        .is_err());
    assert!(f
        .state
        .answer_sudo_entry_from_terminal("guest", "guest-terminal", &answer)
        .await
        .is_err());
    assert!(f
        .state
        .request_kernel_sudo(&grant_id, external_request(&f))
        .await
        .is_err());
    f.state
        .answer_sudo_entry_from_terminal("local", "approving-host-terminal", &answer)
        .await
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        result,
        LocalDaemonResponse::KernelSudoRequested { .. }
    ));
    let session = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    let (active, _) = f
        .state
        .owned
        .prompt_state_owner
        .state_parts(&session, f.request.target_agent_id.as_deref().unwrap());
    assert_eq!(
        active.unwrap().prompt(),
        "  external first line\nfull second line\t  \n"
    );
    let events = f
        .state
        .owned
        .durable_state_store
        .load_subject_events_by_kind(&prompt.interaction_id, "kernel_access.sudo", 10)
        .unwrap();
    let started = events
        .iter()
        .find(|event| event.payload["outcome"] == "started")
        .unwrap();
    assert_eq!(
        started.payload["turn"]["terminal_id"],
        "approving-host-terminal"
    );
    assert_eq!(started.payload["turn"]["requester"]["grant_id"], grant_id);
    assert!(!serde_json::to_string(&events).unwrap().contains(PASSKEY));
    answer.passkey = None;
    assert!(f
        .state
        .answer_sudo_entry_from_terminal("local", "other-terminal", &answer)
        .await
        .is_err());
    f.state
        .revoke_sudo(Some("local"), None, "fixture_cleanup")
        .unwrap();
    assert_eq!(
        f.state
            .owned
            .attachment_store
            .list_session_attachment_ids(&f.request.session_id)
            .len(),
        1
    );
}

#[tokio::test]
async fn external_sudo_revoked_holder_cancels_popup_and_busy_queue() {
    for authorized in [false, true] {
        let f = fixture();
        let busy = running(&f);
        f.state.owned.sudo_turns.lock().unwrap().clear();
        let grant_id = f.state.insert_access_grant_for_test(&f.request.session_id);
        let request = external_request(&f);
        let state = f.state.clone();
        let id = grant_id.clone();
        let task = tokio::spawn(async move { state.request_kernel_sudo(&id, request).await });
        let prompt = popup(&f.state).await;
        if authorized {
            f.state
                .answer_sudo_entry_from_terminal(
                    "local",
                    "host",
                    &RespondToInteractionRequest {
                        session_id: prompt.session_id.clone(),
                        interaction_id: prompt.interaction_id.clone(),
                        choice_id: "approve".into(),
                        custom_reply: None,
                        username: None,
                        passkey: Some(ApprovalPasskey::new(PASSKEY)),
                        passkey_remember_minutes: None,
                        files: None,
                    },
                )
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        f.state
            .revoke_kernel_access(Some("local"), Some(&grant_id), "explicit_revoke")
            .unwrap();
        f.state.sweep_kernel_access();
        let session = f
            .state
            .owned
            .session_store
            .get_session(&busy.session_id)
            .unwrap();
        f.state
            .owned
            .prompt_state_owner
            .cancel_active_prompt_only(&session, &busy.agent_id)
            .unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        assert!(f.state.list_sudo_turns("local").is_empty());
        assert!(f.state.passkey_prompts_for("local").is_empty());
        assert_eq!(
            f.state
                .owned
                .attachment_store
                .list_session_attachment_ids(&f.request.session_id)
                .len(),
            1
        );
    }
}

fn remote_origin() -> OnBehalfOf {
    OnBehalfOf {
        origin_kernel: "kernel-a".into(),
        origin_name: Some("laptop/main".into()),
        grant_id: "access-1".into(),
        harness: "codex".into(),
        assistant: false,
        person_asked: false,
        owners_consent: None,
        agent_id: None,
    }
}

// EA2-11: a sudo request another kernel's gateway forwards raises this kernel's own
// popup, names the origin, and ends when the origin reports its grant ended.
#[tokio::test]
async fn remote_sudo_request_raises_the_popup_here_and_ends_with_the_origin_grant() {
    for authorized in [false, true] {
        let f = fixture();
        let origin = remote_origin();
        let request = external_request(&f);
        let state = f.state.clone();
        let from = origin.clone();
        let task =
            tokio::spawn(async move { state.request_remote_kernel_sudo(&from, request).await });
        let prompt = popup(&f.state).await;
        let presentation = prompt.sudo_request.as_ref().unwrap();
        assert_eq!(presentation.requester_name, "Codex via laptop/main");
        assert_eq!(presentation.grant_id.as_deref(), Some("kernel-a:access-1"));
        if authorized {
            f.state
                .answer_sudo_entry_from_terminal(
                    "local",
                    "host",
                    &RespondToInteractionRequest {
                        session_id: prompt.session_id.clone(),
                        interaction_id: prompt.interaction_id.clone(),
                        choice_id: "approve".into(),
                        custom_reply: None,
                        username: None,
                        passkey: Some(ApprovalPasskey::new(PASSKEY)),
                        passkey_remember_minutes: None,
                        files: None,
                    },
                )
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(f.state.list_sudo_turns("local").len(), 1);
        assert_eq!(f.state.end_remote_kernel_sudo(&origin), 1);
        assert!(f.state.list_sudo_turns("local").is_empty());
        assert!(f.state.passkey_prompts_for("local").is_empty());
        if !authorized {
            assert!(tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap()
                .is_err());
        }
    }
}

// Review of #1063/#1061: the origin crashing, restarting or being cut off must not leave
// the popup or window running to its own deadline; the target enforces the lease itself.
#[tokio::test]
async fn a_remote_requester_whose_origin_goes_silent_ends_here_without_any_report() {
    for authorized in [false, true] {
        let f = fixture();
        let origin = remote_origin();
        let request = external_request(&f);
        let state = f.state.clone();
        let from = origin.clone();
        let task =
            tokio::spawn(async move { state.request_remote_kernel_sudo(&from, request).await });
        let prompt = popup(&f.state).await;
        if authorized {
            f.state
                .answer_sudo_entry_from_terminal(
                    "local",
                    "host",
                    &RespondToInteractionRequest {
                        session_id: prompt.session_id.clone(),
                        interaction_id: prompt.interaction_id.clone(),
                        choice_id: "approve".into(),
                        custom_reply: None,
                        username: None,
                        passkey: Some(ApprovalPasskey::new(PASSKEY)),
                        passkey_remember_minutes: None,
                        files: None,
                    },
                )
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Renewals keep it alive past what one lease covers.
        assert!(f.state.renew_remote_kernel_sudo(&origin));
        assert_eq!(f.state.list_sudo_turns("local").len(), 1);
        // The origin falls silent: the lease runs out.
        f.state
            .owned
            .kernel_access
            .lock()
            .unwrap()
            .remote_requesters
            .values_mut()
            .for_each(|remote| remote.lease_until = std::time::Instant::now());
        assert!(f.state.list_sudo_turns("local").is_empty());
        assert!(f.state.passkey_prompts_for("local").is_empty());
        // A late renewal does not revive it.
        assert!(!f.state.renew_remote_kernel_sudo(&origin));
        if !authorized {
            assert!(tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap()
                .is_err());
        }
    }
}

#[tokio::test]
async fn remote_sudo_request_of_another_grant_survives_the_end_of_one() {
    let f = fixture();
    let (first, mut second) = (remote_origin(), remote_origin());
    second.grant_id = "access-2".into();
    let request = external_request(&f);
    let state = f.state.clone();
    let from = second.clone();
    let _task = tokio::spawn(async move { state.request_remote_kernel_sudo(&from, request).await });
    popup(&f.state).await;
    assert_eq!(f.state.end_remote_kernel_sudo(&first), 0);
    assert_eq!(f.state.list_sudo_turns("local").len(), 1);
    assert_eq!(f.state.end_remote_kernel_sudo(&second), 1);
}

#[tokio::test]
async fn external_sudo_cross_session_request_is_allowed_and_terminal_cannot_request() {
    let f = fixture();
    let request = external_request(&f);
    assert!(f
        .state
        .request_kernel_sudo("missing", request.clone())
        .await
        .is_err());
    let other = crate::session::RuntimeSession::new(
        "ungranted",
        crate::session::ProjectId::test(),
        None,
        "w",
        "wt",
        "m",
        "k",
    );
    f.state.owned.session_store.write().restore_session(other);
    let grant = f.state.insert_access_grant_for_test("ungranted");
    assert!(f
        .state
        .authorize_external_request(
            &grant,
            &LocalDaemonRequest::RequestKernelSudo(request.clone())
        )
        .is_ok());
    let request = LocalDaemonRequest::RequestKernelSudo(request);
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "external-sudo-tcp",
        None,
        None,
        &request,
    );
    command.caller.connection_class = Some(KernelConnectionClass::Terminal);
    assert!(f
        .router
        .dispatch(command, request)
        .await
        .unwrap_err()
        .to_string()
        .contains("ws+unix://"));
}

#[tokio::test]
async fn sudo_rotation_interrupts_running_turn_and_revokes_grant() {
    let f = fixture();
    let turn = running(&f);
    f.state.insert_access_grant_for_test(&f.request.session_id);
    f.state
        .change_vault_passphrase(
            "local",
            &f._worktree.path().join(".vault/test-vault.json"),
            zeroize::Zeroizing::new(PASSKEY.into()),
            zeroize::Zeroizing::new("rotated fixture".into()),
        )
        .await
        .unwrap();
    assert!(f.state.list_kernel_access("local").is_empty());
    assert!(f.state.list_sudo_turns("local").is_empty());
    assert!(f.state.sudo_for_auth_token("sudo-fixture-bearer").is_err());
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    assert_eq!(
        f.state
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &turn.agent_id)
            .unwrap()
            .status(),
        PromptStatus::Cancelling
    );
    let events = f
        .state
        .owned
        .durable_state_store
        .load_subject_events_by_kind(&turn.entry_id, "kernel_access.sudo", 10)
        .unwrap();
    assert!(events
        .iter()
        .any(|event| event.payload["outcome"] == "passkey_rotation"));
}

#[tokio::test]
async fn sudo_session_end_removes_running_and_pending_authorizations() {
    for pending in [false, true] {
        let f = fixture();
        let task = if pending {
            let state = f.state.clone();
            let request = f.request.clone();
            let task =
                tokio::spawn(
                    async move { state.submit_sudo_prompt(request, "local", "host").await },
                );
            popup(&f.state).await;
            Some(task)
        } else {
            running(&f);
            None
        };
        f.state.end_session(&f.request.session_id).await.unwrap();
        assert!(f.state.list_sudo_turns("local").is_empty());
        assert!(f.state.passkey_prompts_for("local").is_empty());
        if let Some(task) = task {
            assert!(tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap()
                .is_err());
        }
    }
}

#[tokio::test]
async fn external_sudo_names_a_room_created_before_enrollment() {
    let f = fixture();
    // The fixture's Room is owned by `local`; the kernel's signed-in owner differs.
    let refused = f
        .state
        .attach_external_sudo_source(&f.request.session_id, "enrolled-user")
        .unwrap_err();
    let DaemonError::MachineRequest { code, message } = refused else {
        panic!("expected a typed sudo refusal, got {refused:?}");
    };
    assert_eq!(code, "kernel_sudo_room_owner_local");
    assert!(message.contains("created before this kernel was enrolled"));
    assert!(message.contains("re-create the Room"));
    assert!(message.contains("enroll this kernel"));
}

#[tokio::test]
async fn external_sudo_source_cannot_reopen_a_session_ended_before_attach() {
    let f = fixture();
    f.state.end_session(&f.request.session_id).await.unwrap();
    // Model end_session winning between grant admission and source attachment.
    assert!(f
        .state
        .attach_external_sudo_source(&f.request.session_id, "local")
        .is_err());
    let session = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    assert_eq!(session.status(), SessionStatus::Ended);
    assert!(f
        .state
        .owned
        .attachment_store
        .list_session_attachment_ids(&f.request.session_id)
        .is_empty());
}

#[tokio::test]
async fn sudo_admission_waiting_for_grants_does_not_block_an_owner_decision() {
    let f = fixture();
    let running_turn = running(&f);
    let responder = f
        .state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &f.request.session_id,
            "local",
            RuntimeInteraction::for_kernel_operation(
                "sudo-lock-order-approval",
                "payment",
                "Payment",
                "Fixture only",
                vec![
                    RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
                    RuntimeInteractionChoice::new("approve", "Approve", "approve", None)
                        .requiring_passkey(),
                ],
            ),
        )
        .await
        .unwrap();
    let grant_id = f.state.insert_access_grant_for_test(&f.request.session_id);
    let mut pending = running_turn.clone();
    pending.entry_id = "sudo:queued-lock-order".into();
    pending.prompt_id = None;
    pending.provider_run_id = None;
    pending.requester = Some(
        f.state.owned.kernel_access.lock().unwrap().grants[&grant_id]
            .summary
            .clone(),
    );
    f.state
        .owned
        .sudo_turns
        .lock()
        .unwrap()
        .insert(pending.entry_id.clone(), pending.clone());
    let mut admitted = pending.clone();
    admitted.prompt_id = Some("next-fixture-prompt".into());
    admitted.provider_run_id = Some(f.run.id().into());
    // A busy grant writer stalls final admission, as the transport sweep can.
    let grants = f.state.owned.kernel_access.lock().unwrap();
    let (entered, enter) = std::sync::mpsc::channel();
    let state = f.state.clone();
    let admission = std::thread::spawn(move || {
        entered.send(()).unwrap();
        state.admit_sudo_turn(&pending, &admitted, true)
    });
    enter.recv_timeout(Duration::from_secs(5)).unwrap();
    // Let the admission thread reach its blocked grant writer.
    std::thread::sleep(Duration::from_millis(100));
    let (completed, completion) = std::sync::mpsc::channel();
    let state = f.state.clone();
    let turn = running_turn.clone();
    let approval = std::thread::spawn(move || {
        let result = state.owned.resolve_runtime_interaction_authorized(
            &turn.session_id,
            "sudo-lock-order-approval",
            "approve",
            None,
            Some("local"),
            true,
            None,
            false,
            false,
            None,
        );
        completed.send(result).unwrap();
    });
    let answered_while_grants_busy = completion.recv_timeout(Duration::from_secs(2));
    // Release before asserting: the opposite lock order must fail this test
    // without leaving its threads blocked in the rest of the test process.
    drop(grants);
    admission.join().unwrap().unwrap();
    approval.join().unwrap();
    answered_while_grants_busy
        .expect("grant contention blocked an owner decision")
        .unwrap();
    assert_eq!(
        responder.await.unwrap().choice_id.as_deref(),
        Some("approve")
    );
}

#[tokio::test]
async fn sudo_bound_turn_refuses_queued_steering_from_terminals_and_external_grants() {
    let f = fixture();
    let turn = running(&f);
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &session,
            PromptQueueItem::new(
                "untrusted-queued",
                &f.request.attachment_id,
                &turn.agent_id,
                "injected privileged instructions",
                PromptStatus::Queued,
            ),
            true,
            true,
        )
        .unwrap();
    let queued_id = f
        .state
        .owned
        .prompt_state_owner
        .state_parts(&session, &turn.agent_id)
        .1[0]
        .id()
        .to_owned();
    let grant = f.state.insert_access_grant_for_test(&turn.session_id);
    let request = LocalDaemonRequest::SteerQueuedPrompt(crate::local::SteerQueuedPromptRequest {
        session_id: turn.session_id.clone(),
        attachment_id: f.request.attachment_id.clone(),
        target_agent_id: turn.agent_id.clone(),
        prompt_id: queued_id.clone(),
    });
    for authority in [None, Some((grant.as_str(), &request))] {
        let error = f
            .state
            .steer_queued_prompt_with_external_authority(
                &turn.session_id,
                &turn.agent_id,
                &f.request.attachment_id,
                &queued_id,
                authority,
            )
            .await
            .err()
            .expect("sudo steering must be refused");
        assert!(error.to_string().contains("sudo"), "{error}");
        let projected = crate::transport::kernel_protocol::map_kernel_error(&error);
        assert_eq!(projected.code, "prompt_steer_rejected");
        assert!(!projected.retryable, "the admission refusal is definitive");
        let (active, queued) = f
            .state
            .owned
            .prompt_state_owner
            .state_parts(&session, &turn.agent_id);
        assert_eq!(active.unwrap().id(), "sudo-exact-turn");
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].id(), queued_id);
        assert_eq!(
            f.state.sudo_for_auth_token("sudo-fixture-bearer").unwrap(),
            turn
        );
    }
}

/// Row 2157: `prompt <agent>` answers "steered" at once. A sudo turn takes no instruction: it waits
/// for the next turn, and the history does not show it in the turn that never got it.
#[tokio::test]
async fn row2157_an_agents_instruction_that_a_sudo_turn_refuses_is_the_next_turn() {
    let f = fixture();
    let turn = running(&f);
    let owned = &f.state.owned;
    let session = owned.session_store.get_session(&turn.session_id).unwrap();
    let instruct = |state: &KernelRuntimeState, id: &str, text: &str| {
        let prompt = PromptQueueItem::new(
            id,
            &f.request.attachment_id,
            &turn.agent_id,
            text,
            PromptStatus::Queued,
        );
        let dispatches = owned
            .steer_active_metaagent_prompt(&turn.session_id, &prompt)
            .unwrap()
            .expect("the turn runs");
        state.spawn_workflow_prompt_dispatches(dispatches);
    };
    let queued = || {
        let (active, queued) = owned
            .prompt_state_owner
            .state_parts(&session, &turn.agent_id);
        assert_eq!(active.unwrap().id(), "sudo-exact-turn");
        // By its text: without agent tools the queue gives a waiting prompt an id of its own.
        queued
            .iter()
            .map(|prompt| prompt.prompt().to_owned())
            .collect::<Vec<_>>()
    };
    let history = || {
        owned
            .operational_history_store
            .load_session_history_entries(&turn.session_id, None)
            .unwrap()
            .into_iter()
            .map(|entry| entry.text)
            .collect::<Vec<_>>()
    };
    // An outside program whose right is gone by now gives no instruction, and the Room hears it.
    let request = LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
    let outside = f
        .state
        .with_external_command_authority(Some(("withdrawn-access", &request)));
    instruct(&outside, "withdrawn-instruction", "WITHDRAWN_INSTRUCTION");
    tokio::time::timeout(Duration::from_secs(20), async {
        while !history()
            .iter()
            .any(|text| text.contains("was not delivered"))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the Room hears that nothing was delivered");
    assert!(queued().is_empty());

    instruct(&f.state, "refused-instruction", "REFUSED_INSTRUCTION");
    tokio::time::timeout(Duration::from_secs(20), async {
        while queued() != ["REFUSED_INSTRUCTION"] {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the refused instruction waits for the next turn");
    let told = history();
    for text in ["WITHDRAWN_INSTRUCTION", "REFUSED_INSTRUCTION"] {
        assert!(!told.iter().any(|entry| entry.contains(text)), "{told:?}");
    }
}

#[tokio::test]
async fn sudo_bound_turn_refuses_messages_from_another_running_agent() {
    let f = fixture();
    let turn = running(&f);
    let sender = f
        .state
        .owned
        .agent_store
        .create_agent(
            crate::agent::CreateAgentRequest::new(&turn.session_id, "dev-stub"),
            &mut f.state.owned.session_store.write(),
        )
        .unwrap();
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(
            &session,
            PromptQueueItem::new(
                "ordinary-sender",
                &f.request.attachment_id,
                sender.id(),
                "ordinary task",
                PromptStatus::Queued,
            ),
            false,
            false,
        )
        .unwrap();
    let launch =
        LaunchProviderRequest::new(session.id(), "dev-stub", "dev-stub", "default", "default")
            .with_agent_id(sender.id());
    let mut sender_run = RuntimeProviderRun::new(
        "ordinary-sender-run",
        &launch,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "metadata-only".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: Some(f._worktree.path().to_owned()),
            structured_endpoint: None,
        },
    );
    sender_run.mark_running();
    sender_run.set_runtime_mcp_auth_token(Some("ordinary-sender-bearer".into()));
    f.state
        .owned
        .provider_store
        .write()
        .insert_run_for_test(sender_run.clone());
    f.state.owned.provider_run_projection.update(sender_run);
    let result = f.state.dispatch_authenticated_runtime_tool_call(
        "ordinary-sender-bearer", crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
        serde_json::json!({"agent": turn.agent_id, "message": "injected privileged instructions",
            "origin_prompt_id": "ordinary-sender"}),
    ).await;
    assert!(matches!(result, Err(error) if error.to_string().contains("sudo")));
    let (active, queued) = f
        .state
        .owned
        .prompt_state_owner
        .state_parts(&session, &turn.agent_id);
    assert_eq!(active.unwrap().prompt(), "protected task");
    assert!(queued.is_empty());
    assert_eq!(
        f.state.sudo_for_auth_token("sudo-fixture-bearer").unwrap(),
        turn
    );
}

#[tokio::test]
async fn sudo_revocation_removes_authority_and_reports_failed_durable_end_receipt() {
    let f = fixture();
    let turn = running(&f);
    f.state.audit_sudo(&turn, "started").unwrap();
    let database = rusqlite::Connection::open(f.state.owned.durable_state_store.path()).unwrap();
    database
        .execute_batch(
            "CREATE TRIGGER reject_sudo_end
        BEFORE INSERT ON durable_state_events
        WHEN NEW.kind = 'kernel_access.sudo'
        BEGIN SELECT RAISE(ABORT, 'injected sudo receipt failure'); END;",
        )
        .unwrap();
    let result = f
        .state
        .revoke_sudo(Some("local"), Some(&turn.entry_id), "explicit_revoke");
    assert!(
        result.is_err(),
        "the caller must see a failed durable receipt"
    );
    assert!(f.state.owned.sudo_turns.lock().unwrap().is_empty());
    assert!(f.state.sudo_for_auth_token("sudo-fixture-bearer").is_err());
    database
        .execute_batch("DROP TRIGGER reject_sudo_end;")
        .unwrap();
    f.state.recover_sudo_notices();
    let events = f
        .state
        .owned
        .durable_state_store
        .load_subject_events_by_kind(&turn.entry_id, "kernel_access.sudo", 10)
        .unwrap();
    assert_eq!(events.last().unwrap().payload["outcome"], "restart_dropped");
}

// MP-08/MP-10/MP-11: requester identity stays separate from display prose.
#[tokio::test]
async fn sudo_review_uses_verified_requester_instead_of_summary_path() {
    let f = fixture();
    let grant_id = f.state.insert_access_grant_for_test(&f.request.session_id);
    let path = "/workspace/provider\nlabel\tend";
    f.state
        .owned
        .kernel_access
        .lock()
        .unwrap()
        .grants
        .get_mut(&grant_id)
        .unwrap()
        .summary
        .holder_executable = path.into();
    let verified_executable = f
        .state
        .owned
        .kernel_access
        .lock()
        .unwrap()
        .grants
        .get(&grant_id)
        .unwrap()
        .holder
        .executable
        .clone();
    let state = f.state.clone();
    let request = external_request(&f);
    let task = tokio::spawn(async move { state.request_kernel_sudo(&grant_id, request).await });
    let prompt = popup(&f.state).await;
    let requester = prompt.requester.as_ref().unwrap();
    assert_eq!(requester.executable, verified_executable);
    let clean = !prompt.message.contains(path) && !prompt.message.contains(['\r', '\t']);
    f.state
        .revoke_sudo(Some("local"), None, "fixture_cleanup")
        .unwrap();
    assert!(task.await.unwrap().is_err());
    assert!(clean, "requester executable must stay out of display prose");
}

// MP-08/MP-10/MP-11 F6: auth and enrollment never reach scope approval.
#[test]
fn sudo_review_auth_and_credential_enrollment_are_forbidden() {
    for value in [
        serde_json::json!({"StartProviderLogin":{"provider":"codex","account_profile":"default"}}),
        serde_json::json!({"SendProviderLoginInput":{"login_id":"fixture","data_base64":""}}),
        serde_json::json!({"StartSliceProviderLogin":{"slice_ref":"fixture","provider":"codex","account_profile":"default"}}),
        serde_json::json!({"ImportSliceProviderAuth":{"slice_ref":"fixture","provider":"codex","account_profile":"default"}}),
        serde_json::json!({"RequestCredentialEnrollmentInteraction":{"session_id":"fixture","agent_id":"fixture","enrollment_id":"fixture","profile_id":"fixture","target_version":1,"provider_authorization_url":"https://example.com"}}),
        serde_json::json!({"ArmDeploymentCredentialEnrollment":{"session_id":"fixture","attachment_id":"fixture","agent_id":"fixture","enrollment_id":"fixture","profile_id":"fixture","target_version":1}}),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
        assert!(
            super::policy::sudo_request_forbidden(&request),
            "credential operation must be forbidden"
        );
    }
}

// MP-08/MP-10/MP-11 F7: controls cannot open an authorization window.
#[tokio::test]
async fn sudo_review_controls_are_not_elevation_prompts() {
    for text in [
        "/sudo status",
        "/sudo extend",
        "/sudo revoke",
        "/sudo status sudo:00af",
        " /sudo\trevoke sudo:00af",
    ] {
        let f = fixture();
        let mut request = f.request.clone();
        request.prompt = text.into();
        assert!(
            !is_sudo_prompt(text),
            "control classified as prompt: {text}"
        );
        assert!(f
            .state
            .submit_sudo_prompt(request, "local", "sudo-terminal")
            .await
            .is_err());
        assert!(f.state.passkey_prompts_for("local").is_empty());
    }
    assert!(is_sudo_prompt("/sudo deploy the app"));
    assert!(!is_sudo_prompt("/sudoers"));
}

// MP-08/MP-10/MP-11 P2: control verbs inside task text still require approval.
#[tokio::test]
async fn sudo_review_control_verbs_in_tasks_reach_authorization() {
    for text in [
        "/sudo extend the database schema",
        "/sudo status of prod please",
        "/sudo revoke the obsolete deployment",
        "/sudo status all",
        "/sudo extend sudo:00af extra task text",
        "/sudo status sudo:NOT_HEX",
    ] {
        assert!(is_sudo_prompt(text), "task classified as control: {text}");
        let f = fixture();
        let mut request = f.request.clone();
        request.prompt = text.into();
        let state = f.state.clone();
        let task = tokio::spawn(async move {
            state
                .submit_sudo_prompt(request, "local", "sudo-terminal")
                .await
        });
        let approval = popup(&f.state).await;
        assert!(approval.message.contains(text.trim_start_matches("/sudo ")));
        f.state.end_session(&f.request.session_id).await.unwrap();
        assert!(task.await.unwrap().is_err());
    }
}

// MP-08 / MP-10 / MP-11: the legacy fallback must not lose the end of a task.
#[tokio::test]
async fn legacy_sudo_message_keeps_full_task_beyond_structured_summary() {
    let f = fixture();
    let grant = f.state.insert_access_grant_for_test(&f.request.session_id);
    let mut request = external_request(&f);
    request.prompt = format!("{}\nlast authorized operation", "review build ".repeat(20));
    let expected = request
        .prompt
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let state = f.state.clone();
    let waiting = tokio::spawn(async move { state.request_kernel_sudo(&grant, request).await });
    let prompt = popup(&f.state).await;
    assert!(prompt.message.contains(&expected));
    assert!(!prompt
        .sudo_request
        .as_ref()
        .unwrap()
        .task_summary
        .contains("last authorized operation"));
    f.state
        .answer_terminal_runtime_interaction(
            &prompt.session_id,
            &prompt.interaction_id,
            "refuse",
            None,
            Some("local"),
            None,
            None,
            Some(KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();
    assert!(waiting.await.unwrap().is_err());
}

#[tokio::test]
async fn terminal_commands_use_only_the_exact_live_sudo_turn() {
    let f = fixture();
    let agent = f.request.target_agent_id.as_deref().unwrap();
    f.state
        .owned
        .agent_store
        .update_agent_config(
            agent,
            None,
            Some(Some(crate::provider::AgentPermissionLevel::Required)),
            None,
            None,
        )
        .unwrap();
    let turn = running(&f);
    let call = || {
        f.state.dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            crate::transport::runtime_tools::TERMINAL_OPEN_TOOL,
            serde_json::json!({"command": ["/bin/cat"]}),
        )
    };
    let admitted = tokio::time::timeout(Duration::from_secs(2), call()).await;
    assert!(
        admitted.is_ok(),
        "a live sudo turn asked for terminal approval"
    );
    let admitted = admitted.unwrap().unwrap();
    assert!(admitted.ok);
    let id = admitted.payload["terminal"]["terminal_id"]
        .as_str()
        .unwrap();
    let sent = tokio::time::timeout(
        Duration::from_secs(2),
        f.state.dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            crate::transport::runtime_tools::TERMINAL_SEND_TOOL,
            serde_json::json!({"terminal_id": id, "text": "sudo-input", "enter": true}),
        ),
    )
    .await
    .expect("a sudo terminal_send must not ask for approval")
    .unwrap();
    assert!(sent.ok);
    let session = f
        .state
        .owned
        .session_store
        .get_session(&turn.session_id)
        .unwrap();
    f.state
        .owned
        .prompt_state_owner
        .cancel_active_prompt_only(&session, &turn.agent_id)
        .unwrap();
    assert!(!f.state.sudo_live(&turn));
    assert!(
        tokio::time::timeout(Duration::from_millis(150), call())
            .await
            .is_err(),
        "terminal approval was bypassed after sudo ended"
    );
    f.state.owned.room_terminals.end_scope(&turn.session_id[..]);
}

#[tokio::test]
async fn a_sudo_agent_moves_an_agent_in_the_tree_as_the_owner_can() {
    // Row 363: an owner's agent has the owner's reach for SetAgentParent, so an agent already
    // elevated through /sudo may use it on the same connection, with the same refusals.
    let f = fixture();
    let turn = running(&f);
    let request =
        crate::local::LocalDaemonRequest::SetAgentParent(crate::local::SetAgentParentRequest {
            session_id: turn.session_id.clone(),
            agent_id: turn.agent_id.clone(),
            parent_agent_id: None,
        });
    assert!(!super::policy::sudo_request_forbidden(&request));
    assert!(f
        .state
        .authorize_sudo_request(&turn.entry_id, &request)
        .is_ok());
}

#[test]
// Row 405: hiding the owner's agents is an ordinary owner action.
fn agent_hide_is_an_ordinary_owner_action() {
    for hidden in [true, false] {
        let request = crate::local::LocalDaemonRequest::HideAgent(crate::local::HideAgentRequest {
            session_id: "room".into(),
            agent_id: "agent".into(),
            hidden,
        });
        assert!(!super::policy::sudo_request_forbidden(&request));
    }
}

// Row 405 (PA1): the owner's agent runs typed kernel requests with the owner's authority and no
// /sudo window, card or passkey; secrets stay with the person (PA4).
#[tokio::test]
async fn an_owners_agent_needs_no_sudo_for_kernel_requests() {
    let f = fixture();
    let call = |request: serde_json::Value| {
        f.router.dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({ "request": request }),
        )
    };
    let listed = call(serde_json::json!({"ListProjects": {"include_archived": false}})).await;
    assert!(
        listed.is_ok(),
        "the owner's agent could not list Projects: {listed:?}"
    );
    let skills = call(serde_json::json!({"SkillsV2": {"action": "catalog", "project_id": null, "agent_id": null}})).await;
    assert!(
        skills
            .as_ref()
            .is_err_and(|error| !error.to_string().contains("sudo"))
            || skills.is_ok(),
        "the skills catalog asked for /sudo: {skills:?}"
    );
    // It discovers the owner's kernels, to name them in cross-kernel requests.
    let kernels = call(serde_json::json!({"ListGatewayKernels": {}})).await;
    // (This fixture has no relay, so only admission is asserted when the directory is down.)
    match &kernels {
        Ok(result) => assert!(
            result.payload.get("GatewayKernelsListed").is_some(),
            "{kernels:?}"
        ),
        Err(error) => assert!(
            !error.to_string().contains("can list kernels"),
            "the owner's agent was refused the owner's kernels: {kernels:?}"
        ),
    }
    let vault = call(serde_json::json!({"OwnerVault": {"action": "reveal", "id": "entry"}})).await;
    assert!(vault.is_err(), "an agent revealed a Vault entry: {vault:?}");
    assert!(f.state.list_sudo_turns("local").is_empty());
    assert!(f.state.passkey_prompts_for("local").is_empty());
}

// The owner's agent names every kernel, or a list: one entry per kernel, this one included, and a
// kernel that cannot be reached is its own failed entry beside the answered one.
#[tokio::test]
async fn an_owners_agent_applies_one_request_to_all_its_kernels() {
    let f = fixture();
    let call = |kernel: serde_json::Value| {
        f.router.dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({ "request": {"ListProjects": {"include_archived": false}}, "kernel": kernel }),
        )
    };
    let all = call(serde_json::json!("all")).await.expect("all kernels");
    let results = all.payload["GatewayFanOut"]["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{all:?}");
    assert_eq!(results[0]["outcome"], "answered", "{all:?}");
    assert!(
        results[0]["response"]["ProjectsListed"].is_object() || results[0]["response"].is_object()
    );

    let own = f.router.kernel_gateway().own_name();
    let mixed = call(serde_json::json!([own, "b3"])).await.expect("a list");
    let results = mixed.payload["GatewayFanOut"]["results"]
        .as_array()
        .unwrap();
    assert_eq!(results.len(), 2, "{mixed:?}");
    assert_eq!(results[0]["outcome"], "answered", "{mixed:?}");
    assert_eq!(results[1]["kernel"], "b3");
    assert_eq!(results[1]["outcome"], "failed", "{mixed:?}");

    let empty = call(serde_json::json!([])).await;
    assert!(
        empty.is_err_and(|error| error.to_string().contains("at least one kernel")),
        "an empty list names no kernel"
    );
}

// Row 405 (PA3): an agent of another owner gets none of this kernel owner's authority.
#[tokio::test]
async fn another_owners_agent_gets_no_owner_authority() {
    let f = fixture_for_owner(None, false, "dev-stub", "dev-stub", None, "stranger");
    let listed = f
        .router
        .dispatch_authenticated_runtime_tool_call(
            "sudo-fixture-bearer",
            "chariox_kernel_request",
            serde_json::json!({"request": {"ListProjects": {"include_archived": false}}}),
        )
        .await;
    assert!(
        matches!(&listed, Err(error) if error.to_string().contains("only agents of this kernel's owner")),
        "a stranger's agent acted for the owner, or without saying why: {listed:?}"
    );
}

#[tokio::test]
async fn row1161_owner_sudo_card_names_agent_and_omits_kernel_word() {
    let f = fixture();
    let state = f.state.clone();
    let mut request = f.request.clone();
    request.prompt =
        "/sudo Inspect the live release queue and confirm the staging deployment window.".into();
    let pending = tokio::spawn(async move {
        state
            .submit_sudo_prompt(request, "local", "sudo-terminal")
            .await
    });
    let prompt = tokio::time::timeout(Duration::from_secs(2), popup(&f.state))
        .await
        .expect("owner sudo approval popup must appear");
    let presentation = prompt
        .sudo_request
        .as_ref()
        .expect("sudo presentation must be populated");
    assert_eq!(
        prompt.title,
        format!(
            "{} asks to run one request with sudo",
            presentation.agent_name
        )
    );
    assert_eq!(
        presentation.task_summary,
        "Inspect the live release queue and confirm the staging deployment window."
    );
    assert!(!prompt.title.to_ascii_lowercase().contains("kernel"));
    assert!(!prompt.message.to_ascii_lowercase().contains("kernel"));
    assert!(!prompt.message.to_ascii_lowercase().contains("owner"));
    assert!(prompt.message.starts_with(&format!(
        "Sudo lets {} run privileged commands on this machine for this request",
        presentation.agent_name
    )));
    assert!(prompt
        .message
        .contains("You still answer any other approval cards."));
    assert!(prompt
        .message
        .contains(&format!("Room: {}", presentation.session_name)));
    assert!(prompt.message.contains(
        "Request: Inspect the live release queue and confirm the staging deployment window."
    ));
    let session = f
        .state
        .owned
        .session_store
        .get_session(&prompt.session_id)
        .unwrap();
    let sudo_card = session
        .active_interactions()
        .iter()
        .find(|item| item.id() == prompt.interaction_id)
        .expect("sudo interaction card must be pending");
    assert_eq!(
        sudo_card
            .choices()
            .iter()
            .find(|c| c.id() == "approve")
            .and_then(|c| c.style()),
        Some(crate::session::RuntimeInteractionChoiceStyle::Primary)
    );
    assert_eq!(
        sudo_card
            .choices()
            .iter()
            .find(|c| c.id() == "refuse")
            .and_then(|c| c.style()),
        Some(crate::session::RuntimeInteractionChoiceStyle::Danger)
    );
    f.state
        .owned
        .timeout_runtime_interaction(&prompt.session_id, &prompt.interaction_id)
        .unwrap();
    assert!(pending.await.unwrap().is_err());
    f.state.owned.sweep_kernel_operation_interactions(true);
}

#[tokio::test]
async fn phone_authorization_survives_the_reach_recheck_only_for_the_waiting_call() {
    let f = fixture();
    let reach = f.state.reach_caller_for_run(f.run.id()).unwrap();
    let room = f
        .state
        .owned
        .session_store
        .get_session(&f.request.session_id)
        .unwrap();
    let id = "spoken-reach";
    let prompt = PromptQueueItem::new(
        id,
        &f.request.attachment_id,
        &reach.agent_id,
        "Answer",
        PromptStatus::Queued,
    );
    f.state.remote_turn_for_test(id, true);
    f.state
        .owned
        .prompt_state_owner
        .submit_prepared_prompt_with_queue_policy(&room, prompt, false, false)
        .unwrap();
    let request = LocalDaemonRequest::RespondToInteraction(
        serde_json::from_value(serde_json::json!({
            "session_id": room.id(), "interaction_id": "routine-question", "choice_id": "yes"
        }))
        .unwrap(),
    );
    for gateway in [false, true] {
        let mut call = Box::pin(
            f.state
                .wait_and_authorize_reach(&reach.id, &request, gateway),
        );
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut call)
            .await
            .is_err());
        let question = f.state.phone_question_for_test(id).unwrap();
        assert!(f.state.phone_finish_for_test(id, &question, true));
        call.await.unwrap();
        assert!(f
            .state
            .authorize_gateway_request(&reach.id, &request)
            .is_err());
        assert!(f
            .state
            .authorize_reach_request(&reach.id, &request)
            .is_err());
    }
    let mut call = Box::pin(f.state.wait_and_authorize_reach(&reach.id, &request, true));
    assert!(tokio::time::timeout(Duration::from_millis(20), &mut call)
        .await
        .is_err());
    let question = f.state.phone_question_for_test(id).unwrap();
    assert!(f.state.phone_finish_for_test(id, &question, true));
    f.state.stop_remote_for_test(id);
    assert!(call.await.is_err());
}
