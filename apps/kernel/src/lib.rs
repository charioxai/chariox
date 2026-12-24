#![recursion_limit = "256"]
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

pub mod account_profile;
pub mod agent;
pub(crate) mod agent_file_copy;
pub mod agent_move;
mod agent_release_notes;
pub(crate) mod agent_temp;
pub mod app;
pub(crate) mod appearance;
pub mod artifacts;
pub mod attachment;
pub(crate) mod blob_store;
pub(crate) mod blocking_io;
pub mod calls;
pub mod capability;
pub mod config;
pub mod connector;
pub mod credential;
pub(crate) mod debug_trace;
// Device services run on the Linux services a phone's shell uses; elsewhere every area is absent.
// `--cfg chariox_device_unsupported` builds the off-Linux module on Linux, so CI without a Mac
// type-checks it against the shared code that calls into `crate::device`.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
pub mod device;
#[cfg(any(not(target_os = "linux"), chariox_device_unsupported))]
#[path = "device/unsupported.rs"]
pub mod device;
// Device service v1: the device packs a machine declares and the socket clients that reach them.
#[path = "device/interface/mod.rs"]
pub mod device_interface;
pub mod dictation;
pub(crate) mod disk_scan;
pub(crate) mod durable_prompt_state;
pub(crate) mod durable_snapshot;
pub mod durable_state;
#[cfg(test)]
pub(crate) mod env_lock;
pub mod error;
pub(crate) mod event_connection;
pub mod execution_lease;
pub mod extension;
mod extension_package_security;
pub(crate) mod folder_sync;
pub(crate) mod git_observer;
pub(crate) mod git_worktree_placement;
pub mod history;
pub mod history_archive;
#[cfg(unix)]
pub mod hot_reload;
pub mod io;
pub(crate) mod jobs;
pub mod kernel_pid_file;
mod lease_worker_enrollment;
pub mod local;
pub mod logging;
pub(crate) mod machine_files;
pub mod managed_bootstrap;
pub mod managed_context;
pub mod mcp;
pub mod messages;
pub mod open_files;
pub(crate) mod outbound_dial;
pub mod owner_managed_bootstrap;
pub(crate) mod person_assets;
pub(crate) mod person_contacts;
pub mod person_doc;
pub(crate) mod phone_cores;
pub(crate) mod private_directory;
pub(crate) mod process_spawn;
pub mod project_environment;
pub(crate) mod prompt_assembly;
pub mod prompt_notes;
pub mod prompt_transcript;
pub mod provider;
pub mod provider_account_copy;
mod provider_discovery;
pub(crate) mod provider_output_policy;
mod provider_updates;
pub mod provider_vault_login;
pub mod pty;
mod publication_provider_accounts;
pub mod room_exec;
pub mod room_terminal;
pub mod runtime;
pub mod runtime_transport;
pub mod scheduler;
pub mod script;
pub mod secret;
pub(crate) mod secret_redaction;
pub mod session;
pub mod session_history_page;
pub mod shutdown;
pub mod skill;
pub mod slice;
pub mod slice_provider_auth;
pub(crate) mod speech_rest;
pub(crate) mod substitute_admission;
pub mod terminal;
pub mod transport;
pub mod usage_accounting;
pub mod vault_entry_copy;
pub mod voice;
pub mod voice_capabilities;
pub(crate) mod watcher;
pub mod web_bot_auth;
pub mod workflow_code;
pub(crate) mod workflow_node_instructions;
pub(crate) mod workflow_publication_apps;
pub(crate) mod workflow_publication_requirements;
pub(crate) mod workspace_live_sync_ignore;
pub(crate) mod workspace_live_sync_journal;

pub use app::DaemonApp;
pub use config::DaemonConfig;
pub use error::DaemonError;
pub use transport::relay_client::local_browser::local_ui::run_local_ui_ticket_cli;
pub use transport::relay_client::rtc_dial::run_cli_rtc_dial;

/// This kernel's version: the release a release build was stamped with, else the crate's.
pub fn release_version() -> &'static str {
    option_env!("CHARIOX_RELEASE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// Pre-computes this running kernel binary's SHA-256 on a background thread at startup (Row 609).
pub fn init_runtime_process_identity() {
    runtime::kernel_process_identity::warm_executable_sha256_async();
}

#[cfg(test)]
mod lib_tests;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) mod test_temp_dir;

#[cfg(all(feature = "native-display", target_os = "linux"))]
pub use chariox_kernel_display::display_native;

/// `--display-native-codec-probe`: loads the codec in a child of this same kernel (`--display-native-codec-load`) with
/// the browser worker's environment and stops it at its deadline; returns the exit status for the probe's caller.
#[cfg(all(feature = "native-display", target_os = "linux"))]
pub fn probe_native_display_codec_bounded() -> i32 {
    use crate::runtime::browser_controller_process::native_codec::{
        run_native_codec_probe, NATIVE_CODEC_PROBE_DEADLINE,
    };
    use std::io::Write as _;
    let executable = match std::env::current_exe() {
        Ok(executable) => executable,
        Err(error) => {
            eprintln!("MD-DISPLAY: native codec probe could not run: {error}");
            return 1;
        }
    };
    let mut load = std::process::Command::new(executable);
    load.arg("--display-native-codec-load");
    let (status, stdout, stderr) =
        run_native_codec_probe(load, std::env::vars_os(), NATIVE_CODEC_PROBE_DEADLINE);
    let _ = std::io::stdout().write_all(&stdout);
    let _ = std::io::stderr().write_all(&stderr);
    status
}
