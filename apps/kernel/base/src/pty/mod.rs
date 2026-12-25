mod handover;
mod input_backlog;
mod manager;

#[cfg(all(test, target_os = "linux"))]
mod provider_restart_tests;
#[cfg(all(test, target_os = "linux"))]
mod sandbox_lifetime_tests;

#[cfg(unix)]
pub use handover::OutgoingPty;
pub use handover::PtyHandover;
pub use handover::ReaderGate;
pub use manager::cleanup_retained_for_retry;
#[cfg(any(test, feature = "test-support"))]
pub use manager::PtyRetirementHold;
pub use manager::{PtyAgent, PtyManager, PtyOutputChunk, PtyProcessState, PtySpawnRequest};
pub use manager::{PtyInputWriter, PtyOutputSignal, PtyShutdownReaps};
