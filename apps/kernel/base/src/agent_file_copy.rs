//! `chariox.file.copy`: a file moves byte for byte between a home agent's workspace and the
//! workspace of one of its leased agents on another kernel, over the execution-lease link. The
//! bytes never pass through a model: the caller names two paths and gets back a size and a
//! SHA-256. The file travels in the Environment import's slices, every slice bound to the
//! source's revision, and lands through the Kernel Files staging engine, which publishes it only
//! when the assembled file has the source's digest.
mod place;
mod transfer;
#[cfg(test)]
pub(crate) use transfer::set_land_blocking_hook_for_test;
mod workspace_path;
mod workspace_slices;

#[cfg(test)]
mod tests;

pub use place::Place;
pub use transfer::{
    patiently, pull, push, CancelToken, Control, Copied, CopyOptions, LinkError, RemoteSource,
    RemoteWorkspace, CANCELED, UNREACHABLE_ADVICE,
};
pub use workspace_path::Access;
#[cfg(any(test, feature = "test-support"))]
pub use workspace_slices::SLICE_BYTES;
pub use workspace_slices::{
    discard, read_slice, revision, staging_of, write_slice, SourceSlice, WriteSlice,
};

use std::path::PathBuf;

/// The workspace of an agent on this kernel, as a copy may use it.
#[derive(Debug, Clone)]
pub struct Workspace {
    pub root: PathBuf,
    /// A plan-mode agent reads but never receives files.
    pub read_only: bool,
}
