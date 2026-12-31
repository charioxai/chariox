//! MP-08 / MP-10 / MP-11: constant remediations safe at every external boundary.
pub const PROVIDER_DEV_STUB_DISABLED_CODE: &str = "provider_dev_stub_disabled";
pub const PROVIDER_DEV_STUB_DISABLED_MESSAGE: &str =
    "dev-stub is disabled. Use a supported provider (codex, claude, opencode, or antigravity), or for a private development kernel start it with CHARIOX_PROVIDER_DEV_STUB=1.";

pub const LOST_TURN_ENDING_CODE: &str = "lost_turn_ending";
pub const LOST_TURN_ENDING_MESSAGE: &str = "The other machine restarted, and Chariox is ending the turn this agent had there. Try again in a few seconds.";

const REMOTE_STEER_WAITING_CODE: &str = "prompt_steer_waiting";
const REMOTE_STEER_UNCONFIRMED_CODE: &str = "prompt_steer_unconfirmed";

pub const fn remote_steer_code(held: bool) -> &'static str {
    if held {
        REMOTE_STEER_WAITING_CODE
    } else {
        REMOTE_STEER_UNCONFIRMED_CODE
    }
}

/// What a person reads when the other machine did not confirm a queued message.
pub fn remote_steer_message(held: bool) -> &'static str {
    if held {
        "The other machine has not confirmed this message yet. It still waits in the queue and goes out by itself; do not send it again."
    } else {
        "The other machine has not confirmed this message, and this machine could not save that it is waiting. Check whether the agent has it before you send it again."
    }
}

pub fn message(code: &str) -> Option<&'static str> {
    if crate::provider_account_copy::is_public_code(code) {
        return Some(crate::provider_account_copy::failure_message(code));
    }
    Some(match code {
        "control_plane_grant_required" => "Use the owner's Chariox access grant for machine requests",
        "control_plane_unavailable" => "This kernel has no connected machine service",
        "control_plane_authorization_denied" => "Reconnect the owner's signed-in client and refresh machine capabilities",
        "control_plane_binding_invalid" => "The connected service returned an invalid machine binding",

        "provider_profile_unverified" => "provider profile has not been verified; retry the prompt, or choose Sign in for this account in Provider Accounts",
        "provider_profile_unauthenticated" => "provider profile is not authenticated; choose Sign in for this account in Provider Accounts, then retry",
        "provider_profile_usage_exhausted" => "provider profile usage is exhausted; select another account in Provider Accounts before starting work",
        "provider_profile_unavailable" => "provider profile is not registered for this owner on this kernel; run ListProviderAccountProfiles {provider}, then link or select a profile on the executing kernel",
        PROVIDER_DEV_STUB_DISABLED_CODE => PROVIDER_DEV_STUB_DISABLED_MESSAGE,
        "provider_account_name_taken" => "an account with this name already exists on this kernel; choose another name or use the existing account",
        "provider_login_code_incomplete" => "the sign-in code is incomplete; paste the whole code the provider showed and submit it again",
        "provider_login_code_invalid" => "the provider rejected the sign-in code; start the sign-in again and paste the new code",
        "provider_login_vault_entry_unavailable" => "this Vault entry is no longer available; choose another entry or add one in Vault, then sign in again",
        "agent_not_in_session" => "agent does not belong to this Room; run ListAgents {session_id} and use the Room that owns the agent",
        "agent_not_found" => "agent not found; run ListAgents {session_id} in the intended Room and use its returned agent id",
        "attachment_not_found" => "attachment not found; run AttachToSession {session_id, client_id, capability_level} with --command-id ID and use SessionAttached.attachment.id",
        "attachment_not_in_session" => "attachment belongs to another Room; run AttachToSession {session_id, client_id, capability_level} with --command-id ID in the intended Room and use its returned attachment id",
        "no_active_prompt" => "agent has no matching active prompt; run GetSessionState {session_id} and use its current prompt id. Do not turn a rejected steer into a new prompt",
        "prompt_steer_rejected" => "active prompt changed or did not accept steering; run GetSessionState {session_id} and steer only with the expected current prompt id. Do not submit a replacement prompt automatically",
        LOST_TURN_ENDING_CODE => LOST_TURN_ENDING_MESSAGE,
        "prompt_steer_event_unrecorded" => "the steer was delivered but its event was not recorded; do not send it again",
        REMOTE_STEER_WAITING_CODE => remote_steer_message(true),
        REMOTE_STEER_UNCONFIRMED_CODE => remote_steer_message(false),
        "heartbeat_interval_not_routable" => "a subscription routed to another kernel uses that kernel's heartbeat interval; leave heartbeat_interval_ms out of the subscribe frame",
        "secret_link_unavailable" => "this kernel has no page for secret links; ask the user to answer in a connected Chariox client, or to set secret_link.page_url",
        "vault_locked" => "the user's Vault is locked; ask them to unlock it in a Chariox client, then ask again",
        "target_vault_locked" => "this kernel's Vault is locked; ask the user to unlock it in a Chariox client, then repeat the same request. Nothing was imported",
        "secret_request_exists" => "this id already has a credential or a stored value; ask again with overwrite true (--overwrite) to replace the value, or choose another id",
        "secret_request_invalid" => "the credential id is letters, digits, - and _ separated by dots, the label is one line of 1 to 80 characters, and the key needs the API host(s) that may receive it, for example `--host api.example.com` (an existing handle keeps the hosts it has)",
        "secret_request_denied" => "the user's settings do not let agents create Vault credentials on this kernel",
        "secret_request_unknown" => "this agent has no such secret request; use the interaction_id that chariox secret request printed",
        "too_many_open_files" => "too many open files in this kernel; close a terminal and try again",
        super::AGENT_DEADLINE_REACHED => "This agent reached its deadline. The owner, or its parent, can extend or clear it with `agent deadline <agent> <duration|none>` and then prompt it again; the same agent continues with its context. Or start a new agent for new work.",
        "agent_deadline_requires_executor" => "arm an agent deadline on its executing kernel; an agent with a deadline cannot move to a leased worker without worker enforcement",
        "agent_deadline_invalid" => "deadline must be a positive bounded epoch millisecond, or null to clear; supply deadline_ms to SetAgentDeadline",
        "agent_deadline_cleanup_pending" => "deadline reached; physical cleanup is pending and will retry. Read GetAgentDeadline for the stopping receipt",
        _ => return None,
    })
}

