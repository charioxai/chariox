use std::path::PathBuf;

use super::CommandRouter;
use crate::error::DaemonError;
use crate::local::{RelayStatus, RemoteMachineInventory};
use crate::provider::OpenCodeProviderCatalog;
use crate::runtime::projection::{SessionSnapshotProjection, TransportHealthStore};
use crate::slice::SliceRecord;

impl CommandRouter {
    pub(crate) fn runtime_state(&self) -> crate::runtime::state::KernelRuntimeState {
        self.runtime_state.clone()
    }

    #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
    pub(crate) fn device_events_state(&self) -> crate::runtime::state::KernelRuntimeState {
        let mut state = self.runtime_state();
        state.talk_sessions = Some(std::sync::Arc::new(self.session_runtime.clone()));
        state
    }

    /// Every durable state event appended from now on.
    pub(crate) fn subscribe_durable_state_events(
        &self,
    ) -> tokio::sync::broadcast::Receiver<crate::durable_state::DurableStateEvent> {
        self.runtime_state
            .durable_state_store()
            .subscribe_appended_events()
    }

    pub(crate) fn local_daemon_id(&self) -> String {
        self.config_projection.snapshot().daemon_id
    }

    pub(crate) fn user_agents_config(&self) -> crate::config::UserAgentsConfig {
        self.config_projection.snapshot().user_config.agents
    }

    pub(crate) fn kernel_websocket_bind_address(&self) -> (String, u16) {
        let config = self.config_projection.snapshot();
        (config.kernel_websocket_host, config.kernel_websocket_port)
    }

    pub(crate) fn kernel_websocket_connection_config(&self) -> (usize, u64) {
        let config = self.config_projection.snapshot();
        (
            config.kernel_websocket_queue_capacity,
            config.kernel_websocket_write_delay_ms,
        )
    }

    pub(crate) fn kernel_event_counter_path(&self) -> PathBuf {
        self.config_projection
            .snapshot()
            .kernel_event_counter_path()
    }

    pub(crate) fn relay_event_counter_path(&self) -> PathBuf {
        self.config_projection
            .snapshot()
            .kernel_relay_event_counter_path()
    }

    pub(crate) fn transport_health_store(&self) -> TransportHealthStore {
        self.transport_health.clone()
    }

    pub(crate) fn durable_snapshot_scheduler(
        &self,
    ) -> Option<crate::durable_snapshot::DurableSnapshotScheduler> {
        self.runtime_state.durable_snapshot_scheduler()
    }

    pub(crate) async fn pump_transport_runtime(&self) {
        self.runtime_state.pump_transport_runtime().await;
    }

    pub(crate) async fn record_terminal_attachment_heartbeat(
        &self,
        session_id: &str,
        attachment_id: &str,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        self.runtime_state
            .record_terminal_attachment_heartbeat(session_id, attachment_id, now_ms)
            .await
    }

    pub(crate) async fn renew_terminal_attachment_lease(
        &self,
        session_id: &str,
        attachment_id: &str,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        self.runtime_state
            .renew_terminal_attachment_lease(session_id, attachment_id, now_ms)
            .await
    }

    pub(crate) async fn detach_terminal_attachment(
        &self,
        attachment_id: &str,
    ) -> Result<crate::attachment::RuntimeAttachment, DaemonError> {
        self.runtime_state.detach(attachment_id).await
    }

    pub(crate) fn terminal_session_change_sequence(&self, session_id: &str) -> u64 {
        self.runtime_state
            .terminal_session_change_sequence(session_id)
    }

