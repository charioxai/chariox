use std::path::PathBuf;

pub struct WorkspaceLiveSyncWorkspaceContext {
    pub root: PathBuf,
    pub identity: crate::io::WorkspaceIdentity,
    pub generation: u64,
    pub identity_changed: bool,
    pub valid: bool,
}
