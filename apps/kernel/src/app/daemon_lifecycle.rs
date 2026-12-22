#[cfg(test)]
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use crate::app::{provider_runtime, DaemonApp, RemoteLeaseRuntime};
use crate::error::DaemonError;

const REMOTE_EXECUTION_LEASE_RECONCILIATION_INTERVAL: Duration = Duration::from_secs(5);

impl DaemonApp {
    pub fn startup_message(&self) -> String {
        format!(
            "chariox daemon {} ready on machine {} ({})",
            self.config.daemon_id,
            self.config.host_machine_id,
            self.config.kernel_websocket_url()
        )
    }

    pub fn shutdown_cleanup(&mut self) -> Result<(), DaemonError> {
        #[cfg(unix)]
        if crate::hot_reload::handing_over() {
            crate::hot_reload::hand_over_leases(self.lease_handovers());
        }
        // The stop closed this when it began; callers that clean up without
        // that stop need it before the runs are listed: a launch racing the
        // cleanup either commits first and is ended below, or is refused.
        self.providers.stop_launches_for_shutdown();
        // Hidden Rooms (a leased agent's, a move's backing Room) run providers too.
        let session_ids = self
            .sessions
            .list_non_ended_sessions_including_hidden()
            .into_iter()
            .map(|session| session.id().to_string())
            .collect::<Vec<_>>();
        let mut first_error = None;
        let mut reaps = crate::pty::PtyShutdownReaps::default();
        let mut offered_ptys = Vec::new();

        for session_id in session_ids {
            if let Err(error) =
                self.shutdown_cleanup_session_runtime(&session_id, &mut offered_ptys, &mut reaps)
            {
                crate::logging::error_with_fields(
                    "daemon.shutdown",
                    "failed to clean session runtime during daemon shutdown",
                    serde_json::json!({
                        "session_id": session_id,
                        "error": error.to_string(),
                    }),
                );
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }

        if let Err(error) = provider_runtime::ProviderProcessTracker::new(self)
            .remove_remaining_provider_processes_for_shutdown(&offered_ptys, &mut reaps)
        {
            first_error.get_or_insert(error);
        }

        if let Err(error) = reaps.finish() {
            first_error.get_or_insert(error);
        }
        crate::provider::shutdown_opencode_account_endpoints();
        crate::provider::shutdown_codex_account_endpoints();

        if let Some(error) = first_error {
            return Err(error);
        }

        Ok(())
    }

    /// While the kernel stops for a hot reload, the session's provider servers
    /// that run in a kernel PTY stay up for their running turns to be handed over.
    fn offer_provider_ptys_for_hot_reload(&self, session_id: &str) -> Vec<String> {
        #[cfg(unix)]
        if crate::hot_reload::handing_over() {
            return self
                .providers
                .list_runs()
                .into_iter()
                .filter(|run| {
                    run.session_id() == session_id
                        && crate::provider::provider_descriptor(run.adapter_key()).is_some_and(
                            |descriptor| descriptor.capabilities.hands_over_pty_on_hot_reload,
                        )
                })
                .filter_map(|run| {
                    let pty = self.pty.handover(run.id()).ok()?;
                    crate::hot_reload::offer_provider_pty(run.id(), pty);
                    Some(run.id().to_string())
                })
                .collect();
        }
        Vec::new()
    }

    /// Clients attached before a hot reload resume their subscriptions on the
    /// same attachments, and their users keep their focus and grants.
    #[cfg(unix)]
    pub(crate) fn adopt_handed_over_clients(&self) {
        for attachment in crate::hot_reload::take_attachments() {
            let attachment_id = attachment.id().to_string();
            if let Err(error) = self
                .attachments
                .adopt_attachment(&mut self.sessions.write(), attachment)
            {
                crate::logging::warn_with_fields(
                    "hot_reload",
                    "a handed-over attachment could not be restored",
                    serde_json::json!({ "attachment_id": attachment_id, "error": error.to_string() }),
                );
            }
        }
        if let Some(access) = crate::hot_reload::take_user_domain() {
            self.kernel_browser_host.adopt_loaded(access);
        }
    }

    fn shutdown_cleanup_session_runtime(
        &mut self,
        session_id: &str,
        offered_ptys: &mut Vec<String>,
        reaps: &mut crate::pty::PtyShutdownReaps,
    ) -> Result<(), DaemonError> {
        let removed_attachments = self.attachments.remove_session_attachments(session_id);
        #[cfg(unix)]
        crate::hot_reload::hand_over_attachments(&removed_attachments);
        for attachment in &removed_attachments {
            match self
                .sessions
                .write()
                .remove_attachment_from_session(session_id, attachment.id())
            {
                Ok(_) | Err(DaemonError::AttachmentNotInSession { .. }) => {}
                Err(error) => return Err(error),
            }
        }

        offered_ptys.extend(self.offer_provider_ptys_for_hot_reload(session_id));
        // Only a kernel handing over to its replacement passes running turns on.
        #[cfg(unix)]
        let ending = if crate::hot_reload::handing_over() {
            // Row 637: any run whose active prompt is already Cancelling must carry deferred_stop
            // across handover so the replacement kernel ends it instead of adopting the stopped turn.
            for run in self.providers.list_runs() {
                if run.session_id() != session_id {
                    continue;
                }
                let Some(agent_id) = run.agent_instance_id() else {
                    continue;
                };
                if self
                    .prompt_owner_active_prompt_for_agent(session_id, agent_id)
                    .ok()
                    .flatten()
                    .is_some_and(|prompt| {
                        prompt.status() == crate::session::PromptStatus::Cancelling
                    })
                {
                    crate::hot_reload::note_deferred_stop(run.id());
                }
            }
            crate::provider::RunEnding::HandedOverToReload
        } else {
            crate::provider::RunEnding::Ended
        };
        #[cfg(not(unix))]
        let ending = crate::provider::RunEnding::Ended;
        let terminated_runs = self
            .providers
            .terminate_session_runs_provider_only(session_id, ending)?;
        let terminated_run_ids = terminated_runs
            .runs()
            .iter()
            .map(|outcome| outcome.run().id().to_string())
            .collect::<Vec<_>>();
        for outcome in terminated_runs.into_runs() {
            let run = outcome.into_run();
            if self
                .sessions
                .get_session(session_id)?
                .active_provider_run_id()
                == Some(run.id())
            {
                self.sessions.set_active_provider_run(session_id, None)?;
            }
            self.update_provider_run_projection(run.clone());
            // A PTY offered to a hot reload ends before the swap unless its
            // turn is handed over.
            if !offered_ptys.iter().any(|run_id| run_id == run.id()) {
                provider_runtime::ProviderProcessTracker::new(self)
                    .remove_run_with_reaps(run.id(), Some(reaps))?;
            }
        }

        for run in self.providers.list_runs() {
            if run.session_id() == session_id {
                crate::transport::flow_control::clear_prompt_activity(self, run.id());
            }
        }
        self.prompt_owner_remove_session(session_id);

        let mut session = self.sessions.get_session(session_id)?;
        let reconciliation = session.interrupt_runtime_for_shutdown();
        let agents = self.agents.get_session_agents(session_id);
        session.set_agents(agents);
        self.sessions.restore_session(session.clone());
        self.update_session_projection(session.clone());

        crate::logging::info_with_fields(
            "daemon.shutdown",
            "session runtime cleaned for daemon shutdown",
            serde_json::json!({
                "session_id": session_id,
                "session_status": session.status(),
                "removed_attachment_ids": removed_attachments
                    .iter()
                    .map(|attachment| attachment.id().to_string())
                    .collect::<Vec<_>>(),
                "terminated_provider_run_ids": terminated_run_ids,
                "cleared_active_provider_run": reconciliation.cleared_active_provider_run,
                "removed_orphaned_workflow_prompt_count": reconciliation.removed_orphaned_workflow_prompt_count,
                "interrupted_prompt_count": reconciliation.interrupted_prompt_count,
                "stopped_workflow_run_count": reconciliation.stopped_workflow_run_count,
            }),
        );

        Ok(())
    }

    pub async fn run(self) -> Result<(), DaemonError> {
        self.run_inner(None, None, None::<std::future::Pending<()>>, |_| {})
            .await
    }

    pub async fn run_on_boot_listener(
        self,
        boot_listener: crate::runtime_transport::KernelBootListener,
        unix_listener: crate::local::LocalIpcListener,
    ) -> Result<(), DaemonError> {
        self.run_inner(
            Some(boot_listener),
            Some(unix_listener),
            None::<std::future::Pending<()>>,
            |_| {},
        )
        .await
    }

    /// The kernel's lifecycle until `stop` (a signal for the real kernel); `started` sees its router once it exists.
    #[cfg(test)]
    pub(crate) async fn run_until(
        self,
        listener: Option<TcpListener>,
        stop: impl std::future::Future<Output = ()>,
        started: impl FnOnce(&Arc<crate::runtime::router::CommandRouter>),
    ) -> Result<(), DaemonError> {
        let boot_listener = listener
            .map(crate::runtime_transport::KernelBootListener::from_std_listener)
            .transpose()?;
        self.run_inner(boot_listener, None, Some(stop), started)
            .await
    }

    async fn run_inner(
        self,
        boot_listener: Option<crate::runtime_transport::KernelBootListener>,
        unix_listener: Option<crate::local::LocalIpcListener>,
        stop: Option<impl std::future::Future<Output = ()>>,
        started: impl FnOnce(&Arc<crate::runtime::router::CommandRouter>),
    ) -> Result<(), DaemonError> {
        // Before anything outside can see this kernel: a stop signal without a handler ends the
        // process on the spot, and a relay it had already joined would never hear why it left.
        #[cfg(unix)]
        let stop_signals = stop.is_none().then(StopSignals::register);
        // Row 497: once per kernel process, off every controller's start path.
        #[cfg(all(feature = "native-display", target_os = "linux"))]
        crate::runtime::browser_controller_process::native_codec::start_native_codec_probe();
        let startup_probe = self
            .managed_kernel_registration()
            .map(|registration| (self.config().clone(), registration));
        let empty_context_completion =
            crate::managed_context::empty::EmptyManagedContextCompletion::prepare(
                self.config(),
                self.managed_kernel_registration().as_ref(),
            )?;
        let managed_activity_reporter =
            crate::runtime::managed_kernel_activity::ManagedKernelActivityReporter::from_runtime(
                self.config(),
                self.managed_kernel_registration().as_ref(),
            )?;
        let legacy_workflow_history = self.legacy_workflow_history_store();
        let history_migration_store = self.durable_state_store();
        let history_migration_owner = self.config.daemon_id.clone();
        let reap_remote_execution_leases =
            self.config.kernel_runtime_role == crate::config::KernelRuntimeRole::RemoteLeaseWorker;
        #[cfg(unix)]
        self.adopt_handed_over_clients();
        #[cfg(unix)]
        {
            let mailbox = self.providers.read().run_actor_mailbox();
            crate::hot_reload::watch_busy_turns(move || mailbox.busy_runs());
        }
        #[cfg(unix)]
        let hot_reload = crate::hot_reload::requested(
            self.room_terminals(),
            self.config
                .private_runtime_state_root()
                .join("handover.json"),
        );
        let app = Arc::new(tokio::sync::Mutex::new(self));
        let router = std::sync::Arc::new(
            crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
                Arc::clone(&app),
                crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
            ),
        );
        started(&router);
        let runtime_state = router.runtime_state();
        #[cfg(unix)]
        runtime_state.start_work_held_for_reload_on_reopen();
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let managed_activity_task = managed_activity_reporter
            .map(|reporter| tokio::spawn(reporter.run(runtime_state.clone(), shutdown_rx.clone())));
        let history_migration_task = (!legacy_workflow_history.is_empty()).then(|| {
            tokio::spawn(run_legacy_workflow_history_migration(
                history_migration_store,
                history_migration_owner,
                legacy_workflow_history,
                shutdown_rx.clone(),
            ))
        });
        let remote_execution_lease_reaper_task = reap_remote_execution_leases.then(|| {
            tokio::spawn(run_remote_execution_lease_reaper(
                Arc::clone(&app),
                shutdown_rx.clone(),
            ))
        });
        let relay_state = {
            let app = app.lock().await;
            app.relay_client_state()
        };
        let relay_task = tokio::spawn(
            crate::transport::relay_client::run_daemon_relay_connector_with_router(
                Arc::clone(&router),
                relay_state.clone(),
                shutdown_rx.clone(),
            ),
        );
        let empty_context_completion_task = empty_context_completion.map(|completion| {
            tokio::spawn(completion.run(relay_state.clone(), shutdown_rx.clone()))
        });
        let startup_probe_task = startup_probe.map(|(config, registration)| {
            tokio::spawn(crate::managed_context::startup_health::verify_and_report(
                config,
                registration,
                relay_state.clone(),
                shutdown_rx.clone(),
            ))
        });
        let event_delivery_config = {
            let app = app.lock().await;
            let config_projection = app.config_projection_store();
            crate::transport::event_delivery_client::EventDeliveryClientConfig {
                url: app.config().event_delivery_url.clone(),
                identity: crate::transport::gateway_identity::GatewayIdentity::from_config(
                    app.config(),
                ),
                environment_id: app.config().event_delivery_environment_id.clone(),
                generator_management_targets: app
                    .config()
                    .event_generator_management_targets
                    .clone(),
                config_projection,
            }
        };
        let event_delivery_task = tokio::spawn(
            crate::transport::event_delivery_client::run_event_delivery_connector(
                runtime_state.clone(),
                event_delivery_config,
                shutdown_rx.clone(),
            ),
        );
        let external_provider_session_discovery_task = tokio::spawn(
            crate::runtime::external_provider_session_control::run_external_provider_session_discovery_poller(
                Arc::clone(&app),
                runtime_state.clone(),
                shutdown_rx.clone(),
            ),
        );
        let provider_usage_refresh_task = tokio::spawn(
            Arc::clone(runtime_state.provider_usage_refresher()).run(shutdown_rx.clone()),
        );
        let person_asset_sweeper_task = tokio::spawn(
            runtime_state
                .clone()
                .run_person_asset_sweeper(shutdown_rx.clone()),
        );
        let address_book_task = tokio::spawn(
            runtime_state
                .clone()
                .run_address_book_exchange(shutdown_rx.clone()),
        );
        let contact_sync_task =
            tokio::spawn(runtime_state.clone().run_contact_sync(shutdown_rx.clone()));
        let provider_discovery_router = Arc::clone(&router);
        let provider_discovery_shutdown = shutdown_rx.clone();
        let provider_discovery_task = tokio::spawn(async move {
            provider_discovery_router
                .run_provider_discovery(provider_discovery_shutdown)
                .await;
        });
        let provider_update_router = Arc::clone(&router);
        let provider_update_shutdown = shutdown_rx.clone();
        let provider_update_task = tokio::spawn(async move {
            provider_update_router
                .run_provider_update_checks(provider_update_shutdown)
                .await;
        });
        let ready_event_connection_refresh_router = Arc::clone(&router);
        let ready_refresh_shutdown = shutdown_rx.clone();
        let ready_event_connection_refresh_task = tokio::spawn(async move {
            ready_event_connection_refresh_router
                .run_ready_event_connection_refresher(ready_refresh_shutdown)
                .await;
        });
        let event_connection_reconciliation_router = Arc::clone(&router);
        let event_connection_reconciliation_task = tokio::spawn(async move {
            event_connection_reconciliation_router
                .run_event_connection_authorization_reconciler(shutdown_rx.clone())
                .await;
        });
        // Attached external provider transcript observation intentionally does not run.
        // Discovery may list/import external sessions, but provider transcript history
        // must not mutate kernel-owned active prompt state.

        let shutdown = async {
            // A hot reload stops like a planned restart, except that running
            // terminals are handed over; main then replaces the program.
            #[cfg(unix)]
            match stop {
                Some(stop) => {
                    tokio::select! {
                        () = stop => {}
                        () = hot_reload => {}
                    }
                    if crate::hot_reload::handing_over() {
                        crate::shutdown::begin_hot_reload();
                    }
                }
                None => {
                    let stop_signals = stop_signals.unwrap_or_else(StopSignals::register);
                    stop_or_hand_over(stop_signals, hot_reload).await;
                }
            }
            #[cfg(not(unix))]
            match stop {
                Some(stop) => stop.await,
                None => wait_for_shutdown_signal().await,
            }
            crate::shutdown::begin();
            runtime_state.mark_shutting_down();
            runtime_state.begin_shutdown().await;
            let _ = shutdown_tx.send(true);
        };
        let result = match boot_listener {
            Some(boot_listener) => {
                crate::runtime_transport::run_kernel_websocket_server_with_router_on_boot_listener(
                    router,
                    boot_listener,
                    unix_listener,
                    shutdown,
                )
                .await
            }
            None => {
                drop(unix_listener);
                crate::runtime_transport::run_kernel_websocket_server_with_router(router, shutdown)
                    .await
            }
        };

        let _ = shutdown_tx.send(true);
        crate::shutdown::stage("relay connector");
        let _ = relay_task.await;
        crate::shutdown::stage("managed context completion");
        if let Some(task) = empty_context_completion_task {
            let _ = task.await;
        }
        if let Some(task) = startup_probe_task {
            let _ = task.await;
        }
        crate::shutdown::stage("event delivery");
        let _ = event_delivery_task.await;
        crate::shutdown::stage("external provider discovery");
        let _ = external_provider_session_discovery_task.await;
        crate::shutdown::stage("provider usage refresh");
        let _ = provider_usage_refresh_task.await;
        crate::shutdown::stage("person asset sweep");
        let _ = person_asset_sweeper_task.await;
        let _ = address_book_task.await;
        let _ = contact_sync_task.await;
        crate::shutdown::stage("provider account discovery");
        let _ = provider_discovery_task.await;
        crate::shutdown::stage("provider update checks");
        let _ = provider_update_task.await;
        crate::shutdown::stage("event connection reconciliation");
        let _ = event_connection_reconciliation_task.await;
        crate::shutdown::stage("event connection refresh");
        let _ = ready_event_connection_refresh_task.await;
        crate::shutdown::stage("managed activity reporting");
        if let Some(task) = managed_activity_task {
            match task.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => crate::logging::error_with_fields(
                    "managed_kernel.activity",
                    "managed kernel activity reporter stopped",
                    serde_json::json!({ "error": error.to_string() }),
                ),
                Err(error) => crate::logging::error_with_fields(
                    "managed_kernel.activity",
                    "managed kernel activity reporter task failed",
                    serde_json::json!({ "error": error.to_string() }),
                ),
            }
        }
        crate::shutdown::stage("history migration");
        if let Some(task) = history_migration_task {
            let _ = task.await;
        }
        crate::shutdown::stage("remote execution lease reaper");
        if let Some(task) = remote_execution_lease_reaper_task {
            let _ = task.await;
        }
        #[cfg(unix)]
        crate::hot_reload::keep_until_exec(Box::new(app));
        result
    }
}

