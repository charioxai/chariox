// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-10: after a worker restart on the same ports the home's remote agent holds
//! a lease the worker no longer knows. Skills requests recover it like a plain prompt does.
//! Real local relay and worker kernel with the supplementary managed-dev-stub provider.
use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::skill::{storage::SkillCatalogStorage, v2::*};

pub(super) struct StaleLeaseFixture {
    pub(super) home: Arc<Mutex<DaemonApp>>,
    worker: Arc<Mutex<DaemonApp>>,
    pub(super) router: crate::runtime::router::CommandRouter,
    pub(super) session_id: String,
    project_id: String,
    pub(super) attachment_id: String,
    pub(super) agent_id: String,
    pub(super) stale_leased_agent_id: String,
    skill: SkillRecord,
    revision: u64,
    stop_relay: oneshot::Sender<()>,
    relay_task: tokio::task::JoinHandle<()>,
    stop_worker: watch::Sender<bool>,
    worker_task: tokio::task::JoinHandle<()>,
    _worktree: crate::test_support::TestWorktree,
}

impl StaleLeaseFixture {
    async fn new() -> Self {
        Self::leased(true).await
    }

    /// A genuine lease on the worker, which then restarts and forgets it, or keeps it.
    pub(super) async fn leased(worker_forgets: bool) -> Self {
        let worktree = crate::test_support::TestWorktree::new("skills-stale-lease");
        // Only the managed stub is part of this fixture. Ignore host provider installations.
        for key in [
            "CHARIOX_CLAUDE_BIN",
            "CHARIOX_CODEX_BIN",
            "CHARIOX_OPENCODE_BIN",
        ] {
            std::env::set_var(key, worktree.path().join("missing-provider"));
        }
        let server = RelayServer::new(RelayConfig {
            host: "127.0.0.1".into(),
            port: 0,
            shared_token: Some("skills-stale-lease".into()),
        });
        let listener = server.bind_listener().await.unwrap();
        let addr = listener.local_addr().unwrap();
        let registry = server.registry();
        let (stop_relay, stop_rx) = oneshot::channel();
        let relay_task = tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = stop_rx.await;
                })
                .await
                .unwrap();
        });
        let mut config = DaemonConfig::for_tests();
        config.daemon_id = "skills-stale-worker".into();
        config.host_machine_id = "skills-stale-machine".into();
        config.relay_url = Some(format!("ws://{addr}"));
        config.relay_token = Some("skills-stale-lease".into());
        config.accept_remote_leases = true;
        let worker = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
        let worker_state = worker.lock().await.relay_client_state();
        let (stop_worker, worker_stop_rx) = watch::channel(false);
        let worker_task = tokio::spawn(run_daemon_relay_connector(
            worker.clone(),
            worker_state,
            worker_stop_rx,
        ));
        wait_for_daemon_registration(registry, &config.daemon_id).await;
        let presence =
            relay_discovery::list_live_kernels_for_machine(&config, &config.host_machine_id)
                .await
                .unwrap()
                .into_iter()
                .find(|k| k.kernel_id == config.daemon_id)
                .unwrap();
        let mut home_config = DaemonConfig::for_tests();
        home_config.relay_url = config.relay_url.clone();
        home_config.relay_token = config.relay_token.clone();
        let skills_home = home_config.user_config_path.parent().unwrap().to_path_buf();
        let mut home = DaemonApp::bootstrap(home_config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut home)
            .create_session(worktree.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults {
                    provider: "managed-dev-stub".into(),
                    model: Some("native-tui-idle".into()),
                    ..Default::default()
                },
            ))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut home)
            .attach(AttachRequest::new(
                session.id(),
                "skills-stale-client",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let service = crate::skill::service::SkillCatalogService::new(
            SkillCatalogStorage::new(&skills_home, home.durable_state_store()).unwrap(),
        );
        let mutation = SkillCatalogMutation {
            scope: SkillScope::Chariox,
            expected_revision: 0,
            actions: vec![SkillCatalogAction::Install {
                source: SkillInstallSource::Content {
                    skill_md:
                        "---\nname: review\ndescription: Review safely\n---\nReview source.\n"
                            .into(),
                },
                collision: SkillCollisionAction::Reject,
                package_id: None,
            }],
        };
        let prepared = service.prepare(&mutation).unwrap();
        let catalog = service.publish_authorized(&mutation, &prepared).unwrap();
        let skill = catalog.catalogs[0].skills[0].clone();
        home.agents()
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: config.daemon_id.clone(),
                    worker_machine_id: config.host_machine_id.clone(),
                    execution_lease_id: "unleased-execution".into(),
                    leased_agent_id: "unleased-agent".into(),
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
        let bound = home
            .refresh_remote_agent_binding_to_worker_kernel(agent.id(), &presence)
            .unwrap();
        let stale_leased_agent_id = bound.remote_execution().unwrap().leased_agent_id.clone();
        if worker_forgets {
            RemoteLeaseRuntime::new(&mut *worker.lock().await).forget_live_leases_for_test();
        }
        let session_id = session.id().to_string();
        let project_id = session.project_id().to_string();
        let home = Arc::new(Mutex::new(home));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            home.clone(),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        Self {
            home,
            worker,
            router,
            session_id,
            project_id,
            attachment_id: attachment.id().to_string(),
            agent_id: agent.id().to_string(),
            stale_leased_agent_id,
            skill,
            revision: catalog.revision,
            stop_relay,
            relay_task,
            stop_worker,
            worker_task,
            _worktree: worktree,
        }
    }

    /// The turn the restarted worker lost: still running at home, bound to its run there.
    async fn bind_lost_turn(&self) {
        let mut home = self.home.lock().await;
        let prompt = crate::session::PromptQueueItem::new(
            "lost-turn",
            &self.attachment_id,
            &self.agent_id,
            "work the worker lost",
            crate::session::PromptStatus::Running,
        );
        home.prompt_owner_sync_external_active_prompt(
            &self.session_id,
            &self.agent_id,
            Some(prompt),
        )
        .unwrap();
        home.agents()
            .set_remote_execution_active_worker_provider_run_id(
                &self.agent_id,
                Some("lost-run".into()),
            )
            .unwrap();
    }

    /// Puts a message straight into the queue. SubmitPrompt would also start the check that ends
    /// the lost turn, and the two would race.
    async fn queue_behind_lost_turn(&self) {
        let prompt = crate::session::PromptQueueItem::new(
            "the queue gives it an id of its own",
            &self.attachment_id,
            &self.agent_id,
            "one more thing",
            crate::session::PromptStatus::Queued,
        );
        self.home
            .lock()
            .await
            .prompt_owner_submit_prepared_prompt(&self.session_id, prompt, true)
            .unwrap();
    }

    async fn skills(&self, request: SkillsV2Request) -> Result<LocalDaemonResponse, DaemonError> {
        self.request(LocalDaemonRequest::SkillsV2(request)).await
    }

    async fn request(
        &self,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let source = crate::runtime::command::KernelCommandSource::LocalCli;
        let caller = crate::runtime::command::KernelCaller::for_source(&source)
            .with_connection_class(crate::local::KernelConnectionClass::Terminal);
        let command = KernelCommand::from_local_request_with_caller(
            "skills-stale",
            source,
            caller,
            None,
            None,
            &request,
        );
        self.router.dispatch(command, request).await
    }

    async fn queued_prompt_ids(&self) -> Vec<String> {
        let home = self.home.lock().await;
        let session = home
            .session_state_store()
            .get_session(&self.session_id)
            .unwrap();
        let (_, queued) = home
            .prompt_state_owner()
            .state_parts(&session, &self.agent_id);
        queued
            .iter()
            .map(|prompt| prompt.id().to_string())
            .collect()
    }

    async fn remove_agent(&self) -> Result<LocalDaemonResponse, DaemonError> {
        self.request(LocalDaemonRequest::DestroyAgent(
            crate::local::DestroyAgentRequest {
                session_id: self.session_id.clone(),
                agent_id: self.agent_id.clone(),
            },
        ))
        .await
    }

    pub(super) async fn leased_agent_id(&self) -> String {
        self.home
            .lock()
            .await
            .agents()
            .get_agent(&self.agent_id)
            .unwrap()
            .remote_execution()
            .unwrap()
            .leased_agent_id
            .clone()
    }

    pub(super) async fn finish(self) {
        let _ = self.stop_worker.send(true);
        self.worker_task.await.unwrap();
        self.worker
            .lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .unwrap();
        let _ = self.stop_relay.send(());
        self.relay_task.await.unwrap();
    }
}

