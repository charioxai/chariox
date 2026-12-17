use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};

use flate2::{Compression, GzBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::DaemonError;

const DEVELOPMENT_CONTEXT_SCHEMA_VERSION: u32 = 2;
const DIRECTORY_CONTEXT_SCHEMA_VERSION: u32 = 3;
const VAULT_CONTEXT_SCHEMA_VERSION: u32 = 5;
const MAX_OVERLAY_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Size totals are admitted against real disk and memory (`managed_context::limits`), never a constant;
/// per-file and parser bounds stay with their parsers.
const UNBOUNDED_BYTES: u64 = u64::MAX;
const MAX_ARCHIVE_PATH_BYTES: usize = 4096;
const MAX_GIT_BUNDLE_HEADER_BYTES: usize = 1024 * 1024;
const MAX_GIT_BUNDLE_HEADER_RECORDS: usize = 4096;
const MAX_CONTEXT_IDENTIFIER_BYTES: usize = 4096;
const MAX_TARGET_DIRECTORY_BASE_BYTES: usize = 200;
const MAX_GIT_NUL_RECORD_BYTES: usize = 64 * 1024;
const MAX_CONTEXT_IGNORE_BYTES: u64 = 256 * 1024;
const MAX_CONTEXT_IGNORE_PATTERNS: usize = 1024;
const MAX_CONTEXT_IGNORE_PATTERN_BYTES: usize = 4096;
const MAX_MANIFEST_BYTES: usize = 64 * 1024 * 1024;
const MAX_GIT_TEXT_BYTES: usize = 64 * 1024;
const MAX_GIT_COMMAND_OUTPUT_BYTES: usize = MAX_OVERLAY_FILE_BYTES as usize + 64 * 1024;
const MAX_GIT_ERROR_BYTES: usize = 64 * 1024;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevelopmentRepositoryRole {
    Primary,
    Supporting,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevelopmentWorkspaceKind {
    #[default]
    Git,
    Directory,
}

impl DevelopmentWorkspaceKind {
    pub(crate) fn is_git(&self) -> bool {
        *self == Self::Git
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevelopmentRepositorySelection {
    pub workspace_id: String,
    pub worktree_id: Option<String>,
    pub worktree_path: PathBuf,
    pub role: DevelopmentRepositoryRole,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DevelopmentSourceRepositoryBinding {
    pub role: DevelopmentRepositoryRole,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevelopmentContextExportRequest {
    pub project_id: String,
    pub repositories: Vec<DevelopmentRepositorySelection>,
    pub archive_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevelopmentContextManifest {
    pub schema_version: u32,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub repositories: Vec<DevelopmentRepositoryManifest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vault_artifacts: Vec<vault_artifacts::VaultArtifact>,
}

/// The authenticated target a development layer's Vault artifacts are opened for.
#[derive(Clone)]
pub(crate) struct ContextImportAuthority {
    pub config: crate::config::DaemonConfig,
    pub context_id: String,
    pub source_kernel_id: String,
    pub source_key_thumbprint: String,
    pub target_kernel_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevelopmentRepositoryManifest {
    #[serde(default, skip_serializing_if = "DevelopmentWorkspaceKind::is_git")]
    pub workspace_kind: DevelopmentWorkspaceKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directories: Vec<String>,
    pub repository_id: String,
    pub source_binding_sha256: String,
    pub logical_name: String,
    pub role: DevelopmentRepositoryRole,
    pub target_directory: String,
    pub head_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info_exclude: Option<String>,
    pub bundle_path: String,
    pub bundle_sha256: String,
    pub bundle_size_bytes: u64,
    pub overlay: Vec<DevelopmentOverlayEntry>,
    pub overlay_size_bytes: u64,
}

fn source_repository_binding_sha256(binding: &DevelopmentSourceRepositoryBinding) -> String {
    let bytes = serde_json::to_vec(binding).expect("source repository binding is serializable");
    sha256_bytes(&bytes)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevelopmentOverlayEntry {
    pub path: String,
    pub index: DevelopmentFileState,
    pub worktree: DevelopmentFileState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DevelopmentFileState {
    Absent,
    File {
        object_path: String,
        sha256: String,
        size_bytes: u64,
        executable: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevelopmentSourceRepositoryMapping {
    pub source_workspace_id: String,
    pub repository_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevelopmentContextExportResult {
    pub manifest: DevelopmentContextManifest,
    pub archive_path: PathBuf,
    pub archive_sha256: String,
    pub archive_size_bytes: u64,
    pub source_repositories: Vec<DevelopmentSourceRepositoryMapping>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevelopmentContextImportRequest {
    pub archive_path: PathBuf,
    pub expected_archive_sha256: String,
    pub expected_project_id: String,
    pub expected_source_repositories: Option<Vec<DevelopmentSourceRepositoryBinding>>,
    pub destination_root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DevelopmentImportedRepository {
    #[serde(default, skip_serializing_if = "DevelopmentWorkspaceKind::is_git")]
    pub workspace_kind: DevelopmentWorkspaceKind,
    pub repository_id: String,
    pub role: DevelopmentRepositoryRole,
    pub target_directory: String,
    pub destination_path: PathBuf,
    pub head_sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevelopmentContextImportResult {
    pub manifest: DevelopmentContextManifest,
    pub destination_root: PathBuf,
    pub primary_repository_id: String,
    pub repositories: Vec<DevelopmentImportedRepository>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DevelopmentContextPublicationReceipt {
    pub schema_version: u32,
    pub publication_id: String,
    pub archive_sha256: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub destination_root: PathBuf,
    pub primary_repository_id: String,
    #[serde(default)]
    pub source_repository_binding_sha256s: Vec<String>,
    pub repositories: Vec<DevelopmentImportedRepository>,
}

pub(crate) const MAX_DEVELOPMENT_PROJECT_NAME_CHARS: usize = 120;

pub(crate) fn validate_optional_project_name(
    name: Option<&str>,
) -> Result<Option<String>, DaemonError> {
    let Some(name) = name else {
        return Ok(None);
    };
    let normalized = name.trim();
    if normalized.is_empty() {
        return Err(context_error(
            "development context project name cannot be empty",
        ));
    }
    if normalized.chars().count() > MAX_DEVELOPMENT_PROJECT_NAME_CHARS {
        return Err(context_error(format!(
            "development context project name cannot exceed {MAX_DEVELOPMENT_PROJECT_NAME_CHARS} characters"
        )));
    }
    if normalized.chars().any(char::is_control) {
        return Err(context_error(
            "development context project name cannot contain control characters",
        ));
    }
    Ok(Some(normalized.to_string()))
}

pub(super) fn validate_optional_info_exclude(exclude: Option<&str>) -> Result<(), DaemonError> {
    let Some(contents) = exclude else {
        return Ok(());
    };
    if contents.len() as u64 > MAX_CONTEXT_IGNORE_BYTES {
        return Err(context_error(format!(
            "development context repository exclude rules are {} bytes; maximum is {MAX_CONTEXT_IGNORE_BYTES}",
            contents.len()
        )));
    }
    if contents.contains('\0') {
        return Err(context_error(
            "development context repository exclude rules cannot contain NUL bytes",
        ));
    }
    Ok(())
}

pub(super) fn has_effective_git_exclude_rules(contents: &str) -> bool {
    contents.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && !trimmed.starts_with('#')
    })
}

struct ManifestMemoryBudget {
    used_bytes: usize,
}

impl ManifestMemoryBudget {
    fn new() -> Self {
        Self { used_bytes: 0 }
    }

    fn consume(&mut self, bytes: usize) -> Result<(), DaemonError> {
        self.used_bytes = self.used_bytes.saturating_add(bytes);
        if self.used_bytes > MAX_MANIFEST_BYTES {
            return Err(context_error(format!(
                "development context manifest metadata exceeds {MAX_MANIFEST_BYTES} bytes"
            )));
        }
        Ok(())
    }
}

mod archive;
pub(crate) mod directory;
mod export;
mod git;
mod import;
mod import_archive;
mod import_materialize;
mod overlay;
mod source_snapshot;
pub(crate) mod vault_artifacts;
pub(crate) use export::{export_development_context_with_vault, publish_archive_no_clobber};

use archive::write_archive;
pub use export::export_development_context;
use git::{
    charge_overlay_materialization, create_git_bundle, ensure_worktree_root, git_blob_size,
    git_bytes, git_bytes_isolated, git_optional_text, git_output, git_output_isolated, git_text,
    git_text_isolated, inspect_export_repository, inspect_import_repository, reject_lfs_attributes,
    reject_lfs_pointer, split_nul, stream_git_nul_records, verify_git_bundle,
    verify_git_bundle_isolated, RepositoryMaterializationEstimate,
};
pub use import::import_development_context;
#[cfg(test)]
pub(crate) use import::retention_faults;
pub(crate) use import::{
    cleanup_development_context_publication, cleanup_development_context_publication_staging,
    cleanup_development_context_publications, cleanup_development_context_staging_units,
    cleanup_legacy_development_context_publication,
    cleanup_present_development_context_publications, development_unit_publication_id,
    development_unit_root, import_development_context_with_authority,
    import_development_context_with_publication, recover_development_context_publication,
    recover_pruned_development_context_publication,
    recover_pruned_development_context_publication_for_cleanup,
    recover_pruned_mutable_development_context_publication, register_transfer_workspaces_parent,
    release_development_context_publication, retain_development_context_publication,
    MAX_PUBLICATION_RECEIPT_BYTES,
};
use import_archive::{extract_and_verify_archive, validate_git_oid};
use import_materialize::{materialize_prepared_repository, prepare_repository};
use overlay::{export_overlay, validate_relative_path};

/// MP-08 / MP-11: credential admission inspects exactly the artifacts import
/// accepts: complete multi-member decoding, strict tar and manifest binding.
pub(crate) fn extract_verified_development_archive(
    archive_path: &Path,
    expected_project_id: &str,
    expected_source_repositories: Option<&[DevelopmentSourceRepositoryBinding]>,
    artifacts_root: &Path,
) -> Result<DevelopmentContextManifest, DaemonError> {
    let archive = File::open(archive_path)
        .map_err(|error| context_io_error("open development context archive", error))?;
    create_private_directory(artifacts_root)?;
    extract_and_verify_archive(
        archive,
        expected_project_id,
        expected_source_repositories,
        artifacts_root,
    )
}

fn create_private_directory(path: &Path) -> Result<(), DaemonError> {
    crate::private_directory::create(path)
        .map_err(|error| context_io_error("create private directory", error))
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), DaemonError> {
    let mut file = private_create_new(path)?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|error| context_io_error("write private file", error))
}

fn private_create_new(path: &Path) -> Result<File, DaemonError> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|error| context_io_error("create private file", error))
}

fn create_unique_private_directory(parent: &Path, prefix: &str) -> Result<PathBuf, DaemonError> {
    let timestamp = crate::session::unix_epoch_ms();
    for salt in 0_u64.. {
        let candidate = parent.join(format!("{prefix}-{timestamp}-{salt}"));
        match fs::create_dir(&candidate) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Err(error) =
                        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o700))
                    {
                        let _ = fs::remove_dir(&candidate);
                        return Err(context_io_error("secure private staging directory", error));
                    }
                }
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(context_io_error("create private staging directory", error)),
        }
    }
    unreachable!("temporary path salt space is unbounded")
}

fn sha256_file(path: &Path) -> Result<String, DaemonError> {
    let mut file =
        File::open(path).map_err(|error| context_io_error("open file for hash", error))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| context_io_error("read file for hash", error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(unix)]
fn file_is_executable(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn file_is_executable(_metadata: &fs::Metadata) -> bool {
    false
}

fn context_error(message: impl Into<String>) -> DaemonError {
    DaemonError::ManagedContext {
        code: "invalid_managed_context",
        operation: "managed development context",
        message: message.into(),
        retryable: false,
    }
}

fn context_io_error(operation: &'static str, error: io::Error) -> DaemonError {
    DaemonError::ManagedContext {
        code: "managed_context_unavailable",
        operation,
        message: error.to_string(),
        retryable: true,
    }
}
#[cfg(test)]
mod tests;
