#![recursion_limit = "256"]

pub mod calls;
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub mod device;
#[cfg(any(not(target_os = "linux"), chariox_device_unsupported))]
#[path = "device/unsupported.rs"]
pub mod device;
pub mod device_interface;
pub mod voice;

// Lower kernel modules kept at `crate::*` paths inside `chariox-kernel-device`.
pub(crate) use chariox_kernel_base::account_profile;
pub(crate) use chariox_kernel_base::agent;
pub(crate) use chariox_kernel_base::agent_file_copy;
pub(crate) use chariox_kernel_base::agent_move;
pub(crate) use chariox_kernel_base::agent_release_notes;
pub(crate) use chariox_kernel_base::agent_temp;
pub(crate) use chariox_kernel_base::app;
pub(crate) use chariox_kernel_base::appearance;
pub(crate) use chariox_kernel_base::artifacts;
pub(crate) use chariox_kernel_base::attachment;
pub(crate) use chariox_kernel_base::blob_store;
pub(crate) use chariox_kernel_base::blocking_io;
pub(crate) use chariox_kernel_base::boundary_constants;
pub(crate) use chariox_kernel_base::boundary_helpers;
pub(crate) use chariox_kernel_base::boundary_stores;
pub(crate) use chariox_kernel_base::boundary_types;
pub(crate) use chariox_kernel_base::capability;
pub(crate) use chariox_kernel_base::config;
pub(crate) use chariox_kernel_base::connector;
pub(crate) use chariox_kernel_base::credential;
pub(crate) use chariox_kernel_base::debug_trace;
pub(crate) use chariox_kernel_base::device_shared;
pub(crate) use chariox_kernel_base::dictation;
pub(crate) use chariox_kernel_base::disk_scan;
pub(crate) use chariox_kernel_base::durable_prompt_state;
pub(crate) use chariox_kernel_base::durable_snapshot;
pub(crate) use chariox_kernel_base::durable_state;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use chariox_kernel_base::env_lock;
pub(crate) use chariox_kernel_base::error;
pub(crate) use chariox_kernel_base::event_connection;
pub(crate) use chariox_kernel_base::execution_lease;
pub(crate) use chariox_kernel_base::extension;
pub(crate) use chariox_kernel_base::extension_package_security;
pub(crate) use chariox_kernel_base::folder_sync;
pub(crate) use chariox_kernel_base::git_observer;
pub(crate) use chariox_kernel_base::git_worktree_placement;
pub(crate) use chariox_kernel_base::history;
pub(crate) use chariox_kernel_base::history_archive;
#[cfg(unix)]
pub(crate) use chariox_kernel_base::hot_reload;
pub(crate) use chariox_kernel_base::io;
pub(crate) use chariox_kernel_base::jobs;
pub(crate) use chariox_kernel_base::kernel_pid_file;
pub(crate) use chariox_kernel_base::lease_worker_enrollment;
pub(crate) use chariox_kernel_base::local;
pub(crate) use chariox_kernel_base::logging;
pub(crate) use chariox_kernel_base::machine_files;
pub(crate) use chariox_kernel_base::managed_bootstrap;
pub(crate) use chariox_kernel_base::managed_context;
pub(crate) use chariox_kernel_base::mcp;
pub(crate) use chariox_kernel_base::messages;
pub(crate) use chariox_kernel_base::open_files;
pub(crate) use chariox_kernel_base::outbound_dial;
pub(crate) use chariox_kernel_base::person_assets;
pub(crate) use chariox_kernel_base::person_contacts;
pub(crate) use chariox_kernel_base::person_doc;
pub(crate) use chariox_kernel_base::phone_cores;
pub(crate) use chariox_kernel_base::private_directory;
pub(crate) use chariox_kernel_base::process_spawn;
pub(crate) use chariox_kernel_base::project_environment;
pub(crate) use chariox_kernel_base::prompt_assembly;
pub(crate) use chariox_kernel_base::prompt_notes;
pub(crate) use chariox_kernel_base::prompt_transcript;
pub(crate) use chariox_kernel_base::provider;
pub(crate) use chariox_kernel_base::provider_account_copy;
pub(crate) use chariox_kernel_base::provider_discovery;
pub(crate) use chariox_kernel_base::provider_output_policy;
pub(crate) use chariox_kernel_base::provider_updates;
pub(crate) use chariox_kernel_base::provider_vault_login;
pub(crate) use chariox_kernel_base::pty;
pub(crate) use chariox_kernel_base::publication_provider_accounts;
pub(crate) use chariox_kernel_base::room_exec;
pub(crate) use chariox_kernel_base::room_terminal;
pub(crate) use chariox_kernel_base::runtime;
pub(crate) use chariox_kernel_base::scheduler;
pub(crate) use chariox_kernel_base::script;
pub(crate) use chariox_kernel_base::secret;
pub(crate) use chariox_kernel_base::secret_redaction;
pub(crate) use chariox_kernel_base::session;
pub(crate) use chariox_kernel_base::session_history_page;
pub(crate) use chariox_kernel_base::shutdown;
pub(crate) use chariox_kernel_base::skill;
pub(crate) use chariox_kernel_base::slice;
pub(crate) use chariox_kernel_base::slice_provider_auth;
pub(crate) use chariox_kernel_base::speech_rest;
pub(crate) use chariox_kernel_base::substitute_admission;
pub(crate) use chariox_kernel_base::terminal;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use chariox_kernel_base::test_support;
pub(crate) use chariox_kernel_base::test_temp_dir;
pub(crate) use chariox_kernel_base::transport;
pub(crate) use chariox_kernel_base::usage_accounting;
pub(crate) use chariox_kernel_base::vault_entry_copy;
pub(crate) use chariox_kernel_base::voice_capabilities;
pub(crate) use chariox_kernel_base::watcher;
pub(crate) use chariox_kernel_base::web_bot_auth;
pub(crate) use chariox_kernel_base::workflow_code;
pub(crate) use chariox_kernel_base::workflow_node_instructions;
pub(crate) use chariox_kernel_base::workflow_publication_apps;
pub(crate) use chariox_kernel_base::workflow_publication_requirements;
pub(crate) use chariox_kernel_base::workspace_live_sync_ignore;
pub(crate) use chariox_kernel_base::workspace_live_sync_journal;

