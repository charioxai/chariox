use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::development::{
    import_development_context_with_authority, recover_development_context_publication,
    DevelopmentContextImportRequest, DevelopmentContextPublicationReceipt,
    DevelopmentRepositoryRole, DevelopmentSourceRepositoryBinding, MAX_PUBLICATION_RECEIPT_BYTES,
};
use super::event_connections::{
    self, EventConnectionRecord, ManagedContextEventConnectionImportTarget,
    ManagedContextEventConnectionReceipt, MAX_EVENT_CONNECTION_COMPONENT_BYTES,
};
use super::kernel::{
    cleanup_kernel_context_import, configured_managed_kernel_context_paths, import_kernel_context,
    KernelContextImportReceipt, KernelContextImportRequest, KernelContextSnapshot,
};
use super::scm::{
    materialize_git_credentials, receipt_for_materialization, rollback_git_credentials,
    validate_materializations as validate_git_credential_materializations,
    validate_selection as validate_git_credential_selection, GitCredentialCommandContext,
    GitCredentialMaterialization, ManagedContextGitCredentialReceipt,
};
use crate::account_profile::{
    provider_account_materialization_sha256, ManagedContextProviderAccountReceipt,
    ProviderAccountMaterialization, ProviderAccountProfileRegistry, VaultLoginOpen,
};
use crate::error::DaemonError;
use crate::provider_vault_login::{
    materialization_sha256 as vault_login_materialization_sha256, VaultLoginMaterialization,
};
use crate::secret::TransferredVaultSourceBinding;

const PACKAGE_SCHEMA_VERSION: u32 = 5;
const LEGACY_PACKAGE_SCHEMA_VERSIONS: [u32; 2] = [2, 3];
const PACKAGE_MAGIC: &[u8; 16] = b"CHARIOXCTXPKG1\r\n";
const PACKAGE_TRAILER: &[u8; 16] = b"CHARIOXCTXEND1\r\n";
const MAX_PLAN_BINDING_BYTES: usize = 72 * 1024;
const MAX_MANIFEST_BYTES: usize = MAX_PLAN_BINDING_BYTES + 24 * 1024;
pub(crate) const MAX_PROVIDER_ACCOUNT_COMPONENT_BYTES: u64 = 24 * 1024 * 1024;
pub(crate) const MAX_GIT_CREDENTIAL_COMPONENT_BYTES: u64 = 1024 * 1024;
/// One copy carries at most this many Projects; each has its own archive and publication.
pub(crate) const MAX_MANAGED_CONTEXT_PROJECTS: usize = 16;
/// Development and kernel components have no product size ceiling: the manifest declares each size
/// and digest, the receiver verifies both, and the volume's free space admits the copy.
const UNBOUNDED_COMPONENT_BYTES: u64 = u64::MAX;

