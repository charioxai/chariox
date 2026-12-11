//! Local 1037 (row 989): the provider CLIs this kernel launches, one row per install on its
//! machine, with the newest official release and whether the person can update it. The kernel
//! only reports; nothing installs without an explicit update (a later slice).
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListComponentUpdatesRequest {
    /// Asks for a coalesced release check. The answer is the current state at once; the
    /// check's result arrives as `component_updates_changed`.
    pub check_now: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkipComponentUpdateRequest {
    pub install_id: String,
    /// The release the person saw; a newer one since answers the current state unchanged.
    pub expected_available_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentUpdateEntry {
    /// Stable per machine and install; never a path.
    pub install_id: String,
    pub machine_id: String,
    pub component_id: ComponentId,
    /// The kernels of this machine that launch from this install, this one included.
    pub serving_kernel_ids: Vec<String>,
    pub installed_version: Option<String>,
    /// The newest release the person has not skipped, when it is newer than the installed one.
    pub available_version: Option<String>,
    pub install_method: InstallMethod,
    pub status: ComponentUpdateStatus,
    /// What to run, for a `manual` row only.
    pub manual_instruction: Option<String>,
    /// The last successful release check of this install, from any kernel serving it.
    pub last_checked_at_ms: Option<u64>,
    /// Rises with every change of this install's shared record; the newest wins across kernels.
    pub revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentId {
    Claude,
    Codex,
    Opencode,
    Antigravity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMethod {
    Npm,
    Homebrew,
    Standalone,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentUpdateStatus {
    Current,
    /// The kernel can install the newer release on the person's request.
    Available,
    /// A newer release exists, installed by the person with `manual_instruction`.
    Manual,
}