#[test]
fn skills_picker_catalog_recovers_a_lease_the_restarted_worker_forgot() {
    // Catalog resolves native provider executables on a blocking thread.
    // Holding RelayTestHome's environment lock here would deadlock that thread.
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("skills-stale-lease-catalog", || async {
        let fixture = StaleLeaseFixture::new().await;
        let response = fixture
            .skills(SkillsV2Request::Catalog {
                project_id: Some(fixture.project_id.clone()),
                agent_id: Some(fixture.agent_id.clone()),
            })
            .await;
        let rebound = fixture.leased_agent_id().await;
        let stale = fixture.stale_leased_agent_id.clone();
        fixture.finish().await;
        assert!(
            matches!(&response, Ok(LocalDaemonResponse::SkillsV2 {
                result: SkillsV2Response::Catalog { skills, .. }
            }) if skills.len() == 1),
            "the picker must list skills after a worker restart: {response:?}"
        );
        assert_ne!(rebound, stale, "the stale lease must be replaced");
    });
}

#[test]
fn skill_submit_recovers_a_lease_the_restarted_worker_forgot() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("skills-stale-lease-submit", || async {
        let fixture = StaleLeaseFixture::new().await;
        let response = fixture
            .skills(SkillsV2Request::Submit {
                notify: None,
                session_id: fixture.session_id.clone(),
                attachment_id: fixture.attachment_id.clone(),
                target_agent_id: fixture.agent_id.clone(),
                prompt: "$review inspect source".into(),
                attachments: vec![],
                selections: vec![SkillSelection::Chariox {
                    skill_id: fixture.skill.id.clone(),
                    name: fixture.skill.name.clone(),
                    catalog_revision: fixture.revision,
                }],
            })
            .await;
        let mut accepted = false;
        for _ in 0..1600 {
            let agent = fixture
                .home
                .lock()
                .await
                .agents()
                .get_agent(&fixture.agent_id)
                .unwrap();
            if agent
                .remote_execution()
                .is_some_and(|b| b.active_worker_provider_run_id.is_some())
            {
                accepted = true;
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        let rebound = fixture.leased_agent_id().await;
        let stale = fixture.stale_leased_agent_id.clone();
        fixture.finish().await;
        assert!(
            response.is_ok(),
            "skill submit admission failed: {response:?}"
        );
        assert!(accepted, "the skill turn must reach the recreated lease");
        assert_ne!(rebound, stale, "the stale lease must be replaced");
    });
}

/// Row 1829: a turn's ending looks for the lease the turn ran on. Opening Skills or changing the
/// model right after a worker restart renewed it first, and the turn showed running for good.
#[test]
fn nothing_but_its_own_ending_replaces_the_lease_of_a_lost_turn() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("skills-stale-lease-lost-turn", || async {
        let fixture = StaleLeaseFixture::new().await;
        fixture.bind_lost_turn().await;
        let skills = fixture
            .skills(SkillsV2Request::Catalog {
                project_id: Some(fixture.project_id.clone()),
                agent_id: Some(fixture.agent_id.clone()),
            })
            .await;
        let after_skills = fixture.leased_agent_id().await;
        let settings = fixture
            .request(LocalDaemonRequest::UpdateAgentProfile(
                crate::local::UpdateAgentProfileRequest {
                    session_id: fixture.session_id.clone(),
                    agent_id: fixture.agent_id.clone(),
                    provider: None,
                    account_profile: None,
                    model: Some("streaming".into()),
                    effort: None,
                    clear_effort: false,
                    service_tier: None,
                    clear_service_tier: false,
                    reason: None,
                },
            ))
            .await;
        let after_settings = fixture.leased_agent_id().await;
        let stale = fixture.stale_leased_agent_id.clone();
        fixture.finish().await;
        assert!(
            matches!(skills, Err(DaemonError::LostTurnEnding)),
            "Skills must wait for the lost turn's ending: {skills:?}"
        );
        assert_eq!(after_skills, stale, "Skills replaced the lost turn's lease");
        assert!(
            matches!(settings, Err(DaemonError::LostTurnEnding)),
            "settings must wait for the lost turn's ending: {settings:?}"
        );
        assert_eq!(
            after_settings, stale,
            "settings replaced the lost turn's lease"
        );
    });
}

