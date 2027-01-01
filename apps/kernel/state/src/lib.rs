#![recursion_limit = "512"]
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

pub use chariox_kernel_base::account_profile;
pub use chariox_kernel_base::agent;
pub use chariox_kernel_base::agent_file_copy;
pub use chariox_kernel_base::agent_move;
pub use chariox_kernel_base::agent_release_notes;
pub use chariox_kernel_base::agent_temp;
pub use chariox_kernel_base::app;
pub use chariox_kernel_base::appearance;
pub use chariox_kernel_base::artifacts;
pub use chariox_kernel_base::attachment;
pub use chariox_kernel_base::blob_store;
pub use chariox_kernel_base::blocking_io;
pub use chariox_kernel_base::boundary_constants;
pub use chariox_kernel_base::boundary_helpers;
pub use chariox_kernel_base::boundary_stores;
pub use chariox_kernel_base::boundary_types;
pub use chariox_kernel_base::capability;
pub use chariox_kernel_base::config;
pub use chariox_kernel_base::connector;
pub use chariox_kernel_base::credential;
pub use chariox_kernel_base::debug_trace;
pub use chariox_kernel_base::device_shared;
pub use chariox_kernel_base::dictation;
pub use chariox_kernel_base::disk_scan;
pub use chariox_kernel_base::durable_prompt_state;
pub use chariox_kernel_base::durable_snapshot;
#[cfg(any(test, feature = "test-support"))]
pub use chariox_kernel_base::env_lock;
pub use chariox_kernel_base::error;
pub use chariox_kernel_base::event_connection;
pub use chariox_kernel_base::execution_lease;
pub use chariox_kernel_base::extension;
pub use chariox_kernel_base::extension_package_security;
pub use chariox_kernel_base::folder_sync;
pub use chariox_kernel_base::git_observer;
pub use chariox_kernel_base::git_worktree_placement;
pub use chariox_kernel_base::history;
pub use chariox_kernel_base::history_archive;
#[cfg(unix)]
pub use chariox_kernel_base::hot_reload;
pub use chariox_kernel_base::io;
pub use chariox_kernel_base::jobs;
pub use chariox_kernel_base::kernel_pid_file;
pub use chariox_kernel_base::lease_worker_enrollment;
pub use chariox_kernel_base::local;
pub use chariox_kernel_base::logging;
pub use chariox_kernel_base::machine_files;
pub use chariox_kernel_base::managed_bootstrap;
pub use chariox_kernel_base::managed_context;
pub use chariox_kernel_base::mcp;
pub use chariox_kernel_base::messages;
pub use chariox_kernel_base::open_files;
pub use chariox_kernel_base::outbound_dial;
pub use chariox_kernel_base::person_assets;
pub use chariox_kernel_base::person_contacts;
pub use chariox_kernel_base::person_doc;
pub use chariox_kernel_base::phone_cores;
pub use chariox_kernel_base::phone_number;
pub use chariox_kernel_base::private_directory;
pub use chariox_kernel_base::process_spawn;
pub use chariox_kernel_base::project_environment;
pub use chariox_kernel_base::prompt_assembly;
pub use chariox_kernel_base::prompt_attachment_storage;
pub use chariox_kernel_base::prompt_notes;
pub use chariox_kernel_base::prompt_transcript;
pub use chariox_kernel_base::provider;
pub use chariox_kernel_base::provider_account_copy;
pub use chariox_kernel_base::provider_discovery;
pub use chariox_kernel_base::provider_output_policy;
pub use chariox_kernel_base::provider_updates;
pub use chariox_kernel_base::provider_vault_login;
pub use chariox_kernel_base::pty;
pub use chariox_kernel_base::publication_provider_accounts;
pub use chariox_kernel_base::release_version;
pub use chariox_kernel_base::room_terminal;
pub use chariox_kernel_base::scheduler;
pub use chariox_kernel_base::script;
pub use chariox_kernel_base::secret;
pub use chariox_kernel_base::secret_redaction;
pub use chariox_kernel_base::session;
pub use chariox_kernel_base::session_history_page;
pub use chariox_kernel_base::shutdown;
pub use chariox_kernel_base::skill;
pub use chariox_kernel_base::slice;
pub use chariox_kernel_base::slice_provider_auth;
pub use chariox_kernel_base::speech_rest;
pub use chariox_kernel_base::substitute_admission;
pub use chariox_kernel_base::terminal;
pub use chariox_kernel_base::test_temp_dir;
pub use chariox_kernel_base::transport;
pub use chariox_kernel_base::usage_accounting;
pub use chariox_kernel_base::vault_entry_copy;
pub use chariox_kernel_base::voice_capabilities;
pub use chariox_kernel_base::watcher;
pub use chariox_kernel_base::web_bot_auth;
pub use chariox_kernel_base::workflow_code;
pub use chariox_kernel_base::workflow_node_instructions;
pub use chariox_kernel_base::workflow_publication_apps;
pub use chariox_kernel_base::workflow_publication_requirements;
pub use chariox_kernel_base::workspace_live_sync_ignore;
pub use chariox_kernel_base::workspace_live_sync_journal;
pub use chariox_kernel_base::{DaemonApp, DaemonConfig, DaemonError};
pub use chariox_kernel_device::calls;
pub use chariox_kernel_device::device;
pub use chariox_kernel_device::device_interface;
pub use chariox_kernel_device::voice;

