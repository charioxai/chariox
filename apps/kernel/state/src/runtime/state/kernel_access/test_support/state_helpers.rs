//! Pure `KernelRuntimeState` test-helper methods for `kernel_access`.
use super::*;

fn publish_result(
    root: &std::path::Path,
    name: &str,
    bytes: impl AsRef<[u8]>,
) -> std::io::Result<()> {
    // Polling readers use the final pathname as the completion signal.
    let pending = root.join(format!(".{name}.pending"));
    std::fs::write(&pending, bytes)?;
    std::fs::rename(pending, root.join(name))
}

impl KernelRuntimeState {
    /// A grant of `owner` held by `holder`, which may already have exited.
    pub fn insert_access_grant_held_by_for_test(
        &self,
        holder: ProcessIdentity,
        owner: &str,
    ) -> String {
        let id = format!("held-access-{:016x}", rand::random::<u64>());
        self.insert_access_grant_with_id_held_by_for_test(&id, holder, owner);
        id
    }

    pub fn insert_access_grant_with_id_held_by_for_test(
        &self,
        id: &str,
        holder: ProcessIdentity,
        owner: &str,
    ) {
        let grant = Grant {
            covered: Vec::new(),
            summary: KernelAccessGrant {
                covered: Vec::new(),
                covered_jobs: Vec::new(),
                grant_id: id.to_owned(),
                owner_user_id: owner.into(),
                holder_pid: holder.pid,
                holder_executable: holder.executable.clone(),
                holder_harness: None,
                term: KernelAccessTerm::UntilHolderExits,
                expires_at_ms: None,

                durable_identity_id: None,
            },
            holder,
            adopted: Vec::new(),
            covered_jobs: Vec::new(),
            clock: None,
        };
        self.owned
            .kernel_access
            .lock()
            .unwrap()
            .grants
            .insert(id.to_owned(), grant);
    }

    pub fn get_session_for_test(&self, session_id: &str) -> Option<crate::session::RuntimeSession> {
        self.owned.session_store.get_session(session_id).ok()
    }

    pub fn restore_session_for_test(
        &self,
        session: crate::session::RuntimeSession,
    ) -> crate::session::RuntimeSession {
        self.owned.session_store.restore_session(session)
    }

    /// Makes the next revocation of grant `id` wait after it took the grant away and before it
    /// writes the grant's end: the receiver hears it got there, the sender lets it go on.
    pub fn pause_grant_teardown_for_test(
        &self,
        id: &str,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (reached_tx, reached) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel();
        *super::GRANT_TEARDOWN_PAUSE.lock().unwrap() =
            Some((id.to_string(), reached_tx, release_rx));
        (reached, release)
    }

    pub fn access_grant_ids_for_test(&self) -> Vec<String> {
        self.owned
            .kernel_access
            .lock()
            .unwrap()
            .grants
            .keys()
            .cloned()
            .collect()
    }

