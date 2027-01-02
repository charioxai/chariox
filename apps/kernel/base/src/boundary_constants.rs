// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Shared constants referenced across the `chariox-kernel-base` / `chariox-kernel` boundary.
//! Original upper modules re-export these so existing paths stay unchanged.

/// `runtime::state::passkey_prompts`
pub const INTERACTION_CLOSED: &str = "interaction_closed";

/// `runtime::state::kernel_access::reach`
pub const REACH_PREFIX: &str = "reach:";

/// `transport::relay_client::peer_client`
pub const RELAY_PEER_RESPONSE_TIMED_OUT: &str = "timed out waiting for relay peer response";

/// `transport::relay_client::peer_client`
/// Leased prompt submission can synchronously start or relaunch the worker provider.
pub const LEASED_PROMPT_SUBMIT_RESPONSE_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(240);

/// `runtime::state::remote_prompt_worker_submission_runtime`
/// The other machine did not answer what comes before a message, so nothing of the message was sent.
pub const UNREACHED_BEFORE_SEND_OPERATION: &str = "reach the worker before sending";

/// `transport::relay_client::peer_replay`
pub const PEER_ANSWER_DROPPED_CODE: &str = "peer_answer_no_longer_kept";

/// `transport::relay_client::peer_replay`
pub const PEER_REPLAY_FULL_CODE: &str = "peer_dedup_capacity_exhausted";

/// `transport::relay_client::peer_direct`
pub const PEER_DIRECT_DISCONNECTED_CODE: &str = "peer_direct_disconnected";

/// `transport::relay_client::peer_direct`
pub const PEER_DIRECT_AMBIGUOUS_CODE: &str = "peer_direct_ambiguous_disconnect";

/// `runtime_transport`
pub const KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV: &str = "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE";

/// `runtime_transport`
pub const KERNEL_RUNTIME_THREAD_STACK_SIZE: usize = 16 * 1024 * 1024;

/// `transport::kernel_resource_feed`
pub const KERNEL_RESOURCES_SUBSCRIPTION_SCOPE: &str = "kernel_resources";

/// `runtime::agent_machine_install`
pub const AGENT_MACHINE_INSTALL_CAPABILITY: &str = "agent_machine_install_v1";

/// `runtime::browser_controller_process`
pub const BROWSER_CONTROLLER_FAILED_CODE: &str = "browser_controller_failed";

/// `runtime::native_interaction_bridge`
pub const PROVIDER_TERMINAL_HOLD_LIMIT_SECS: u64 = 23 * 60 * 60;

/// `runtime::room_tool_admission`
pub const ROOM_TOOL_REFUSED_CODE: &str = "room_tool_refused";

/// `runtime::room_tool_admission`
pub const ROOM_TOOL_RETRY_CODE: &str = "room_tool_retry";

/// `runtime::person_inbox::cloud_machine`
pub const CLOUD_MACHINE_CARD_TYPE: &str = "notify_person_notice_origin_agent";
