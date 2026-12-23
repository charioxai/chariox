//! Row #457 Part 3: explicit two-step inspection and removal of previously copied native Claude
//! logins (`.credentials.json`) on rented machines and mounted saved pictures.
//!
//! Safety invariants:
//! - Never runs automatically at kernel start, after an update, by a timer, or by another action.
//! - Never touches logins on a person's own machine (requires a confirmed managed-bootstrap receipt).
//! - Never removes a 1-year Claude setup token (Vault-backed) or a login created locally on the machine.
//! - When the machine's own record cannot prove a login arrived by copy, removes nothing and says so.
//! - Never reads, logs, prints, or returns credential file contents or secret values.
//! - Crash-safe: if interrupted halfway, a second run with the listed targets finishes cleanly.
use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

const CLAUDE_NATIVE_CREDENTIALS_FILE: &str = ".credentials.json";
const COPIED_NATIVE_CLAUDE_LOGIN_KIND: &str = "copied_native_claude_login";
const PROVIDER_ACCOUNT_NOTICE_ORIGIN: &str = "provider-account:";
const PROVIDER_ACCOUNT_NOTICE_TARGET: &str = "chariox://provider-sign-in/";
const REMOVED_COPY_AUTH_ERROR: &str =
    "This copied Claude login was removed. Sign in again with a 1-year Claude setup token.";

/// Explicit translation from the original machine's root (stored in `provider-accounts.json`)
/// into the directory where a saved picture is mounted on the inspecting host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountedPictureMapping {
    pub original_root: PathBuf,
    pub mounted_root: PathBuf,
}

/// Where to inspect or clean copied native Claude logins.
#[derive(Debug, Clone)]
pub struct CopiedClaudeLoginTarget {
    pub accounts_registry_path: PathBuf,
    pub credential_registry_dir: PathBuf,
    pub durable_state_path: Option<PathBuf>,
    pub bootstrap_receipt_path: Option<PathBuf>,
    pub machine_id: String,
    pub machine_name: Option<String>,
    pub saved_picture: Option<String>,
    pub mount_mapping: Option<MountedPictureMapping>,
}

impl CopiedClaudeLoginTarget {
    pub fn from_config(config: &crate::config::DaemonConfig) -> Self {
        let credential_registry_dir = crate::credential::CharioxCredentialRegistry::user_root()
            .unwrap_or_else(|| config.private_runtime_state_root().join("credentials"));
        Self {
            accounts_registry_path: config.account_profile_registry_path(),
            credential_registry_dir,
            durable_state_path: Some(config.durable_state_path()),
            bootstrap_receipt_path: None,
            machine_id: config.daemon_id.clone(),
            machine_name: config.machine_name(),
            saved_picture: None,
            mount_mapping: None,
        }
    }