    /// One open choice for `agent_id`, watched by a fresh grant; returns the grant.
    pub fn open_watched_decision_for_test(
        &self,
        session_id: &str,
        agent_id: &str,
        interaction_id: &str,
    ) -> String {
        use crate::session::{
            RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind,
            RuntimeInteractionLevel,
        };
        let grant = self.insert_access_grant_for_test(session_id);
        self.subscribe_outside_part(
            &grant,
            true,
            vec![EventTarget {
                kernel: self.owned.config_projection.snapshot().daemon_id,
                session_id: session_id.into(),
                agent_id: Some(agent_id.into()),
            }],
        )
        .unwrap();
        let interaction = RuntimeInteraction::new(
            interaction_id,
            agent_id,
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Info,
            Some("Which colour?".to_string()),
            "Pick one",
            vec![RuntimeInteractionChoice::new("red", "Red", "red", None)],
            None,
            Some(300),
            Some("red".to_string()),
        );
        let (tx, _rx) = tokio::sync::oneshot::channel();
        self.owned
            .register_runtime_interaction(
                crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                    crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                    interaction,
                ),
                session_id,
                tx,
                None,
                None,
                None,
            )
            .unwrap();
        grant
    }

    /// How the watched decision `interaction_id` was recorded as closed.
    pub fn closed_decision_via_for_test(
        &self,
        grant: &str,
        interaction_id: &str,
    ) -> serde_json::Value {
        let events = self
            .outside_store()
            .outside_list(grant, None, 100)
            .unwrap()
            .unwrap()
            .events;
        events
            .into_iter()
            .map(|event| serde_json::to_value(event).unwrap())
            .find(|event| {
                event["refs"]["interaction_id"] == interaction_id
                    && event["value"]["state"] == "resolved"
            })
            .map_or(serde_json::Value::Null, |event| {
                event["value"]["resolution"]["via"].clone()
            })
    }

    pub fn use_kernel_ancestor_holder_for_test(&self) -> String {
        let (_, parent) = process::inspect(std::process::id()).unwrap();
        let mut state = self.owned.kernel_access.lock().unwrap();
        let mut fixture = state.grants.values().next().unwrap().clone();
        fixture.holder = process::inspect(parent).unwrap().0;
        fixture.summary.grant_id = "kernel-ancestor-fixture".into();
        state
            .grants
            .insert(fixture.summary.grant_id.clone(), fixture);
        "kernel-ancestor-fixture".into()
    }

    pub fn restore_access_holder_for_test(&self, id: String) {
        self.owned.kernel_access.lock().unwrap().grants.remove(&id);
    }

    pub async fn control_access_for_test(&self, action: &str, vault: &std::path::Path) {
        // The fixture root holds the Vault's own folder and the drill's results.
        let results = vault.parent().and_then(std::path::Path::parent).unwrap();
        if let Some(handle) = action.strip_prefix("vault-secret-sha256:") {
            use sha2::Digest;
            let user_config = self.owned.config_projection.snapshot().user_config;
            let service = crate::secret::RuntimeSecretService::with_vault_config(
                crate::credential::load_user_credentials().unwrap(),
                &user_config.credential_vault,
            )
            .unwrap();
            let value = service.vault_secret_for_dictation(handle).unwrap().unwrap();
            std::fs::write(
                results.join("vault-secret-sha256"),
                format!("{:x}", sha2::Sha256::digest(value.as_bytes())),
            )
            .unwrap();
            return;
        }
        if let Some(handle) = action.strip_prefix("credential-hosts:") {
            let credential = crate::credential::load_user_credentials()
                .unwrap()
                .into_iter()
                .find(|credential| credential.id == handle)
                .unwrap();
            std::fs::write(
                results.join("credential-hosts"),
                credential.allowed_hosts.join("\n"),
            )
            .unwrap();
            return;
        }
        if let Some(seed) = action.strip_prefix("seed-credential:") {
            let (handle, vault_key) = seed.split_once('|').unwrap();
            let user_config = self.owned.config_projection.snapshot().user_config;
            let service = crate::secret::RuntimeSecretService::with_vault_config(
                crate::credential::load_user_credentials().unwrap(),
                &user_config.credential_vault,
            )
            .unwrap();
            let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
            service
                .upsert_vault_backed_credential_with_secret(
                    &registry,
                    crate::config::UserCredentialConfig {
                        id: handle.into(),
                        description: Some("Owner key".into()),
                        source: crate::config::UserCredentialSourceConfig::Vault {
                            key: vault_key.into(),
                        },
                        allowed_hosts: vec!["api.example.com".into()],
                        allowed_uses: vec![
                            crate::config::UserCredentialUse::Http,
                            crate::config::UserCredentialUse::Mcp,
                        ],
                        injection: crate::config::UserCredentialInjectionConfig::Header {
                            name: "x-api-key".into(),
                            value: "${secret}".into(),
                        },
                        metadata: None,
                    },
                    "seed-value",
                    false,
                )
                .unwrap();
            return;
        }
        if let Some(handle) = action.strip_prefix("remove-credential-record:") {
            crate::credential::CharioxCredentialRegistry::user()
                .unwrap()
                .remove(handle)
                .unwrap();
            return;
        }
        if let Some(handle) = action.strip_prefix("credential-record:") {
            let credential = crate::credential::load_user_credentials()
                .unwrap()
                .into_iter()
                .find(|credential| credential.id == handle)
                .unwrap();
            std::fs::write(
                results.join("credential-record"),
                serde_json::to_string(&credential).unwrap(),
            )
            .unwrap();
            return;
        }
        if let Some(check) = action.strip_prefix("credential-policy:") {
            let (handle, url) = check.split_once('|').unwrap();
            let user_config = self.owned.config_projection.snapshot().user_config;
            let service = crate::secret::RuntimeSecretService::with_vault_config(
                crate::credential::load_user_credentials().unwrap(),
                &user_config.credential_vault,
            )
            .unwrap();
            let verdict = match service.prepare_http_request_with_credential(
                crate::secret::CredentialHttpRequest {
                    credential_id: handle.into(),
                    method: "GET".into(),
                    url: url.into(),
                    headers: Default::default(),
                    body_text: None,
                    body_json: None,
                    timeout_ms: 1_000,
                    max_response_bytes: 1_024,
                },
            ) {
                Ok(_) => "ok".to_owned(),
                Err(DaemonError::LocalTransport { operation, .. }) => operation.to_owned(),
                Err(other) => other.to_string(),
            };
            std::fs::write(results.join("credential-policy"), verdict).unwrap();
            return;
        }
        if self.control_credential_access_for_test(action, vault).await {
            return;
        }
        if action == "hand-cards-to-owner" {
            for agent in ["access-sub-agent", "access-vault-agent"] {
                self.move_decisions_up("access-session", agent, None)
                    .await
                    .unwrap();
            }
            return;
        }
        if action == "owner-cards" {
            self.raise_owner_cards_for_test(results).await;
            return;
        }
        if action == "provider-stall" {
            use crate::session::{
                RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionLevel,
            };
            let id = "provider-stall-row931";
            let interaction = RuntimeInteraction::for_kernel_operation(
                id,
                id,
                "Agent stalled",
                "access-vault-agent has been waiting for its provider for 10 minutes without progress.",
                vec![
                    RuntimeInteractionChoice::new("resume", "Resume", "resume", None),
                    RuntimeInteractionChoice::new("cancel", "Cancel", "cancel", None),
                    RuntimeInteractionChoice::new(
                        "start_fresh",
                        "Start fresh from notes",
                        "start_fresh",
                        None,
                    ),
                ],
            )
            .without_timeout()
            .with_related_agent_id("access-vault-agent".into())
            .with_level(RuntimeInteractionLevel::Critical);
            let answered = self
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::PaneStatus,
                    "access-session",
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    interaction,
                )
                .await
                .unwrap();
            let file = results.join(format!("answered-{id}"));
            tokio::spawn(async move {
                if let Ok(answer) = answered.await {
                    std::fs::write(file, serde_json::json!(answer.choice_id).to_string()).unwrap();
                }
            });
            return;
        }
        if action == "deadline-reached" {
            // Row 754: an ended time limit with a queued message, on a top-level agent of the
            // access test Room (`SESSION` in runtime_transport/tests/kernel_access_grants.rs),
            // so a grant holder meets it the way a real external agent does.
            let owner = crate::session::DEFAULT_LOCAL_USER_ID;
            let room = "access-session";
            let agent = "access-vault-agent";
            let message = crate::durable_state::agent_lifecycle::occurrence(
                room,
                agent,
                "deadline-control",
                "m1",
                "message",
                serde_json::json!({"message":"queued before the limit ended"}),
            );
            self.owned
                .durable_state_store
                .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Occur(
                    message,
                ))
                .unwrap();
            self.set_agent_deadline(
                owner,
                crate::local::SetAgentDeadlineRequest {
                    session_id: room.into(),
                    agent_id: agent.into(),
                    deadline_ms: Some(crate::session::unix_epoch_ms() - 1),
                },
            )
            .await
            .unwrap();
            self.tick_agent_deadlines(crate::session::unix_epoch_ms())
                .await
                .unwrap();
            // A second tick finishes the physical cleanup, so the reached limit takes edits.
            self.tick_agent_deadlines(crate::session::unix_epoch_ms())
                .await
                .unwrap();
            return;
        }
        if action == "guest" {
            assert!(self.passkey_prompts_for("guest").is_empty());
            let prompt = self
                .passkey_prompts_for(crate::session::DEFAULT_LOCAL_USER_ID)
                .into_iter()
                .find(|p| p.kind == PasskeyPromptKind::AccessGrant)
                .unwrap();
            assert!(self
                .answer_terminal_runtime_interaction(
                    &prompt.session_id,
                    &prompt.interaction_id,
                    "approve",
                    None,
                    Some("guest"),
                    Some(&ApprovalPasskey::new("Access TEST Passkey")),
                    None,
                    Some(KernelConnectionClass::Terminal)
                )
                .await
                .is_err());
            return;
        }
        if action == "rotate" {
            self.change_vault_passphrase(
                crate::session::DEFAULT_LOCAL_USER_ID,
                vault,
                zeroize::Zeroizing::new("Access TEST Passkey".into()),
                zeroize::Zeroizing::new("Rotated TEST Passkey".into()),
            )
            .await
            .unwrap();
            return;
        }
        if action == "sudo-timeout" {
            let prompt = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Some(prompt) = self
                        .passkey_prompts_for("local")
                        .into_iter()
                        .find(|p| p.kind == PasskeyPromptKind::Sudo)
                    {
                        break prompt;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            self.owned
                .timeout_runtime_interaction(&prompt.session_id, &prompt.interaction_id)
                .unwrap();
            return;
        }
        if action == "timeout" {
            let prompts = self
                .owned
                .pending_interactions
                .write()
                .iter()
                .filter(|(_, pending)| {
                    pending
                        .passkey_prompt
                        .as_ref()
                        .is_some_and(|prompt| prompt.kind == PasskeyPromptKind::AccessGrant)
                })
                .map(|(id, p)| (id.clone(), p.session_id.clone()))
                .collect::<Vec<_>>();
            for (id, session) in prompts {
                self.owned
                    .timeout_runtime_interaction(&session, &id)
                    .unwrap();
            }
            return;
        }
        let mut state = self.owned.kernel_access.lock().unwrap();
        for grant in state.grants.values_mut() {
            match action {
                "expire" => {
                    if let Some(clock) = grant.clock.as_mut() {
                        clock.deadline = Instant::now() - Duration::from_millis(1);
                    }
                }
                // The deadline arrives by itself; nothing sweeps on its behalf.
                "expire-soon" => {
                    if let Some(clock) = grant.clock.as_mut() {
                        clock.deadline = Instant::now() + Duration::from_millis(1500);
                    }
                }
                "notice" => {
                    if let Some(clock) = grant.clock.as_mut() {
                        clock.notice = Instant::now() - Duration::from_millis(1);
                    }
                }
                // The host slept: the displayed expiry is near, the monotonic
                // deadline and notice are not.
                "slept" => {
                    grant.summary.expires_at_ms =
                        Some(crate::session::unix_epoch_ms() + 4 * 60_000);
                }
                "reuse" => grant.holder.start = grant.holder.start.wrapping_add(1),
                _ => panic!("unknown test control"),
            }
        }
        drop(state);
        self.pump_kernel_access();
    }
}

