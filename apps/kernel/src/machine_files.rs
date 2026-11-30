//! Files on the machines of one owner. A machine's files are listed, read in pages and copied
//! between machines by the kernel: the destination pulls from the source over the relay, so a
//! client or an agent only names the two ends. The kernel's own state and Vault are never part
//! of it.
mod watch;
pub(crate) use watch::{FileWatch, MAX_FILE_WATCH_PATHS};
mod jobs;
mod place;
mod records;
mod source;
mod staging;
mod state_guard;

#[cfg(test)]
mod tests;
#[cfg(all(test, target_os = "linux"))]
mod trash_volume_tests;

pub(crate) use jobs::{Interrupted, TransferJobs};
pub(crate) use place::Machine;
pub(crate) use source::{list_path, serve, unreadable_answer, FileSource, PeerFiles, PeerLink};
pub(crate) use state_guard::StateGuard;
