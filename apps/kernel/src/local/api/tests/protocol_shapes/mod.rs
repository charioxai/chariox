// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::local::{
    GetTerminalCommandCatalogRequest, TerminalCommandCatalog,
    TerminalCommandCatalogExecutionTarget, TerminalCommandCatalogNode,
    TerminalCommandCatalogNodeKind, TerminalCommandCatalogSurface,
};

mod account_kernels;
mod account_limits;
mod agent_deadline;
mod agent_finished_cleanup;
mod agent_instructions;
mod agent_lifecycle;
mod agent_liveness;
mod agent_max_context;
mod agent_peek;
mod agent_profile_turn_end;
mod agent_workflow;
mod aggregate_agent_model;
mod app_accounts;
mod app_agent_permissions;
mod app_agent_rules;
mod app_confirmation;
mod app_dev_push;
mod app_dev_register;
mod app_event_routing;
mod app_events;
mod app_fetch;
mod app_install;
mod app_publisher;
mod app_view_inspection;
mod apps;
mod archived_rooms;
mod assistants;
mod browser_artifact;
mod browser_import;
mod browser_mirror;
mod browser_prefetch;
mod calls;
mod client_catalog_revisions;
mod cloud_relay;
mod computer_hold;
mod control_plane;
mod core;
mod credential_enrollment;
mod credential_env;
mod daemon_health;
mod device;
mod dictation;
mod display_resumption;
mod event_publication;
mod extension_apps;
mod files_watch;
mod folded_answer;
mod fresh_remote_relay_inventory;
mod handoff_config;
mod job_held_machine;
mod kernel_access;
mod kernel_browser;
mod kernel_computer;
mod kernel_gateway;
mod kernel_operation_interactions;
mod kernel_resources;
mod kernel_restart;
mod kernel_trash;
mod landing8;
mod machine_acquire;
mod machine_billed_cost;
mod machine_name;
mod machine_presence;
mod machines_without_asking;
mod managed_activity;
mod managed_context;
mod managed_environment;
mod messages;
mod multi_project_context;
mod native_spawn_slice;
mod notes;
mod panes_history;
mod peer_workflow_start;
mod person_contacts;
mod program_stdin;
mod project_environment;
mod prompt_receipts;
mod prompt_settings;
mod provider_account_credential;
mod provider_accounting;
mod provider_auth_recovery;
mod provider_catalog_aliases;
mod provider_login_copies;
mod provider_login_vault_entry;
mod provider_usage_activity;
mod provider_vault_login;
mod publication;
mod queued_agent_messages;
mod recall_terminal_metaagent;
mod relay_issuer;
mod released_provider_run;
mod remote_jobs;
mod resource_protection;
mod resource_telemetry;
mod room_controller;
mod room_environment;
mod room_environment_placement;
mod room_exec;
mod room_list;
mod room_setup;
mod room_terminal;
mod session_feed_596;
mod session_outline_delta;
mod session_view;
mod slice_disk_quota;
mod slice_display;
mod slice_logs;
mod store;
mod tab_display;
mod user_app_views;
mod user_domain_access;
mod vault_entry_copy;
mod viewer_density;
mod voice_conversation;
mod web_bot_auth;
mod workflow_code;
mod workflow_gate;
mod workflow_node_ran_on;
mod workflow_notifications;
mod workflow_registry_source;
mod workflow_responsible;
mod workspace_history_external;

fn history_page_entry(
    sequence: usize,
    kind: crate::history::SessionHistoryEntryKind,
    agent_id: &str,
    text: &str,
) -> crate::session_history_page::SessionHistoryPageEntry {
    crate::session_history_page::SessionHistoryPageEntry {
        entry_index: sequence,
        sequence_end: None,
        sequence_byte_lengths: Vec::new(),
        sequence_indices: Vec::new(),
        fragment_start: 0,
        fragment_end: text.chars().count(),
        total_chars: text.chars().count(),
        entry: crate::history::SessionHistoryEntry {
            prompt_author: None,
            session_id: "session-1".to_string(),
            provider_run_id: Some("provider-run-1".to_string()),
            agent_id: Some(agent_id.to_string()),
            source_attachment_id: Some("attachment-1".to_string()),
            prompt_origin: match kind {
                crate::history::SessionHistoryEntryKind::UserPrompt => {
                    Some(crate::session::PromptOrigin::Chariox)
                }
                _ => None,
            },
            kind,
            notice_kind: None,
            notice_reason: None,
            merge_key: None,
            source: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            observed_at_ms: None,
            external_observation: None,
            attachments: Vec::new(),
            text: text.to_string(),
            timestamp_ms: 42 + sequence as u64,
        },
    }
}

mod native_provider_server;
mod owner_handoff;
mod relay_transport;
mod room_list_workspace;
mod room_workflows;
mod screenshot;
mod skills_v2;

mod folder_sync;
mod leased_agent_file_copy;
mod machine_files;
mod payment_card;
mod provider_tool_background_lifecycle;
mod provider_tool_images;
mod remote_agent_binding_worktree;
mod room_pin;
mod room_terminal_list;
mod runtime_mcp_paging;
mod session_outline_tool_images;
mod usage_snapshot;
mod vault_creation;
mod vault_secret;
mod vault_unlock;
mod vault_use;

mod account_join;
mod agent_release_notes;
mod async_questions;
mod component_updates;
mod provider_login;
mod secret_card;
mod session_activity;

mod daemon_health_cpu;
mod event_follow;
mod exec_timeout_phase;
mod inbox_cards;
mod owner_vault;
mod owner_view;
mod pane_feed;
mod person_assets;
mod person_doc;
mod person_inbox;
mod totp;
mod transport_direct;
mod voice;
mod watcher;