async fn run_remote_execution_lease_reaper(
    app: Arc<tokio::sync::Mutex<DaemonApp>>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut reconciliation = tokio::time::interval(REMOTE_EXECUTION_LEASE_RECONCILIATION_INTERVAL);
    reconciliation.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        if *shutdown.borrow() {
            return;
        }
        tokio::select! {
            _ = reconciliation.tick() => {
                let now_ms = crate::session::unix_epoch_ms();
                let mut app = app.lock().await;
                let result = RemoteLeaseRuntime::new(&mut app)
                    .reconcile_expired_execution_leases(now_ms);
                match result {
                    Ok(reaped_lease_ids) if !reaped_lease_ids.is_empty() => {
                        crate::logging::info_with_fields(
                            "daemon.remote_execution_lease_reconciliation",
                            "expired remote execution leases reaped",
                            serde_json::json!({ "lease_ids": reaped_lease_ids }),
                        );
                    }
                    Ok(_) => {}
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "daemon.remote_execution_lease_reconciliation",
                            "expired remote execution lease cleanup failed",
                            serde_json::json!({ "error": error.to_string() }),
                        );
                    }
                }
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return;
                }
            }
        }
    }
}

/// Waits for a stop signal or a prepared hot reload, and starts the hot reload's handover. A stop
/// signal is a stop whenever it arrives: also while a prepared reload still answers its requester,
/// and during the handover.
#[cfg(unix)]
async fn stop_or_hand_over(
    mut stop_signals: StopSignals,
    hot_reload: impl std::future::Future<Output = ()>,
) {
    let stop_signal = tokio::select! {
        signal = stop_signals.recv() => Some(signal),
        () = hot_reload => None,
    };
    if !crate::hot_reload::handing_over() {
        return;
    }
    match stop_signal {
        Some(signal) => crate::hot_reload::reload_becomes_stop(signal),
        None => {
            crate::shutdown::begin_hot_reload();
            tokio::spawn(async move {
                let signal = stop_signals.recv().await;
                crate::hot_reload::reload_becomes_stop(signal);
            });
        }
    }
}

