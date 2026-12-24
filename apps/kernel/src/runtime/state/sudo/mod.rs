//! Hour-scale elevation windows bound to one owner-authorized task, held only
//! in kernel memory (MP-08/MP-10/MP-11 A04). The provider bearer never
//! changes: every use resolves the exact running turn of that work again.
use super::*;
use crate::local::*;
use crate::runtime::kernel_access::error;
use crate::session::{
    PromptQueueItem, PromptStatus, PromptSubmissionOutcome, RuntimeInteraction,
    RuntimeInteractionChoice, SessionStatus,
};

mod approval_attachments;
mod end_wake;
mod entry;
#[cfg(test)]
mod exec_place_tests;
mod external;
mod goal;
#[cfg(test)]
mod kernel_restart_tests;
pub(crate) mod leased;
mod lifecycle;
mod limit_grant;
mod login_recovery;
mod operation;
mod policy;
mod process;
mod receipts;
mod scope;
mod window;
pub(crate) use limit_grant::{LimitGrant, RequestedRaise};
pub(crate) use policy::{is_sudo_control, is_sudo_prompt, sudo_arguments, sudo_request_forbidden};
pub(crate) use window::sudo_window_minutes;
#[cfg(test)]
pub(crate) use window::SUDO_WINDOW_LENGTH_FOR_TEST;
#[cfg(test)]
mod account_kernel_actor_tests;
#[cfg(test)]
mod agent_auth_tests;
#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod bluetooth_pairing_tests;
#[cfg(test)]
mod card_action_tests;
#[cfg(test)]
mod card_parity_tests;
#[cfg(test)]
mod catalog_tests;
#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod connectivity_guard_tests;
#[cfg(test)]
mod environment_secret_tests;
#[cfg(test)]
mod forgotten_machine_tests;
#[cfg(test)]
mod goal_tests;
#[cfg(test)]
mod inbox_batch_tests;
#[cfg(test)]
mod leased_owner_tests;
#[cfg(test)]
mod leased_route_tests;
#[cfg(test)]
mod limit_authority_tests;
#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod location_tests;
#[cfg(test)]
mod operation_tests;
#[cfg(test)]
mod parked_task_tests;
#[cfg(test)]
mod privileged_run_tests;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod process_tests;
#[cfg(test)]
mod queued_agent_command_tests;
#[cfg(test)]
mod queued_command_tests;
#[cfg(test)]
mod recall_tests;
#[cfg(test)]
mod relaunch_tests;
#[cfg(test)]
mod remote_command_tests;
#[cfg(test)]
mod resource_register_tests;
#[cfg(all(test, unix))]
mod slice_refusal_tests;
#[cfg(test)]
mod task_scope_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod vault_command_tests;
#[cfg(test)]
mod vault_generate_binding_tests;
#[cfg(test)]
mod vault_owner_kind_tests;
#[cfg(test)]
mod vault_tests;
#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod wifi_tests;
#[cfg(test)]
mod window_tests;
#[cfg(test)]
mod worker_cleanup_tests;

pub(super) type SudoStore = Arc<std::sync::Mutex<BTreeMap<String, KernelSudoTurn>>>;

/// MP-08/MP-10/MP-11: read-only projection access for App snapshots. Only
/// kernel runtime modules can obtain the store that mutates window authority.
#[derive(Clone, Default)]
pub(crate) struct SudoWindowProjection(SudoStore);

impl SudoWindowProjection {
    pub(super) fn store(&self) -> SudoStore {
        self.0.clone()
    }

    pub(crate) fn windows_for_session(&self, session_id: &str) -> Vec<KernelSudoTurn> {
        self.0
            .lock()
            .expect("access state poisoned")
            .values()
            .filter(|turn| turn.session_id == session_id && turn.deadline.is_some())
            .cloned()
            .collect()
    }
}

/// Ratified owner constants: default window, selectable durations (maximum
/// eight hours per fresh passkey verification) and the expiry warning.
pub(crate) const SUDO_DEFAULT_MINUTES: u32 = 60;
/// Listed to the agent only while its window is live.
pub(crate) const SUDO_TOOL: &str = "chariox_kernel_request";
pub(crate) const SUDO_WINDOW_MINUTES: [u32; 4] = [60, 120, 240, 480];
const SUDO_WARNING: Duration = Duration::from_secs(10 * 60);
/// A due warning/expiry handled later than this by the sweep means its
/// dedicated timer did not fire: the kernel alerts instead of staying silent.
const SUDO_TIMER_TOLERANCE: Duration = Duration::from_secs(5);

#[cfg(all(test, target_os = "linux"))]
mod open_work_tests;
#[cfg(all(test, target_os = "linux"))]
mod watched_process_grant_tests;
#[cfg(all(test, target_os = "linux"))]
mod watched_process_tests;