pub(crate) use chariox_kernel_base::{release_version, DaemonConfig, DaemonError};

/// Concrete device/calls/voice service instances constructed for `DaemonApp`.
pub struct DeviceAppBundle {
    pub calls: std::sync::Arc<calls::CallService>,
    pub device: std::sync::Arc<device::DeviceServices>,
    pub voice: std::sync::Arc<voice::VoiceService>,
}

/// Construct `CallService`, `DeviceServices`, and `VoiceService` with the shared `ReplyListeners`
/// held by `DaemonApp` (no new trait layer; identical construction to pre-split `DaemonApp::bootstrap`).
pub fn build_device_services(
    config: &DaemonConfig,
    dictation: std::sync::Arc<dictation::DictationService>,
    voice_replies: std::sync::Arc<device_shared::voice_replies::ReplyListeners>,
) -> DeviceAppBundle {
    #[cfg(any(test, feature = "test-support"))]
    let use_test_devices =
        chariox_kernel_base::is_test_harness() || config.test_state_root.is_some();
    #[cfg(not(any(test, feature = "test-support")))]
    let use_test_devices = false;

    let calls = if use_test_devices {
        #[cfg(any(test, feature = "test-support"))]
        {
            let _ = &dictation;
            calls::CallService::with_test_modem(config.private_runtime_state_root().join("calls"))
        }
        #[cfg(not(any(test, feature = "test-support")))]
        unreachable!()
    } else {
        calls::CallService::for_machine(
            config.private_runtime_state_root().join("calls"),
            config.user_config.credential_vault.clone(),
            dictation,
            &device_interface::DeviceRegistry::of_this_machine(),
        )
    };
    let device = std::sync::Arc::new(device::DeviceServices::new(if use_test_devices {
        #[cfg(any(test, feature = "test-support"))]
        {
            device::DeviceEnvironment::without_buses(&config.private_runtime_state_root())
        }
        #[cfg(not(any(test, feature = "test-support")))]
        unreachable!()
    } else {
        device::DeviceEnvironment::of_this_machine(
            config.private_runtime_state_root().join("device"),
        )
    }));
    let voice = voice::VoiceService::with_replies(
        config.private_runtime_state_root().join("voice"),
        voice_replies,
    );
    DeviceAppBundle {
        calls,
        device,
        voice,
    }
}

#[cfg(test)]
mod device_test_bootstrap {
    extern "C" fn register_device_test_upper_app_bootstrap() {
        chariox_kernel_base::mark_running_in_test_harness();
        chariox_kernel_base::app::upper_services::register_noop_upper_app_bootstrap_for_test();
    }

    #[cfg(target_os = "linux")]
    #[used]
    #[link_section = ".init_array"]
    static REGISTER_DEVICE_TEST_UPPER_APP_BOOTSTRAP: extern "C" fn() =
        register_device_test_upper_app_bootstrap;

    #[cfg(target_os = "macos")]
    #[used]
    #[link_section = "__DATA,__mod_init_func"]
    static REGISTER_DEVICE_TEST_UPPER_APP_BOOTSTRAP: extern "C" fn() =
        register_device_test_upper_app_bootstrap;

    #[cfg(target_os = "windows")]
    #[used]
    #[link_section = ".CRT$XCU"]
    static REGISTER_DEVICE_TEST_UPPER_APP_BOOTSTRAP: extern "C" fn() =
        register_device_test_upper_app_bootstrap;
}