/// Plain person-facing sentence for a refusal code when it reaches a conversation notice.
/// Agent and CLI paths keep [`message`] with exact commands and request names.
pub fn person_message(code: &str) -> Option<&'static str> {
    Some(match code {
        "provider_profile_unavailable" => "This provider account is not available on this machine. Choose or sign in to an account in Provider Accounts.",
        PROVIDER_DEV_STUB_DISABLED_CODE => "The test provider is disabled on this machine. Choose another provider.",
        "agent_not_in_session" => "That agent does not belong to this Room.",
        "agent_not_found" => "That agent could not be found in this Room.",
        "attachment_not_found" => "This connection to the Room is no longer active. Reopen the Room and try again.",
        "attachment_not_in_session" => "This connection belongs to another Room. Reopen the Room and try again.",
        "no_active_prompt" => "This turn has already ended.",
        "prompt_steer_rejected" => "The running turn did not accept that message.",
        "heartbeat_interval_not_routable" => "Could not subscribe to the other machine.",
        "secret_link_unavailable" => "Secret links are not configured on this machine. Answer in Chariox instead.",
        "vault_locked" => "Your Vault is locked. Unlock it in Chariox and try again.",
        "target_vault_locked" => "This machine's Vault is locked. Unlock it in Chariox and try again.",
        "secret_request_exists" => "A Vault entry with this name already exists.",
        "secret_request_invalid" => "The Vault entry request is not valid.",
        "secret_request_denied" => "Your settings do not allow agents to create Vault entries on this machine.",
        "secret_request_unknown" => "That Vault request is no longer active.",
        super::AGENT_DEADLINE_REACHED => "This agent’s time limit ended.",
        "agent_deadline_invalid" => "That time limit is not valid.",
        "agent_deadline_cleanup_pending" => "This agent’s time limit ended and it is still stopping.",
        "slice_needs_new_worker" => "This slice was made before slices were tied to their machine and cannot start here. Start a new slice and move over anything you still need.",
        "slice_placement_unavailable" => "A new slice runs on this machine and cannot be placed on another machine.",
        "kernel_unknown" => "That machine could not be found.",
        "kernel_ambiguous" => "That name matches more than one machine.",
        "kernel_offline" => "That machine is offline or no longer available.",
        "kernel_unpaired" => "That machine is no longer paired or its access was revoked.",
        "kernel_access_ended" => "Access to that machine ended before the request was sent.",
        "kernel_request_timeout" => "That machine did not answer in time.",
        "steer_unconfirmed" => "The message is not confirmed yet and may still arrive.",
        "kernel_connection_lost" => "The connection to that machine ended while the request was in flight.",
        _ => return message(code),
    })
}