impl KernelRuntimeState {
    pub async fn control_credential_access_for_test(
        &self,
        action: &str,
        vault: &std::path::Path,
    ) -> bool {
        const SESSION: &str = "access-session";
        const AGENT: &str = "access-vault-agent";
        const PASSKEY: &str = "Access TEST Passkey";
        // The fixture root holds the Vault's own folder.
        let root = vault
            .parent()
            .and_then(std::path::Path::parent)
            .unwrap()
            .to_owned();
        match action {
            // A Room whose state alone is larger than a gateway reply may be: one more open
            // card carrying a long message stays in every snapshot of the Room.
            "large-room" => {
                let receiver = self
                    .create_kernel_operation_interaction(
                        crate::runtime::state::InteractionSurface::named(
                            "provider_native_permission",
                        ),
                        SESSION,
                        "local",
                        crate::session::RuntimeInteraction::for_kernel_operation(
                            "padding-access-operation-card",
                            "padding-operation",
                            "Padding",
                            "x".repeat(700_000),
                            vec![crate::session::RuntimeInteractionChoice::new(
                                "continue", "Continue", "continue", None,
                            )],
                        ),
                    )
                    .await
                    .unwrap();
                tokio::spawn(async move {
                    let _ = receiver.await;
                });
            }
            "agent-question" | "agent-critical-question" => {
                let critical = action == "agent-critical-question";
                let receiver = self
                    .create_runtime_interaction(
                        crate::runtime::state::InteractionSurface::named(
                            "provider_native_permission",
                        ),
                        SESSION,
                        crate::session::RuntimeInteraction::new(
                            if critical {
                                "critical-access-question"
                            } else {
                                "routine-access-question"
                            },
                            AGENT,
                            crate::session::RuntimeInteractionKind::Choice,
                            if critical {
                                crate::session::RuntimeInteractionLevel::Critical
                            } else {
                                crate::session::RuntimeInteractionLevel::Info
                            },
                            None,
                            "Continue this agent task?",
                            vec![crate::session::RuntimeInteractionChoice::new(
                                "continue", "Continue", "continue", None,
                            )],
                            None,
                            Some(300),
                            Some("continue".into()),
                        ),
                    )
                    .await
                    .unwrap();
                tokio::spawn(async move {
                    let _ = receiver.await;
                });
            }
            "vault-manage" => {
                crate::secret::unlock_chariox_encrypted_vault(
                    vault,
                    PASSKEY,
                    crate::secret::VaultUnlockLease::KernelShutdown,
                )
                .unwrap();
                let state = self.clone();
                tokio::spawn(async move {
                    let result = state
                        .manage_credential_vault(SESSION, AGENT, Some("change_passphrase"))
                        .await;
                    publish_result(
                        &root,
                        "vault-result",
                        if result.is_ok() { "ok" } else { "cancelled" },
                    )
                    .unwrap();
                });
            }
            "vault-unlock" => {
                crate::secret::lock_chariox_encrypted_vault(vault).unwrap();
                let state = self.clone();
                tokio::spawn(async move {
                    let result = state
                        .ensure_vault_unlocked_for_agent(SESSION, AGENT, "access-test")
                        .await;
                    publish_result(
                        &root,
                        "vault-result",
                        if result.is_ok() { "ok" } else { "cancelled" },
                    )
                    .unwrap();
                });
            }
            "vault-check" => {
                let status = crate::secret::chariox_encrypted_vault_status(vault).unwrap();
                let verifier = crate::secret::VaultPasskeyVerifier::from_passphrase(vault, PASSKEY)
                    .unwrap()
                    .unwrap();
                assert!(verifier.verify(PASSKEY).unwrap());
                std::fs::write(
                    root.join("vault-status"),
                    serde_json::to_vec(&serde_json::json!({
                        "unlocked":status.unlocked, "expires_at_ms":status.expires_at_ms,
                    }))
                    .unwrap(),
                )
                .unwrap();
            }
            "provider-batch" => {
                let config = self.owned.config_projection.snapshot();
                let profile = self
                    .owned
                    .provider_account_profiles
                    .get(crate::session::DEFAULT_LOCAL_USER_ID, "claude", "default")
                    .unwrap();
                crate::secret::unlock_chariox_encrypted_vault(
                    vault,
                    PASSKEY,
                    crate::secret::VaultUnlockLease::KernelShutdown,
                )
                .unwrap();
                crate::provider::store_provider_account_credential(
                    &config,
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    "claude",
                    &profile.profile_id,
                    "synthetic-access-test-token",
                    false,
                )
                .unwrap();
                crate::secret::lock_chariox_encrypted_vault(vault).unwrap();
                let grant = self
                    .owned
                    .kernel_access
                    .lock()
                    .unwrap()
                    .grants
                    .keys()
                    .next()
                    .unwrap()
                    .clone();
                let request = crate::local::LaunchProviderRunsRequest {
                    launches: [AGENT, "access-second-agent"]
                        .into_iter()
                        .map(|agent| crate::local::LaunchProviderRunRequest {
                            session_id: SESSION.into(),
                            agent_id: Some(agent.into()),
                            adapter_key: "dev-stub".into(),
                            provider: "claude".into(),
                            account_profile: "default".into(),
                            model: "sonnet".into(),
                            variant: None,
                            structured_endpoint: None,
                            provider_session_id: None,
                            native_tui: false,
                            native_checkpoint_binding: None,
                        })
                        .collect(),
                    max_concurrency: Some(1),
                };
                let local = LocalDaemonRequest::LaunchProviderRuns(request.clone());
                self.authorize_external_request(&grant, &local).unwrap();
                let mut command = crate::runtime::command::KernelCommand::from_local_request(
                    "external-vault-batch",
                    None,
                    None,
                    &local,
                );
                command.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
                command.caller.caller_id = grant;
                let state = self.clone();
                tokio::spawn(async move {
                    let response = crate::runtime::provider_launch_executor::execute_provider_batch_launch_command(&state,&command,request).await.unwrap();
                    let LocalDaemonResponse::ProviderRunsLaunchAccepted {
                        provider_runs,
                        failures,
                    } = response
                    else {
                        panic!("unexpected provider batch response");
                    };
                    publish_result(
                        &root,
                        "batch-result",
                        serde_json::to_vec(&serde_json::json!({
                            "provider_run_count":provider_runs.len(),
                            "failures":failures.into_iter().map(|failure| failure.message).collect::<Vec<_>>(),
                        })).unwrap(),
                    )
                    .unwrap();
                });
            }
            _ => return false,
        }
        true
    }
}