pub mod durable_state {
    pub use chariox_kernel_base::durable_state::*;
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub mod app_http;
    pub mod app_snapshot_restore;
}

pub mod room_exec {
    pub use chariox_kernel_base::room_exec::*;
    pub mod gateway_placement;
    pub mod place_command;
    pub use place_command::{destinations, offer_placement, run_on_kernel, Placement};
}

pub mod runtime_transport {
    pub mod command_cache;
}

pub mod runtime;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use chariox_kernel_base::test_support::*;
}

#[cfg(all(feature = "native-display", target_os = "linux"))]
pub use chariox_kernel_display::display_native;

#[cfg(test)]
fn state_test_app_bootstrap(
    config: &DaemonConfig,
    durable_state: &durable_state::DurableKernelStateStore,
    config_projection: &runtime::projection::DaemonConfigProjectionStore,
    dictation: &std::sync::Arc<dictation::DictationService>,
    voice_replies: &std::sync::Arc<device_shared::voice_replies::ReplyListeners>,
) -> Result<chariox_kernel_base::app::upper_services::UpperAppBundle, DaemonError> {
    use std::sync::Arc;
    let device_bundle = chariox_kernel_device::build_device_services(
        config,
        Arc::clone(dictation),
        Arc::clone(voice_replies),
    );
    type CallAgentFlags = Arc<dyn Fn(&str, &str) -> (bool, bool) + Send + Sync>;
    let calls_for_flags = Arc::clone(&device_bundle.calls);
    let call_agent_flags: CallAgentFlags = Arc::new(move |session_id, agent_id| {
        (
            calls_for_flags
                .active_agent_call_of(session_id, agent_id)
                .is_some(),
            calls_for_flags
                .agent_call_of(session_id, agent_id)
                .is_some(),
        )
    });
    let kernel_browser_host = {
        let host = runtime::kernel_browser_host::KernelBrowserHost::for_database(
            config.private_runtime_state_root(),
            &config.durable_state_path(),
            config.user_config.browser.h264,
        )
        .map_err(|_| DaemonError::InvalidConfig {
            field: "durable_state_path",
            message: "must be an absolute file path for private App storage",
        })?;
        let _ = host.sync_cloud_owner(config.owner_user_id());
        host
    };
    let app_control = runtime::app_control::AppControlService::with_vault_config(
        durable_state.clone(),
        config.user_config.credential_vault.clone(),
        config.daemon_id.clone(),
    );
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    app_control
        .lifecycle()
        .attach_event_config(config_projection.clone());
    Ok(chariox_kernel_base::app::upper_services::UpperAppBundle {
        relay_peer_port: Arc::new(chariox_kernel_base::transport::relay_ports::NoopRelayPeerPort),
        relay_peer_client_port: Arc::new(
            chariox_kernel_base::transport::relay_ports::NoopRelayPeerClientPort,
        ),
        app_control: Arc::new(app_control),
        kernel_browser_host: Arc::new(kernel_browser_host),
        pending_agent_context_handoffs: Arc::new(
            runtime::state::PendingAgentContextHandoffStore::default(),
        ),
        calls_service: device_bundle.calls,
        call_agent_flags,
        device_services: device_bundle.device,
        voice_service: device_bundle.voice,
        restore_workflow_publication_tunnels: Box::new(|_, _| Ok(0)),
    })
}

#[cfg(test)]
extern "C" fn register_state_test_app_bootstrap_hook() {
    chariox_kernel_base::mark_running_in_test_harness();
    chariox_kernel_base::app::upper_services::register_upper_app_bootstrap(
        state_test_app_bootstrap,
    );
}

#[cfg(all(test, target_os = "linux"))]
#[used]
#[link_section = ".init_array"]
static STATE_TEST_APP_BOOTSTRAP_INIT: extern "C" fn() = register_state_test_app_bootstrap_hook;

#[cfg(all(test, target_os = "macos"))]
#[used]
#[link_section = "__DATA,__mod_init_func"]
static STATE_TEST_APP_BOOTSTRAP_INIT: extern "C" fn() = register_state_test_app_bootstrap_hook;

#[cfg(all(test, target_os = "windows"))]
#[used]
#[link_section = ".CRT$XCU"]
static STATE_TEST_APP_BOOTSTRAP_INIT: extern "C" fn() = register_state_test_app_bootstrap_hook;
