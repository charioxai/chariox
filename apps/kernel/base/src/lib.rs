// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

#![recursion_limit = "256"]

pub mod account_profile;
pub mod agent;
pub mod agent_file_copy;
pub mod agent_move;
pub mod agent_release_notes;
pub mod agent_temp;
pub mod app;
pub mod appearance;
pub mod artifacts;
pub mod attachment;
pub mod blob_store;
pub mod blocking_io;
pub mod boundary_constants;
pub mod boundary_helpers;
pub mod boundary_stores;
pub mod boundary_types;
pub(crate) mod calls {
    pub use crate::device_shared::call_policy::CallPolicy;
    pub use crate::device_shared::call_prompt::{
        CALL_AGENT_DEFAULT_PROMPT, CALL_AGENT_DEFAULT_PROMPT_VERSION,
    };
}
pub mod capability;
pub mod config;
pub mod connector;
pub mod credential;
pub mod debug_trace;
pub mod device_interface;
pub mod device_shared;
pub mod dictation;
pub mod disk_scan;
pub mod durable_prompt_state;
pub mod durable_snapshot;
pub mod durable_state;
#[cfg(any(test, feature = "test-support"))]
pub mod env_lock;
pub mod error;
pub mod event_connection;
pub mod execution_lease;
pub mod extension;
pub mod extension_package_security;
pub mod folder_sync;
pub mod git_observer;
pub mod git_worktree_placement;
pub mod history;
pub mod history_archive;
#[cfg(unix)]
pub mod hot_reload;
pub mod io;
pub mod jobs;
pub mod kernel_pid_file;
pub mod lease_worker_enrollment;
pub mod local;
pub mod logging;
pub mod machine_files;
pub mod managed_bootstrap;
pub mod managed_context;
pub mod mcp;
pub mod messages;
pub mod open_files;
pub mod outbound_dial;
pub mod person_assets;
pub mod person_contacts;
pub mod person_doc;
pub mod phone_cores;
pub mod phone_number;
pub mod private_directory;
pub mod process_spawn;
pub mod project_environment;
pub mod prompt_assembly;
pub mod prompt_attachment_storage;
pub mod prompt_notes;
pub mod prompt_transcript;
pub mod provider;
pub mod provider_account_copy;
pub mod provider_discovery;
pub mod provider_output_policy;
pub mod provider_updates;
pub mod provider_vault_login;
pub mod pty;
pub mod publication_provider_accounts;
pub mod release_layout;
pub mod room_exec;
pub mod room_terminal;
pub mod runtime;
pub mod scheduler;
pub mod script;
pub mod secret;
pub mod secret_redaction;
pub mod session;
pub mod session_history_page;
pub mod shutdown;
pub mod skill;
pub mod slice;
pub mod slice_provider_auth;
pub mod speech_rest;
pub mod substitute_admission;
pub mod terminal;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod test_temp_dir;
pub mod transport;
pub mod usage_accounting;
pub mod vault_entry_copy;
pub mod voice_capabilities;
pub mod watcher;
pub mod web_bot_auth;
pub mod workflow_code;
pub mod workflow_node_instructions;
pub mod workflow_publication_apps;
pub mod workflow_publication_requirements;
pub mod workspace_live_sync_ignore;
pub mod workspace_live_sync_journal;

pub use app::DaemonApp;
pub use config::DaemonConfig;
pub use error::DaemonError;

/// This kernel's version: the release a release build was stamped with, else the crate's.
pub fn release_version() -> &'static str {
    release_version_from(
        option_env!("CHARIOX_RELEASE_VERSION"),
        env!("CARGO_PKG_VERSION"),
    )
}

pub(crate) fn release_version_from<'a>(configured: Option<&'a str>, fallback: &'a str) -> &'a str {
    configured
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .unwrap_or(fallback)
}

static IN_TEST_HARNESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Marks the current process as a test harness (unit test binary or in-process integration test).
/// Never called by production binaries (`chariox-kernel`, `chariox-kernel-harness`), so Cargo's
/// dev-dependency feature unification of `test-support` during `cargo test` cannot leak test-only
/// runtime defaults (such as `dev-stub` opt-in bypass) into `CARGO_BIN_EXE_chariox-kernel`.
#[cfg(any(test, feature = "test-support"))]
pub fn mark_running_in_test_harness() {
    IN_TEST_HARNESS.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// True inside unit-test binaries (`cfg(test)` in `chariox-kernel-base`, or after
/// `mark_running_in_test_harness()` in sibling/upper test harnesses); always `false` in
/// production binaries even when built with `test-support` unified by Cargo.
pub fn is_test_harness() -> bool {
    cfg!(test) || IN_TEST_HARNESS.load(std::sync::atomic::Ordering::Relaxed)
}