    /// Resolve a saved kernel's real state layout (`config/paths.rs`):
    /// `<chariox_home>/kernels/<daemon_id>/provider-accounts.json` and `state.db` side-by-side,
    /// with credentials under `<chariox_home>/credentials`.
    /// Accepts either the kernel's private state directory (`.../kernels/<daemon_id>`) or the
    /// Chariox home directory (`.../.chariox`).
    pub fn from_state_root(
        state_root: &Path,
        bootstrap_receipt_path: Option<PathBuf>,
        saved_picture: Option<String>,
        mount_mapping: Option<MountedPictureMapping>,
    ) -> Self {
        let confirmed_kernel_id = bootstrap_receipt_path
            .as_deref()
            .and_then(|path| {
                crate::managed_bootstrap::read_confirmed_managed_machine_identity(Some(path))
                    .ok()
                    .flatten()
            })
            .map(|identity| identity.kernel_id);

        let (kernel_state_dir, chariox_home) = if state_root.join("provider-accounts.json").exists()
            || state_root.join("state.db").exists()
        {
            let home = state_root
                .parent()
                .filter(|parent| parent.file_name().and_then(|n| n.to_str()) == Some("kernels"))
                .and_then(Path::parent)
                .map(Path::to_path_buf);
            (state_root.to_path_buf(), home)
        } else if state_root.join("kernels").is_dir() {
            let kernels_dir = state_root.join("kernels");
            let resolved = confirmed_kernel_id
                .as_deref()
                .map(|id| kernels_dir.join(id))
                .filter(|dir| dir.is_dir())
                .or_else(|| {
                    let mut dirs = fs::read_dir(&kernels_dir)
                        .ok()?
                        .filter_map(Result::ok)
                        .map(|entry| entry.path())
                        .filter(|path| path.is_dir());
                    let first = dirs.next()?;
                    if dirs.next().is_none() {
                        Some(first)
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| state_root.to_path_buf());
            (resolved, Some(state_root.to_path_buf()))
        } else {
            let home = state_root
                .parent()
                .filter(|parent| parent.file_name().and_then(|n| n.to_str()) == Some("kernels"))
                .and_then(Path::parent)
                .map(Path::to_path_buf);
            (state_root.to_path_buf(), home)
        };

        let accounts_registry_path = kernel_state_dir.join("provider-accounts.json");
        let durable_state_path = kernel_state_dir.join("state.db");
        let credential_registry_dir = chariox_home
            .map(|home| home.join("credentials"))
            .unwrap_or_else(|| kernel_state_dir.join("credentials"));
        let machine_id = confirmed_kernel_id
            .or_else(|| {
                kernel_state_dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.trim().is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "unknown-machine".to_string());
        Self {
            accounts_registry_path,
            credential_registry_dir,
            durable_state_path: durable_state_path.exists().then_some(durable_state_path),
            bootstrap_receipt_path,
            machine_id,
            machine_name: None,
            saved_picture,
            mount_mapping,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopiedClaudeLoginProvenance {
    ManagedContextCopy,
    AccountCopy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopiedClaudeLoginCandidateState {
    FilesPresent,
    PartialRegistryPending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiedClaudeLoginCandidate {
    pub target_id: String,
    pub owner_user_id: String,
    pub profile_id: String,
    pub label: String,
    pub login_kind: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounted_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kernel_id: Option<String>,
    pub provenance: CopiedClaudeLoginProvenance,
    pub files: Vec<String>,
    pub state: CopiedClaudeLoginCandidateState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopiedClaudeLoginSkipReason {
    OwnMachine,
    SetupToken,
    LocalUserLogin,
    UncertainProvenance,
    AlreadyClean,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiedClaudeLoginSkipped {
    pub owner_user_id: String,
    pub profile_id: String,
    pub label: String,
    pub reason: CopiedClaudeLoginSkipReason,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiedClaudeLoginListReport {
    pub machine_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_picture: Option<String>,
    pub is_managed_machine: bool,
    pub removable: Vec<CopiedClaudeLoginCandidate>,
    pub skipped: Vec<CopiedClaudeLoginSkipped>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiedClaudeLoginRemoved {
    pub target_id: String,
    pub owner_user_id: String,
    pub profile_id: String,
    pub label: String,
    pub files_removed: Vec<String>,
    pub files_already_absent: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiedClaudeLoginRemovalReport {
    pub machine_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_picture: Option<String>,
    pub removed: Vec<CopiedClaudeLoginRemoved>,
    pub owner_notice: String,
    pub inbox_notice_recorded: bool,
}

fn cleanup_error(operation: &'static str, message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: message.into(),
    }
}

fn read_registry_document_readonly(path: &Path) -> Result<Option<RegistryDocument>, DaemonError> {
    match fs::read(path) {
        Ok(bytes) => {
            let document: RegistryDocument = serde_json::from_slice(&bytes).map_err(|error| {
                cleanup_error(
                    "read copied claude login registry",
                    format!("account registry is unreadable; removing nothing: {error}"),
                )
            })?;
            if document.version != REGISTRY_VERSION {
                return Err(cleanup_error(
                    "read copied claude login registry",
                    format!(
                        "unsupported account registry version {}; removing nothing",
                        document.version
                    ),
                ));
            }
            Ok(Some(document))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(cleanup_error(
            "read copied claude login registry",
            format!("could not read account registry; removing nothing: {error}"),
        )),
    }
}

fn vault_backed_claude_credential_ids(
    credential_dir: &Path,
) -> Result<BTreeSet<String>, DaemonError> {
    let registry = crate::credential::CharioxCredentialRegistry::new(credential_dir.to_path_buf());
    let entries = registry.list()?;
    Ok(entries
        .into_iter()
        .filter(|credential| {
            matches!(
                credential.source,
                crate::config::UserCredentialSourceConfig::Vault { .. }
            )
        })
        .map(|credential| credential.id)
        .collect())
}

fn profile_uses_setup_token(
    stored: &StoredProviderAccountProfile,
    vault_credential_ids: &BTreeSet<String>,
) -> bool {
    if stored
        .managed_context_replica
        .as_ref()
        .is_some_and(|replica| replica.vault_login)
    {
        return true;
    }
    let source_profile = stored
        .local_credential_source
        .as_deref()
        .unwrap_or(&stored.public.profile_id);
    let credential_id = crate::provider::provider_account_credential_id(
        &stored.public.owner_user_id,
        "claude",
        source_profile,
    );
    vault_credential_ids.contains(&credential_id)
}

fn deterministic_target_id(
    machine_id: &str,
    saved_picture: Option<&str>,
    owner_user_id: &str,
    profile_id: &str,
    files: &[String],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"row457-p3-copied-claude-login\0");
    hasher.update(machine_id.as_bytes());
    hasher.update(b"\0");
    if let Some(picture) = saved_picture {
        hasher.update(picture.as_bytes());
    }
    hasher.update(b"\0");
    hasher.update(owner_user_id.as_bytes());
    hasher.update(b"\0claude\0");
    hasher.update(profile_id.as_bytes());
    for file in files {
        hasher.update(b"\0");
        hasher.update(file.as_bytes());
    }
    let digest = format!("{:x}", hasher.finalize());
    format!("copied-claude-{}", &digest[..24])
}

fn machine_display_label(
    machine_name: Option<&str>,
    machine_id: &str,
    saved_picture: Option<&str>,
) -> String {
    let base = machine_name
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(machine_id);
    match saved_picture
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(picture) => format!("{base} (saved picture {picture})"),
        None => base.to_string(),
    }
}

fn path_has_parent_dir(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
}

/// Resolves the credential path recorded in `provider-accounts.json` to the actual host path
/// to inspect or remove. For a mounted saved picture, translates from `original_root` into
/// `mounted_root` and never addresses the inspecting host's unmapped absolute path.
fn resolve_claude_credentials_path(
    claude_config_dir: &Path,
    saved_picture: Option<&str>,
    mount_mapping: Option<&MountedPictureMapping>,
) -> Result<(PathBuf, PathBuf), &'static str> {
    if !claude_config_dir.is_absolute() || path_has_parent_dir(claude_config_dir) {
        return Err("Claude profile directory path is not a safe absolute path; leaving untouched");
    }
    let original_cred_path = claude_config_dir.join(CLAUDE_NATIVE_CREDENTIALS_FILE);
    match mount_mapping {
        Some(mapping) => {
            if !mapping.original_root.is_absolute()
                || !mapping.mounted_root.is_absolute()
                || path_has_parent_dir(&mapping.original_root)
                || path_has_parent_dir(&mapping.mounted_root)
            {
                return Err("mount mapping roots must be safe absolute paths; leaving untouched");
            }
            let relative = claude_config_dir
                .strip_prefix(&mapping.original_root)
                .map_err(|_| {
                    "Claude profile path is outside the saved picture's original root; leaving untouched"
                })?;
            let effective = mapping
                .mounted_root
                .join(relative)
                .join(CLAUDE_NATIVE_CREDENTIALS_FILE);
            if !effective.starts_with(&mapping.mounted_root) || path_has_parent_dir(&effective) {
                return Err("translated credential path escapes mounted picture root; leaving untouched");
            }
            Ok((original_cred_path, effective))
        }
        None if saved_picture.is_some() => Err(
            "saved picture requires an explicit mount mapping (--mount-from / --mount-to); refusing to inspect host paths",
        ),
        None => Ok((original_cred_path.clone(), original_cred_path)),
    }
}

fn cleanup_notice_copy(key: &str, vars: &[(&str, &str)]) -> String {
    let template = crate::session::runtime_card_copy("provider_sign_in_notice_origin_kernel", key)
        .unwrap_or_else(|| {
            panic!(
                "provider_sign_in_notice_origin_kernel copy `{key}` must be registered in docs/runtime-card-types.json"
            )
        });
    let mut rendered = template.to_string();
    for (name, value) in vars {
        rendered = rendered.replace(&format!("{{{name}}}"), value);
    }
    rendered
}

fn inspect_native_credentials_file(path: &Path) -> Result<Option<bool>, DaemonError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
                Ok(Some(false))
            } else {
                Ok(Some(true))
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(cleanup_error(
            "inspect copied claude login file",
            format!("could not inspect credential file; leaving untouched: {error}"),
        )),
    }
}

fn classify_copy_provenance(
    document: &RegistryDocument,
    stored: &StoredProviderAccountProfile,
) -> Result<Option<(CopiedClaudeLoginProvenance, Option<String>)>, &'static str> {
    let has_managed_replica = stored
        .managed_context_replica
        .as_ref()
        .is_some_and(|replica| !replica.vault_login);
    let installed_copy = document
        .account_copies
        .iter()
        .find(|copy| copy.is_installed_for("claude", &stored.public.profile_id));
    let any_copy_record = document
        .account_copies
        .iter()
        .any(|copy| copy.matches_profile("claude", &stored.public.profile_id));

    if stored.legacy_unpinned_replica {
        return Err(
            "legacy replica record cannot prove this login arrived by copy; leaving untouched",
        );
    }

    if has_managed_replica && stored.materialized_replica {
        if let Some(origin) = stored.transferred_from.as_ref() {
            return Ok(Some((
                CopiedClaudeLoginProvenance::ManagedContextCopy,
                Some(origin.source_kernel_id.clone()),
            )));
        }
        return Err("managed copy record is missing its source machine id; leaving untouched");
    }

    if let Some(copy) = installed_copy {
        if stored.transferred_from.is_some() {
            return Ok(Some((
                CopiedClaudeLoginProvenance::AccountCopy,
                Some(copy.source_kernel_id().to_string()),
            )));
        }
        return Err(
            "account copy record does not match profile transfer provenance; leaving untouched",
        );
    }

    if stored.materialized_replica
        || stored.managed_context_replica.is_some()
        || stored.transferred_from.is_some()
        || any_copy_record
    {
        return Err(
            "machine record is incomplete and cannot prove this login arrived by copy; leaving untouched",
        );
    }

    Ok(None)
}

/// Strictly read-only inspection of previously copied native Claude logins on a rented machine
/// or mounted saved picture. Modifies nothing on disk and never reads or returns secret values.
pub fn list_copied_claude_logins(
    target: &CopiedClaudeLoginTarget,
) -> Result<CopiedClaudeLoginListReport, DaemonError> {
    let confirmed_managed = crate::managed_bootstrap::read_confirmed_managed_machine_identity(
        target.bootstrap_receipt_path.as_deref(),
    )?;
    let is_managed_machine = confirmed_managed.is_some();
    let machine_id = confirmed_managed
        .as_ref()
        .map(|identity| identity.machine_id.clone())
        .unwrap_or_else(|| target.machine_id.clone());
    let environment_id = confirmed_managed
        .as_ref()
        .map(|identity| identity.environment_id.clone());

    let Some(document) = read_registry_document_readonly(&target.accounts_registry_path)? else {
        return Ok(CopiedClaudeLoginListReport {
            machine_id,
            machine_name: target.machine_name.clone(),
            environment_id,
            saved_picture: target.saved_picture.clone(),
            is_managed_machine,
            removable: Vec::new(),
            skipped: Vec::new(),
            notice_text: None,
        });
    };

    let vault_credential_ids = vault_backed_claude_credential_ids(&target.credential_registry_dir)?;
    let mut removable = Vec::new();
    let mut skipped = Vec::new();

    for stored in &document.profiles {
        if stored.public.provider != "claude" {
            continue;
        }
        if !is_managed_machine {
            skipped.push(CopiedClaudeLoginSkipped {
                owner_user_id: stored.public.owner_user_id.clone(),
                profile_id: stored.public.profile_id.clone(),
                label: stored.public.label.clone(),
                reason: CopiedClaudeLoginSkipReason::OwnMachine,
                detail:
                    "This is not a rented machine; logins on a personal machine are never removed."
                        .to_string(),
            });
            continue;
        }
        if profile_uses_setup_token(stored, &vault_credential_ids) {
            skipped.push(CopiedClaudeLoginSkipped {
                owner_user_id: stored.public.owner_user_id.clone(),
                profile_id: stored.public.profile_id.clone(),
                label: stored.public.label.clone(),
                reason: CopiedClaudeLoginSkipReason::SetupToken,
                detail: "Uses a 1-year Claude setup token; never removed.".to_string(),
            });
            continue;
        }
        let provenance = match classify_copy_provenance(&document, stored) {
            Ok(Some(provenance)) => provenance,
            Ok(None) => {
                skipped.push(CopiedClaudeLoginSkipped {
                    owner_user_id: stored.public.owner_user_id.clone(),
                    profile_id: stored.public.profile_id.clone(),
                    label: stored.public.label.clone(),
                    reason: CopiedClaudeLoginSkipReason::LocalUserLogin,
                    detail: "Created on this machine rather than copied; never removed."
                        .to_string(),
                });
                continue;
            }
            Err(reason) => {
                skipped.push(CopiedClaudeLoginSkipped {
                    owner_user_id: stored.public.owner_user_id.clone(),
                    profile_id: stored.public.profile_id.clone(),
                    label: stored.public.label.clone(),
                    reason: CopiedClaudeLoginSkipReason::UncertainProvenance,
                    detail: reason.to_string(),
                });
                continue;
            }
        };

        let ProviderAccountLocator::Claude {
            claude_config_dir, ..
        } = &stored.locator
        else {
            skipped.push(CopiedClaudeLoginSkipped {
                owner_user_id: stored.public.owner_user_id.clone(),
                profile_id: stored.public.profile_id.clone(),
                label: stored.public.label.clone(),
                reason: CopiedClaudeLoginSkipReason::UncertainProvenance,
                detail: "Claude profile locator is unexpected; leaving untouched.".to_string(),
            });
            continue;
        };

        let (original_cred_path, effective_cred_path) = match resolve_claude_credentials_path(
            claude_config_dir,
            target.saved_picture.as_deref(),
            target.mount_mapping.as_ref(),
        ) {
            Ok(paths) => paths,
            Err(reason) => {
                skipped.push(CopiedClaudeLoginSkipped {
                    owner_user_id: stored.public.owner_user_id.clone(),
                    profile_id: stored.public.profile_id.clone(),
                    label: stored.public.label.clone(),
                    reason: CopiedClaudeLoginSkipReason::UncertainProvenance,
                    detail: reason.to_string(),
                });
                continue;
            }
        };

        let state = match inspect_native_credentials_file(&effective_cred_path)? {
            Some(true) => CopiedClaudeLoginCandidateState::FilesPresent,
            Some(false) => {
                skipped.push(CopiedClaudeLoginSkipped {
                    owner_user_id: stored.public.owner_user_id.clone(),
                    profile_id: stored.public.profile_id.clone(),
                    label: stored.public.label.clone(),
                    reason: CopiedClaudeLoginSkipReason::UncertainProvenance,
                    detail: "Credential entry is not a regular file; leaving untouched."
                        .to_string(),
                });
                continue;
            }
            None => CopiedClaudeLoginCandidateState::PartialRegistryPending,
        };

        let files = vec![CLAUDE_NATIVE_CREDENTIALS_FILE.to_string()];
        let target_id = deterministic_target_id(
            &machine_id,
            target.saved_picture.as_deref(),
            &stored.public.owner_user_id,
            &stored.public.profile_id,
            &files,
        );
        removable.push(CopiedClaudeLoginCandidate {
            target_id,
            owner_user_id: stored.public.owner_user_id.clone(),
            profile_id: stored.public.profile_id.clone(),
            label: stored.public.label.clone(),
            login_kind: COPIED_NATIVE_CLAUDE_LOGIN_KIND.to_string(),
            path: original_cred_path.display().to_string(),
            mounted_path: target
                .mount_mapping
                .is_some()
                .then(|| effective_cred_path.display().to_string()),
            source_kernel_id: provenance.1,
            provenance: provenance.0,
            files,
            state,
        });
    }

    let notice_text = if removable.is_empty() {
        None
    } else {
        let place = machine_display_label(
            target.machine_name.as_deref(),
            &machine_id,
            target.saved_picture.as_deref(),
        );
        Some(format!(
            "Found {} previously copied Claude login(s) on {place}. Removing them keeps any 1-year setup token and asks the person to sign in with a 1-year Claude setup token.",
            removable.len()
        ))
    };

    Ok(CopiedClaudeLoginListReport {
        machine_id,
        machine_name: target.machine_name.clone(),
        environment_id,
        saved_picture: target.saved_picture.clone(),
        is_managed_machine,
        removable,
        skipped,
        notice_text,
    })
}

fn write_single_setup_token_notice(
    durable_state_path: &Path,
    kernel_id: &str,
    machine_label: &str,
    first_removed: &CopiedClaudeLoginCandidate,
    body: &str,
) -> Result<bool, DaemonError> {
    if !durable_state_path.exists() {
        return Ok(false);
    }
    let store =
        crate::durable_state::DurableKernelStateStore::open(durable_state_path.to_path_buf())?;
    let action = crate::local::PersonInboxNoticeAction::ProviderSignIn {
        kernel_id: kernel_id.to_string(),
        provider: "claude".to_string(),
        account_profile: first_removed.profile_id.clone(),
        label: cleanup_notice_copy(
            "copied_claude_login_removed_action",
            &[("machine", machine_label)],
        ),
    };
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&action).map_err(|error| {
        cleanup_error(
            "encode setup token inbox notice",
            format!("could not encode sign-in action: {error}"),
        )
    })?);
    let card_id = format!(
        "{PROVIDER_ACCOUNT_NOTICE_ORIGIN}{}:claude:{}",
        first_removed.owner_user_id, first_removed.profile_id
    );
    store.replace_person_notice(crate::durable_state::StoredNotice {
        card_id,
        owner_user_id: first_removed.owner_user_id.clone(),
        session_id: String::new(),
        agent_id: format!(
            "{PROVIDER_ACCOUNT_NOTICE_ORIGIN}{}",
            first_removed.profile_id
        ),
        title: cleanup_notice_copy(
            "copied_claude_login_removed_title",
            &[("machine", machine_label)],
        ),
        body: Some(body.to_string()),
        link: Some(format!("{PROVIDER_ACCOUNT_NOTICE_TARGET}{encoded}")),
        priority: crate::local::PersonInboxPriority::High,
        created_at_ms: crate::session::unix_epoch_ms(),
        read: false,
        seen_at_ms: None,
        folded: 0,
    })?;
    Ok(true)
}

/// Explicitly removes ONLY the exact copied Claude login targets previously returned by
/// `list_copied_claude_logins`. Refuses if this is a personal machine, if no target ids are
/// provided, or if any requested target id is not currently proven removable.
pub fn remove_copied_claude_logins(
    target: &CopiedClaudeLoginTarget,
    listed_target_ids: &[String],
) -> Result<CopiedClaudeLoginRemovalReport, DaemonError> {
    if listed_target_ids.is_empty() {
        return Err(cleanup_error(
            "remove copied claude logins",
            "pass at least one listed target_id from the read-only list step",
        ));
    }

    let fresh = list_copied_claude_logins(target)?;
    if !fresh.is_managed_machine {
        return Err(cleanup_error(
            "remove copied claude logins",
            "refused: this is not a rented machine; logins on a personal machine are never removed",
        ));
    }

    let confirmed_managed = crate::managed_bootstrap::read_confirmed_managed_machine_identity(
        target.bootstrap_receipt_path.as_deref(),
    )?
    .ok_or_else(|| {
        cleanup_error(
            "remove copied claude logins",
            "refused: confirmed rented-machine receipt is missing",
        )
    })?;

    let mut requested = Vec::new();
    let mut seen = BTreeSet::new();
    for id in listed_target_ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(candidate) = fresh
            .removable
            .iter()
            .find(|candidate| candidate.target_id == *id)
        else {
            return Err(cleanup_error(
                "remove copied claude logins",
                format!(
                    "refused: target `{id}` is not in the current removable list; re-run list first"
                ),
            ));
        };
        requested.push(candidate.clone());
    }

    let mut document = read_registry_document_readonly(&target.accounts_registry_path)?
        .ok_or_else(|| {
            cleanup_error(
                "remove copied claude logins",
                "account registry disappeared before removal",
            )
        })?;
    let mut removed = Vec::new();

    for candidate in &requested {
        let Some(stored) = document.profiles.iter_mut().find(|stored| {
            stored.public.owner_user_id == candidate.owner_user_id
                && stored.public.provider == "claude"
                && stored.public.profile_id == candidate.profile_id
        }) else {
            return Err(cleanup_error(
                "remove copied claude logins",
                format!(
                    "profile `{}` disappeared before removal",
                    candidate.profile_id
                ),
            ));
        };
        let ProviderAccountLocator::Claude {
            claude_config_dir, ..
        } = &stored.locator
        else {
            return Err(cleanup_error(
                "remove copied claude logins",
                "Claude profile locator changed unexpectedly",
            ));
        };

        let (_, effective_cred_path) = resolve_claude_credentials_path(
            claude_config_dir,
            target.saved_picture.as_deref(),
            target.mount_mapping.as_ref(),
        )
        .map_err(|reason| cleanup_error("remove copied claude login file", reason))?;

        let mut files_removed = Vec::new();
        let mut files_already_absent = Vec::new();
        for relative in &candidate.files {
            if relative != CLAUDE_NATIVE_CREDENTIALS_FILE {
                return Err(cleanup_error(
                    "remove copied claude logins",
                    format!("refused to remove unexpected file `{relative}`"),
                ));
            }
            match inspect_native_credentials_file(&effective_cred_path)? {
                Some(true) => match fs::remove_file(&effective_cred_path) {
                    Ok(()) => files_removed.push(relative.clone()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        files_already_absent.push(relative.clone());
                    }
                    Err(error) => {
                        return Err(cleanup_error(
                            "remove copied claude login file",
                            format!("could not remove `{relative}`: {error}"),
                        ));
                    }
                },
                Some(false) => {
                    return Err(cleanup_error(
                        "remove copied claude login file",
                        format!("refused: `{relative}` is not a regular file"),
                    ));
                }
                None => files_already_absent.push(relative.clone()),
            }
        }

        stored.public.auth_state = ProviderAccountAuthState::NotConfigured;
        stored.public.auth_error = Some(REMOVED_COPY_AUTH_ERROR.to_string());
        stored.materialized_replica = false;
        stored.managed_context_replica = None;
        stored.transferred_from = None;
        document
            .account_copies
            .retain(|copy| !copy.matches_profile("claude", &candidate.profile_id));

        removed.push(CopiedClaudeLoginRemoved {
            target_id: candidate.target_id.clone(),
            owner_user_id: candidate.owner_user_id.clone(),
            profile_id: candidate.profile_id.clone(),
            label: candidate.label.clone(),
            files_removed,
            files_already_absent,
        });
    }

    let bytes = serde_json::to_vec_pretty(&document).map_err(|error| {
        cleanup_error(
            "persist cleaned account registry",
            format!("failed to serialize updated account registry: {error}"),
        )
    })?;
    atomic_write_private(&target.accounts_registry_path, &bytes)?;

    let machine_label = machine_display_label(
        target.machine_name.as_deref(),
        &fresh.machine_id,
        target.saved_picture.as_deref(),
    );
    let owner_notice = cleanup_notice_copy(
        "copied_claude_login_removed_body",
        &[("machine", &machine_label)],
    );
    let inbox_notice_recorded = match (target.durable_state_path.as_deref(), requested.first()) {
        (Some(db_path), Some(first)) => write_single_setup_token_notice(
            db_path,
            &confirmed_managed.kernel_id,
            &machine_label,
            first,
            &owner_notice,
        )?,
        _ => false,
    };

    Ok(CopiedClaudeLoginRemovalReport {
        machine_id: fresh.machine_id,
        machine_name: fresh.machine_name,
        environment_id: fresh.environment_id,
        saved_picture: fresh.saved_picture,
        removed,
        owner_notice,
        inbox_notice_recorded,
    })
}

/// Explicitly removes ONLY the exact targets from a previously inspected
/// `CopiedClaudeLoginListReport`. Refuses if the machine, saved picture, target id, profile,
/// or credential path does not match the current removable list.
pub fn remove_copied_claude_logins_from_list(
    target: &CopiedClaudeLoginTarget,
    listed: &CopiedClaudeLoginListReport,
) -> Result<CopiedClaudeLoginRemovalReport, DaemonError> {
    if listed.removable.is_empty() {
        return Err(cleanup_error(
            "remove copied claude logins",
            "the provided list contains no removable targets",
        ));
    }
    let fresh = list_copied_claude_logins(target)?;
    if listed.machine_id != fresh.machine_id || listed.saved_picture != fresh.saved_picture {
        return Err(cleanup_error(
            "remove copied claude logins",
            "refused: provided list is for a different machine or saved picture",
        ));
    }
    let mut ids = Vec::with_capacity(listed.removable.len());
    for entry in &listed.removable {
        let Some(current) = fresh
            .removable
            .iter()
            .find(|candidate| candidate.target_id == entry.target_id)
        else {
            return Err(cleanup_error(
                "remove copied claude logins",
                format!(
                    "refused: listed target `{}` is not in the current removable list",
                    entry.target_id
                ),
            ));
        };
        if current.owner_user_id != entry.owner_user_id
            || current.profile_id != entry.profile_id
            || current.login_kind != entry.login_kind
            || current.path != entry.path
            || current.mounted_path != entry.mounted_path
        {
            return Err(cleanup_error(
                "remove copied claude logins",
                format!(
                    "refused: listed target `{}` no longer matches current machine metadata; re-run list first",
                    entry.target_id
                ),
            ));
        }
        ids.push(entry.target_id.clone());
    }
    remove_copied_claude_logins(target, &ids)
}

/// Explicit operator CLI for Row #457 Part 3 (`chariox-kernel --copied-claude-logins list|remove ...`).
/// Never invoked automatically at daemon startup or upgrade.
pub fn run_copied_claude_logins_cli(args: &[String]) -> Result<String, String> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        return Err(
            "usage: --copied-claude-logins <list|remove> [--state-root <dir>] [--bootstrap-receipt <path>] [--saved-picture <id>] [--mount-from <original_root> --mount-to <mounted_root>] [--list-file <path> | --target <id> ...]"
                .to_string(),
        );
    };
    let mut state_root: Option<PathBuf> = None;
    let mut bootstrap_receipt: Option<PathBuf> = None;
    let mut saved_picture: Option<String> = None;
    let mut mount_from: Option<PathBuf> = None;
    let mut mount_to: Option<PathBuf> = None;
    let mut list_file: Option<PathBuf> = None;
    let mut targets: Vec<String> = Vec::new();

    let mut index = 1usize;
    while index < args.len() {
        match args[index].as_str() {
            "--state-root" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--state-root requires a path".to_string())?;
                state_root = Some(PathBuf::from(value));
                index += 2;
            }
            "--bootstrap-receipt" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--bootstrap-receipt requires a path".to_string())?;
                bootstrap_receipt = Some(PathBuf::from(value));
                index += 2;
            }
            "--saved-picture" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--saved-picture requires an image id".to_string())?;
                saved_picture = Some(value.clone());
                index += 2;
            }
            "--mount-from" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--mount-from requires an absolute path".to_string())?;
                mount_from = Some(PathBuf::from(value));
                index += 2;
            }
            "--mount-to" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--mount-to requires an absolute path".to_string())?;
                mount_to = Some(PathBuf::from(value));
                index += 2;
            }
            "--list-file" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--list-file requires a path".to_string())?;
                list_file = Some(PathBuf::from(value));
                index += 2;
            }
            "--target" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--target requires a listed target_id".to_string())?;
                targets.push(value.clone());
                index += 2;
            }
            other => {
                return Err(format!("unknown argument `{other}`"));
            }
        }
    }

    let mount_mapping = match (mount_from, mount_to) {
        (Some(original_root), Some(mounted_root)) => Some(MountedPictureMapping {
            original_root,
            mounted_root,
        }),
        (None, None) => None,
        _ => {
            return Err("pass both --mount-from and --mount-to together".to_string());
        }
    };

    let target = match state_root {
        Some(root) => CopiedClaudeLoginTarget::from_state_root(
            &root,
            bootstrap_receipt,
            saved_picture,
            mount_mapping,
        ),
        None => {
            let config =
                crate::config::DaemonConfig::load_from_env().map_err(|error| error.to_string())?;
            let mut target = CopiedClaudeLoginTarget::from_config(&config);
            target.bootstrap_receipt_path = bootstrap_receipt;
            target.saved_picture = saved_picture;
            target.mount_mapping = mount_mapping;
            target
        }
    };

    match subcommand {
        "list" => {
            let report = list_copied_claude_logins(&target).map_err(|error| error.to_string())?;
            serde_json::to_string_pretty(&report).map_err(|error| error.to_string())
        }
        "remove" => {
            let report = if let Some(list_path) = list_file {
                if !targets.is_empty() {
                    return Err("pass either --list-file or --target, not both".to_string());
                }
                let raw = fs::read_to_string(&list_path)
                    .map_err(|error| format!("could not read list file: {error}"))?;
                let listed: CopiedClaudeLoginListReport = serde_json::from_str(&raw)
                    .map_err(|error| format!("invalid list file JSON: {error}"))?;
                remove_copied_claude_logins_from_list(&target, &listed)
                    .map_err(|error| error.to_string())?
            } else {
                remove_copied_claude_logins(&target, &targets).map_err(|error| error.to_string())?
            };
            serde_json::to_string_pretty(&report).map_err(|error| error.to_string())
        }
        other => Err(format!(
            "unknown subcommand `{other}`; expected list or remove"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CredentialVaultBackend, DaemonConfig};
    use crate::session::DEFAULT_LOCAL_USER_ID;

    const FAKE_COPIED_NATIVE: &str = "sk-ant-oat01-TESTONLY-p3-copied-native-secret";
    const FAKE_COPIED_NATIVE_2: &str = "sk-ant-oat01-TESTONLY-p3-copied-native-secret-two";
    const FAKE_SETUP_TOKEN: &str = "sk-ant-oat01-TESTONLY-p3-one-year-setup-token";
    const FAKE_LOCAL_USER: &str = "sk-ant-oat01-TESTONLY-p3-local-user-created";
    const FAKE_UNCERTAIN: &str = "sk-ant-oat01-TESTONLY-p3-uncertain-origin";

    fn write_confirmed_bootstrap_receipt(
        path: &Path,
        env_id: &str,
        machine_id: &str,
        kernel_id: &str,
    ) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let receipt = serde_json::json!({
            "schemaVersion": 4,
            "status": "confirmed",
            "environmentId": env_id,
            "machineId": machine_id,
            "kernelId": kernel_id,
            "generation": 1,
            "relayPublicKey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "runtimeReleaseDigest": format!("sha256:{}", "a".repeat(64)),
            "managedRepositoryRoot": "/home/chariox",
            "confirmedAt": "2026-12-22T00:00:00Z"
        });
        fs::write(path, serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
    }

    fn seed_native_claude_file(
        registry: &ProviderAccountProfileRegistry,
        owner: &str,
        profile_id: &str,
        fake_secret: &str,
    ) -> PathBuf {
        let env = registry
            .resolve_environment(owner, "claude", profile_id)
            .unwrap();
        let cred_path =
            PathBuf::from(&env["CLAUDE_CONFIG_DIR"]).join(CLAUDE_NATIVE_CREDENTIALS_FILE);
        fs::write(
            &cred_path,
            format!(r#"{{"claudeAiOauth":{{"refreshToken":"{fake_secret}"}}}}"#),
        )
        .unwrap();
        cred_path
    }

    fn mark_as_copied_managed_native_replica(
        registry_path: &Path,
        owner: &str,
        profile_id: &str,
        source_kernel_id: &str,
    ) {
        let mut doc = read_registry_document_readonly(registry_path)
            .unwrap()
            .unwrap();
        let stored = doc
            .profiles
            .iter_mut()
            .find(|p| {
                p.public.owner_user_id == owner
                    && p.public.provider == "claude"
                    && p.public.profile_id == profile_id
            })
            .unwrap();
        stored.public.auth_state = ProviderAccountAuthState::Authenticated;
        stored.materialized_replica = true;
        stored.managed_context_replica = Some(ManagedContextReplicaBinding {
            context_id: "ctx-old-rental".into(),
            package_sha256: "b".repeat(64),
            materialization_sha256: "c".repeat(64),
            replaced_profile: None,
            previous_default_profile_id: None,
            vault_login: false,
        });
        stored.transferred_from = Some(TransferredAccountOrigin {
            source_kernel_id: source_kernel_id.into(),
            source_profile_id: "source-claude".into(),
        });
        fs::write(registry_path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    }

    fn mark_as_uncertain_legacy_replica(registry_path: &Path, owner: &str, profile_id: &str) {
        let mut doc = read_registry_document_readonly(registry_path)
            .unwrap()
            .unwrap();
        let stored = doc
            .profiles
            .iter_mut()
            .find(|p| {
                p.public.owner_user_id == owner
                    && p.public.provider == "claude"
                    && p.public.profile_id == profile_id
            })
            .unwrap();
        stored.public.auth_state = ProviderAccountAuthState::Authenticated;
        stored.legacy_unpinned_replica = true;
        fs::write(registry_path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    }

    #[test]
    fn row_457_p3_restarted_updated_kernel_changes_nothing_and_lists_without_secrets() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-row457-p3-restart-{}",
            rand::random::<u64>()
        ));
        fs::create_dir_all(&root).unwrap();
        std::env::set_var("CHARIOX_HOME", &root);
        std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");

        let mut config = DaemonConfig::for_tests();
        config.user_config.credential_vault.backend = CredentialVaultBackend::ProcessMemory;
        let receipt_path = root.join("managed-bootstrap-receipt.json");
        write_confirmed_bootstrap_receipt(
            &receipt_path,
            "env-rented-1",
            "machine-rented-1",
            &config.daemon_id,
        );

        let registry_path = config.account_profile_registry_path();
        let registry = ProviderAccountProfileRegistry::open(&registry_path).unwrap();

        let copied = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Copied Native")
            .unwrap();
        let copied_file = seed_native_claude_file(
            &registry,
            DEFAULT_LOCAL_USER_ID,
            &copied.profile_id,
            FAKE_COPIED_NATIVE,
        );
        let setup = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Setup Token")
            .unwrap();
        crate::provider::store_provider_account_credential(
            &config,
            DEFAULT_LOCAL_USER_ID,
            "claude",
            &setup.profile_id,
            FAKE_SETUP_TOKEN,
            true,
        )
        .unwrap();
        let local_user = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Own Local Login")
            .unwrap();
        let local_file = seed_native_claude_file(
            &registry,
            DEFAULT_LOCAL_USER_ID,
            &local_user.profile_id,
            FAKE_LOCAL_USER,
        );
        let uncertain = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Uncertain Origin")
            .unwrap();
        let uncertain_file = seed_native_claude_file(
            &registry,
            DEFAULT_LOCAL_USER_ID,
            &uncertain.profile_id,
            FAKE_UNCERTAIN,
        );

        drop(registry);
        mark_as_copied_managed_native_replica(
            &registry_path,
            DEFAULT_LOCAL_USER_ID,
            &copied.profile_id,
            "home-kernel-1",
        );
        mark_as_uncertain_legacy_replica(
            &registry_path,
            DEFAULT_LOCAL_USER_ID,
            &uncertain.profile_id,
        );

        let before_bytes = fs::read(&copied_file).unwrap();

        // Simulate kernel update + restart twice: nothing is removed automatically.
        let app1 = crate::DaemonApp::bootstrap(config.clone()).unwrap();
        drop(app1);
        let app2 = crate::DaemonApp::bootstrap(config.clone()).unwrap();
        drop(app2);

        assert_eq!(
            fs::read(&copied_file).unwrap(),
            before_bytes,
            "restarting updated kernel must not auto-remove copied Claude login"
        );
        assert!(local_file.exists());
        assert!(uncertain_file.exists());

        // Read-only list reports only the proven copied login and touches nothing on disk.
        let before_list_registry = fs::read(&registry_path).unwrap();
        let mut target = CopiedClaudeLoginTarget::from_config(&config);
        target.bootstrap_receipt_path = Some(receipt_path);
        let report = list_copied_claude_logins(&target).unwrap();
        let json = serde_json::to_string(&report).unwrap();

        assert!(report.is_managed_machine);
        assert_eq!(report.removable.len(), 1);
        assert_eq!(report.removable[0].profile_id, copied.profile_id);
        assert_eq!(
            report.removable[0].provenance,
            CopiedClaudeLoginProvenance::ManagedContextCopy
        );
        assert_eq!(
            report.removable[0].files,
            vec![CLAUDE_NATIVE_CREDENTIALS_FILE]
        );
        assert_eq!(
            report.removable[0].state,
            CopiedClaudeLoginCandidateState::FilesPresent
        );
        assert!(report
            .notice_text
            .as_deref()
            .is_some_and(|text| text.contains("1-year")));

        assert!(report
            .skipped
            .iter()
            .any(|s| s.profile_id == setup.profile_id
                && s.reason == CopiedClaudeLoginSkipReason::SetupToken));
        assert!(report
            .skipped
            .iter()
            .any(|s| s.profile_id == local_user.profile_id
                && s.reason == CopiedClaudeLoginSkipReason::LocalUserLogin));
        assert!(report
            .skipped
            .iter()
            .any(|s| s.profile_id == uncertain.profile_id
                && s.reason == CopiedClaudeLoginSkipReason::UncertainProvenance));

        for secret in [
            FAKE_COPIED_NATIVE,
            FAKE_SETUP_TOKEN,
            FAKE_LOCAL_USER,
            FAKE_UNCERTAIN,
        ] {
            assert!(
                !json.contains(secret),
                "list report must never expose any secret value"
            );
        }
        assert_eq!(fs::read(&copied_file).unwrap(), before_bytes);
        assert_eq!(fs::read(&registry_path).unwrap(), before_list_registry);

        std::env::remove_var("CHARIOX_HOME");
        std::env::remove_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn row_457_p3_explicit_remove_deletes_only_listed_copied_login_and_writes_one_setup_token_notice(
    ) {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-row457-p3-remove-{}",
            rand::random::<u64>()
        ));
        fs::create_dir_all(&root).unwrap();
        std::env::set_var("CHARIOX_HOME", &root);
        std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");

        let mut config = DaemonConfig::for_tests();
        config.user_config.credential_vault.backend = CredentialVaultBackend::ProcessMemory;
        let receipt_path = root.join("managed-bootstrap-receipt.json");
        write_confirmed_bootstrap_receipt(
            &receipt_path,
            "env-rented-2",
            "machine-rented-2",
            &config.daemon_id,
        );

        // Bootstrap once so durable state.db exists for the owner's Inbox notice.
        let app = crate::DaemonApp::bootstrap(config.clone()).unwrap();
        drop(app);

        let registry_path = config.account_profile_registry_path();
        let registry = ProviderAccountProfileRegistry::open(&registry_path).unwrap();
        let copied = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Copied Native")
            .unwrap();
        let copied_file = seed_native_claude_file(
            &registry,
            DEFAULT_LOCAL_USER_ID,
            &copied.profile_id,
            FAKE_COPIED_NATIVE,
        );
        let setup = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Setup Token")
            .unwrap();
        crate::provider::store_provider_account_credential(
            &config,
            DEFAULT_LOCAL_USER_ID,
            "claude",
            &setup.profile_id,
            FAKE_SETUP_TOKEN,
            true,
        )
        .unwrap();
        let local_user = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Local User")
            .unwrap();
        let local_file = seed_native_claude_file(
            &registry,
            DEFAULT_LOCAL_USER_ID,
            &local_user.profile_id,
            FAKE_LOCAL_USER,
        );
        let uncertain = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Uncertain")
            .unwrap();
        let uncertain_file = seed_native_claude_file(
            &registry,
            DEFAULT_LOCAL_USER_ID,
            &uncertain.profile_id,
            FAKE_UNCERTAIN,
        );
        drop(registry);

        mark_as_copied_managed_native_replica(
            &registry_path,
            DEFAULT_LOCAL_USER_ID,
            &copied.profile_id,
            "home-kernel-1",
        );
        mark_as_uncertain_legacy_replica(
            &registry_path,
            DEFAULT_LOCAL_USER_ID,
            &uncertain.profile_id,
        );

        let mut target = CopiedClaudeLoginTarget::from_config(&config);
        target.bootstrap_receipt_path = Some(receipt_path);

        // Refuses unlisted target id without deleting anything.
        assert!(
            remove_copied_claude_logins(&target, &["copied-claude-not-listed".into()]).is_err()
        );
        assert!(copied_file.exists());

        // List first, then remove ONLY the exact listed target id.
        let listed = list_copied_claude_logins(&target).unwrap();
        assert_eq!(listed.removable.len(), 1);
        let listed_id = listed.removable[0].target_id.clone();

        let removed =
            remove_copied_claude_logins(&target, std::slice::from_ref(&listed_id)).unwrap();
        let removed_json = serde_json::to_string(&removed).unwrap();
        assert_eq!(removed.removed.len(), 1);
        assert_eq!(
            removed.removed[0].files_removed,
            vec![CLAUDE_NATIVE_CREDENTIALS_FILE]
        );
        assert!(removed.inbox_notice_recorded);
        assert!(removed.owner_notice.contains("1-year Claude setup token"));
        assert!(!removed.owner_notice.to_ascii_lowercase().contains("kernel"));
        for secret in [
            FAKE_COPIED_NATIVE,
            FAKE_SETUP_TOKEN,
            FAKE_LOCAL_USER,
            FAKE_UNCERTAIN,
        ] {
            assert!(!removed_json.contains(secret));
        }

        // Copied file is gone; setup token, local login, and uncertain login are untouched.
        assert!(
            !copied_file.exists(),
            "copied .credentials.json must be removed"
        );
        assert!(
            local_file.exists(),
            "user-created local login must never be removed"
        );
        assert!(
            uncertain_file.exists(),
            "uncertain-provenance login must never be removed"
        );
        assert!(
            crate::provider::provider_account_credential_uses_vault(
                DEFAULT_LOCAL_USER_ID,
                "claude",
                &setup.profile_id,
            )
            .unwrap(),
            "1-year setup token must never be removed"
        );

        // Profile is SignedOut with setup-token guidance and one clear Inbox notice exists.
        let reopened = ProviderAccountProfileRegistry::open(&registry_path).unwrap();
        let updated_copied = reopened
            .get(DEFAULT_LOCAL_USER_ID, "claude", &copied.profile_id)
            .unwrap();
        assert_eq!(
            updated_copied.auth_state,
            ProviderAccountAuthState::NotConfigured
        );
        assert!(updated_copied
            .auth_error
            .as_deref()
            .is_some_and(|e| e.contains("setup token")));

        let store =
            crate::durable_state::DurableKernelStateStore::open(config.durable_state_path())
                .unwrap();
        let notices = store
            .person_inbox_all_notices(DEFAULT_LOCAL_USER_ID, crate::session::unix_epoch_ms())
            .unwrap();
        assert_eq!(
            notices.len(),
            1,
            "person must receive one clear notice pointing to the setup token"
        );
        assert_eq!(notices[0].priority, crate::local::PersonInboxPriority::High);
        assert!(notices[0]
            .body
            .as_deref()
            .is_some_and(|b| b.contains("1-year Claude setup token")));

        // Subsequent list sees nothing left to remove.
        let after = list_copied_claude_logins(&target).unwrap();
        assert!(after.removable.is_empty());

        std::env::remove_var("CHARIOX_HOME");
        std::env::remove_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn row_457_p3_never_touches_own_machine_even_when_profiles_exist() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root =
            std::env::temp_dir().join(format!("chariox-row457-p3-own-{}", rand::random::<u64>()));
        fs::create_dir_all(&root).unwrap();
        std::env::set_var("CHARIOX_HOME", &root);

        let config = DaemonConfig::for_tests();
        let registry_path = config.account_profile_registry_path();
        let registry = ProviderAccountProfileRegistry::open(&registry_path).unwrap();
        let copied = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Personal Machine Login")
            .unwrap();
        let cred_file = seed_native_claude_file(
            &registry,
            DEFAULT_LOCAL_USER_ID,
            &copied.profile_id,
            FAKE_COPIED_NATIVE,
        );
        drop(registry);
        mark_as_copied_managed_native_replica(
            &registry_path,
            DEFAULT_LOCAL_USER_ID,
            &copied.profile_id,
            "other-machine",
        );

        let mut target = CopiedClaudeLoginTarget::from_config(&config);
        target.bootstrap_receipt_path = Some(root.join("nonexistent-managed-receipt.json"));

        let listed = list_copied_claude_logins(&target).unwrap();
        assert!(!listed.is_managed_machine);
        assert!(listed.removable.is_empty());
        assert_eq!(listed.skipped.len(), 1);
        assert_eq!(
            listed.skipped[0].reason,
            CopiedClaudeLoginSkipReason::OwnMachine
        );

        assert!(remove_copied_claude_logins(&target, &["copied-claude-anything".into()]).is_err());
        assert!(
            cred_file.exists(),
            "personal machine logins must never be deleted"
        );

        std::env::remove_var("CHARIOX_HOME");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn row_457_p3_saved_picture_and_interrupted_halfway_removal_finishes_on_second_run() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-row457-p3-picture-{}",
            rand::random::<u64>()
        ));
        // Real saved kernel layout (config/paths.rs):
        //   <mounted>/home/chariox/.chariox/kernels/<kernel_id>/provider-accounts.json
        //   <mounted>/home/chariox/.chariox/kernels/<kernel_id>/state.db
        //   <mounted>/home/chariox/.chariox/credentials/
        // with profile locators recorded under the ORIGINAL machine's root (/original-rented-host/...),
        // NOT the inspecting host's mounted directory.
        let original_root = root.join("original-rented-host");
        let mounted_root = root.join("mounted-saved-picture");
        let original_chariox_home = original_root.join("home/chariox/.chariox");
        let mounted_chariox_home = mounted_root.join("home/chariox/.chariox");
        let mounted_kernel_dir = mounted_chariox_home.join("kernels/kernel-pic-1");
        fs::create_dir_all(&mounted_kernel_dir).unwrap();
        let _db = crate::durable_state::DurableKernelStateStore::open(
            mounted_kernel_dir.join("state.db"),
        )
        .unwrap();
        drop(_db);

        let receipt_path = mounted_root.join("etc/chariox/managed-bootstrap-receipt.json");
        write_confirmed_bootstrap_receipt(
            &receipt_path,
            "env-pic-1",
            "machine-pic-1",
            "kernel-pic-1",
        );

        // Seed registry inside the ORIGINAL machine root, then copy ONLY provider-accounts.json
        // and the credential files into the mounted picture directory. Leave a decoy file under
        // original_root to prove the inspecting host's unmapped path is NEVER touched.
        let orig_kernel_dir = original_chariox_home.join("kernels/kernel-pic-1");
        fs::create_dir_all(&orig_kernel_dir).unwrap();
        let orig_registry_path = orig_kernel_dir.join("provider-accounts.json");
        let registry = ProviderAccountProfileRegistry::open(&orig_registry_path).unwrap();
        let first = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Copied One")
            .unwrap();
        let orig_first_file = seed_native_claude_file(
            &registry,
            DEFAULT_LOCAL_USER_ID,
            &first.profile_id,
            FAKE_COPIED_NATIVE,
        );
        let second = registry
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Copied Two")
            .unwrap();
        let orig_second_file = seed_native_claude_file(
            &registry,
            DEFAULT_LOCAL_USER_ID,
            &second.profile_id,
            FAKE_COPIED_NATIVE_2,
        );
        drop(registry);

        mark_as_copied_managed_native_replica(
            &orig_registry_path,
            DEFAULT_LOCAL_USER_ID,
            &first.profile_id,
            "home-kernel-1",
        );
        mark_as_copied_managed_native_replica(
            &orig_registry_path,
            DEFAULT_LOCAL_USER_ID,
            &second.profile_id,
            "home-kernel-1",
        );

        // Copy registry + credential files into the mounted saved picture at the translated paths.
        fs::copy(
            &orig_registry_path,
            mounted_kernel_dir.join("provider-accounts.json"),
        )
        .unwrap();
        let first_rel = orig_first_file.strip_prefix(&original_root).unwrap();
        let second_rel = orig_second_file.strip_prefix(&original_root).unwrap();
        let mounted_first_file = mounted_root.join(first_rel);
        let mounted_second_file = mounted_root.join(second_rel);
        fs::create_dir_all(mounted_first_file.parent().unwrap()).unwrap();
        fs::create_dir_all(mounted_second_file.parent().unwrap()).unwrap();
        fs::copy(&orig_first_file, &mounted_first_file).unwrap();
        fs::copy(&orig_second_file, &mounted_second_file).unwrap();

        // Without an explicit mount mapping, saved-picture inspection refuses to touch host paths.
        let unmapped = CopiedClaudeLoginTarget::from_state_root(
            &mounted_chariox_home,
            Some(receipt_path.clone()),
            Some("saved-picture-test-01".into()),
            None,
        );
        let unmapped_list = list_copied_claude_logins(&unmapped).unwrap();
        assert!(unmapped_list.removable.is_empty());
        assert_eq!(unmapped_list.skipped.len(), 2);
        assert!(unmapped_list
            .skipped
            .iter()
            .all(|s| s.reason == CopiedClaudeLoginSkipReason::UncertainProvenance));
        assert!(orig_first_file.exists());
        assert!(mounted_first_file.exists());

        // With explicit mount mapping, from_state_root resolves the real layout and translates paths.
        let target = CopiedClaudeLoginTarget::from_state_root(
            &mounted_chariox_home,
            Some(receipt_path),
            Some("saved-picture-test-01".into()),
            Some(MountedPictureMapping {
                original_root: original_root.clone(),
                mounted_root: mounted_root.clone(),
            }),
        );
        let listed = list_copied_claude_logins(&target).unwrap();
        assert_eq!(
            listed.saved_picture.as_deref(),
            Some("saved-picture-test-01")
        );
        assert_eq!(listed.removable.len(), 2);
        let serialized_list = serde_json::to_string(&listed).unwrap();
        assert!(!serialized_list.contains(FAKE_COPIED_NATIVE));
        assert!(!serialized_list.contains(FAKE_COPIED_NATIVE_2));
        for candidate in &listed.removable {
            assert_eq!(candidate.login_kind, COPIED_NATIVE_CLAUDE_LOGIN_KIND);
            assert!(candidate
                .path
                .starts_with(&original_root.display().to_string()));
            assert!(candidate
                .mounted_path
                .as_deref()
                .is_some_and(|p| p.starts_with(&mounted_root.display().to_string())));
        }

        // Tampered list (unlisted profile) is refused by remove_copied_claude_logins_from_list.
        let mut tampered = listed.clone();
        tampered.removable[0].profile_id = "unlisted-profile".to_string();
        assert!(remove_copied_claude_logins_from_list(&target, &tampered).is_err());

        let first_id = listed
            .removable
            .iter()
            .find(|c| c.profile_id == first.profile_id)
            .unwrap()
            .target_id
            .clone();
        let second_id = listed
            .removable
            .iter()
            .find(|c| c.profile_id == second.profile_id)
            .unwrap()
            .target_id
            .clone();

        // Simulate crash halfway through target #1: mounted file already deleted, registry not yet updated.
        fs::remove_file(&mounted_first_file).unwrap();
        let mid_list = list_copied_claude_logins(&target).unwrap();
        let mid_first = mid_list
            .removable
            .iter()
            .find(|c| c.profile_id == first.profile_id)
            .unwrap();
        assert_eq!(
            mid_first.target_id, first_id,
            "target_id must stay stable across crash"
        );
        assert_eq!(
            mid_first.state,
            CopiedClaudeLoginCandidateState::PartialRegistryPending
        );

        // First resumed run finishes target #1 cleanly even though its mounted file was already deleted.
        let run1 = remove_copied_claude_logins(&target, std::slice::from_ref(&first_id)).unwrap();
        assert_eq!(
            run1.removed[0].files_already_absent,
            vec![CLAUDE_NATIVE_CREDENTIALS_FILE]
        );
        assert!(
            mounted_second_file.exists(),
            "unlisted target #2 must stay untouched until explicitly removed"
        );

        // Second run finishes target #2 cleanly via the exact list-report input path.
        let remaining_list = list_copied_claude_logins(&target).unwrap();
        assert_eq!(remaining_list.removable.len(), 1);
        assert_eq!(remaining_list.removable[0].target_id, second_id);
        let run2 = remove_copied_claude_logins_from_list(&target, &remaining_list).unwrap();
        assert_eq!(
            run2.removed[0].files_removed,
            vec![CLAUDE_NATIVE_CREDENTIALS_FILE]
        );
        assert!(!mounted_second_file.exists());
        assert!(
            orig_first_file.exists() && orig_second_file.exists(),
            "host paths outside the mounted picture must never be deleted"
        );
        assert!(
            run2.inbox_notice_recorded,
            "real state.db must receive the setup-token notice"
        );
        assert!(run2.owner_notice.contains("saved-picture-test-01"));

        let final_list = list_copied_claude_logins(&target).unwrap();
        assert!(final_list.removable.is_empty());

        let _ = fs::remove_dir_all(&root);
    }
}