#[derive(Clone, PartialEq)]
pub enum ManagedContextPackageKernel {
    Empty,
    FromKernel(Box<KernelContextSnapshot>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedContextPackageDevelopment {
    Empty,
    /// One archive per selected Project, in the order of the plan.
    FromSource {
        archives: Vec<ManagedContextPackageDevelopmentArchive>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedContextPackageDevelopmentArchive {
    pub archive_path: PathBuf,
    pub archive_sha256: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ManagedContextPackageProviderAccounts {
    None,
    Selected {
        materializations: Vec<ProviderAccountMaterialization>,
        /// Profiles whose login is a Vault credential, sealed for the target.
        vault_logins: Vec<VaultLoginMaterialization>,
        /// Row 582: the source Vault's key, sealed for the target kernel, when the target has no
        /// Vault of its own yet to write those logins into. The importer creates the Vault from it
        /// only if none exists, exactly as a client-created Vault would be.
        vault_seed: Option<Box<crate::secret::VaultKeySeed>>,
    },
}

/// The provider-account component as it is written into the package.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProviderAccountComponent {
    materializations: Vec<ProviderAccountMaterialization>,
    vault_logins: Vec<VaultLoginMaterialization>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vault_seed: Option<Box<crate::secret::VaultKeySeed>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ManagedContextPackageGitCredentials {
    None,
    Selected {
        materializations: Vec<GitCredentialMaterialization>,
    },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum ManagedContextPackageEventConnections {
    #[default]
    None,
    Selected {
        records: Vec<EventConnectionRecord>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedContextPlanBinding {
    pub context_id: String,
    pub plan_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<super::owner_managed::OwnerManagedDestination>,
    pub kernel_context: ManagedContextKernelSelection,
    pub development: ManagedContextDevelopmentSelection,
    #[serde(default)]
    pub provider_accounts: ManagedContextProviderAccountSelection,
    #[serde(default)]
    pub git_credentials: ManagedContextGitCredentialSelection,
    #[serde(
        default,
        skip_serializing_if = "ManagedContextEventConnectionSelection::is_none"
    )]
    pub event_connections: ManagedContextEventConnectionSelection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedContextKernelSelection {
    Empty,
    SourceKernel,
    SourceKernelWithoutCredentials,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ManagedContextDevelopmentSelection {
    Empty,
    SourceProjects {
        projects: Vec<ManagedContextSourceProject>,
    },
}

impl ManagedContextDevelopmentSelection {
    pub(crate) fn source_project_count(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::SourceProjects { projects } => projects.len(),
        }
    }

    pub(crate) fn source_project(
        project_id: String,
        repositories: Vec<DevelopmentSourceRepositoryBinding>,
    ) -> Self {
        Self::SourceProjects {
            projects: vec![ManagedContextSourceProject {
                project_id,
                repositories,
            }],
        }
    }

    /// Slices and agent moves work on exactly one Project; a transfer may carry several.
    pub(crate) fn single_source_project(
        &self,
    ) -> Option<(&str, &[DevelopmentSourceRepositoryBinding])> {
        match self {
            Self::SourceProjects { projects } if projects.len() == 1 => {
                Some((&projects[0].project_id, &projects[0].repositories))
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedContextSourceProject {
    pub project_id: String,
    pub repositories: Vec<DevelopmentSourceRepositoryBinding>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ManagedContextProviderAccountSelection {
    #[default]
    None,
    Selected {
        accounts: Vec<ManagedContextProviderAccount>,
    },
    /// Row 582: every login of the owner on the source kernel. The source resolves it when it
    /// exports, so the package payload (not the plan) names the accounts that were installed.
    All,
}

/// The most logins one `All` install may carry; the component byte bound applies as well.
pub const MAX_ALL_PROVIDER_ACCOUNTS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedContextProviderAccount {
    pub provider: String,
    pub account_profile: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ManagedContextGitCredentialSelection {
    #[default]
    None,
    Selected {
        credential_ids: Vec<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ManagedContextEventConnectionSelection {
    #[default]
    None,
    Selected {
        connection_ids: Vec<String>,
    },
}

impl ManagedContextEventConnectionSelection {
    /// A selection that names nothing is left out of every serialized plan, so
    /// requests and plans that do not use the item keep their earlier shape.
    pub fn is_none(&self) -> bool {
        *self == Self::None
    }
}

impl std::fmt::Debug for ManagedContextPackageKernel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => formatter.write_str("Empty"),
            Self::FromKernel(snapshot) => {
                formatter.debug_tuple("FromKernel").field(snapshot).finish()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManagedContextPackageExportRequest {
    pub plan: ManagedContextPlanBinding,
    pub target_environment_id: String,
    pub source_kernel_id: String,
    pub source_key_thumbprint: String,
    pub target_kernel_id: String,
    pub target_key_thumbprint: String,
    pub development: ManagedContextPackageDevelopment,
    pub kernel_context: ManagedContextPackageKernel,
    pub provider_accounts: ManagedContextPackageProviderAccounts,
    pub git_credentials: ManagedContextPackageGitCredentials,
    pub event_connections: ManagedContextPackageEventConnections,
    pub package_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedContextPackageExportResult {
    pub plan: ManagedContextPlanBinding,
    pub package_path: PathBuf,
    pub package_sha256: String,
    pub package_size_bytes: u64,
    pub development_archive_sha256s: Vec<String>,
    pub kernel_context_snapshot_sha256: Option<String>,
    pub provider_accounts_sha256: Option<String>,
    pub git_credentials_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManagedContextPackageBinding {
    pub plan: ManagedContextPlanBinding,
    pub target_environment_id: String,
    pub source_kernel_id: String,
    pub source_key_thumbprint: String,
    pub target_kernel_id: String,
    pub target_key_thumbprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManagedContextPackageImportRequest {
    pub package_path: PathBuf,
    pub expected_package_sha256: String,
    pub expected_binding: ManagedContextPackageBinding,
}

#[derive(Clone)]
pub(crate) struct ManagedContextPackageApplicationRequest {
    pub transfer_id: String,
    pub package_path: PathBuf,
    pub expected_package_sha256: String,
    pub expected_binding: ManagedContextPackageBinding,
    pub development_destination_root: PathBuf,
    pub target_private_key: String,
    pub context_import_target: Option<crate::config::DaemonConfig>,
    pub provider_account_target: Option<ManagedContextProviderAccountImportTarget>,
    pub git_credential_target: Option<ManagedContextGitCredentialImportTarget>,
    pub event_connection_target: Option<ManagedContextEventConnectionImportTarget>,
}

#[derive(Clone)]
pub(crate) struct ManagedContextProviderAccountImportTarget {
    pub registry: ProviderAccountProfileRegistry,
    pub owner_user_id: String,
    /// The target's own configuration, whose Vault receives a transferred Vault login.
    pub config: crate::config::DaemonConfig,
}

#[derive(Debug, Clone)]
pub(crate) struct ManagedContextGitCredentialImportTarget {
    pub command_context: GitCredentialCommandContext,
}

impl std::fmt::Debug for ManagedContextProviderAccountImportTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ManagedContextProviderAccountImportTarget")
            .field("owner_user_id", &self.owner_user_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ManagedContextPackageApplicationRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ManagedContextPackageApplicationRequest")
            .field("transfer_id", &self.transfer_id)
            .field("package_path", &self.package_path)
            .field("expected_package_sha256", &self.expected_package_sha256)
            .field("expected_binding", &self.expected_binding)
            .field(
                "development_destination_root",
                &self.development_destination_root,
            )
            .field("target_private_key", &"[REDACTED]")
            .field("provider_account_target", &self.provider_account_target)
            .field("git_credential_target", &self.git_credential_target)
            .field("event_connection_target", &self.event_connection_target)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ManagedContextPackageImportReceipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<crate::managed_context::owner_managed::OwnerManagedDestination>,
    pub schema_version: u32,
    pub transfer_id: String,
    pub package_sha256: String,
    pub plan_digest: String,
    pub development: ManagedContextImportedDevelopment,
    pub kernel_context: ManagedContextImportedKernelContext,
    #[serde(default)]
    pub provider_accounts: ManagedContextImportedProviderAccounts,
    #[serde(default)]
    pub git_credentials: ManagedContextImportedGitCredentials,
    #[serde(default)]
    pub event_connections: ManagedContextImportedEventConnections,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ManagedContextImportedProviderAccounts {
    #[default]
    None,
    Selected {
        accounts: Vec<ManagedContextProviderAccountReceipt>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ManagedContextImportedGitCredentials {
    #[default]
    None,
    Selected {
        credentials: Vec<ManagedContextGitCredentialReceipt>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ManagedContextImportedEventConnections {
    #[default]
    None,
    Selected {
        connections: Vec<ManagedContextEventConnectionReceipt>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)] // A short-lived serialized receipt, not a hot value.
pub(crate) enum ManagedContextImportedKernelContext {
    Empty,
    FromKernel { receipt: KernelContextImportReceipt },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ManagedContextImportedDevelopment {
    Empty,
    FromSource {
        projects: Vec<ManagedContextImportedProject>,
    },
}

impl ManagedContextImportedDevelopment {
    pub(crate) fn project_names(&self) -> Vec<Option<String>> {
        match self {
            Self::Empty => Vec::new(),
            Self::FromSource { projects } => projects
                .iter()
                .map(|project| project.receipt.project_name.clone())
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ManagedContextImportedProject {
    pub project_id: String,
    pub receipt: DevelopmentContextPublicationReceipt,
}

#[derive(Debug)]
pub(crate) struct ExtractedManagedContextPackage {
    pub development: ExtractedManagedContextDevelopment,
    pub kernel_context: ManagedContextPackageKernel,
    pub provider_accounts: ManagedContextPackageProviderAccounts,
    pub git_credentials: ManagedContextPackageGitCredentials,
    pub event_connections: ManagedContextPackageEventConnections,
    _cleanup: PackageExtractionCleanup,
}

#[derive(Debug)]
pub(crate) enum ExtractedManagedContextDevelopment {
    Empty,
    FromSource {
        archives: Vec<ExtractedManagedContextDevelopmentArchive>,
    },
}

#[derive(Debug)]
pub(crate) struct ExtractedManagedContextDevelopmentArchive {
    pub archive_path: PathBuf,
    pub archive_sha256: String,
}

#[cfg(test)]
impl ExtractedManagedContextPackage {
    pub(crate) fn component_root(&self) -> &Path {
        &self._cleanup.root
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManagedContextPackageManifest {
    schema_version: u32,
    plan: ManagedContextPlanBinding,
    target_environment_id: String,
    source_kernel_id: String,
    source_key_thumbprint: String,
    target_kernel_id: String,
    target_key_thumbprint: String,
    development: DevelopmentContextComponentManifest,
    kernel_context: KernelContextComponentManifest,
    #[serde(default)]
    provider_accounts: ProviderAccountComponentManifest,
    #[serde(default)]
    git_credentials: GitCredentialComponentManifest,
    #[serde(default)]
    event_connections: EventConnectionComponentManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum DevelopmentContextComponentManifest {
    Empty,
    FromSource {
        components: Vec<DevelopmentArchiveComponentManifest>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DevelopmentArchiveComponentManifest {
    size_bytes: u64,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum KernelContextComponentManifest {
    Empty,
    FromKernel {
        size_bytes: u64,
        sha256: String,
        snapshot_sha256: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ProviderAccountComponentManifest {
    #[default]
    None,
    Selected {
        size_bytes: u64,
        sha256: String,
        account_count: usize,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum GitCredentialComponentManifest {
    #[default]
    None,
    Selected {
        size_bytes: u64,
        sha256: String,
        credential_count: usize,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum EventConnectionComponentManifest {
    #[default]
    None,
    Selected {
        size_bytes: u64,
        sha256: String,
        connection_count: usize,
    },
}

pub fn export_managed_context_package(
    request: ManagedContextPackageExportRequest,
) -> Result<ManagedContextPackageExportResult, DaemonError> {
    let binding = ManagedContextPackageBinding {
        plan: request.plan,
        target_environment_id: request.target_environment_id,
        source_kernel_id: request.source_kernel_id,
        source_key_thumbprint: request.source_key_thumbprint,
        target_kernel_id: request.target_kernel_id,
        target_key_thumbprint: request.target_key_thumbprint,
    };
    validate_binding(&binding)?;
    validate_supported_package_plan(&binding.plan)?;
    validate_output_path(&request.package_path)?;

    let (mut development, development_manifest, development_sha256s) = match request.development {
        ManagedContextPackageDevelopment::Empty => {
            if !matches!(
                binding.plan.development,
                ManagedContextDevelopmentSelection::Empty
            ) {
                return Err(package_error(
                    "managed context package omits the selected development context",
                ));
            }
            (
                Vec::new(),
                DevelopmentContextComponentManifest::Empty,
                Vec::new(),
            )
        }
        ManagedContextPackageDevelopment::FromSource { archives } => {
            let ManagedContextDevelopmentSelection::SourceProjects { projects } =
                &binding.plan.development
            else {
                return Err(package_error(
                    "managed context package includes unselected development context",
                ));
            };
            if archives.len() != projects.len() {
                return Err(package_error(
                    "managed context package must carry one development archive per selected Project",
                ));
            }
            let mut opened = Vec::with_capacity(archives.len());
            let mut components = Vec::with_capacity(archives.len());
            let mut sha256s = Vec::with_capacity(archives.len());
            for ManagedContextPackageDevelopmentArchive {
                archive_path,
                archive_sha256,
            } in archives
            {
                validate_sha256(&archive_sha256, "development archive digest")?;
                let mut archive = open_regular_file_no_follow(&archive_path)?;
                let size = archive
                    .metadata()
                    .map_err(|error| package_io_error("inspect development archive", error))?
                    .len();
                if size == 0 {
                    return Err(package_error("development archive size is invalid"));
                }
                let actual_sha256 = hash_reader(&mut archive, size)?;
                if actual_sha256 != archive_sha256.to_ascii_lowercase() {
                    return Err(package_error(
                        "development archive digest does not match the requested digest",
                    ));
                }
                archive
                    .seek(SeekFrom::Start(0))
                    .map_err(|error| package_io_error("rewind development archive", error))?;
                opened.push((archive, size));
                components.push(DevelopmentArchiveComponentManifest {
                    size_bytes: size,
                    sha256: actual_sha256.clone(),
                });
                sha256s.push(actual_sha256);
            }
            (
                opened,
                DevelopmentContextComponentManifest::FromSource { components },
                sha256s,
            )
        }
    };

    let (kernel_bytes, kernel_manifest, kernel_snapshot_sha256) = match request.kernel_context {
        ManagedContextPackageKernel::Empty => {
            if binding.plan.kernel_context != ManagedContextKernelSelection::Empty {
                return Err(package_error(
                    "managed context package omits the selected kernel context",
                ));
            }
            (None, KernelContextComponentManifest::Empty, None)
        }
        ManagedContextPackageKernel::FromKernel(snapshot) => {
            if !matches!(
                binding.plan.kernel_context,
                ManagedContextKernelSelection::SourceKernel
                    | ManagedContextKernelSelection::SourceKernelWithoutCredentials
            ) {
                return Err(package_error(
                    "managed context package includes unselected kernel context",
                ));
            }
            validate_snapshot_binding(&snapshot, &binding)?;
            let bytes = serialize_bounded_json(
                &snapshot,
                usize::try_from(super::limits::memory_budget()).unwrap_or(usize::MAX),
            )?;
            let sha256 = sha256_bytes(&bytes);
            let snapshot_sha256 = snapshot.snapshot_sha256.clone();
            let manifest = KernelContextComponentManifest::FromKernel {
                size_bytes: bytes.len() as u64,
                sha256,
                snapshot_sha256: snapshot_sha256.clone(),
            };
            (Some(bytes), manifest, Some(snapshot_sha256))
        }
    };
    let (provider_account_bytes, provider_account_manifest, provider_accounts_sha256) =
        match request.provider_accounts {
            ManagedContextPackageProviderAccounts::None => {
                if !matches!(
                    binding.plan.provider_accounts,
                    ManagedContextProviderAccountSelection::None
                        | ManagedContextProviderAccountSelection::All
                ) {
                    return Err(package_error(
                        "managed context package omits the selected provider accounts",
                    ));
                }
                (None, ProviderAccountComponentManifest::None, None)
            }
            ManagedContextPackageProviderAccounts::Selected {
                materializations,
                vault_logins,
                vault_seed,
            } => {
                validate_provider_account_materializations(
                    &binding.plan,
                    &materializations,
                    &vault_logins,
                )?;
                if vault_seed.is_some() && vault_logins.is_empty() {
                    return Err(package_error(
                        "managed context Vault key seed needs a Vault login to carry",
                    ));
                }
                let account_count = materializations.len() + vault_logins.len();
                let bytes = serialize_bounded_json(
                    &ProviderAccountComponent {
                        materializations,
                        vault_logins,
                        vault_seed,
                    },
                    MAX_PROVIDER_ACCOUNT_COMPONENT_BYTES as usize,
                )?;
                let size_bytes = bytes.len() as u64;
                let sha256 = sha256_bytes(&bytes);
                (
                    Some(bytes),
                    ProviderAccountComponentManifest::Selected {
                        size_bytes,
                        sha256: sha256.clone(),
                        account_count,
                    },
                    Some(sha256),
                )
            }
        };
    let (git_credential_bytes, git_credential_manifest, git_credentials_sha256) =
        match request.git_credentials {
            ManagedContextPackageGitCredentials::None => {
                if !matches!(
                    binding.plan.git_credentials,
                    ManagedContextGitCredentialSelection::None
                ) {
                    return Err(package_error(
                        "managed context package omits the selected Git credentials",
                    ));
                }
                (None, GitCredentialComponentManifest::None, None)
            }
            ManagedContextPackageGitCredentials::Selected { materializations } => {
                validate_git_credential_materializations(
                    &binding.plan.git_credentials,
                    &materializations,
                )?;
                let bytes = serialize_bounded_json(
                    &materializations,
                    MAX_GIT_CREDENTIAL_COMPONENT_BYTES as usize,
                )?;
                let size_bytes = bytes.len() as u64;
                let sha256 = sha256_bytes(&bytes);
                let credential_count = materializations.len();
                (
                    Some(bytes),
                    GitCredentialComponentManifest::Selected {
                        size_bytes,
                        sha256: sha256.clone(),
                        credential_count,
                    },
                    Some(sha256),
                )
            }
        };
    let (event_connection_bytes, event_connection_manifest) = match request.event_connections {
        ManagedContextPackageEventConnections::None => {
            if !matches!(
                binding.plan.event_connections,
                ManagedContextEventConnectionSelection::None
            ) {
                return Err(package_error(
                    "managed context package omits the selected event connections",
                ));
            }
            (None, EventConnectionComponentManifest::None)
        }
        ManagedContextPackageEventConnections::Selected { records } => {
            event_connections::validate_records(&binding.plan.event_connections, &records)?;
            let bytes =
                serialize_bounded_json(&records, MAX_EVENT_CONNECTION_COMPONENT_BYTES as usize)?;
            let manifest = EventConnectionComponentManifest::Selected {
                size_bytes: bytes.len() as u64,
                sha256: sha256_bytes(&bytes),
                connection_count: records.len(),
            };
            (Some(bytes), manifest)
        }
    };
    let manifest = ManagedContextPackageManifest {
        schema_version: PACKAGE_SCHEMA_VERSION,
        plan: binding.plan,
        target_environment_id: binding.target_environment_id,
        source_kernel_id: binding.source_kernel_id,
        source_key_thumbprint: binding.source_key_thumbprint,
        target_kernel_id: binding.target_kernel_id,
        target_key_thumbprint: binding.target_key_thumbprint,
        development: development_manifest,
        kernel_context: kernel_manifest,
        provider_accounts: provider_account_manifest,
        git_credentials: git_credential_manifest,
        event_connections: event_connection_manifest,
    };
    let manifest_bytes = serialize_bounded_json(&manifest, MAX_MANIFEST_BYTES)?;

    let parent = request
        .package_path
        .parent()
        .ok_or_else(|| package_error("managed context package must have a parent directory"))?;
    fs::create_dir_all(parent)
        .map_err(|error| package_io_error("create managed context package parent", error))?;
    let canonical_parent = fs::canonicalize(parent)
        .map_err(|error| package_io_error("resolve managed context package parent", error))?;
    let file_name = request
        .package_path
        .file_name()
        .ok_or_else(|| package_error("managed context package must have a file name"))?;
    let destination = canonical_parent.join(file_name);
    if destination.exists() {
        return Err(package_error("managed context package already exists"));
    }
    let temporary = canonical_parent.join(format!(
        ".tmp-chariox-context-package-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    let file = create_private_file(&temporary)?;
    let mut cleanup = PackageFileCleanup::new(temporary.clone());
    let mut writer = HashingWriter::new(file, super::limits::disk_budget(&canonical_parent));
    writer
        .write_all(PACKAGE_MAGIC)
        .map_err(package_write_error)?;
    writer
        .write_all(&(manifest_bytes.len() as u32).to_be_bytes())
        .map_err(package_write_error)?;
    writer
        .write_all(&manifest_bytes)
        .map_err(package_write_error)?;
    for ((archive, size), expected_sha256) in development.iter_mut().zip(&development_sha256s) {
        let copied_development =
            copy_component(archive, &mut writer, *size, UNBOUNDED_COMPONENT_BYTES)?;
        if &copied_development != expected_sha256 {
            return Err(package_error(
                "development archive changed while composing the managed context package",
            ));
        }
    }
    if let Some(bytes) = kernel_bytes.as_deref() {
        writer.write_all(bytes).map_err(package_write_error)?;
    }
    if let Some(bytes) = provider_account_bytes.as_deref() {
        writer.write_all(bytes).map_err(package_write_error)?;
    }
    if let Some(bytes) = git_credential_bytes.as_deref() {
        writer.write_all(bytes).map_err(package_write_error)?;
    }
    if let Some(bytes) = event_connection_bytes.as_deref() {
        writer.write_all(bytes).map_err(package_write_error)?;
    }
    writer
        .write_all(PACKAGE_TRAILER)
        .map_err(package_write_error)?;
    let (mut file, package_size_bytes, package_sha256) = writer.finish();
    file.flush()
        .and_then(|_| file.sync_all())
        .map_err(|error| package_io_error("sync managed context package", error))?;
    super::development::publish_archive_no_clobber(&temporary, &destination, &canonical_parent)?;
    fs::remove_file(&temporary)
        .map_err(|error| package_io_error("remove managed context package staging", error))?;
    sync_directory(&canonical_parent)?;
    cleanup.keep();
    Ok(ManagedContextPackageExportResult {
        plan: manifest.plan,
        package_path: destination,
        package_sha256,
        package_size_bytes,
        development_archive_sha256s: development_sha256s,
        kernel_context_snapshot_sha256: kernel_snapshot_sha256,
        provider_accounts_sha256,
        git_credentials_sha256,
    })
}

// MP-08/MP-11: isolate owner imports, including preflight and recovery paths.
fn context_import_paths(
    plan: &ManagedContextPlanBinding,
    development_root: &Path,
) -> Result<(PathBuf, PathBuf), DaemonError> {
    if plan.destination.is_some() {
        let parent = development_root
            .parent()
            .ok_or_else(|| package_error("owner context root has no parent"))?;
        Ok((
            parent.join(format!("kernel-context-{}", plan.context_id)),
            parent.join("unused-vault"),
        ))
    } else {
        configured_managed_kernel_context_paths()
    }
}

fn owner_publication_root(
    plan: &ManagedContextPlanBinding,
) -> Result<Option<PathBuf>, DaemonError> {
    if plan.destination.is_some() {
        Ok(Some(
            crate::mcp::CharioxMcpRegistry::user_root()
                .and_then(|root| root.parent().map(Path::to_path_buf))
                .ok_or_else(|| package_error("target ordinary registry root is unavailable"))?,
        ))
    } else {
        Ok(None)
    }
}

/// The kernel context the package carries, and what undoes it if this application installed it.
fn import_package_kernel_context(
    request: &ManagedContextPackageApplicationRequest,
    extracted: &ExtractedManagedContextPackage,
) -> Result<
    (
        ManagedContextImportedKernelContext,
        Option<(KernelContextImportReceipt, PathBuf)>,
    ),
    DaemonError,
> {
    let ManagedContextPackageKernel::FromKernel(snapshot) = &extracted.kernel_context else {
        return Ok((ManagedContextImportedKernelContext::Empty, None));
    };
    let (capability_root, vault_path) = context_import_paths(
        &request.expected_binding.plan,
        &request.development_destination_root,
    )?;
    let context_existed = capability_root.exists();
    let rollback_vault_path = vault_path.clone();
    let receipt = import_kernel_context(KernelContextImportRequest {
        publication_root: owner_publication_root(&request.expected_binding.plan)?,
        snapshot: snapshot.as_ref().clone(),
        expected_source: TransferredVaultSourceBinding {
            context_id: request.expected_binding.plan.context_id.clone(),
            source_kernel_id: request.expected_binding.source_kernel_id.clone(),
            source_key_thumbprint: request.expected_binding.source_key_thumbprint.clone(),
        },
        target_kernel_id: request.expected_binding.target_kernel_id.clone(),
        target_private_key: request.target_private_key.clone(),
        capability_root,
        vault_path,
    })?;
    let rollback = (!context_existed).then(|| (receipt.clone(), rollback_vault_path));
    Ok((
        ManagedContextImportedKernelContext::FromKernel { receipt },
        rollback,
    ))
}

/// Vault logins are written into the receiving Vault. Refuse before anything is imported unless
/// the package installs that Vault itself (a transferred kernel context) or it is already open.
fn require_open_vault_for_carried_logins(
    request: &ManagedContextPackageApplicationRequest,
    extracted: &ExtractedManagedContextPackage,
) -> Result<(), DaemonError> {
    let ManagedContextPackageProviderAccounts::Selected {
        vault_logins,
        vault_seed,
        ..
    } = &extracted.provider_accounts
    else {
        return Ok(());
    };
    let installs_vault = matches!(
        &extracted.kernel_context,
        ManagedContextPackageKernel::FromKernel(snapshot) if snapshot.payload.vault.is_some()
    );
    match request.provider_account_target.as_ref() {
        // A Vault seed stands in for an open Vault while the receiving kernel has none at all, or
        // while an uncommitted prior attempt of this exact `context_id` owns the seed-created Vault
        // and is resuming after a target restart.
        Some(target) if !vault_logins.is_empty() && !installs_vault && vault_seed.is_some() => {
            if super::target_vault::target_vault_exists(&target.config)?
                && !super::target_vault::seed_vault_owned_by_context(
                    &target.config,
                    &request.expected_binding.plan.context_id,
                )
            {
                super::target_vault::require_open_target_vault(&target.config)
            } else {
                Ok(())
            }
        }
        Some(target) if !vault_logins.is_empty() && !installs_vault => {
            super::target_vault::require_open_target_vault(&target.config)
        }
        _ => Ok(()),
    }
}

pub(crate) fn apply_managed_context_package(
    request: ManagedContextPackageApplicationRequest,
) -> Result<ManagedContextPackageImportReceipt, DaemonError> {
    let extracted = extract_managed_context_package(ManagedContextPackageImportRequest {
        package_path: request.package_path.clone(),
        expected_package_sha256: request.expected_package_sha256.clone(),
        expected_binding: request.expected_binding.clone(),
    })?;
    if request.expected_binding.plan.destination.is_some() {
        if let (
            ExtractedManagedContextDevelopment::FromSource { archives },
            ManagedContextDevelopmentSelection::SourceProjects { projects },
        ) = (
            &extracted.development,
            &request.expected_binding.plan.development,
        ) {
            for (archive, project) in archives.iter().zip(projects) {
                super::credential_free::validate_development_archive(
                    &archive.archive_path,
                    &project.project_id,
                    Some(&project.repositories),
                )?;
            }
        }
    }
    preflight_import_receipt_capacity(&request, &extracted)?;
    require_open_vault_for_carried_logins(&request, &extracted)?;
    // MP-08 / MP-10 / MP-11: Install/unlock the transferred Vault first: provider logins and
    // selected Project values are committed to that target-owned Vault.
    let (kernel_context, kernel_context_rollback) =
        import_package_kernel_context(&request, &extracted)?;
    let rollback_kernel_context = || match &kernel_context_rollback {
        Some((receipt, vault_path)) => {
            cleanup_kernel_context_import(receipt, vault_path, &request.target_private_key)
        }
        None => Ok(()),
    };
    let provider_accounts = match import_provider_accounts(&request, &extracted.provider_accounts) {
        Ok(accounts) => accounts,
        Err(error) => {
            if let Err(rollback_error) = rollback_kernel_context() {
                return Err(package_unavailable(format!(
                    "{error}; roll back kernel context: {rollback_error}"
                )));
            }
            return Err(error);
        }
    };
    let git_credentials = match import_git_credentials(&request, &extracted.git_credentials) {
        Ok(credentials) => credentials,
        Err(error) => {
            let rollback = run_import_rollbacks(
                rollback_kernel_context,
                || Ok(()),
                || {
                    rollback_imported_provider_accounts(
                        request.provider_account_target.as_ref(),
                        &provider_accounts,
                        Some(&request.expected_binding.plan.context_id),
                    )
                },
                || Ok(()),
            );
            if let Err(rollback_error) = rollback {
                return Err(package_unavailable(format!("{error}; {rollback_error}")));
            }
            return Err(error);
        }
    };
    let event_connections = match import_event_connections(&request, &extracted.event_connections) {
        Ok(connections) => connections,
        Err(error) => {
            let rollback = run_import_rollbacks(
                rollback_kernel_context,
                || {
                    rollback_imported_git_credentials(
                        request.git_credential_target.as_ref(),
                        &git_credentials,
                    )
                },
                || {
                    rollback_imported_provider_accounts(
                        request.provider_account_target.as_ref(),
                        &provider_accounts,
                        Some(&request.expected_binding.plan.context_id),
                    )
                },
                || Ok(()),
            );
            if let Err(rollback_error) = rollback {
                return Err(package_unavailable(format!("{error}; {rollback_error}")));
            }
            return Err(error);
        }
    };
    let imported_development = (|| {
        let development = match (
            &extracted.development,
            &request.expected_binding.plan.development,
        ) {
            (
                ExtractedManagedContextDevelopment::Empty,
                ManagedContextDevelopmentSelection::Empty,
            ) => ManagedContextImportedDevelopment::Empty,
            (
                ExtractedManagedContextDevelopment::FromSource { archives },
                ManagedContextDevelopmentSelection::SourceProjects { projects },
            ) if archives.len() == projects.len() => {
                let import_authority = request
                    .context_import_target
                    .as_ref()
                    .map(|config| {
                        let mut config = config.clone();
                        if request.expected_binding.plan.destination.is_none()
                            && matches!(
                                &extracted.kernel_context,
                                ManagedContextPackageKernel::FromKernel(_)
                            )
                        {
                            let (_, vault_path) = configured_managed_kernel_context_paths()?;
                            config.user_config.credential_vault.backend =
                                crate::config::CredentialVaultBackend::CharioxEncrypted;
                            config.user_config.credential_vault.path =
                                vault_path.to_string_lossy().into_owned();
                        }
                        Ok::<_, DaemonError>(super::development::ContextImportAuthority {
                            config,
                            context_id: request.expected_binding.plan.context_id.clone(),
                            source_kernel_id: request.expected_binding.source_kernel_id.clone(),
                            source_key_thumbprint: request
                                .expected_binding
                                .source_key_thumbprint
                                .clone(),
                            target_kernel_id: request.expected_binding.target_kernel_id.clone(),
                        })
                    })
                    .transpose()?;
                let mut imported = Vec::with_capacity(projects.len());
                for (index, (archive, project)) in archives.iter().zip(projects).enumerate() {
                    let publication_id = super::development::development_unit_publication_id(
                        &request.transfer_id,
                        index,
                    );
                    let development_request = DevelopmentContextImportRequest {
                        archive_path: archive.archive_path.clone(),
                        expected_archive_sha256: archive.archive_sha256.clone(),
                        expected_project_id: project.project_id.clone(),
                        expected_source_repositories: Some(project.repositories.clone()),
                        destination_root: super::development::development_unit_root(
                            &request.development_destination_root,
                            index,
                        ),
                    };
                    let receipt = match recover_development_context_publication(
                        &development_request,
                        &publication_id,
                    )
                    .and_then(|recovered| match recovered {
                        Some(receipt) => Ok(receipt),
                        None => import_development_context_with_authority(
                            development_request,
                            publication_id.clone(),
                            import_authority.as_ref(),
                            index,
                        ),
                    }) {
                        Ok(receipt) => receipt,
                        Err(error) => {
                            // The Projects already published go with the failed one: a copy lands whole or not at all.
                            return match super::development::cleanup_development_context_publications(
                                &request.development_destination_root,
                                &request.transfer_id,
                                index,
                            ) {
                                Ok(()) => Err(error),
                                Err(rollback_error) => Err(package_unavailable(format!(
                                    "{error}; roll back earlier Projects: {rollback_error}"
                                ))),
                            };
                        }
                    };
                    imported.push(ManagedContextImportedProject {
                        project_id: project.project_id.clone(),
                        receipt,
                    });
                }
                ManagedContextImportedDevelopment::FromSource { projects: imported }
            }
            _ => {
                return Err(package_error(
                    "managed context development component does not match the launch plan",
                ))
            }
        };
        Ok::<_, DaemonError>(development)
    })();
    let development = match imported_development {
        Ok(development) => development,
        Err(error) => {
            let rollback = run_import_rollbacks(
                rollback_kernel_context,
                || {
                    rollback_imported_git_credentials(
                        request.git_credential_target.as_ref(),
                        &git_credentials,
                    )
                },
                || {
                    rollback_imported_provider_accounts(
                        request.provider_account_target.as_ref(),
                        &provider_accounts,
                        Some(&request.expected_binding.plan.context_id),
                    )
                },
                || {
                    rollback_imported_event_connections(
                        request.event_connection_target.as_ref(),
                        &request.transfer_id,
                        &event_connections,
                    )
                },
            );
            if let Err(rollback_error) = rollback {
                return Err(package_unavailable(format!("{error}; {rollback_error}")));
            }
            return Err(error);
        }
    };
    // Keep any seed-created Vault ownership marker durable until Cloud completion and local
    // receipt commit both succeed (`managed_context_bridge.rs`).
    Ok(ManagedContextPackageImportReceipt {
        destination: request.expected_binding.plan.destination.clone(),
        schema_version: PACKAGE_SCHEMA_VERSION,
        transfer_id: request.transfer_id,
        package_sha256: request.expected_package_sha256,
        plan_digest: request.expected_binding.plan.plan_digest,
        development,
        kernel_context,
        provider_accounts,
        git_credentials,
        event_connections,
    })
}

fn import_provider_accounts(
    request: &ManagedContextPackageApplicationRequest,
    provider_accounts: &ManagedContextPackageProviderAccounts,
) -> Result<ManagedContextImportedProviderAccounts, DaemonError> {
    match (
        provider_accounts,
        &request.expected_binding.plan.provider_accounts,
    ) {
        (
            ManagedContextPackageProviderAccounts::None,
            ManagedContextProviderAccountSelection::None
            | ManagedContextProviderAccountSelection::All,
        ) => Ok(ManagedContextImportedProviderAccounts::None),
        (
            ManagedContextPackageProviderAccounts::Selected {
                materializations,
                vault_logins,
                vault_seed,
            },
            ManagedContextProviderAccountSelection::Selected { .. }
            | ManagedContextProviderAccountSelection::All,
        ) => {
            let target = request.provider_account_target.as_ref().ok_or_else(|| {
                package_error("managed context provider-account target is unavailable")
            })?;
            if let Some(seed) = vault_seed {
                super::target_vault::create_target_vault_from_seed(
                    &target.config,
                    seed,
                    &request.expected_binding.target_kernel_id,
                    &request.target_private_key,
                    &request.expected_binding.plan.context_id,
                )?;
            }
            let mut accounts = Vec::with_capacity(materializations.len() + vault_logins.len());
            for materialization in materializations {
                if crate::provider::canonical_provider_family(&materialization.profile.provider)
                    == Some("claude")
                {
                    let imported = ManagedContextImportedProviderAccounts::Selected { accounts };
                    let _ = rollback_imported_provider_accounts(
                        Some(target),
                        &imported,
                        Some(&request.expected_binding.plan.context_id),
                    );
                    return Err(package_error(
                        "Claude accounts transfer to rented machines only via a Vault setup token",
                    ));
                }
                match target
                    .registry
                    .materialize_managed_context_replica(
                        &target.owner_user_id,
                        &request.expected_binding.plan.context_id,
                        &request.expected_package_sha256,
                        materialization,
                    )
                    .and_then(|receipt| {
                        accounts.push(receipt.clone());
                        // A lease from the source kernel later finds this copy instead of making a second one.
                        target.registry.record_transfer_origin(
                            &target.owner_user_id,
                            &receipt,
                            &request.expected_binding.source_kernel_id,
                            &materialization.profile.profile_id,
                        )?;
                        target.registry.record_credential_copy(
                            &target.owner_user_id,
                            materialization,
                            &request.expected_binding.source_kernel_id,
                        )
                    }) {
                    Ok(()) => {}
                    Err(error) => {
                        let imported =
                            ManagedContextImportedProviderAccounts::Selected { accounts };
                        if let Err(rollback_error) = rollback_imported_provider_accounts(
                            Some(target),
                            &imported,
                            Some(&request.expected_binding.plan.context_id),
                        ) {
                            return Err(package_unavailable(format!(
                                "{error}; roll back partial provider-account import: {rollback_error}"
                            )));
                        }
                        return Err(error);
                    }
                }
            }
            for login in vault_logins {
                let binding = &request.expected_binding;
                let install = || {
                    target.registry.install_vault_login_replica(
                        &target.config,
                        &target.owner_user_id,
                        &binding.plan.context_id,
                        &request.expected_package_sha256,
                        &VaultLoginOpen {
                            target_private_key: &request.target_private_key,
                            source_key_thumbprint: &binding.source_key_thumbprint,
                            source_kernel_id: &binding.source_kernel_id,
                            target_kernel_id: &binding.target_kernel_id,
                        },
                        login,
                    )
                };
                match match super::target_vault::seed_vault_marker_path_for_config(&target.config) {
                    Some(seed_marker) => crate::secret::with_seed_import_vault_writes(
                        seed_marker,
                        &binding.plan.context_id,
                        install,
                    ),
                    None => install(),
                }
                .and_then(|receipt| {
                    accounts.push(receipt.clone());
                    target.registry.record_transfer_origin(
                        &target.owner_user_id,
                        &receipt,
                        &binding.source_kernel_id,
                        &login.profile.profile_id,
                    )
                }) {
                    Ok(()) => {}
                    Err(error) => {
                        let imported =
                            ManagedContextImportedProviderAccounts::Selected { accounts };
                        if let Err(rollback_error) = rollback_imported_provider_accounts(
                            Some(target),
                            &imported,
                            Some(&binding.plan.context_id),
                        ) {
                            return Err(package_unavailable(format!(
                                "{error}; roll back partial provider-account import: {rollback_error}"
                            )));
                        }
                        return Err(error);
                    }
                }
            }
            Ok(ManagedContextImportedProviderAccounts::Selected { accounts })
        }
        _ => Err(package_error(
            "managed context provider-account component does not match the launch plan",
        )),
    }
}

fn rollback_imported_provider_accounts(
    target: Option<&ManagedContextProviderAccountImportTarget>,
    provider_accounts: &ManagedContextImportedProviderAccounts,
    context_id: Option<&str>,
) -> Result<(), DaemonError> {
    let ManagedContextImportedProviderAccounts::Selected { accounts } = provider_accounts else {
        return Ok(());
    };
    let target = target.ok_or_else(|| {
        package_error("managed context provider-account rollback target is unavailable")
    })?;
    let mut failures = Vec::new();
    // Remove a seed-created Vault owned by this exact uncommitted context_id FIRST so a
    // post-restart rollback (where the seed Vault is locked on disk) destroys the Vault file
    // atomically before cleaning up credential-registry and profile records. Pre-existing Vaults
    // carry no ownership marker for `context_id` and remain untouched, still requiring an open
    // Vault before removing individual credentials.
    if let Some(owner_context_id) =
        context_id.or_else(|| accounts.first().map(|receipt| receipt.context_id.as_str()))
    {
        if let Err(error) = super::target_vault::rollback_seed_created_target_vault_for_context(
            &target.config,
            owner_context_id,
        ) {
            failures.push(error);
        }
    }
    for receipt in accounts.iter().rev() {
        if let Err(error) = target.registry.rollback_managed_context_account(
            &target.config,
            &target.owner_user_id,
            receipt,
        ) {
            failures.push(error);
        }
    }
    if let Some(first) = failures.first() {
        return Err(package_unavailable(format!(
            "{} provider-account rollback(s) failed; first failure: {first}",
            failures.len()
        )));
    }
    Ok(())
}

fn import_git_credentials(
    request: &ManagedContextPackageApplicationRequest,
    git_credentials: &ManagedContextPackageGitCredentials,
) -> Result<ManagedContextImportedGitCredentials, DaemonError> {
    match (
        git_credentials,
        &request.expected_binding.plan.git_credentials,
    ) {
        (ManagedContextPackageGitCredentials::None, ManagedContextGitCredentialSelection::None) => {
            Ok(ManagedContextImportedGitCredentials::None)
        }
        (
            ManagedContextPackageGitCredentials::Selected { materializations },
            selection @ ManagedContextGitCredentialSelection::Selected { .. },
        ) => {
            let target = request.git_credential_target.as_ref().ok_or_else(|| {
                package_error("managed context Git credential target is unavailable")
            })?;
            let credentials = materialize_git_credentials(
                &target.command_context,
                &request.expected_binding.plan.context_id,
                &request.expected_package_sha256,
                selection,
                materializations,
            )?;
            Ok(ManagedContextImportedGitCredentials::Selected { credentials })
        }
        _ => Err(package_error(
            "managed context Git credential component does not match the launch plan",
        )),
    }
}

fn rollback_imported_git_credentials(
    target: Option<&ManagedContextGitCredentialImportTarget>,
    git_credentials: &ManagedContextImportedGitCredentials,
) -> Result<(), DaemonError> {
    let ManagedContextImportedGitCredentials::Selected { credentials } = git_credentials else {
        return Ok(());
    };
    let target = target.ok_or_else(|| {
        package_error("managed context Git credential rollback target is unavailable")
    })?;
    rollback_git_credentials(&target.command_context, credentials)
}

fn import_event_connections(
    request: &ManagedContextPackageApplicationRequest,
    event_connections: &ManagedContextPackageEventConnections,
) -> Result<ManagedContextImportedEventConnections, DaemonError> {
    match (
        event_connections,
        &request.expected_binding.plan.event_connections,
    ) {
        (
            ManagedContextPackageEventConnections::None,
            ManagedContextEventConnectionSelection::None,
        ) => Ok(ManagedContextImportedEventConnections::None),
        (
            ManagedContextPackageEventConnections::Selected { records },
            ManagedContextEventConnectionSelection::Selected { .. },
        ) => {
            let target = request.event_connection_target.as_ref().ok_or_else(|| {
                package_error("managed context event connection target is unavailable")
            })?;
            let connections = event_connections::import(target, &request.transfer_id, records)?;
            Ok(ManagedContextImportedEventConnections::Selected { connections })
        }
        _ => Err(package_error(
            "managed context event connection component does not match the launch plan",
        )),
    }
}

fn rollback_imported_event_connections(
    target: Option<&ManagedContextEventConnectionImportTarget>,
    transfer_id: &str,
    event_connections: &ManagedContextImportedEventConnections,
) -> Result<(), DaemonError> {
    let ManagedContextImportedEventConnections::Selected { connections } = event_connections else {
        return Ok(());
    };
    let target = target.ok_or_else(|| {
        package_error("managed context event connection rollback target is unavailable")
    })?;
    event_connections::rollback(target, transfer_id, connections)
}

pub(crate) fn rollback_managed_context_package_application(
    receipt: &ManagedContextPackageImportReceipt,
    target_private_key: &str,
    provider_account_target: Option<&ManagedContextProviderAccountImportTarget>,
    git_credential_target: Option<&ManagedContextGitCredentialImportTarget>,
    event_connection_target: Option<&ManagedContextEventConnectionImportTarget>,
) -> Result<(), DaemonError> {
    let mut failures = Vec::new();
    if let Err(error) = rollback_imported_event_connections(
        event_connection_target,
        &receipt.transfer_id,
        &receipt.event_connections,
    ) {
        failures.push(error);
    }
    if let Err(error) =
        rollback_imported_git_credentials(git_credential_target, &receipt.git_credentials)
    {
        failures.push(error);
    }
    if let Err(error) = rollback_imported_provider_accounts(
        provider_account_target,
        &receipt.provider_accounts,
        None,
    ) {
        failures.push(error);
    }
    if let ManagedContextImportedKernelContext::FromKernel { receipt } = &receipt.kernel_context {
        let paths = if receipt.without_credentials {
            Ok((
                receipt.capability_root.clone(),
                receipt.capability_root.with_extension("unused-vault"),
            ))
        } else {
            configured_managed_kernel_context_paths()
        };
        match paths {
            Ok((_, vault_path)) => {
                if let Err(error) =
                    cleanup_kernel_context_import(receipt, &vault_path, target_private_key)
                {
                    failures.push(error);
                }
            }
            Err(error) => failures.push(error),
        }
    }
    if let ManagedContextImportedDevelopment::FromSource { projects } = &receipt.development {
        for project in projects.iter().rev() {
            if let Err(error) = super::development::cleanup_development_context_publication_staging(
                &project.receipt.destination_root,
                &project.receipt.publication_id,
            ) {
                failures.push(error);
            }
            if let Err(error) = super::development::cleanup_development_context_publication(
                &project.receipt.destination_root,
                &project.receipt.publication_id,
            ) {
                failures.push(error);
            }
        }
    }
    if let Some(first) = failures.first() {
        return Err(package_unavailable(format!(
            "{} managed-context rollback(s) failed; first failure: {first}",
            failures.len()
        )));
    }
    Ok(())
}

/// Records, before any Project is registered, that the copied files may be pointed at by a Project: no rollback or
/// retirement of the transfer removes them from then on, and a retry recovers them as they have evolved.
pub(crate) fn retain_managed_context_projects(
    receipt: &ManagedContextPackageImportReceipt,
) -> Result<(), DaemonError> {
    for_each_imported_project(receipt, None, |destination_root, publication_id| {
        super::development::retain_development_context_publication(destination_root, publication_id)
    })
}

/// Lifts the record of every Project (by position in the selection) that is not in `registered`, once no Project
/// points at its files: the rollback that follows removes them. Every one is tried even when another cannot be lifted.
pub(crate) fn release_unregistered_managed_context_projects(
    receipt: &ManagedContextPackageImportReceipt,
    registered: &[usize],
) -> Result<(), DaemonError> {
    for_each_imported_project(
        receipt,
        Some(registered),
        |destination_root, publication_id| {
            super::development::release_development_context_publication(
                destination_root,
                publication_id,
            )
        },
    )
}

fn for_each_imported_project(
    receipt: &ManagedContextPackageImportReceipt,
    except: Option<&[usize]>,
    mut apply: impl FnMut(&Path, &str) -> Result<(), DaemonError>,
) -> Result<(), DaemonError> {
    let ManagedContextImportedDevelopment::FromSource { projects } = &receipt.development else {
        return Ok(());
    };
    let mut first_failure = None;
    for (index, project) in projects.iter().enumerate() {
        if except.is_some_and(|except| except.contains(&index)) {
            continue;
        }
        if let Err(error) = apply(
            &project.receipt.destination_root,
            &project.receipt.publication_id,
        ) {
            first_failure.get_or_insert(error);
        }
    }
    first_failure.map_or(Ok(()), Err)
}

pub(crate) fn rollback_persisted_managed_context_publication(
    request: ManagedContextPackageImportRequest,
    development_destination_root: &Path,
    target_private_key: &str,
    provider_account_target: Option<&ManagedContextProviderAccountImportTarget>,
    git_credential_target: Option<&ManagedContextGitCredentialImportTarget>,
) -> Result<(), DaemonError> {
    let plan = request.expected_binding.plan.clone();
    let context_id = plan.context_id.clone();
    let package_sha256 = request.expected_package_sha256.clone();
    let extracted = extract_managed_context_package(request)?;
    let provider_accounts = match &extracted.provider_accounts {
        ManagedContextPackageProviderAccounts::None => ManagedContextImportedProviderAccounts::None,
        selected @ ManagedContextPackageProviderAccounts::Selected { .. } => {
            ManagedContextImportedProviderAccounts::Selected {
                accounts: provider_account_receipts(&context_id, &package_sha256, selected)?,
            }
        }
    };
    let git_credentials = match &extracted.git_credentials {
        ManagedContextPackageGitCredentials::None => ManagedContextImportedGitCredentials::None,
        ManagedContextPackageGitCredentials::Selected { materializations } => {
            let credentials = materializations
                .iter()
                .map(|materialization| {
                    receipt_for_materialization(&context_id, &package_sha256, materialization)
                })
                .collect::<Result<Vec<_>, DaemonError>>()?;
            ManagedContextImportedGitCredentials::Selected { credentials }
        }
    };
    // A recovered publication cannot tell which event connection records the
    // interrupted import created, so it leaves them: they are the owner's own
    // connections and the event services validate them at first use.
    let mut failures = Vec::new();
    if let Err(error) = rollback_imported_git_credentials(git_credential_target, &git_credentials) {
        failures.push(error);
    }
    if let Err(error) = rollback_imported_provider_accounts(
        provider_account_target,
        &provider_accounts,
        Some(&context_id),
    ) {
        failures.push(error);
    }
    if let ManagedContextPackageKernel::FromKernel(snapshot) = &extracted.kernel_context {
        match context_import_paths(&plan, development_destination_root) {
            Ok((capability_root, vault_path)) => {
                if let Err(error) = cleanup_kernel_context_import(
                    &KernelContextImportReceipt {
                        publication_root: owner_publication_root(&plan)?,
                        without_credentials: snapshot.payload.vault.is_none(),
                        schema_version: 1,
                        context_id: snapshot.payload.context_id.clone(),
                        source_kernel_id: snapshot.payload.source_kernel_id.clone(),
                        source_key_thumbprint: snapshot.payload.source_key_thumbprint.clone(),
                        target_kernel_id: snapshot.payload.target_kernel_id.clone(),
                        target_key_thumbprint: snapshot.payload.target_key_thumbprint.clone(),
                        snapshot_sha256: snapshot.snapshot_sha256.clone(),
                        capability_root,
                        extension_count: snapshot.payload.extensions.len(),
                        dependency_count: snapshot.payload.dependencies.len(),
                    },
                    &vault_path,
                    target_private_key,
                ) {
                    failures.push(error);
                }
            }
            Err(error) => failures.push(error),
        }
    }
    if let Some(first) = failures.first() {
        return Err(package_unavailable(format!(
            "{} recovered managed-context rollback(s) failed; first failure: {first}",
            failures.len()
        )));
    }
    Ok(())
}

fn preflight_import_receipt_capacity(
    request: &ManagedContextPackageApplicationRequest,
    extracted: &ExtractedManagedContextPackage,
) -> Result<(), DaemonError> {
    let (development, placeholder_receipt_bytes) = match (
        &extracted.development,
        &request.expected_binding.plan.development,
    ) {
        (ExtractedManagedContextDevelopment::Empty, ManagedContextDevelopmentSelection::Empty) => {
            (ManagedContextImportedDevelopment::Empty, 0)
        }
        (
            ExtractedManagedContextDevelopment::FromSource { archives },
            ManagedContextDevelopmentSelection::SourceProjects { projects },
        ) if archives.len() == projects.len() => {
            let mut placeholders = Vec::with_capacity(projects.len());
            let mut placeholder_receipt_bytes = 0;
            for (index, project) in projects.iter().enumerate() {
                let placeholder = DevelopmentContextPublicationReceipt {
                    schema_version: 2,
                    publication_id: super::development::development_unit_publication_id(
                        &request.transfer_id,
                        index,
                    ),
                    archive_sha256: "0".repeat(64),
                    project_id: project.project_id.clone(),
                    project_name: Some(
                        "p".repeat(super::development::MAX_DEVELOPMENT_PROJECT_NAME_CHARS),
                    ),
                    destination_root: PathBuf::new(),
                    primary_repository_id: "repository".to_string(),
                    source_repository_binding_sha256s: Vec::new(),
                    repositories: Vec::new(),
                };
                placeholder_receipt_bytes += serde_json::to_vec(&placeholder)
                    .map_err(|error| {
                        package_error(format!("serialize receipt preflight: {error}"))
                    })?
                    .len();
                placeholders.push(ManagedContextImportedProject {
                    project_id: project.project_id.clone(),
                    receipt: placeholder,
                });
            }
            (
                ManagedContextImportedDevelopment::FromSource {
                    projects: placeholders,
                },
                placeholder_receipt_bytes,
            )
        }
        _ => {
            return Err(package_error(
                "managed context development component does not match the launch plan",
            ))
        }
    };
    let kernel_context = match &extracted.kernel_context {
        ManagedContextPackageKernel::Empty => ManagedContextImportedKernelContext::Empty,
        ManagedContextPackageKernel::FromKernel(snapshot) => {
            let (capability_root, _) = context_import_paths(
                &request.expected_binding.plan,
                &request.development_destination_root,
            )?;
            ManagedContextImportedKernelContext::FromKernel {
                receipt: KernelContextImportReceipt {
                    publication_root: owner_publication_root(&request.expected_binding.plan)?,
                    without_credentials: snapshot.payload.vault.is_none(),
                    schema_version: 1,
                    context_id: snapshot.payload.context_id.clone(),
                    source_kernel_id: snapshot.payload.source_kernel_id.clone(),
                    source_key_thumbprint: snapshot.payload.source_key_thumbprint.clone(),
                    target_kernel_id: snapshot.payload.target_kernel_id.clone(),
                    target_key_thumbprint: snapshot.payload.target_key_thumbprint.clone(),
                    snapshot_sha256: snapshot.snapshot_sha256.clone(),
                    capability_root,
                    extension_count: snapshot.payload.extensions.len(),
                    dependency_count: snapshot.payload.dependencies.len(),
                },
            }
        }
    };
    let provider_accounts = match &extracted.provider_accounts {
        ManagedContextPackageProviderAccounts::None => ManagedContextImportedProviderAccounts::None,
        selected @ ManagedContextPackageProviderAccounts::Selected { .. } => {
            ManagedContextImportedProviderAccounts::Selected {
                accounts: provider_account_receipts(
                    &request.expected_binding.plan.context_id,
                    &request.expected_package_sha256,
                    selected,
                )?,
            }
        }
    };
    let git_credentials = match &extracted.git_credentials {
        ManagedContextPackageGitCredentials::None => ManagedContextImportedGitCredentials::None,
        ManagedContextPackageGitCredentials::Selected { materializations } => {
            ManagedContextImportedGitCredentials::Selected {
                credentials: materializations
                    .iter()
                    .map(|materialization| {
                        receipt_for_materialization(
                            &request.expected_binding.plan.context_id,
                            &request.expected_package_sha256,
                            materialization,
                        )
                    })
                    .collect::<Result<Vec<_>, DaemonError>>()?,
            }
        }
    };
    let event_connections = match &extracted.event_connections {
        ManagedContextPackageEventConnections::None => ManagedContextImportedEventConnections::None,
        ManagedContextPackageEventConnections::Selected { records } => {
            ManagedContextImportedEventConnections::Selected {
                connections: event_connections::receipts_for(records),
            }
        }
    };
    let imported_projects = match &development {
        ManagedContextImportedDevelopment::Empty => 0,
        ManagedContextImportedDevelopment::FromSource { projects } => projects.len(),
    };
    let receipt = ManagedContextPackageImportReceipt {
        destination: request.expected_binding.plan.destination.clone(),
        schema_version: PACKAGE_SCHEMA_VERSION,
        transfer_id: request.transfer_id.clone(),
        package_sha256: request.expected_package_sha256.clone(),
        plan_digest: request.expected_binding.plan.plan_digest.clone(),
        development,
        kernel_context,
        provider_accounts,
        git_credentials,
        event_connections,
    };
    let placeholder_outer_bytes = serde_json::to_vec(&receipt)
        .map_err(|error| package_error(format!("serialize receipt preflight: {error}")))?
        .len();
    let maximum_receipt_bytes = placeholder_outer_bytes
        .saturating_sub(placeholder_receipt_bytes)
        .saturating_add(imported_projects * MAX_PUBLICATION_RECEIPT_BYTES);
    if maximum_receipt_bytes > super::transfer::max_import_receipt_bytes(imported_projects) {
        return Err(package_error(
            "managed context import receipt would exceed its durable size limit",
        ));
    }
    Ok(())
}

pub(crate) fn extract_managed_context_package(
    request: ManagedContextPackageImportRequest,
) -> Result<ExtractedManagedContextPackage, DaemonError> {
    validate_sha256(
        &request.expected_package_sha256,
        "managed context package digest",
    )?;
    validate_binding(&request.expected_binding)?;
    let mut package = open_regular_file_no_follow(&request.package_path)?;
    let package_size = package
        .metadata()
        .map_err(|error| package_io_error("inspect managed context package", error))?
        .len();
    if package_size == 0 {
        return Err(package_error("managed context package size is invalid"));
    }

    let component_root = component_root_for_package(&request.package_path)?;
    // An interrupted extraction's leftovers are reclaimed first so they never count against the
    // room this retry needs.
    cleanup_component_root(&component_root)?;
    let component_room =
        super::limits::disk_budget(component_root.parent().unwrap_or(&component_root));
    if package_size > component_room {
        return Err(package_error(super::limits::disk_shortage(
            "managed context package extraction",
            &component_root,
            package_size,
            component_room,
        )));
    }
    create_private_directory(&component_root)?;
    let cleanup = PackageExtractionCleanup {
        root: component_root.clone(),
    };
    let mut reader = HashingReader::new(&mut package, package_size);
    let mut magic = [0_u8; 16];
    reader.read_exact(&mut magic).map_err(package_read_error)?;
    if &magic != PACKAGE_MAGIC {
        return Err(package_error("managed context package magic is invalid"));
    }
    let mut manifest_length = [0_u8; 4];
    reader
        .read_exact(&mut manifest_length)
        .map_err(package_read_error)?;
    let manifest_length = u32::from_be_bytes(manifest_length) as usize;
    if manifest_length == 0 || manifest_length > MAX_MANIFEST_BYTES {
        return Err(package_error(
            "managed context package manifest size is invalid",
        ));
    }
    let mut manifest_bytes = vec![0_u8; manifest_length];
    reader
        .read_exact(&mut manifest_bytes)
        .map_err(package_read_error)?;
    let manifest = serde_json::from_slice::<ManagedContextPackageManifest>(&manifest_bytes)
        .map_err(|_| package_error("managed context package manifest is invalid"))?;
    validate_manifest(&manifest, &request.expected_binding)?;

    let development = match &manifest.development {
        DevelopmentContextComponentManifest::Empty => ExtractedManagedContextDevelopment::Empty,
        DevelopmentContextComponentManifest::FromSource { components } => {
            let mut archives = Vec::with_capacity(components.len());
            for (index, component) in components.iter().enumerate() {
                let archive_path = component_root.join(format!("development-{index}.tar.gz"));
                let file = create_private_file(&archive_path)?;
                let actual_sha256 = copy_component_to_file(
                    &mut reader,
                    file,
                    component.size_bytes,
                    UNBOUNDED_COMPONENT_BYTES,
                )?;
                if actual_sha256 != component.sha256 {
                    return Err(package_error(
                        "managed context development component digest does not match",
                    ));
                }
                archives.push(ExtractedManagedContextDevelopmentArchive {
                    archive_path,
                    archive_sha256: actual_sha256,
                });
            }
            ExtractedManagedContextDevelopment::FromSource { archives }
        }
    };

    let kernel_context = match &manifest.kernel_context {
        KernelContextComponentManifest::Empty => ManagedContextPackageKernel::Empty,
        KernelContextComponentManifest::FromKernel {
            size_bytes,
            sha256,
            snapshot_sha256,
        } => {
            let path = component_root.join("kernel-context.json");
            let memory_room = super::limits::memory_budget();
            if *size_bytes > memory_room {
                return Err(package_error(super::limits::memory_shortage(
                    "managed context kernel component",
                    *size_bytes,
                    memory_room,
                )));
            }
            let file = create_private_file(&path)?;
            let actual_sha256 =
                copy_component_to_file(&mut reader, file, *size_bytes, UNBOUNDED_COMPONENT_BYTES)?;
            if &actual_sha256 != sha256 {
                return Err(package_error(
                    "managed context kernel component digest does not match",
                ));
            }
            let file = open_regular_file_no_follow(&path)?;
            let snapshot = serde_json::from_reader::<_, KernelContextSnapshot>(file)
                .map_err(|_| package_error("managed context kernel component is invalid"))?;
            if &snapshot.snapshot_sha256 != snapshot_sha256 {
                return Err(package_error(
                    "managed context kernel snapshot digest does not match its manifest",
                ));
            }
            validate_snapshot_binding(&snapshot, &request.expected_binding)?;
            ManagedContextPackageKernel::FromKernel(Box::new(snapshot))
        }
    };
    let provider_accounts = match &manifest.provider_accounts {
        ProviderAccountComponentManifest::None => ManagedContextPackageProviderAccounts::None,
        ProviderAccountComponentManifest::Selected {
            size_bytes,
            sha256,
            account_count,
        } => {
            let path = component_root.join("provider-accounts.json");
            let file = create_private_file(&path)?;
            let actual_sha256 = copy_component_to_file(
                &mut reader,
                file,
                *size_bytes,
                MAX_PROVIDER_ACCOUNT_COMPONENT_BYTES,
            )?;
            if &actual_sha256 != sha256 {
                return Err(package_error(
                    "managed context provider-account component digest does not match",
                ));
            }
            let file = open_regular_file_no_follow(&path)?;
            let ProviderAccountComponent {
                materializations,
                vault_logins,
                vault_seed,
            } = serde_json::from_reader::<_, ProviderAccountComponent>(file).map_err(|_| {
                package_error("managed context provider-account component is invalid")
            })?;
            if materializations.len() + vault_logins.len() != *account_count {
                return Err(package_error(
                    "managed context provider-account count does not match its manifest",
                ));
            }
            validate_provider_account_materializations(
                &request.expected_binding.plan,
                &materializations,
                &vault_logins,
            )?;
            if vault_seed.is_some() && vault_logins.is_empty() {
                return Err(package_error(
                    "managed context Vault key seed needs a Vault login to carry",
                ));
            }
            ManagedContextPackageProviderAccounts::Selected {
                materializations,
                vault_logins,
                vault_seed,
            }
        }
    };
    let git_credentials = match &manifest.git_credentials {
        GitCredentialComponentManifest::None => ManagedContextPackageGitCredentials::None,
        GitCredentialComponentManifest::Selected {
            size_bytes,
            sha256,
            credential_count,
        } => {
            let path = component_root.join("git-credentials.json");
            let file = create_private_file(&path)?;
            let actual_sha256 = copy_component_to_file(
                &mut reader,
                file,
                *size_bytes,
                MAX_GIT_CREDENTIAL_COMPONENT_BYTES,
            )?;
            if &actual_sha256 != sha256 {
                return Err(package_error(
                    "managed context Git credential component digest does not match",
                ));
            }
            let file = open_regular_file_no_follow(&path)?;
            let materializations = serde_json::from_reader::<_, Vec<GitCredentialMaterialization>>(
                file,
            )
            .map_err(|_| package_error("managed context Git credential component is invalid"))?;
            if materializations.len() != *credential_count {
                return Err(package_error(
                    "managed context Git credential count does not match its manifest",
                ));
            }
            validate_git_credential_materializations(
                &request.expected_binding.plan.git_credentials,
                &materializations,
            )?;
            ManagedContextPackageGitCredentials::Selected { materializations }
        }
    };
    let event_connections = match &manifest.event_connections {
        EventConnectionComponentManifest::None => ManagedContextPackageEventConnections::None,
        EventConnectionComponentManifest::Selected {
            size_bytes,
            sha256,
            connection_count,
        } => {
            let path = component_root.join("event-connections.json");
            let file = create_private_file(&path)?;
            let actual_sha256 = copy_component_to_file(
                &mut reader,
                file,
                *size_bytes,
                MAX_EVENT_CONNECTION_COMPONENT_BYTES,
            )?;
            if &actual_sha256 != sha256 {
                return Err(package_error(
                    "managed context event connection component digest does not match",
                ));
            }
            let file = open_regular_file_no_follow(&path)?;
            let records =
                serde_json::from_reader::<_, Vec<EventConnectionRecord>>(file).map_err(|_| {
                    package_error("managed context event connection component is invalid")
                })?;
            if records.len() != *connection_count {
                return Err(package_error(
                    "managed context event connection count does not match its manifest",
                ));
            }
            event_connections::validate_records(
                &request.expected_binding.plan.event_connections,
                &records,
            )?;
            ManagedContextPackageEventConnections::Selected { records }
        }
    };
    let mut trailer = [0_u8; 16];
    reader
        .read_exact(&mut trailer)
        .map_err(package_read_error)?;
    if &trailer != PACKAGE_TRAILER {
        return Err(package_error("managed context package trailer is invalid"));
    }
    let mut trailing = [0_u8; 1];
    if reader.read(&mut trailing).map_err(package_read_error)? != 0 {
        return Err(package_error("managed context package has trailing bytes"));
    }
    let (read_bytes, package_sha256) = reader.finish();
    if read_bytes != package_size
        || package_sha256 != request.expected_package_sha256.to_ascii_lowercase()
    {
        return Err(package_error(
            "managed context package digest does not match the expected digest",
        ));
    }
    sync_directory(&component_root)?;
    Ok(ExtractedManagedContextPackage {
        development,
        kernel_context,
        provider_accounts,
        git_credentials,
        event_connections,
        _cleanup: cleanup,
    })
}

pub(crate) fn cleanup_package_components(package_path: &Path) -> Result<(), DaemonError> {
    cleanup_component_root(&component_root_for_package(package_path)?)
}

fn validate_manifest(
    manifest: &ManagedContextPackageManifest,
    expected: &ManagedContextPackageBinding,
) -> Result<(), DaemonError> {
    if manifest.schema_version != PACKAGE_SCHEMA_VERSION
        && !LEGACY_PACKAGE_SCHEMA_VERSIONS.contains(&manifest.schema_version)
    {
        return Err(package_error("unsupported managed context package version"));
    }
    if manifest.schema_version == 2
        && (!matches!(
            &manifest.provider_accounts,
            ProviderAccountComponentManifest::None
        ) || !matches!(
            &manifest.plan.provider_accounts,
            ManagedContextProviderAccountSelection::None
        ))
    {
        return Err(package_error(
            "legacy managed context packages cannot carry provider accounts",
        ));
    }
    if manifest.schema_version < PACKAGE_SCHEMA_VERSION
        && (!matches!(
            &manifest.git_credentials,
            GitCredentialComponentManifest::None
        ) || !matches!(
            &manifest.plan.git_credentials,
            ManagedContextGitCredentialSelection::None
        ))
    {
        return Err(package_error(
            "legacy managed context packages cannot carry Git credentials",
        ));
    }
    let actual = ManagedContextPackageBinding {
        plan: manifest.plan.clone(),
        target_environment_id: manifest.target_environment_id.clone(),
        source_kernel_id: manifest.source_kernel_id.clone(),
        source_key_thumbprint: manifest.source_key_thumbprint.clone(),
        target_kernel_id: manifest.target_kernel_id.clone(),
        target_key_thumbprint: manifest.target_key_thumbprint.clone(),
    };
    validate_binding(&actual)?;
    validate_supported_package_plan(&actual.plan)?;
    if &actual != expected {
        return Err(package_error(
            "managed context package source or target binding does not match",
        ));
    }
    match (&manifest.development, &manifest.plan.development) {
        (DevelopmentContextComponentManifest::Empty, ManagedContextDevelopmentSelection::Empty) => {
        }
        (
            DevelopmentContextComponentManifest::FromSource { components },
            ManagedContextDevelopmentSelection::SourceProjects { projects },
        ) => {
            if components.len() != projects.len() {
                return Err(package_error(
                    "managed context development components do not match the selected Projects",
                ));
            }
            for component in components {
                if component.size_bytes == 0 {
                    return Err(package_error(
                        "managed context development component size is invalid",
                    ));
                }
                validate_sha256(&component.sha256, "development component digest")?;
            }
        }
        _ => {
            return Err(package_error(
                "managed context development component does not match the launch plan",
            ))
        }
    }
    match (&manifest.kernel_context, manifest.plan.kernel_context) {
        (KernelContextComponentManifest::Empty, ManagedContextKernelSelection::Empty) => Ok(()),
        (
            KernelContextComponentManifest::FromKernel {
                size_bytes,
                sha256,
                snapshot_sha256,
            },
            ManagedContextKernelSelection::SourceKernel
            | ManagedContextKernelSelection::SourceKernelWithoutCredentials,
        ) => {
            if *size_bytes == 0 {
                return Err(package_error(
                    "managed context kernel component size is invalid",
                ));
            }
            validate_sha256(sha256, "kernel component digest")?;
            validate_sha256(snapshot_sha256, "kernel snapshot digest")
        }
        _ => Err(package_error(
            "managed context kernel component does not match the launch plan",
        )),
    }?;
    match (
        &manifest.provider_accounts,
        &manifest.plan.provider_accounts,
    ) {
        (
            ProviderAccountComponentManifest::None,
            ManagedContextProviderAccountSelection::None
            | ManagedContextProviderAccountSelection::All,
        ) => Ok(()),
        (
            ProviderAccountComponentManifest::Selected {
                size_bytes,
                sha256,
                account_count,
            },
            ManagedContextProviderAccountSelection::All,
        ) => {
            if *size_bytes == 0
                || *size_bytes > MAX_PROVIDER_ACCOUNT_COMPONENT_BYTES
                || *account_count == 0
                || *account_count > MAX_ALL_PROVIDER_ACCOUNTS
            {
                return Err(package_error(
                    "managed context provider-account component size or count is invalid",
                ));
            }
            validate_sha256(sha256, "provider-account component digest")
        }
        (
            ProviderAccountComponentManifest::Selected {
                size_bytes,
                sha256,
                account_count,
            },
            ManagedContextProviderAccountSelection::Selected { accounts },
        ) => {
            if *size_bytes == 0
                || *size_bytes > MAX_PROVIDER_ACCOUNT_COMPONENT_BYTES
                || *account_count != accounts.len()
            {
                return Err(package_error(
                    "managed context provider-account component size or count is invalid",
                ));
            }
            validate_sha256(sha256, "provider-account component digest")
        }
        _ => Err(package_error(
            "managed context provider-account component does not match the launch plan",
        )),
    }?;
    match (&manifest.git_credentials, &manifest.plan.git_credentials) {
        (GitCredentialComponentManifest::None, ManagedContextGitCredentialSelection::None) => {
            Ok(())
        }
        (
            GitCredentialComponentManifest::Selected {
                size_bytes,
                sha256,
                credential_count,
            },
            ManagedContextGitCredentialSelection::Selected { credential_ids },
        ) => {
            if *size_bytes == 0
                || *size_bytes > MAX_GIT_CREDENTIAL_COMPONENT_BYTES
                || *credential_count != credential_ids.len()
            {
                return Err(package_error(
                    "managed context Git credential component size or count is invalid",
                ));
            }
            validate_sha256(sha256, "Git credential component digest")
        }
        _ => Err(package_error(
            "managed context Git credential component does not match the launch plan",
        )),
    }?;
    match (
        &manifest.event_connections,
        &manifest.plan.event_connections,
    ) {
        (EventConnectionComponentManifest::None, ManagedContextEventConnectionSelection::None) => {
            Ok(())
        }
        (
            EventConnectionComponentManifest::Selected {
                size_bytes,
                sha256,
                connection_count,
            },
            ManagedContextEventConnectionSelection::Selected { connection_ids },
        ) => {
            if *size_bytes == 0
                || *size_bytes > MAX_EVENT_CONNECTION_COMPONENT_BYTES
                || *connection_count != connection_ids.len()
            {
                return Err(package_error(
                    "managed context event connection component size or count is invalid",
                ));
            }
            validate_sha256(sha256, "event connection component digest")
        }
        _ => Err(package_error(
            "managed context event connection component does not match the launch plan",
        )),
    }
}

fn validate_snapshot_binding(
    snapshot: &KernelContextSnapshot,
    binding: &ManagedContextPackageBinding,
) -> Result<(), DaemonError> {
    let payload = &snapshot.payload;
    if binding.plan.destination.is_some()
        || binding.plan.kernel_context
            == ManagedContextKernelSelection::SourceKernelWithoutCredentials
    {
        super::credential_free::validate_kernel_payload(payload)?;
    } else if payload.vault.is_none() {
        return Err(package_error(
            "Path-1 kernel context requires the selected Vault binding",
        ));
    }
    if payload.context_id != binding.plan.context_id
        || payload.source_kernel_id != binding.source_kernel_id
        || payload.source_key_thumbprint != binding.source_key_thumbprint
        || payload.target_kernel_id != binding.target_kernel_id
        || payload.target_key_thumbprint != binding.target_key_thumbprint
    {
        return Err(package_error(
            "kernel context snapshot does not match the package binding",
        ));
    }
    Ok(())
}

fn validate_binding(binding: &ManagedContextPackageBinding) -> Result<(), DaemonError> {
    validate_plan_binding(&binding.plan)?;
    super::owner_managed::validate_destination_binding(
        &binding.target_environment_id,
        binding.plan.destination.as_ref(),
        &binding.target_kernel_id,
    )?;
    for (label, value) in [
        ("source kernel id", binding.source_kernel_id.as_str()),
        ("target kernel id", binding.target_kernel_id.as_str()),
    ] {
        validate_identifier(value, label)?;
    }
    validate_sha256(&binding.source_key_thumbprint, "source key thumbprint")?;
    validate_sha256(&binding.target_key_thumbprint, "target key thumbprint")
}

pub(crate) fn validate_plan_binding(plan: &ManagedContextPlanBinding) -> Result<(), DaemonError> {
    serialize_bounded_json(plan, MAX_PLAN_BINDING_BYTES)?;
    validate_identifier(&plan.context_id, "context id")?;
    let digest = plan
        .plan_digest
        .strip_prefix("sha256:")
        .ok_or_else(|| package_error("managed context plan digest is invalid"))?;
    validate_sha256(digest, "plan digest")?;
    validate_development_selection(&plan.development)?;
    if plan.destination.is_some() {
        super::owner_managed::validate_credential_free_plan(plan)?;
    }
    match &plan.provider_accounts {
        ManagedContextProviderAccountSelection::None
        | ManagedContextProviderAccountSelection::All => {}
        ManagedContextProviderAccountSelection::Selected { accounts } => {
            if accounts.is_empty() || accounts.len() > 16 {
                return Err(package_error(
                    "managed context provider account selection is invalid",
                ));
            }
            let mut previous: Option<(&str, &str)> = None;
            for account in accounts {
                validate_identifier(&account.provider, "provider")?;
                validate_identifier(&account.account_profile, "provider account")?;
                let current = (account.provider.as_str(), account.account_profile.as_str());
                if previous.is_some_and(|value| value >= current) {
                    return Err(package_error(
                        "managed context provider account selection is not canonical",
                    ));
                }
                previous = Some(current);
            }
        }
    }
    match &plan.git_credentials {
        ManagedContextGitCredentialSelection::None => {}
        ManagedContextGitCredentialSelection::Selected { credential_ids } => {
            if credential_ids.is_empty() || credential_ids.len() > 16 {
                return Err(package_error(
                    "managed context Git credential selection is invalid",
                ));
            }
            let mut previous: Option<&str> = None;
            for credential_id in credential_ids {
                validate_identifier(credential_id, "Git credential")?;
                if previous.is_some_and(|value| value >= credential_id.as_str()) {
                    return Err(package_error(
                        "managed context Git credential selection is not canonical",
                    ));
                }
                previous = Some(credential_id);
            }
        }
    }
    validate_plan_event_connections(plan.destination.is_some(), &plan.event_connections)
}

/// Event connections move only between kernels of one owner.
pub(crate) fn validate_plan_event_connections(
    owner_managed: bool,
    selection: &ManagedContextEventConnectionSelection,
) -> Result<(), DaemonError> {
    if !owner_managed && *selection != ManagedContextEventConnectionSelection::None {
        return Err(package_error(
            "managed context event connections require an owner-managed destination",
        ));
    }
    event_connections::validate_selection(selection)
}

pub(crate) fn validate_development_selection(
    development: &ManagedContextDevelopmentSelection,
) -> Result<(), DaemonError> {
    match development {
        ManagedContextDevelopmentSelection::Empty => {}
        ManagedContextDevelopmentSelection::SourceProjects { projects } => {
            if projects.is_empty() || projects.len() > MAX_MANAGED_CONTEXT_PROJECTS {
                return Err(package_error(
                    "managed context Project selection is invalid",
                ));
            }
            let mut project_ids = std::collections::HashSet::new();
            for project in projects {
                validate_identifier(&project.project_id, "project id")?;
                if !project_ids.insert(project.project_id.as_str()) {
                    return Err(package_error(
                        "managed context Project selection contains duplicates",
                    ));
                }
                validate_repository_selection(&project.repositories)?;
            }
        }
    }
    Ok(())
}

fn validate_repository_selection(
    repositories: &[DevelopmentSourceRepositoryBinding],
) -> Result<(), DaemonError> {
    if repositories.is_empty() {
        return Err(package_error(
            "managed context repository selection is invalid",
        ));
    }
    let mut primary = 0;
    let mut seen = std::collections::HashSet::new();
    for repository in repositories {
        primary += usize::from(repository.role == DevelopmentRepositoryRole::Primary);
        validate_reference(&repository.workspace_id, "Workspace id")?;
        if let Some(worktree_id) = repository.worktree_id.as_deref() {
            validate_reference(worktree_id, "worktree id")?;
        }
        if !seen.insert((
            repository.workspace_id.as_str(),
            repository.worktree_id.as_deref(),
        )) {
            return Err(package_error(
                "managed context repository selection contains duplicates",
            ));
        }
    }
    if primary != 1 {
        return Err(package_error(
            "managed context repository selection must have one primary",
        ));
    }
    Ok(())
}

fn validate_supported_package_plan(plan: &ManagedContextPlanBinding) -> Result<(), DaemonError> {
    validate_git_credential_selection(&plan.git_credentials)
}

/// The receipts of the accounts a package installs, in the order the import installs them.
fn provider_account_receipts(
    context_id: &str,
    package_sha256: &str,
    provider_accounts: &ManagedContextPackageProviderAccounts,
) -> Result<Vec<ManagedContextProviderAccountReceipt>, DaemonError> {
    let ManagedContextPackageProviderAccounts::Selected {
        materializations,
        vault_logins,
        ..
    } = provider_accounts
    else {
        return Ok(Vec::new());
    };
    let receipt = |profile: &crate::account_profile::ProviderAccountReplicaMetadata,
                   materialization_sha256: String| {
        ManagedContextProviderAccountReceipt {
            context_id: context_id.to_string(),
            package_sha256: package_sha256.to_string(),
            materialization_sha256,
            provider: profile.provider.clone(),
            profile_id: profile.profile_id.clone(),
        }
    };
    let mut receipts = Vec::with_capacity(materializations.len() + vault_logins.len());
    for materialization in materializations {
        receipts.push(receipt(
            &materialization.profile,
            provider_account_materialization_sha256(materialization)?,
        ));
    }
    for login in vault_logins {
        receipts.push(receipt(
            &login.profile,
            vault_login_materialization_sha256(login)?,
        ));
    }
    Ok(receipts)
}

/// An `All` plan names no accounts, so the payload is the list: one to `MAX_ALL_PROVIDER_ACCOUNTS`
/// logins, none twice.
fn validate_all_provider_account_payloads(
    materializations: &[ProviderAccountMaterialization],
    vault_logins: &[VaultLoginMaterialization],
) -> Result<(), DaemonError> {
    let count = materializations.len() + vault_logins.len();
    if count == 0 || count > MAX_ALL_PROVIDER_ACCOUNTS {
        return Err(package_error(
            "managed context provider-account payload does not match the selection count",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    let profiles = materializations
        .iter()
        .map(|materialization| &materialization.profile)
        .chain(vault_logins.iter().map(|login| &login.profile));
    for profile in profiles {
        if !seen.insert((profile.provider.as_str(), profile.profile_id.as_str())) {
            return Err(package_error(
                "managed context provider-account payload repeats an account",
            ));
        }
    }
    Ok(())
}

fn validate_provider_account_materializations(
    plan: &ManagedContextPlanBinding,
    materializations: &[ProviderAccountMaterialization],
    vault_logins: &[VaultLoginMaterialization],
) -> Result<(), DaemonError> {
    let accounts = match &plan.provider_accounts {
        ManagedContextProviderAccountSelection::All => {
            return validate_all_provider_account_payloads(materializations, vault_logins);
        }
        ManagedContextProviderAccountSelection::Selected { accounts } => accounts,
        ManagedContextProviderAccountSelection::None => {
            return Err(package_error(
                "managed context package includes unselected provider accounts",
            ));
        }
    };
    if materializations.len() + vault_logins.len() != accounts.len() {
        return Err(package_error(
            "managed context provider-account payload does not match the selection count",
        ));
    }
    let payloads: Vec<_> = materializations
        .iter()
        .map(|materialization| (&materialization.profile, !materialization.files.is_empty()))
        .chain(vault_logins.iter().map(|login| (&login.profile, true)))
        .collect();
    let mut claimed = vec![false; payloads.len()];
    for selection in accounts {
        let claim = payloads
            .iter()
            .enumerate()
            .position(|(index, (profile, _))| {
                !claimed[index]
                    && profile.provider == selection.provider
                    && if selection.account_profile == "default" {
                        profile.is_default
                    } else {
                        profile.profile_id == selection.account_profile
                    }
            });
        let Some(claim) = claim else {
            return Err(package_error(
                "managed context provider-account payload does not match the launch plan",
            ));
        };
        claimed[claim] = true;
    }
    let mut owner_user_id: Option<&str> = None;
    for (profile, has_credentials) in &payloads {
        if !has_credentials {
            return Err(package_error(
                "managed context provider-account payload does not match the launch plan",
            ));
        }
        if crate::provider::canonical_provider_family(&profile.provider).is_none() {
            return Err(package_error(
                "managed context provider-account payload names an unsupported provider",
            ));
        }
        validate_reference(&profile.owner_user_id, "provider account owner")?;
        if owner_user_id.is_some_and(|owner| owner != profile.owner_user_id) {
            return Err(package_error(
                "managed context provider accounts have different owners",
            ));
        }
        owner_user_id = Some(&profile.owner_user_id);
    }
    for materialization in materializations {
        provider_account_materialization_sha256(materialization)?;
    }
    for login in vault_logins {
        vault_login_materialization_sha256(login)?;
    }
    Ok(())
}

fn validate_reference(value: &str, label: &str) -> Result<(), DaemonError> {
    if value.is_empty()
        || value.trim() != value
        || value.len() > 4096
        || value
            .bytes()
            .any(|byte| matches!(byte, b'\0' | b'\r' | b'\n'))
    {
        return Err(package_error(format!("managed context {label} is invalid")));
    }
    Ok(())
}

fn validate_identifier(value: &str, label: &str) -> Result<(), DaemonError> {
    if value.is_empty()
        || value.len() > 4096
        || value.chars().any(char::is_control)
        || value.contains(['/', '\\'])
    {
        return Err(package_error(format!("managed context {label} is invalid")));
    }
    Ok(())
}

fn validate_sha256(value: &str, label: &str) -> Result<(), DaemonError> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(package_error(format!("managed context {label} is invalid")));
    }
    Ok(())
}

fn validate_output_path(path: &Path) -> Result<(), DaemonError> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
        || path.file_name().is_none()
    {
        return Err(package_error("managed context package path is invalid"));
    }
    Ok(())
}

fn component_root_for_package(path: &Path) -> Result<PathBuf, DaemonError> {
    let parent = path
        .parent()
        .ok_or_else(|| package_error("managed context package has no parent"))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| package_error("managed context package name is invalid"))?;
    if name.is_empty() || name.len() > 200 || name.contains(['/', '\\']) {
        return Err(package_error("managed context package name is invalid"));
    }
    Ok(parent.join(format!("{name}.components")))
}

fn cleanup_component_root(path: &Path) -> Result<(), DaemonError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(package_io_error("inspect package component staging", error)),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(package_error(
            "managed context package component staging is not a real directory",
        ));
    }
    fs::remove_dir_all(path)
        .map_err(|error| package_io_error("remove package component staging", error))?;
    if let Some(parent) = path.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

fn create_private_directory(path: &Path) -> Result<(), DaemonError> {
    fs::create_dir(path)
        .map_err(|error| package_io_error("create package component staging", error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|error| package_io_error("secure package component staging", error))?;
    }
    Ok(())
}

fn create_private_file(path: &Path) -> Result<File, DaemonError> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|error| package_io_error("create managed context package file", error))
}

fn open_regular_file_no_follow(path: &Path) -> Result<File, DaemonError> {
    let mut options = OpenOptions::new();
    options.read(true);
    configure_no_follow(&mut options);
    let file = options
        .open(path)
        .map_err(|error| package_io_error("open managed context package file", error))?;
    let metadata = file
        .metadata()
        .map_err(|error| package_io_error("inspect managed context package file", error))?;
    if !metadata.is_file() {
        return Err(package_error(
            "managed context package input must be a regular file",
        ));
    }
    Ok(file)
}

fn configure_no_follow(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
}

fn serialize_bounded_json<T: Serialize>(
    value: &T,
    maximum_bytes: usize,
) -> Result<Vec<u8>, DaemonError> {
    let mut writer = BoundedVecWriter {
        bytes: Vec::new(),
        maximum_bytes,
    };
    serde_json::to_writer(&mut writer, value)
        .map_err(|error| package_error(format!("serialize managed context package: {error}")))?;
    Ok(writer.bytes)
}

fn hash_reader(file: &mut File, maximum_bytes: u64) -> Result<String, DaemonError> {
    let mut hasher = Sha256::new();
    let mut read_bytes = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| package_io_error("read managed context component", error))?;
        if read == 0 {
            break;
        }
        read_bytes = read_bytes.saturating_add(read as u64);
        if read_bytes > maximum_bytes {
            return Err(package_error(
                "managed context component exceeds its size limit",
            ));
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn copy_component<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    size_bytes: u64,
    maximum_bytes: u64,
) -> Result<String, DaemonError> {
    if size_bytes == 0 || size_bytes > maximum_bytes {
        return Err(package_error("managed context component size is invalid"));
    }
    let mut remaining = size_bytes;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    while remaining > 0 {
        let requested = usize::try_from(remaining.min(buffer.len() as u64))
            .map_err(|_| package_error("managed context component size is invalid"))?;
        let read = reader
            .read(&mut buffer[..requested])
            .map_err(package_read_error)?;
        if read == 0 {
            return Err(package_error("managed context component is truncated"));
        }
        writer
            .write_all(&buffer[..read])
            .map_err(package_write_error)?;
        hasher.update(&buffer[..read]);
        remaining -= read as u64;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn copy_component_to_file<R: Read>(
    reader: &mut R,
    mut file: File,
    size_bytes: u64,
    maximum_bytes: u64,
) -> Result<String, DaemonError> {
    let sha256 = copy_component(reader, &mut file, size_bytes, maximum_bytes)?;
    file.flush()
        .and_then(|_| file.sync_all())
        .map_err(|error| package_io_error("sync managed context component", error))?;
    Ok(sha256)
}

fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sync_directory(path: &Path) -> Result<(), DaemonError> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| package_io_error("sync managed context package directory", error))?;
    Ok(())
}

struct BoundedVecWriter {
    bytes: Vec<u8>,
    maximum_bytes: usize,
}

impl Write for BoundedVecWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.maximum_bytes.saturating_sub(self.bytes.len()) {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "managed context JSON exceeds its size limit",
            ));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct HashingWriter {
    file: File,
    hasher: Sha256,
    bytes: u64,
    maximum_bytes: u64,
}

impl HashingWriter {
    fn new(file: File, maximum_bytes: u64) -> Self {
        Self {
            file,
            hasher: Sha256::new(),
            bytes: 0,
            maximum_bytes,
        }
    }

    fn finish(self) -> (File, u64, String) {
        (
            self.file,
            self.bytes,
            format!("{:x}", self.hasher.finalize()),
        )
    }
}

impl Write for HashingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.maximum_bytes.saturating_sub(self.bytes) {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "managed context package exceeds its size limit",
            ));
        }
        let written = self.file.write(bytes)?;
        self.hasher.update(&bytes[..written]);
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

struct HashingReader<'a> {
    file: &'a mut File,
    hasher: Sha256,
    bytes: u64,
    maximum_bytes: u64,
}

impl<'a> HashingReader<'a> {
    fn new(file: &'a mut File, maximum_bytes: u64) -> Self {
        Self {
            file,
            hasher: Sha256::new(),
            bytes: 0,
            maximum_bytes,
        }
    }

    fn finish(self) -> (u64, String) {
        (self.bytes, format!("{:x}", self.hasher.finalize()))
    }
}

impl Read for HashingReader<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let available = self.maximum_bytes.saturating_sub(self.bytes);
        if available == 0 && !bytes.is_empty() {
            let mut trailing = [0_u8; 1];
            return match self.file.read(&mut trailing)? {
                0 => Ok(0),
                _ => Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "managed context package exceeds its size limit",
                )),
            };
        }
        let limit = usize::try_from(available.min(bytes.len() as u64)).unwrap_or(bytes.len());
        let read = self.file.read(&mut bytes[..limit])?;
        self.hasher.update(&bytes[..read]);
        self.bytes += read as u64;
        Ok(read)
    }
}

#[derive(Debug)]
struct PackageExtractionCleanup {
    root: PathBuf,
}

impl Drop for PackageExtractionCleanup {
    fn drop(&mut self) {
        let _ = cleanup_component_root(&self.root);
    }
}

struct PackageFileCleanup {
    path: PathBuf,
    remove: bool,
}

impl PackageFileCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path, remove: true }
    }

    fn keep(&mut self) {
        self.remove = false;
    }
}

impl Drop for PackageFileCleanup {
    fn drop(&mut self) {
        if self.remove {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn package_read_error(error: io::Error) -> DaemonError {
    if matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData | io::ErrorKind::FileTooLarge
    ) {
        package_error("managed context package is malformed or truncated")
    } else {
        package_io_error("read managed context package", error)
    }
}

fn package_write_error(error: io::Error) -> DaemonError {
    if matches!(error.kind(), io::ErrorKind::FileTooLarge) {
        package_error(
            "managed context package does not fit in the free space of its volume; free space there or choose a larger volume, then retry",
        )
    } else {
        package_io_error("write managed context package", error)
    }
}

fn package_error(message: impl Into<String>) -> DaemonError {
    DaemonError::ManagedContext {
        code: "invalid_managed_context",
        operation: "managed context package",
        message: message.into(),
        retryable: false,
    }
}

fn package_unavailable(message: impl Into<String>) -> DaemonError {
    DaemonError::ManagedContext {
        code: "managed_context_unavailable",
        operation: "managed context package",
        message: message.into(),
        retryable: true,
    }
}

fn package_io_error(operation: &'static str, error: io::Error) -> DaemonError {
    DaemonError::ManagedContext {
        code: "managed_context_unavailable",
        operation,
        message: error.to_string(),
        retryable: true,
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, unix))]
#[test]
fn mp11_fifo_input_fails_without_waiting_for_a_writer() {
    crate::test_support::assert_fifo_rejected(|path| open_regular_file_no_follow(&path).is_err());
}

fn run_import_rollbacks(
    kernel: impl FnOnce() -> Result<(), DaemonError>,
    git: impl FnOnce() -> Result<(), DaemonError>,
    provider: impl FnOnce() -> Result<(), DaemonError>,
    event_connections: impl FnOnce() -> Result<(), DaemonError>,
) -> Result<(), DaemonError> {
    // Reverse import order: the kernel context holds the Vault the provider logins live in.
    let failures = [event_connections(), git(), provider(), kernel()]
        .into_iter()
        .filter_map(Result::err)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(package_unavailable(format!(
            "import rollback failed: {}",
            failures.join("; ")
        )))
    }
}

#[cfg(test)]
#[test]
fn mp11_import_rollback_attempts_every_credential_family_after_kernel_failure() {
    let seen = std::cell::Cell::new(0_u8);
    let result = run_import_rollbacks(
        || {
            seen.set(seen.get() | 1);
            Err(package_error("synthetic kernel cleanup failure"))
        },
        || {
            seen.set(seen.get() | 2);
            Err(package_error("synthetic Git cleanup failure"))
        },
        || {
            seen.set(seen.get() | 4);
            Ok(())
        },
        || {
            seen.set(seen.get() | 8);
            Ok(())
        },
    );
    assert_eq!(
        seen.get(),
        15,
        "a failed cleanup suppressed later credential cleanup"
    );
    let error = result.unwrap_err().to_string();
    assert!(error.contains("kernel cleanup failure") && error.contains("Git cleanup failure"));
}
