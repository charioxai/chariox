#![recursion_limit = "256"]
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(not(test))]
pub use chariox_kernel_base::account_profile;
#[cfg(test)]
pub mod account_profile {
    pub use chariox_kernel_base::account_profile::*;
    pub mod account_copy {
        pub use chariox_kernel_base::account_profile::account_copy::*;
        #[cfg(feature = "test-group-surface")]
        mod tests;
    }
}
pub use chariox_kernel_base::agent;
#[cfg(test)]
pub(crate) use chariox_kernel_base::agent_file_copy;
pub use chariox_kernel_base::agent_move;
pub(crate) use chariox_kernel_base::agent_release_notes;
pub(crate) use chariox_kernel_base::agent_temp;
pub mod app;
pub(crate) use chariox_kernel_base::appearance;
pub use chariox_kernel_base::artifacts;
pub use chariox_kernel_base::attachment;
#[cfg(not(test))]
pub use chariox_kernel_device::calls;
#[cfg(test)]
pub mod calls {
    pub use chariox_kernel_device::calls::*;
    #[cfg(feature = "test-group-surface")]
    pub mod owner_voice_tests;
}
pub use chariox_kernel_base::capability;
pub use chariox_kernel_base::config;
pub use chariox_kernel_base::connector;
pub use chariox_kernel_base::credential;
pub(crate) use chariox_kernel_base::debug_trace;
// Device services run on the Linux services a phone's shell uses; elsewhere every area is absent.
// `--cfg chariox_device_unsupported` builds the off-Linux module on Linux, so CI without a Mac
// type-checks it against the shared code that calls into `crate::device`.
#[cfg(not(test))]
pub use chariox_kernel_device::device;
#[cfg(test)]
pub mod device {
    pub use chariox_kernel_device::device::*;
    #[cfg(all(
        feature = "test-group-surface",
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    mod address_book_tests;
    #[cfg(all(
        feature = "test-group-surface",
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    mod lock_tests;
}