impl KernelRuntimeState {
    /// One owner card of each kind an external agent meets, in the access test Room; each
    /// answer is written to `answered-<id>` in `root` as the choice the waiting side received.
    pub async fn raise_owner_cards_for_test(&self, root: &std::path::Path) {
        use crate::session::{
            RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionCustomChoice,
            RuntimeInteractionKind, RuntimeInteractionLevel,
        };
        let choices = |approve: &str, label: &str| {
            vec![
                RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
                RuntimeInteractionChoice::new(approve, label, approve, None),
            ]
        };
        let card = |id: &str, title: &str, choices| {
            RuntimeInteraction::for_kernel_operation(id, id, title, "An owner card.", choices)
        };
        let owner_cards = [
            // Asked about a sub-agent two levels below the Room's agent.
            card(
                "capability-request-card",
                "Chariox resource access",
                choices("allow", "Allow"),
            )
            .with_related_agent_id("access-sub-sub-agent".into()),
            card(
                "machine-acquisition-card",
                "Acquire a machine",
                choices("approve", "Acquire"),
            )
            .with_related_agent_id("access-sub-agent".into()),
            // Row 1162: a helper's ended time limit is neither a payment nor a secret.
            card(
                "agent-deadline-ended-access-sub-agent-1000",
                "Time limit ended",
                vec![
                    RuntimeInteractionChoice::new("dismiss", "Dismiss", "dismiss", None),
                    RuntimeInteractionChoice::new("extend", "Extend", "extend", None),
                ],
            )
            .with_related_agent_id("access-sub-agent".into()),
            RuntimeInteraction::for_kernel_operation(
                "app-install-card",
                "install:card",
                "Install App",
                "Install this App with the declared capabilities?",
                choices("approve", "Install"),
            )
            .with_app_install(AppInstallPresentation {
                request_id: "card".into(),
                operation: AppInstallPromptOperation::Install,
                review: serde_json::json!({}),
            })
            .without_timeout(),
            card(
                "vault-card-payment",
                "Approve card payment",
                vec![
                    RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
                    RuntimeInteractionChoice::new("approve", "Pay", "approve", None)
                        .requiring_passkey(),
                ],
            ),
        ];
        let mut answers = Vec::new();
        for interaction in owner_cards {
            let id = interaction.id().to_owned();
            let answered = self
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                    "access-session",
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    interaction,
                )
                .await
                .unwrap();
            answers.push((id, answered));
        }
        let question = |id: &str, agent: &str, title: &str, choices, custom| {
            RuntimeInteraction::new(
                id,
                agent,
                RuntimeInteractionKind::Choice,
                RuntimeInteractionLevel::Info,
                Some(title.into()),
                "A question for the person.",
                choices,
                custom,
                Some(300),
                None,
            )
        };
        let asked = [
            // A sub-agent asks the person for a secret value.
            (
                "access-session",
                question(
                    "secret-card",
                    "access-sub-agent",
                    "Enter the key",
                    vec![RuntimeInteractionChoice::new("deny", "Deny", "deny", None)],
                    Some(RuntimeInteractionCustomChoice::secret(
                        "value", "Key", None, None, None,
                    )),
                ),
                None,
            ),
            // A sub-agent two levels down asks the person a question.
            (
                "access-session",
                question(
                    "sub-agent-question",
                    "access-sub-sub-agent",
                    "Pick a colour",
                    vec![
                        RuntimeInteractionChoice::new("red", "Red", "red", None),
                        RuntimeInteractionChoice::new("green", "Green", "green", None),
                    ],
                    None,
                ),
                None,
            ),
            // An App's host offer while a user view is open: a card outside any Room.
            (
                "",
                card(
                    "app_host_detached",
                    "Open a link from an App",
                    vec![RuntimeInteractionChoice::new(
                        "decline", "Decline", "deny", None,
                    )],
                ),
                Some(crate::session::DEFAULT_LOCAL_USER_ID),
            ),
        ];
        for (session, interaction, owner) in asked {
            let id = interaction.id().to_owned();
            let (tx, answered) = tokio::sync::oneshot::channel();
            self.owned
                .register_runtime_interaction(
                    crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                        crate::runtime::state::InteractionSurface::named(
                            "provider_native_permission",
                        ),
                        interaction,
                    ),
                    session,
                    tx,
                    owner,
                    None,
                    None,
                )
                .unwrap();
            answers.push((id, answered));
        }
        for (id, answered) in answers {
            let file = root.join(format!("answered-{id}"));
            tokio::spawn(async move {
                if let Ok(answer) = answered.await {
                    std::fs::write(file, serde_json::json!(answer.choice_id).to_string()).unwrap();
                }
            });
        }
    }
}
