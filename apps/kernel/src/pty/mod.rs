mod handover;
mod input_backlog;
mod manager;

#[cfg(all(test, target_os = "linux"))]
mod provider_restart_tests;
#[cfg(all(test, target_os = "linux"))]
mod sandbox_lifetime_tests;

#[cfg(unix)]
pub(crate) use handover::OutgoingPty;
pub use handover::PtyHandover;
pub(crate) use handover::ReaderGate;
#[cfg(test)]
pub(crate) use manager::PtyRetirementHold;
pub(crate) use manager::{cleanup_retained_for_retry, PTY_TARGET_RETIRING};
pub use manager::{PtyAgent, PtyManager, PtyOutputChunk, PtyProcessState, PtySpawnRequest};
pub(crate) use manager::{PtyInputWriter, PtyOutputSignal, PtyShutdownReaps};