// Device service v1: the device packs a machine declares and the socket clients that reach them.
#[cfg(not(test))]
pub use chariox_kernel_base::dictation;
pub use chariox_kernel_device::device_interface;
#[cfg(test)]
pub mod dictation {
    pub use chariox_kernel_base::dictation::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
    pub mod models {
        pub use chariox_kernel_base::dictation::models::*;
        #[cfg(feature = "test-group-surface")]
        #[cfg(target_os = "linux")]
        mod tests;
    }
}
#[cfg(test)]
pub(crate) use chariox_kernel_base::durable_prompt_state;
pub(crate) use chariox_kernel_base::durable_snapshot;
pub mod durable_state;
#[cfg(test)]
pub(crate) use chariox_kernel_base::env_lock;
pub use chariox_kernel_base::error;
pub(crate) use chariox_kernel_base::event_connection;
pub use chariox_kernel_base::execution_lease;
pub use chariox_kernel_base::extension;
pub(crate) use chariox_kernel_base::git_observer;
#[cfg(test)]
pub(crate) use chariox_kernel_base::git_worktree_placement;
pub use chariox_kernel_base::history;
pub use chariox_kernel_base::history_archive;
#[cfg(unix)]
pub use chariox_kernel_base::hot_reload;
pub use chariox_kernel_base::io;
#[cfg(test)]
pub(crate) use chariox_kernel_base::jobs;
pub use chariox_kernel_base::kernel_pid_file;
pub(crate) use chariox_kernel_base::lease_worker_enrollment;
pub mod local;
pub use chariox_kernel_base::logging;
pub(crate) use chariox_kernel_base::machine_files;
pub mod managed_bootstrap;
pub mod managed_context;
pub use chariox_kernel_base::mcp;
pub use chariox_kernel_base::messages;
pub use chariox_kernel_base::open_files;
pub(crate) use chariox_kernel_base::outbound_dial;
pub mod owner_managed_bootstrap;
pub(crate) use chariox_kernel_base::person_assets;
pub(crate) use chariox_kernel_base::person_contacts;
pub use chariox_kernel_base::person_doc;
pub(crate) use chariox_kernel_base::private_directory;
pub(crate) use chariox_kernel_base::process_spawn;
pub use chariox_kernel_base::project_environment;
#[cfg(test)]
pub(crate) use chariox_kernel_base::prompt_assembly;
pub use chariox_kernel_base::prompt_notes;
pub use chariox_kernel_base::prompt_transcript;
#[cfg(not(test))]
pub use chariox_kernel_base::provider;
#[cfg(test)]
pub mod provider {
    pub use chariox_kernel_base::provider::*;
    pub mod antigravity_runtime {
        pub use chariox_kernel_base::provider::antigravity_runtime::*;
        pub mod events {
            pub use chariox_kernel_base::provider::antigravity_runtime::events::*;
            #[cfg(feature = "test-group-surface")]
            mod tests;
        }
    }
    pub mod claude_runtime {
        pub use chariox_kernel_base::provider::claude_runtime::*;
        #[cfg(feature = "test-group-surface")]
        #[cfg(unix)]
        #[path = "tests/handover_hooks.rs"]
        mod handover_hooks;
    }
    pub mod codex_runtime {
        pub use chariox_kernel_base::provider::codex_runtime::*;
        pub mod prompt {
            pub use chariox_kernel_base::provider::codex_runtime::prompt::*;
            #[cfg(feature = "test-group-surface")]
            mod cancellation_tests;
        }
    }
    pub mod run_actor {
        pub use chariox_kernel_base::provider::run_actor::*;
        pub mod runtime_slots {
            pub use chariox_kernel_base::provider::run_actor::runtime_slots::*;
            #[cfg(feature = "test-group-surface")]
            mod process_identity_tests;
        }
    }
}
pub use chariox_kernel_base::provider_account_copy;
pub(crate) use chariox_kernel_base::provider_discovery;
#[cfg(test)]
pub(crate) use chariox_kernel_base::provider_output_policy;
pub(crate) use chariox_kernel_base::provider_updates;
pub use chariox_kernel_base::provider_vault_login;
pub use chariox_kernel_base::pty;
pub mod room_exec;
pub use chariox_kernel_base::room_terminal;
pub mod runtime;
pub mod runtime_transport;
#[cfg(not(test))]
pub use chariox_kernel_base::scheduler;
#[cfg(test)]
pub mod scheduler {
    pub use chariox_kernel_base::scheduler::*;
    pub mod runtime {
        pub use chariox_kernel_base::scheduler::runtime::*;
        pub mod prompt_dispatch {
            pub use chariox_kernel_base::scheduler::runtime::prompt_dispatch::*;
            #[cfg(feature = "test-group-surface")]
            mod credential_tests;
        }
    }
}
pub use chariox_kernel_base::script;
#[cfg(not(test))]
pub use chariox_kernel_base::secret;
#[cfg(test)]
pub mod secret {
    pub use chariox_kernel_base::secret::*;
    #[cfg(feature = "test-group-surface")]
    mod tests;
}
pub(crate) use chariox_kernel_base::secret_redaction;
pub use chariox_kernel_base::session;
pub use chariox_kernel_base::session_history_page;
pub use chariox_kernel_base::shutdown;
pub use chariox_kernel_base::skill;
pub use chariox_kernel_base::slice;
pub use chariox_kernel_base::slice_provider_auth;
#[cfg(test)]
pub(crate) use chariox_kernel_base::speech_rest;
#[cfg(test)]
pub(crate) use chariox_kernel_base::substitute_admission;
pub use chariox_kernel_base::terminal;
pub mod transport;
pub use chariox_kernel_base::usage_accounting;
pub use chariox_kernel_base::vault_entry_copy;
pub use chariox_kernel_base::voice_capabilities;
pub use chariox_kernel_base::web_bot_auth;
pub use chariox_kernel_base::workflow_code;
#[cfg(test)]
pub(crate) use chariox_kernel_base::workspace_live_sync_journal;
pub use chariox_kernel_device::voice;

pub use app::{DaemonApp, DaemonAppLifecycleExt};
pub use chariox_kernel_base::provider::{
    run_claude_native_hook_from_process, CLAUDE_NATIVE_HOOK_ARG,
};
pub use config::DaemonConfig;
pub use error::DaemonError;
pub use transport::relay_client::local_browser::local_ui::run_local_ui_ticket_cli;
pub use transport::relay_client::rtc_dial::run_cli_rtc_dial;

/// Registers the upper kernel services (`RelayClientState`, `AppControlService`, browser host,
/// and device/calls/voice bundles) with `chariox-kernel-base` before `DaemonApp::bootstrap`.
pub fn register_upper_app_bootstrap() {
    app::upper_wiring::register_upper_app_bootstrap();
}

/// This kernel's version: the release a release build was stamped with, else the crate's.
pub use chariox_kernel_base::release_version;

/// Pre-computes this running kernel binary's SHA-256 on a background thread at startup (Row 609).
pub fn init_runtime_process_identity() {
    runtime::kernel_process_identity::warm_executable_sha256_async();
}

#[cfg(test)]
pub(crate) use chariox_kernel_base::boundary_constants;
pub(crate) use chariox_kernel_base::{boundary_helpers, boundary_stores};
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod lib_tests;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
pub(crate) use chariox_kernel_base::test_temp_dir;

#[cfg(all(test, feature = "test-group-surface"))]
mod claude_native_hook_test_subprocess_harness {
    #[test]
    #[ignore]
    fn claude_native_hook_test_subprocess() {
        chariox_kernel_base::provider::run_claude_native_hook_for_test_subprocess();
    }
}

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