/// Row 1829: "Send now" on a message that waits behind the lost turn. A test of its own: a refused
/// Skills or settings request may already have started the lost turn's ending, and the waiting
/// message then starts as the next turn.
#[test]
fn a_waiting_message_sent_now_keeps_its_place_and_the_lease_of_a_lost_turn() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stale-lease-lost-turn-steer", || async {
        let fixture = StaleLeaseFixture::new().await;
        fixture.bind_lost_turn().await;
        // "Send now" on a waiting message asks the worker, which does not know the lease any more.
        fixture.queue_behind_lost_turn().await;
        let queued = fixture.queued_prompt_ids().await;
        assert_eq!(queued.len(), 1, "the message must wait: {queued:?}");
        let steered = fixture
            .request(LocalDaemonRequest::SteerQueuedPrompt(
                crate::local::SteerQueuedPromptRequest {
                    session_id: fixture.session_id.clone(),
                    attachment_id: fixture.attachment_id.clone(),
                    target_agent_id: fixture.agent_id.clone(),
                    prompt_id: queued[0].clone(),
                },
            ))
            .await;
        let still_queued = fixture.queued_prompt_ids().await;
        let after_steer = fixture.leased_agent_id().await;
        let stale = fixture.stale_leased_agent_id.clone();
        fixture.finish().await;
        assert!(
            matches!(steered, Err(DaemonError::LostTurnEnding)),
            "a waiting message must wait for the lost turn's ending: {steered:?}"
        );
        assert_eq!(still_queued, queued, "the message keeps its place");
        assert_eq!(
            after_steer, stale,
            "steering replaced the lost turn's lease"
        );
    });
}

