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

pub mod approval_attachments;
pub mod end_wake;
pub mod entry;
pub mod external;
pub mod goal;
pub mod leased;
pub mod lifecycle;
pub mod limit_grant;
pub mod login_recovery;
pub mod operation;
pub mod policy;
pub mod process;
pub mod receipts;
pub mod scope;
pub mod window;
pub use limit_grant::{LimitGrant, RequestedRaise};
pub use policy::{is_sudo_control, is_sudo_prompt, sudo_arguments, sudo_request_forbidden};
pub use window::sudo_window_minutes;
#[cfg(any(test, feature = "test-support"))]
pub use window::SUDO_WINDOW_LENGTH_FOR_TEST;

pub use chariox_kernel_base::boundary_stores::SudoStore;
pub use chariox_kernel_base::boundary_stores::SudoWindowProjection;

/// Ratified owner constants: default window, selectable durations (maximum
/// eight hours per fresh passkey verification) and the expiry warning.
pub const SUDO_DEFAULT_MINUTES: u32 = 60;
/// Listed to the agent only while its window is live.
pub const SUDO_TOOL: &str = "chariox_kernel_request";
pub const SUDO_WINDOW_MINUTES: [u32; 4] = [60, 120, 240, 480];
pub const SUDO_WARNING: Duration = Duration::from_secs(10 * 60);
/// A due warning/expiry handled later than this by the sweep means its
/// dedicated timer did not fire: the kernel alerts instead of staying silent.
pub const SUDO_TIMER_TOLERANCE: Duration = Duration::from_secs(5);