/// The stop signals, registered once: a signal that arrives while the kernel already stops for a
/// hot reload is still received.
#[cfg(unix)]
struct StopSignals {
    terminate: Option<tokio::signal::unix::Signal>,
    hangup: Option<tokio::signal::unix::Signal>,
    interrupt: Option<tokio::signal::unix::Signal>,
}

#[cfg(unix)]
impl StopSignals {
    fn register() -> Self {
        use tokio::signal::unix::{signal, SignalKind};
        let register = |kind: SignalKind, name: &str| match signal(kind) {
            Ok(signal) => Some(signal),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.shutdown",
                    format!("failed to register {name} handler"),
                    serde_json::json!({ "error": error.to_string() }),
                );
                None
            }
        };
        Self {
            terminate: register(SignalKind::terminate(), "SIGTERM"),
            hangup: register(SignalKind::hangup(), "SIGHUP"),
            interrupt: register(SignalKind::interrupt(), "SIGINT"),
        }
    }

    /// The name of the next stop signal, logged: a stop always names what asked for it.
    async fn recv(&mut self) -> &'static str {
        let signal = tokio::select! {
            () = wait_for_unix_signal(&mut self.terminate) => "SIGTERM",
            () = wait_for_unix_signal(&mut self.hangup) => "SIGHUP",
            () = wait_for_unix_signal(&mut self.interrupt) => "SIGINT",
        };
        crate::logging::info_with_fields(
            "daemon.shutdown",
            "kernel stop requested",
            serde_json::json!({ "signal": signal }),
        );
        signal
    }
}