/// Row 1829: while the lost turn still shows running, the person can stop it or remove the agent.
#[test]
fn an_agent_with_a_lost_turn_can_be_stopped_and_then_removed() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stale-lease-lost-turn-stop", || async {
        let fixture = StaleLeaseFixture::new().await;
        fixture.bind_lost_turn().await;
        let stopped = fixture
            .request(LocalDaemonRequest::CancelActivePrompt(
                crate::local::CancelActivePromptRequest {
                    session_id: fixture.session_id.clone(),
                    attachment_id: fixture.attachment_id.clone(),
                    target_agent_id: Some(fixture.agent_id.clone()),
                    expected_prompt_id: Some("lost-turn".into()),
                    expected_stop_ends: None,
                },
            ))
            .await;
        let over = {
            let home = fixture.home.lock().await;
            let session = home
                .session_state_store()
                .get_session(&fixture.session_id)
                .unwrap();
            home.prompt_state_owner()
                .active_prompt_for_agent(&session, &fixture.agent_id)
                .is_none()
        };
        let removed = fixture.remove_agent().await;
        fixture.finish().await;
        assert!(stopped.is_ok(), "Stop must end the lost turn: {stopped:?}");
        assert!(over, "the stopped turn is over at home");
        assert!(removed.is_ok(), "{removed:?}");
    });
}

/// A test of its own: a second worker of the same name would come with another key.
#[test]
fn an_agent_with_a_lost_turn_can_be_removed_without_stop() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stale-lease-lost-turn-remove", || async {
        let fixture = StaleLeaseFixture::new().await;
        fixture.bind_lost_turn().await;
        let removed = fixture.remove_agent().await;
        fixture.finish().await;
        assert!(removed.is_ok(), "{removed:?}");
    });
}

async fn settle_lost_turn_and_read_reason(fixture: &StaleLeaseFixture) -> String {
    fixture
        .router
        .runtime_state()
        .drain_remote_prompt_projection_once(&fixture.session_id, &fixture.agent_id)
        .await
        .unwrap();
    for _ in 0..400 {
        let home = fixture.home.lock().await;
        let settlement = home
            .operational_history_store()
            .load_prompt_settlement_event(&fixture.session_id, &fixture.agent_id, "lost-turn")
            .unwrap();
        if let Some(event) = settlement {
            assert_eq!(
                event.metadata["turn_outcome"]["kind"], "provider_crashed",
                "{:?}",
                event.metadata
            );
            return event.metadata["turn_outcome"]["reason"]
                .as_str()
                .unwrap_or_default()
                .to_string();
        }
        drop(home);
        sleep(Duration::from_millis(25)).await;
    }
    panic!("the lost turn must write its settlement outcome after stale projection");
}