    pub(crate) fn terminal_attachment_change_sequence(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> u64 {
        self.runtime_state
            .terminal_attachment_change_sequence(session_id, attachment_id)
    }

    pub(crate) async fn wait_for_terminal_session_change_after(
        &self,
        session_id: &str,
        sequence: u64,
    ) {
        self.runtime_state
            .wait_for_terminal_session_change_after(session_id, sequence)
            .await;
    }

    pub(crate) async fn wait_for_terminal_attachment_change_after(
        &self,
        session_id: &str,
        attachment_id: &str,
        sequence: u64,
    ) {
        self.runtime_state
            .wait_for_terminal_attachment_change_after(session_id, attachment_id, sequence)
            .await;
    }

    pub(crate) fn room_list_change_sequence(&self) -> u64 {
        self.runtime_state.room_list_change_sequence()
    }

    pub(crate) async fn wait_for_room_list_change_after(&self, sequence: u64) {
        self.runtime_state
            .wait_for_room_list_change_after(sequence)
            .await;
    }

    pub(crate) fn session_projection_change_sequence(&self) -> u64 {
        self.runtime_state.session_projection_change_sequence()
    }

    pub(crate) fn session_projection_session_change_sequence(&self, session_id: &str) -> u64 {
        self.runtime_state
            .session_projection_session_change_sequence(session_id)
    }

    pub(crate) fn person_inbox_change_sequence(&self) -> u64 {
        self.runtime_state.person_inbox_change_sequence()
    }

    pub(crate) async fn wait_for_person_inbox_change_after(&self, sequence: u64) {
        self.runtime_state
            .wait_for_person_inbox_change_after(sequence)
            .await;
    }

    pub(crate) fn person_doc_change_sequence(&self) -> u64 {
        self.runtime_state.person_doc_change_sequence()
    }

    pub(crate) fn person_doc_preview(&self) -> Option<crate::appearance::Preview> {
        self.runtime_state.person_doc_preview()
    }

    pub(crate) async fn wait_for_person_doc_change_after(&self, sequence: u64) {
        self.runtime_state
            .wait_for_person_doc_change_after(sequence)
            .await;
    }

    pub(crate) async fn wait_for_session_projection_change_after(&self, sequence: u64) {
        self.runtime_state
            .wait_for_session_projection_change_after(sequence)
            .await;
    }

    pub(crate) async fn wait_for_session_projection_session_change_after(
        &self,
        session_id: &str,
        sequence: u64,
    ) {
        self.runtime_state
            .wait_for_session_projection_session_change_after(session_id, sequence)
            .await;
    }

    /// Protocol 403: the passkey prompts pending for `user_id`.
    pub(crate) fn passkey_prompts_for(&self, user_id: &str) -> Vec<crate::local::PasskeyPrompt> {
        self.runtime_state.passkey_prompts_for(user_id)
    }

    pub(crate) fn passkey_prompt_closure_reason(
        &self,
        prompt: &crate::local::PasskeyPrompt,
    ) -> crate::local::PasskeyPromptClosureReason {
        self.runtime_state.passkey_prompt_closure_reason(prompt)
    }

    pub(crate) fn passkey_prompt_change_sequence(&self) -> u64 {
        self.runtime_state.passkey_prompt_change_sequence()
    }

    pub(crate) async fn wait_for_passkey_prompt_change_after(&self, sequence: u64) {
        self.runtime_state
            .wait_for_passkey_prompt_change_after(sequence)
            .await;
    }

    pub(crate) fn workflow_design_change_sequence(&self) -> u64 {
        self.runtime_state.workflow_design_change_sequence()
    }

    pub(crate) async fn wait_for_workflow_design_change_after(&self, sequence: u64) {
        self.runtime_state
            .wait_for_workflow_design_change_after(sequence)
            .await;
    }

    pub(crate) fn transport_runtime_pump_change_sequence(&self) -> u64 {
        self.runtime_state.transport_runtime_pump_change_sequence()
    }

    pub(crate) async fn wait_for_transport_runtime_pump_change_after(&self, sequence: u64) {
        self.runtime_state
            .wait_for_transport_runtime_pump_change_after(sequence)
            .await;
    }

    pub(crate) async fn wait_for_started_app_refreshes(&self) {
        self.runtime_state.wait_for_started_app_refreshes().await;
    }

    pub(crate) fn pty_output_change_sequence(&self) -> u64 {
        self.runtime_state.pty_output_change_sequence()
    }

    pub(crate) async fn wait_for_pty_output_change_after(&self, sequence: u64) {
        self.runtime_state
            .wait_for_pty_output_change_after(sequence)
            .await;
    }

    pub(crate) fn transport_runtime_pump_interval_ms(
        &self,
        active_interval_ms: u64,
        idle_interval_ms: u64,
        now_ms: u64,
    ) -> u64 {
        self.runtime_state.transport_runtime_pump_interval_ms(
            active_interval_ms,
            idle_interval_ms,
            now_ms,
        )
    }

    pub(crate) async fn shutdown_cleanup(&self) -> Result<(), DaemonError> {
        self.runtime_state.shutdown_cleanup().await
    }

    /// Changes as soon as the kernel connects to or loses its relay.
    pub(crate) async fn relay_connection_changes(&self) -> tokio::sync::watch::Receiver<bool> {
        self.relay_state.read().await.connection_changes()
    }

    pub(crate) async fn transport_relay_status_snapshot(&self) -> RelayStatus {
        crate::runtime::remote_relay_inventory::projected_relay_status(
            self.relay_state.clone(),
            self.config_projection.clone(),
            self.runtime_state.control_capabilities(),
        )
        .await
    }

    pub(crate) fn kernel_identity(
        &self,
        relay: &RelayStatus,
    ) -> crate::runtime_transport::machine_kernel_presence::KernelIdentity {
        crate::runtime_transport::machine_kernel_presence::KernelIdentity::new(
            &self.config_projection.snapshot(),
            relay,
            self.session_projection.list_shared().as_deref(),
        )
    }

    pub(crate) fn relay_owner_directory_allowed(
        &self,
        caller: &crate::runtime::command::KernelCaller,
    ) -> bool {
        let config = self.config_projection.snapshot();
        !crate::runtime::cloud_relay_control::cloud_relay_transport_selected(&config)
            || crate::runtime::cloud_relay_authorization::cloud_relay_caller_owner(&config, caller)
    }

    pub(crate) fn relay_remote_machines_snapshot(
        &self,
        caller: &crate::runtime::command::KernelCaller,
    ) -> RemoteMachineInventory {
        if self.relay_owner_directory_allowed(caller) {
            self.transport_remote_machines_snapshot()
        } else {
            RemoteMachineInventory::default()
        }
    }

    pub(crate) fn transport_remote_machines_snapshot(&self) -> RemoteMachineInventory {
        self.remote_relay_inventory_projection.inventory()
    }

    /// Where the kernel reports a presence change about itself without waiting for the runtime.
    pub(crate) fn kernel_presence_feed(
        &self,
    ) -> crate::runtime::kernel_presence::KernelPresenceFeed {
        self.remote_relay_inventory_projection
            .kernel_presence_feed()
    }

    /// A local client follows the machine list for as long as it holds the watch.
    pub(crate) fn watch_remote_machines(&self) -> crate::runtime::projection::RemoteInventoryWatch {
        self.remote_relay_inventory_projection.watch()
    }

    /// Whether a local client follows the machine list now.
    pub(crate) fn remote_machines_watched(&self) -> bool {
        self.remote_relay_inventory_projection.watched()
    }

    pub(crate) fn kernel_resource_changes(
        &self,
    ) -> &crate::transport::kernel_resource_feed::KernelResourceChanges {
        &self.kernel_resource_changes
    }

    pub(crate) fn client_catalog_change_sequence(&self) -> u64 {
        self.provider_catalog_projection.change_sequence()
    }

    pub(crate) async fn wait_for_client_catalog_change_after(&self, sequence: u64) {
        self.provider_catalog_projection
            .wait_for_change_after(sequence)
            .await;
    }

    pub(crate) fn transport_provider_catalog_snapshot(&self) -> Option<OpenCodeProviderCatalog> {
        self.provider_catalog_projection.cached()
    }

    pub(crate) fn transport_slices_snapshot(&self) -> Vec<SliceRecord> {
        self.runtime_state.list_slices()
    }

    pub(crate) fn retain_remembered_remote_machines(&self) -> Result<(), DaemonError> {
        crate::transport::relay_client::retain_remembered_machines(
            &self.config_projection.snapshot().host_machine_id,
            &self.remote_relay_inventory_projection,
        )
    }

    /// Row 682: this kernel's relay link is up; the list passes from now on ask over it.
    pub(crate) fn remote_relay_inventory_link_up(&self) {
        self.remote_relay_inventory_projection.relay_link_up();
        self.runtime_state.ask_everyone_for_contacts();
    }

    pub(crate) async fn refresh_remote_relay_inventory_projection(
        &self,
    ) -> Result<(), DaemonError> {
        let (_, previous) = self.remote_relay_inventory_projection.snapshot();
        crate::transport::relay_client::refresh_remote_inventory_projection(
            self.config_projection.clone(),
            self.remote_relay_inventory_projection.clone(),
            Some(std::sync::Arc::clone(&self.relay_state)),
        )
        .await?;
        let (_, workers) = self.remote_relay_inventory_projection.snapshot();
        if previous
            .iter()
            .map(|p| (&p.kernel_id, &p.public_key))
            .collect::<std::collections::BTreeMap<_, _>>()
            != workers
                .iter()
                .map(|p| (&p.kernel_id, &p.public_key))
                .collect::<std::collections::BTreeMap<_, _>>()
        {
            let config = self.config_projection.snapshot();
            if let Some(profile) =
                crate::runtime::cloud_relay_control::active_cloud_profile(&config)
            {
                self.runtime_state
                    .refresh_notification_sources_from_inventory(&profile.user_id, true)
                    .await?;
            }
        }
        let authenticated_workers = {
            let relay_state = self.relay_state.read().await;
            workers
                .into_iter()
                .filter(|worker| worker_presence_is_authenticated(&relay_state, worker))
                .collect::<Vec<_>>()
        };
        for worker in authenticated_workers {
            self.runtime_state
                .reconcile_authenticated_slice_worker_presence(&worker)?;
        }
        Ok(())
    }

    pub(crate) fn session_snapshot_projection_for_attachment(
        &self,
        session_id: &str,
        attachment_id: &str,
        last_event_id: u64,
    ) -> Result<SessionSnapshotProjection, DaemonError> {
        self.runtime_state
            .session_snapshot_projection_for_attachment(session_id, attachment_id, last_event_id)
    }
}

fn worker_presence_is_authenticated(
    relay_state: &crate::transport::relay_client::RelayClientState,
    worker: &chariox_relay::protocol::RelayKernelPresence,
) -> bool {
    relay_state
        .pinned_peer_public_key(&worker.kernel_id)
        .as_deref()
        == Some(worker.public_key.as_str())
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use super::worker_presence_is_authenticated;
    use crate::runtime::command::KernelCaller;
    use std::sync::Arc;

    // MP-08 / MP-10 / MP-11: a private relay vouches for its own callers; only the
    // selected Cloud relay restricts the machine directory to the Cloud owner.
    #[tokio::test]
    async fn retained_cloud_profile_restricts_the_directory_only_on_the_cloud_relay() {
        let root = crate::test_support::TestWorktree::new("private-relay-directory");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.user_config.state.path =
            Some(root.path().join("kernel/state.db").display().to_string());
        config.relay_url = Some("ws://operator-relay:49100".into());
        config.relay_token = Some("synthetic-private-transport".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            relay_url: "wss://cloud-relay".into(),
            user_id: "cloud-owner".into(),
            realm_id: "cloud-realm".into(),
            ..Default::default()
        });
        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let projection = app.config_projection_store();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        let mut caller = KernelCaller::for_relay_request(None);
        caller.user_id = Some("private-peer".into());
        assert!(router.relay_owner_directory_allowed(&caller));

        let mut hosted = config;
        hosted.relay_url = Some("wss://cloud-relay".into());
        projection.update(hosted);
        assert!(!router.relay_owner_directory_allowed(&caller));
        caller.user_id = Some("cloud-owner".into());
        caller.realm_id = Some("cloud-realm".into());
        assert!(router.relay_owner_directory_allowed(&caller));
    }

    #[test]
    fn slice_health_reconciliation_requires_pinned_worker_presence() {
        let mut relay_state = crate::transport::relay_client::RelayClientState::default();
        relay_state.pin_peer_public_key("worker-1", "authenticated-key");
        let mut worker = chariox_relay::protocol::RelayKernelPresence {
            kernel_id: "worker-1".to_string(),
            machine_id: "slice:slice-1".to_string(),
            machine_alias: None,
            relay_alias: None,
            kernel_alias: None,
            available_providers: vec!["codex".to_string()],
            provider_accounts: Vec::new(),
            capabilities: Vec::new(),
            accepting_remote_leases: true,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: "unauthenticated-key".to_string(),
            local_protocol: None,
            kernel_started_at_ms: None,
        };

        assert!(!worker_presence_is_authenticated(&relay_state, &worker));
        worker.public_key = "authenticated-key".to_string();
        assert!(worker_presence_is_authenticated(&relay_state, &worker));
    }
}