#[cfg(unix)]
async fn wait_for_unix_signal(signal: &mut Option<tokio::signal::unix::Signal>) {
    match signal {
        Some(signal) => {
            let _ = signal.recv().await;
        }
        None => std::future::pending().await,
    }
}

#[cfg(not(unix))]
async fn wait_for_shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

async fn run_legacy_workflow_history_migration(
    store: crate::durable_state::DurableKernelStateStore,
    owner_id: String,
    workflow_runs: crate::app::LegacyWorkflowHistoryStore,
    shutdown: tokio::sync::watch::Receiver<bool>,
) {
    const MIGRATION_CHUNK_SIZE: usize = 256;
    let run_count = workflow_runs.len();
    crate::logging::info_with_fields(
        "durable_state.migration",
        "started background workflow history migration",
        serde_json::json!({
            "workflow_run_count": run_count,
            "chunk_size": MIGRATION_CHUNK_SIZE,
        }),
    );
    let mut completed_run_count = 0usize;
    loop {
        if *shutdown.borrow() {
            return;
        }
        let chunk = workflow_runs.next_chunk(MIGRATION_CHUNK_SIZE);
        if chunk.is_empty() {
            break;
        }
        let store = store.clone();
        let owner_id = owner_id.clone();
        let migration_chunk = chunk.clone();
        let completed = chunk.len() == workflow_runs.len();
        let result = tokio::task::spawn_blocking(move || {
            store.migrate_legacy_workflow_history_chunk(&owner_id, &migration_chunk, completed)
        })
        .await;
        match result {
            Ok(Ok(())) => {
                workflow_runs.remove_committed(&chunk);
                completed_run_count += chunk.len();
            }
            Ok(Err(error)) => {
                crate::logging::warn_with_fields(
                    "durable_state.migration",
                    "background workflow history migration failed",
                    serde_json::json!({
                        "error": error.to_string(),
                        "completed_run_count": completed_run_count,
                        "workflow_run_count": run_count,
                    }),
                );
                return;
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "durable_state.migration",
                    "background workflow history migration worker failed",
                    serde_json::json!({"error": error.to_string()}),
                );
                return;
            }
        }
        tokio::task::yield_now().await;
    }
    crate::logging::info_with_fields(
        "durable_state.migration",
        "completed background workflow history migration",
        serde_json::json!({"workflow_run_count": run_count}),
    );
    match tokio::task::spawn_blocking(move || store.reclaim_unused_pages_incrementally(512)).await {
        Ok(Ok(outcome)) => crate::logging::info_with_fields(
            "durable_state.maintenance",
            "completed bounded background incremental reclaim",
            serde_json::json!({
                "supported": outcome.supported,
                "free_pages_before": outcome.free_pages_before,
                "free_pages_after": outcome.free_pages_after,
            }),
        ),
        Ok(Err(error)) => crate::logging::warn_with_fields(
            "durable_state.maintenance",
            "bounded background incremental reclaim failed",
            serde_json::json!({"error": error.to_string()}),
        ),
        Err(error) => crate::logging::warn_with_fields(
            "durable_state.maintenance",
            "bounded background incremental reclaim worker failed",
            serde_json::json!({"error": error.to_string()}),
        ),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A restart request is prepared and answered; its future still waits out the reply grace
    /// when the supervisor's SIGTERM arrives. Run in a child process: the stop signal handlers
    /// it registers stay for the life of the process.
    #[test]
    fn a_stop_signal_while_a_prepared_reload_answers_its_requester_is_a_stop() {
        const CHILD: &str = "CHARIOX_RELOAD_GRACE_STOP_TEST";
        let name = concat!(
            module_path!(),
            "::a_stop_signal_while_a_prepared_reload_answers_its_requester_is_a_stop"
        );
        if std::env::var_os(CHILD).is_some() {
            let _prepared = crate::hot_reload::PreparedForTests::new();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let stop_signals = StopSignals::register();
                let reply_grace = tokio::time::sleep(Duration::from_secs(20));
                tokio::spawn(async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
                });
                stop_or_hand_over(stop_signals, reply_grace).await;
            });
            assert!(
                !crate::hot_reload::handing_over(),
                "the stop signal left the prepared hot reload running"
            );
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name.split_once("::").unwrap().1, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{diagnostic}");
        assert!(
            diagnostic.contains("hot reload became a stop: SIGTERM"),
            "{diagnostic}"
        );
    }

    /// The supervisor can stop a kernel that is still starting. From the moment its lifecycle
    /// runs, before the relay or a client can see it, a stop signal ends it in order. Run in a
    /// child process, which a signal without a handler would kill.
    #[test]
    fn a_stop_signal_while_the_kernel_starts_is_an_orderly_stop() {
        const CHILD: &str = "CHARIOX_START_STOP_TEST";
        let name = concat!(
            module_path!(),
            "::a_stop_signal_while_the_kernel_starts_is_an_orderly_stop"
        );
        if std::env::var_os(CHILD).is_some() {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                listener.set_nonblocking(true).unwrap();
                let listener =
                    crate::runtime_transport::KernelBootListener::from_std_listener(listener)
                        .unwrap();
                app.run_inner(
                    Some(listener),
                    None,
                    None::<std::future::Pending<()>>,
                    |_| unsafe {
                        libc::kill(libc::getpid(), libc::SIGTERM);
                    },
                )
                .await
                .unwrap();
            });
            eprintln!("the kernel stopped in order");
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name.split_once("::").unwrap().1, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "the stop signal ended the starting kernel: {}\n{diagnostic}",
            output.status
        );
        assert!(
            diagnostic.contains("the kernel stopped in order"),
            "{diagnostic}"
        );
    }
}