/// Row 2156: when the worker restarts during a turn, the conversation notice names
/// that machine by the name the person knows it by, not by its kernel ID or inner
/// "worker kernel" / "lease" words.
#[test]
fn a_lost_turn_notice_names_the_restarted_machine_instead_of_its_kernel_id() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stale-lease-lost-turn-machine-name", || async {
        let fixture = StaleLeaseFixture::new().await;
        fixture.bind_lost_turn().await;
        {
            let home = fixture.home.lock().await;
            home.remote_relay_inventory_projection_store().update(
                crate::local::RemoteMachineInventory {
                    directory: None,
                    machines: vec![crate::local::RemoteMachineRecord {
                        directory: None,
                        machine_id: "skills-stale-machine".into(),
                        machine_alias: Some("Studio Mac".into()),
                        os_machine_name: Some("studio-mac.local".into()),
                        machine_name_chosen: true,
                        display_name: "Studio Mac".into(),
                        trust_status: crate::local::RemoteMachineTrustStatus::Approved,
                        presence: crate::local::RemoteMachinePresence::Online,
                        pending: false,
                        kernel_count: 1,
                        available_providers: vec!["managed-dev-stub".into()],
                        provider_accounts: Vec::new(),
                        kernels: Vec::new(),
                    }],
                    offline_machines: Vec::new(),
                },
                Vec::new(),
            );
        }
        let joined = settle_lost_turn_and_read_reason(&fixture).await;
        fixture.finish().await;
        assert!(
            joined.contains(
                "Studio Mac lost this turn. The turn may have partly run; Chariox did not run it again"
            ),
            "lost turn notice must name the other machine cleanly: {joined:?}"
        );
        assert!(
            !joined.contains("skills-stale-worker") && !joined.contains("skills-stale-machine"),
            "lost turn notice must not expose raw kernel or machine IDs: {joined:?}"
        );
        assert!(
            !joined.to_ascii_lowercase().contains("worker kernel")
                && !joined.to_ascii_lowercase().contains("lease"),
            "lost turn notice must not expose inner jargon: {joined:?}"
        );
    });
}

/// Row 2156: when the home kernel only has raw IDs cached, it refreshes from the
/// relay so the lost-turn notice still uses the plain machine name the relay shows
/// (never the raw kernel ID, "worker kernel", or "lease").
#[test]
fn a_lost_turn_notice_refreshes_the_machine_name_from_the_relay_when_not_cached() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("stale-lease-lost-turn-cold-refresh", || async {
        let fixture = StaleLeaseFixture::new().await;
        fixture.bind_lost_turn().await;
        {
            let home = fixture.home.lock().await;
            home.remote_relay_inventory_projection_store().update(
                crate::local::RemoteMachineInventory {
                    directory: None,
                    machines: vec![crate::local::RemoteMachineRecord {
                        directory: None,
                        machine_id: "skills-stale-machine".into(),
                        machine_alias: None,
                        os_machine_name: None,
                        machine_name_chosen: false,
                        display_name: "skills-stale-machine".into(),
                        trust_status: crate::local::RemoteMachineTrustStatus::Approved,
                        presence: crate::local::RemoteMachinePresence::Online,
                        pending: false,
                        kernel_count: 1,
                        available_providers: vec!["managed-dev-stub".into()],
                        provider_accounts: Vec::new(),
                        kernels: Vec::new(),
                    }],
                    offline_machines: Vec::new(),
                },
                Vec::new(),
            );
        }
        let joined = settle_lost_turn_and_read_reason(&fixture).await;
        fixture.finish().await;
        assert!(
            joined.ends_with(
                " lost this turn. The turn may have partly run; Chariox did not run it again"
            ) && !joined.starts_with(" lost"),
            "cold-cache lost turn notice must resolve a plain machine name: {joined:?}"
        );
        assert!(
            !joined.contains("skills-stale-worker") && !joined.contains("skills-stale-machine"),
            "lost turn notice must not expose raw kernel or machine IDs: {joined:?}"
        );
        assert!(
            !joined.to_ascii_lowercase().contains("worker kernel")
                && !joined.to_ascii_lowercase().contains("lease"),
            "lost turn notice must not expose inner jargon: {joined:?}"
        );
    });
}
