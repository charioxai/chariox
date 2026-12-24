use super::*;
use crate::app::DaemonApp;
use crate::error::DaemonError;
use std::path::PathBuf;
use crate::session::PromptQueueItem;
use crate::session::PromptSubmissionOutcome;
use crate::agent::{CreateAgentRequest, RemoteAgentBinding};
use crate::app::{KernelAgentService, KernelSessionService};
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::config::{CredentialVaultBackend, DaemonConfig};
use crate::session::{CreateSessionRequest, PromptStatus, DEFAULT_LOCAL_USER_ID};

#[derive(Clone, Copy, Debug)]
enum Caller {
    Workflow,
    Compatibility,
    Queued,
    QueuedWorkflow,
}

struct Fixture {
    app: Option<DaemonApp>,
    root: PathBuf,
    previous_home: Option<std::ffi::OsString>,
    session_id: String,
    agent_id: String,
    attachment_id: String,
    profile_id: String,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-dispatch-credentials-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let previous_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &root);
        let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
        config.user_config.state.path = Some(root.join("state.db").display().to_string());
        config.user_config.history.operational.path =
            Some(root.join("operations.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());
        config.user_config.credential_vault.backend = CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path =
            root.join("credentials.vault").display().to_string();
        crate::secret::unlock_chariox_encrypted_vault(
            root.join("credentials.vault"),
            "fixture passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        // Intentionally no relay: credential admission must happen before transport.
        config.relay_url = None;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, _) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.to_string_lossy(),
                root.to_string_lossy(),
            ))
            .unwrap();
        let profile = app
            .provider_account_profile_registry()
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Dispatch fixture")
            .unwrap();
        crate::test_support::authenticate_provider_account(
            &app.provider_account_profile_registry(),
            DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
        )
        .expect("synthetic fixture account should be authenticated");
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "claude")
                    .with_account_profile(profile.profile_id.clone()),
            )
            .unwrap();
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "credential-test",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        app.agents()
            .bind_remote_execution(
                agent.id(),
                RemoteAgentBinding {
                    worker_kernel_id: "worker".into(),
                    worker_machine_id: "worker-machine".into(),
                    execution_lease_id: "lease".into(),
                    leased_agent_id: "leased-agent".into(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        Self {
            app: Some(app),
            root,
            previous_home,
            session_id: session.id().into(),
            agent_id: agent.id().into(),
            attachment_id: attachment.id().into(),
            profile_id: profile.profile_id,
        }
    }

    fn store_token(&mut self) {
        crate::secret::unlock_chariox_encrypted_vault(
            self.root.join("credentials.vault"),
            "fixture passphrase",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        crate::provider::store_provider_account_credential(
            self.app.as_ref().unwrap().config(),
            DEFAULT_LOCAL_USER_ID,
            "claude",
            &self.profile_id,
            "dispatch-token-canary",
            false,
        )
        .unwrap();
    }

    fn runtime_dispatch(
        &mut self,
        caller: Caller,
    ) -> (
        crate::runtime::router::CommandRouter,
        crate::app::KernelRemotePromptDispatch,
    ) {
        self.dispatch(caller)
            .expect("caller should admit an intent without relay or credential I/O");
        let mut app = self.app.take().unwrap();
        let mut deferred = app.take_deferred_workflow_remote_prompt_dispatches();
        assert_eq!(
            deferred.len(),
            1,
            "caller must emit exactly one owned dispatch"
        );
        assert!(app
            .take_deferred_workflow_remote_prompt_dispatches()
            .is_empty());

        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        (router, deferred.remove(0))
    }

    /// A workflow run whose first turn is prepared: its run id and node run id.
    fn prepared_workflow_turn(&mut self) -> (String, String) {
        let workflow = self
            .app
            .as_mut()
            .unwrap()
            .sessions_mut()
            .create_workflow(&self.session_id, None)
            .unwrap();
        let node = self
            .app
            .as_mut()
            .unwrap()
            .sessions_mut()
            .add_workflow_node(&self.session_id, workflow.id(), &self.agent_id)
            .unwrap();
        let endpoint = self
            .app
            .as_mut()
            .unwrap()
            .sessions_mut()
            .create_workflow_endpoint(&self.session_id, workflow.id(), node.id(), None)
            .unwrap();
        let run = self
            .app
            .as_mut()
            .unwrap()
            .sessions_mut()
            .invoke_workflow_endpoint(
                &self.session_id,
                workflow.id(),
                endpoint.id(),
                Some("workflow fixture".into()),
            )
            .unwrap();
        let node_run_id = run.node_runs()[0].id();
        self.app
            .as_mut()
            .unwrap()
            .sessions_mut()
            .prepare_workflow_turn(
                &self.session_id,
                run.id(),
                node_run_id,
                "fixture-delivery".into(),
                "workflow fixture".into(),
                None,
                None,
            )
            .unwrap();
        (run.id().to_string(), node_run_id.to_string())
    }

    fn dispatch(&mut self, caller: Caller) -> Result<(), DaemonError> {
        match caller {
            Caller::Compatibility => KernelAgentService::new(self.app.as_mut().unwrap())
                .submit_prompt(
                    &self.session_id,
                    &self.attachment_id,
                    Some(&self.agent_id),
                    "dispatch fixture",
                    Vec::new(),
                )
                .map(|_| ()),
            Caller::Queued | Caller::QueuedWorkflow => {
                let prompt = if matches!(caller, Caller::QueuedWorkflow) {
                    let (run_id, node_run_id) = self.prepared_workflow_turn();
                    PromptQueueItem::new(
                        "queued",
                        crate::scheduler::runtime::workflow_prompt_source_attachment_id(&run_id),
                        &self.agent_id,
                        "queued fixture",
                        PromptStatus::Queued,
                    )
                    .with_workflow_context(&run_id, &node_run_id)
                } else {
                    PromptQueueItem::new(
                        "queued",
                        &self.attachment_id,
                        &self.agent_id,
                        "queued fixture",
                        PromptStatus::Queued,
                    )
                };
                let prompt = match self
                    .app
                    .as_mut()
                    .unwrap()
                    .prompt_owner_submit_prepared_prompt(&self.session_id, prompt, true)?
                {
                    crate::session::PromptSubmissionOutcome::Queued { prompt, .. } => prompt,
                    other => panic!("queued fixture must enter the owner queue: {other:?}"),
                };
                KernelAgentService::new(self.app.as_mut().unwrap())
                    .advance_next_queued_prompt_remote(
                        &self.session_id,
                        &self.agent_id,
                        "worker",
                        "leased-agent",
                        None,
                        None,
                        Some(&prompt),
                    )
                    .map(|_| ())
            }
            Caller::Workflow => {
                let (run_id, node_run_id) = self.prepared_workflow_turn();
                let prompt = match submit_claimed_workflow_prompt(
                    self.app.as_mut().unwrap(),
                    &self.session_id,
                    &run_id,
                    &node_run_id,
                    &self.agent_id,
                    "workflow fixture",
                )
                .unwrap()
                {
                    PromptSubmissionOutcome::Started { prompt } => prompt,
                    other => panic!("workflow should start: {other:?}"),
                };
                let dispatch = dispatch_workflow_prompt(
                    self.app.as_mut().unwrap(),
                    &self.session_id,
                    &self.agent_id,
                    &prompt,
                )?;
                assert!(
                    dispatch.is_some(),
                    "remote workflow dispatch should be deferred"
                );
                Ok(())
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = crate::secret::lock_chariox_encrypted_vault(self.root.join("credentials.vault"));
        let _ = crate::secret::clear_vault_secret_process_cache();
        match self.previous_home.take() {
            Some(value) => std::env::set_var("CHARIOX_HOME", value),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

// Row 2087: the binding may still name the format from before both machines were updated. Only the
// worker can say what it speaks now, and the submission asks it, so no caller may refuse earlier.
#[tokio::test]
async fn remote_dispatch_callers_leave_an_older_worker_format_to_the_submission() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    for caller in [
        Caller::Compatibility,
        Caller::Queued,
        Caller::Workflow,
        Caller::QueuedWorkflow,
    ] {
        let mut fixture = Fixture::new();
        let agents = fixture.app.as_ref().unwrap().agents();
        let mut binding = agents
            .get_agent(&fixture.agent_id)
            .unwrap()
            .remote_execution()
            .cloned()
            .unwrap();
        binding.relay_peer_protocol_version =
            Some(crate::transport::relay_peer::MINIMUM_RELAY_PEER_RUNTIME_VERSION - 1);
        agents
            .bind_remote_execution(&fixture.agent_id, binding)
            .unwrap();
        let handed_over = fixture.dispatch(caller);
        assert!(handed_over.is_ok(), "{caller:?}: {handed_over:?}");
    }
}

// Row 577: a leased launch no longer carries the owner's token. With no token the home runs the
// official sign-in in the existing provider-login card and holds the prompt; transport is not reached.
#[tokio::test]
async fn remote_dispatch_callers_ask_for_the_official_sign_in_when_the_owner_has_no_token() {
    crate::test_support::isolated_env_test!();
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let _env = crate::env_lock::lock();
    for caller in [Caller::Compatibility, Caller::Queued] {
        let mut fixture = Fixture::new();

        let (router, mut dispatch) = fixture.runtime_dispatch(caller);

        let runtime = router.runtime_state();
        let mut submission =
            Box::pin(runtime.submit_remote_prompt_to_worker_for_test(&mut dispatch));
        let interaction = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(session) = runtime.session_snapshot(&fixture.session_id).await {
                    if let Some(interaction) =
                        session.active_interaction_for_agent(&fixture.agent_id)
                    {
                        break interaction.clone();
                    }
                }
                tokio::select! {
                    result = &mut submission => {
                        panic!("{caller:?}: a missing token must hold transport: {result:?}")
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
                }
            }
        })
        .await
        .expect("a missing token should open the sign-in card before transport");
        assert!(
            interaction.provider_login().is_some(),
            "{caller:?}: the owner without a token gets the provider sign-in card"
        );
        assert!(!format!("{interaction:?}").contains("dispatch-token-canary"));
    }
}

#[tokio::test]
async fn remote_dispatch_callers_surface_locked_vault_before_transport() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    for caller in [Caller::Compatibility, Caller::Queued] {
        let mut fixture = Fixture::new();
        fixture.store_token();
        crate::secret::lock_chariox_encrypted_vault(fixture.root.join("credentials.vault"))
            .unwrap();
        crate::secret::clear_vault_secret_process_cache().unwrap();

        let (router, mut dispatch) = fixture.runtime_dispatch(caller);

        let runtime = router.runtime_state();
        let mut submission =
            Box::pin(runtime.submit_remote_prompt_to_worker_for_test(&mut dispatch));
        tokio::select! {
            result = &mut submission => panic!("locked vault must hold transport: {result:?}"),
            _ = tokio::time::sleep(std::time::Duration::from_millis(25)) => {}
        }
        let session = runtime
            .session_snapshot(&fixture.session_id)
            .await
            .expect("session should project the vault gate");
        let interaction = session
            .active_interaction_for_agent(&fixture.agent_id)
            .expect("locked vault must surface the kernel-owned interaction");
        assert_eq!(interaction.title(), Some("Unlock Chariox Vault"));
        assert!(!format!("{interaction:?}").contains("dispatch-token-canary"));
    }
}

#[tokio::test]
async fn remote_dispatch_callers_copy_the_account_to_the_worker_and_reuse_active_run_without_it() {
    crate::test_support::isolated_env_test!();
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let _env = crate::env_lock::lock();
    for caller in [Caller::Compatibility, Caller::Queued] {
        for active_run in [false, true] {
            let mut fixture = Fixture::new();
            if active_run {
                fixture
                    .app
                    .as_mut()
                    .unwrap()
                    .agents()
                    .set_remote_execution_active_worker_provider_run_id(
                        &fixture.agent_id,
                        Some("active-worker-run".into()),
                    )
                    .unwrap();
            } else {
                fixture.store_token();
            }

            let (router, mut dispatch) = fixture.runtime_dispatch(caller);

            let runtime = router.runtime_state();
            let error = runtime
                .submit_remote_prompt_to_worker_for_test(&mut dispatch)
                .await
                .expect_err("owned dispatch should stop at the account copy or at transport");
            // A cold launch first needs the worker's own copy of the account (row 577); this
            // fixture has no relay, so the copy stops at the worker not being reachable as the
            // owner's kernel. A live run needs no copy and goes on to transport.
            let expected = if active_run {
                "relay_url is not configured"
            } else {
                "was not copied to it"
            };
            assert!(
                error.to_string().contains(expected),
                "{caller:?}, active={active_run}: expected `{expected}`: {error}"
            );
            assert!(!error.to_string().contains("dispatch-token-canary"));
        }
    }
}

#[test]
fn remote_workflow_dispatch_returns_an_intent_without_opening_transport() {
    crate::test_support::isolated_env_test!();
    let _env = crate::env_lock::lock();
    let mut fixture = Fixture::new();
    let result = fixture.dispatch(Caller::Workflow);
    assert!(
        result.is_ok(),
        "workflow should defer transport: {result:?}"
    );
}
