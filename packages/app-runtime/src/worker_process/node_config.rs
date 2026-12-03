//! Private supervisor/worker launch ABI for contained Node.js LTS workers.
//! No client-supplied paths or unverified code.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeMigration {
    pub from: u32,
    pub to: u32,
    pub entry: String,
    pub digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeLaunch {
    pub generation: String,
    pub installation_id: String,
    pub release_digest: String,
    pub manifest: chariox_app_package::v2::ManifestV2,
    /// Immutable verified payload directory of the leased release (read-only).
    pub release_root: String,
    /// Verified entry script digest inside `release_root`.
    pub entry_digest: String,
    /// Supervisor-owned installation directory containing `data/` and `tmp/` (read-write).
    #[serde(default)]
    pub installation_root: Option<String>,
    /// Pinned Node.js LTS executable path verified by the kernel supervisor.
    pub node_binary: String,
    /// Hard memory ceiling in bytes enforced via cgroup v2 (Linux) + RSS watchdog (Linux/macOS).
    #[serde(default = "default_memory_limit_bytes")]
    pub memory_limit_bytes: u64,
    /// Signed Node migration steps to run before `worker.ready`.
    #[serde(default)]
    pub migrations: Vec<NodeMigration>,
}

fn default_memory_limit_bytes() -> u64 {
    super::WORKER_MEMORY_LIMIT_BYTES
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeRuntimeIdentity {
    pub worker_build: String,
    pub node_version: String,
    pub node_sha256: String,
}
