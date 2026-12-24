pub(crate) mod action_facts;
pub(crate) mod aegs_network_policy;
pub(crate) mod agent_account_admission;
pub mod agent_actor;
pub(crate) mod agent_control_executor;
pub(crate) mod agent_machine_install;
pub mod agent_prompt_service;
mod agent_tree_projection;
pub(crate) mod agent_utility_executor;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_agent_decision;
pub(crate) mod app_agents_broker;
mod app_approved_operations;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_backend_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_call_errors;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_connection_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_contacts_broker;
pub(crate) mod app_control;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_dev_push;
pub(crate) mod app_device_camera_broker;
pub(crate) mod app_device_sound_broker;
pub(crate) mod app_event_pump;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_event_routing_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_file_grant_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_files_broker;
pub(crate) mod app_folder_grants;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_harness_broker;
pub(crate) mod app_host_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_http;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_install_control;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_lifecycle;
pub(crate) mod app_lock;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_log_broker;
pub(crate) mod app_memory_pressure;
pub(crate) mod app_oauth;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_on_demand;
pub(crate) mod app_operation_budget;
mod app_package_preparation;
mod app_package_upload_control;
pub(crate) mod app_publisher_control;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod app_scheduled_events_runtime;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_schedules_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_snapshot_broker;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_snapshot_restore;
pub(crate) mod app_sound;
pub(crate) mod app_state_broker;
pub(crate) mod app_tcp;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod app_validation_broker;
pub(crate) mod app_view_authority;
pub(crate) mod app_views;
pub(crate) mod app_wake_pump;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod app_worker;
mod app_workspace_broker;
pub(crate) mod assistant_view;
pub(crate) mod bounded_process;
pub(crate) mod browser_artifact;
pub(crate) mod browser_controller_action;
pub(crate) mod browser_controller_compatibility;
pub(crate) mod browser_controller_event;
pub(crate) mod browser_controller_file_transfer;
pub(crate) mod browser_controller_history;
pub(crate) mod browser_controller_permission;
pub(crate) mod browser_controller_process;
pub(crate) mod browser_controller_snapshot;
pub(crate) mod browser_controller_tab;
pub(crate) mod browser_import_admission;
pub(crate) mod browser_import_payload;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) mod builtin_apps;
pub mod capability_executor;
pub(crate) mod capability_registry;
pub(crate) mod card_action;
pub(crate) mod checked_lock;
pub(crate) mod child_shutdown;
mod claude_setup_token_login;
pub mod client_app_view_confirm;
pub mod client_app_view_vault;
mod client_catalog_revisions;
pub(crate) mod cloud_api_client;
pub(crate) mod cloud_machine_notices;
pub(crate) mod cloud_machine_rebind;
mod cloud_relay_authorization;
pub(crate) mod cloud_relay_connection_executor;
pub(crate) mod cloud_relay_control;
pub(crate) mod cloud_relay_executor;
pub(crate) mod cloud_relay_login_executor;
mod cloud_relay_logout;
pub(crate) mod cloud_relay_profile_store;
pub mod command;
pub(crate) mod command_latency;
pub(crate) mod command_response_refresh;
pub(crate) mod computer_input_action;
pub(crate) mod computer_input_execution;
pub mod containment;
pub(crate) mod control_plane;
pub mod cpu_attribution;
pub(crate) mod credential_enrollment_control;
pub(crate) mod daemon_health_projection;
pub(crate) mod debug_bundle_control;
pub mod disk_usage;
pub(crate) mod event_catalog_control;
pub mod event_log;
pub(crate) mod external_provider_session_control;
pub(crate) mod external_response;
pub(crate) mod fresh_remote_relay_inventory;
pub(crate) mod history_executor;
#[doc(hidden)]
pub mod history_requests;
pub(crate) mod interactive_command_dispatcher;
pub(crate) mod invite_tokens;
mod kernel_browser_actors;
mod kernel_browser_assets;
mod kernel_browser_display_gate;
pub(crate) mod kernel_browser_features;
pub(crate) mod kernel_browser_host;
pub(crate) mod kernel_files;
pub(crate) mod kernel_lifecycle_executor;
pub(crate) mod kernel_presence;
pub(crate) mod kernel_process_identity;
pub(crate) mod kernel_runtime_role_policy;
pub(crate) mod kernel_trash;
pub(crate) mod kernel_wedge_watchdog;
pub(crate) mod machine_presence;
pub(crate) mod managed_bootstrap_observation_control;
pub(crate) mod managed_context_outbound_control;
pub(crate) mod managed_context_target_control;
pub(crate) mod managed_kernel_activity;
pub(crate) mod managed_kernel_quiescence;
pub(crate) mod metaagent_command_registry;
pub(crate) mod metaagent_event;
pub(crate) mod metaagent_event_control;
pub(crate) mod metaagent_guides;
pub(crate) mod metaagent_trace;
pub(crate) mod native_interaction_bridge;
pub(crate) mod notes;
mod opencode_console_login;
pub(crate) mod owned_process_signals;
pub(crate) mod pairing_invite_executor;
pub(crate) mod pane_feed;
pub(crate) mod pane_feed_stripes;
pub(crate) mod path_in_use;
pub(crate) mod perf_timing;
pub(crate) mod person_inbox;
mod phone_let_in;
#[cfg(any(target_os = "linux", test))]
pub(crate) mod proc_file;
pub mod process_health;
pub(crate) mod process_resources;
pub mod projection;
pub(crate) mod prompt_settings_executor;
pub mod prompt_state;
pub(crate) mod provider_account_control;
pub(crate) mod provider_account_portability;
pub(crate) mod provider_auth_control;
pub(crate) mod provider_capability_import;
pub(crate) mod provider_catalog_control;
pub mod provider_launch_executor;
mod provider_login_input;
mod provider_login_terminal;
pub(crate) mod provider_login_vault_entry;
pub(crate) mod provider_process_control;
pub(crate) mod provider_run_control;
pub(crate) mod provider_usage_refresh;
pub(crate) mod relay_config_control;
pub(crate) mod relay_peer_runtime_executor;
pub(crate) mod remote_machine_registry;
pub(crate) mod remote_relay_inventory;
pub(crate) mod resource_telemetry;
pub(crate) mod response_redaction;
pub(crate) mod room_list_activity;
pub(crate) mod room_list_control;
mod room_list_launch_directory;
pub(crate) mod room_list_projection;
pub(crate) mod room_list_sessions;
pub(crate) mod room_tab_outline;
pub mod router;
pub(crate) mod runtime_lane_cleanup;
pub(crate) mod runtime_mcp_proxy_dispatcher;
pub(crate) mod runtime_tool_catalog;
pub(crate) mod semantic_recall_utility;
pub mod session_actor;
pub(crate) mod session_collaboration_executor;
pub(crate) mod session_membership;
pub(crate) mod session_projection_refresh;
pub(crate) mod session_read_control;
mod shell_notifications;
pub(crate) mod slice_command_executor;
pub(crate) mod stall_watchdog;
pub(crate) mod start_gate;
pub(crate) mod state;
pub(crate) mod store;
pub(crate) mod terminal_command_catalog;
pub mod terminal_output_executor;
pub(crate) mod terminal_pairings;
pub(crate) mod ui_surface;
pub(crate) mod usage_alerts;
pub(crate) mod user_config_executor;
pub(crate) mod user_config_policy;
pub mod workflow_actor;
pub(crate) mod workflow_projection;
pub(crate) mod workspace_command_executor;
pub(crate) mod workspace_commit_message_utility;
pub mod workspace_coordinator;
pub(crate) mod workspace_git_actions;
pub(crate) mod workspace_git_changes;
pub(crate) mod workspace_git_common;
pub(crate) mod workspace_git_overview;
pub mod workspace_identity_monitor;
pub(crate) mod workspace_repo_files;
pub(crate) mod workspace_search;
pub(crate) mod workspace_worktrees;

pub(crate) mod kernel_access;
pub(crate) mod kernel_gateway;

pub(crate) mod relay_issuer;
pub(crate) mod relay_peer_authority;
pub(crate) mod self_host_terminal_grants;

pub(crate) mod room_tool_admission;

pub mod client_app_view_handoff;
mod client_app_views;
pub(crate) mod room_dispatch_registration;
mod user_app_views;

pub(crate) mod account_join;
pub(crate) mod own_machine_enrollment;

pub mod request_metrics;
