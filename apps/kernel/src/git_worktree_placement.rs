use crate::runtime::bounded_process::{BoundedCommandExt as _, Work};
use std::path::{Path, PathBuf};

use crate::agent::GitWorktreePlacement;
use crate::error::DaemonError;

const WORKFLOW_SCRATCH_INSTANCE_PREFIX: &str = "workflow-scratch-instance-";
const WORKFLOW_GIT_INSTANCE_PREFIX: &str = "workflow-instance-";
const ASSISTANT_ID_PREFIX: &str = "assistant-";

const CHARIOX_STATE_DIRECTORY_NAMES: &[&str] = &[
    ".chariox",
    "kernels",
    "state",
    "managed-context",
    "managed-runtime-auth",
    "managed",
    "sessions",
    "daemon",
    "machine",
];
const PROTECTED_DIRECTORY_ENV_NAMES: &[&str] = &[
    "CHARIOX_CAPABILITY_ISOLATION_ROOT",
    "CHARIOX_MANAGED_SLICE_SERVICE_ROOT",
    "CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT",
];
// LocalDockerSliceOptions stores control state here; `development` holds caller workspaces.
const SLICE_ROOT_CONTROL_DIRECTORY_NAMES: &[&str] =
    &["runtime", "states", "backups", "defaults", "logs"];
const MANAGED_ISOLATION_PROTECTED_DIRECTORY_ENV_NAMES: &[&str] = &["CHARIOX_MANAGED_PROVIDER_HOME"];
const PROTECTED_FILE_ENV_NAMES: &[&str] = &[
    "CHARIOX_MANAGED_VAULT_PATH",
    "CHARIOX_SLICE_DOCKER_BROKER_SOCKET",
    "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE",
    "CHARIOX_MANAGED_BOOTSTRAP_PATH",
    "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
    "CHARIOX_DISPOSABLE_WORKER_BOOTSTRAP_PATH",
    "CHARIOX_DISPOSABLE_WORKER_RECEIPT",
    "CHARIOX_DAEMON_SOCKET",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkingDirectoryPreflight {
    pub(crate) requested_path: PathBuf,
    pub(crate) canonical_path: PathBuf,
    pub(crate) exists: bool,
}

/// Apply the ordinary-kernel working-directory contract at every entry point.
///
/// The check deliberately follows symlinks, requires only the same metadata and
/// ancestor-execute access needed by a Linux `current_dir`, and never enumerates
/// children. Managed isolation can pass selected re-exposed roots when it must
/// mask a dedicated service namespace; Path 1 and ordinary launches pass none.
pub(crate) fn preflight_working_directory(
    path: &Path,
    operation: &'static str,
    allow_missing: bool,
    reexposed_roots: &[PathBuf],
) -> Result<WorkingDirectoryPreflight, DaemonError> {
    let (canonical_path, exists) = match std::fs::metadata(path) {
        Ok(metadata) if !metadata.is_dir() => {
            return Err(working_directory_error(
                operation,
                format!("working directory `{}` is not a directory", path.display()),
            ));
        }
        Ok(_) => (
            path.canonicalize().map_err(|error| {
                working_directory_error(
                    operation,
                    format!(
                        "working directory `{}` cannot be accessed: {error}",
                        path.display()
                    ),
                )
            })?,
            true,
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && allow_missing => {
            (canonical_or_lexical_path(path, operation)?, false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(working_directory_error(
                operation,
                format!("working directory `{}` does not exist", path.display()),
            ));
        }
        Err(error) => {
            return Err(working_directory_error(
                operation,
                format!(
                    "working directory `{}` cannot be accessed: {error}",
                    path.display()
                ),
            ));
        }
    };

    let protection = ordinary_working_directory_protection(operation)?;
    let mut reexposed_roots = reexposed_roots
        .iter()
        .map(|root| canonical_or_lexical_path(root, operation))
        .collect::<Result<Vec<_>, _>>()?;
    // Workflow runtime instances are kernel-owned artifacts, not caller-provided
    // live-sync roots. Derive this one narrow authorization from the configured
    // Chariox state namespace so every launch boundary shares the same rule.
    if let Some(root) = kernel_owned_workflow_runtime_instance_root(&canonical_path, operation)? {
        reexposed_roots.push(root);
    }
    // So are the folders the kernel makes for its assistants (`runtime/state/assistants.rs`).
    if let Some(root) = kernel_owned_assistant_folder(&canonical_path, operation)? {
        reexposed_roots.push(root);
    }
    if reexposed_roots.iter().any(|root| {
        protection
            .directories
            .iter()
            .any(|protected| root == protected)
    }) {
        return Err(working_directory_error(
            operation,
            format!(
                "working directory `{}` cannot re-expose protected Chariox service state",
                path.display()
            ),
        ));
    }
    if protection
        .directories
        .iter()
        .any(|root| canonical_path_is_within(&canonical_path, root))
        && reexposed_roots.iter().all(|root| {
            !protection
                .directories
                .iter()
                .any(|protected| root != protected && root.starts_with(protected))
                || !canonical_path_is_within(&canonical_path, root)
        })
    {
        return Err(working_directory_error(
            operation,
            format!(
                "working directory `{}` is inside protected Chariox service state",
                path.display()
            ),
        ));
    }
    if protection
        .files
        .iter()
        .any(|protected| protected == &canonical_path)
    {
        return Err(working_directory_error(
            operation,
            format!(
                "working directory `{}` is a protected Chariox control path",
                path.display()
            ),
        ));
    }

    Ok(WorkingDirectoryPreflight {
        requested_path: path.to_path_buf(),
        canonical_path,
        exists,
    })
}

/// Validate caller-supplied local session/agent paths before any placement or state mutation.
/// Relative Git creation targets are separate from these existing-directory identifiers.
pub(crate) fn preflight_existing_absolute_directory(
    directory: &str,
    field: &str,
    operation: &'static str,
) -> Result<WorkingDirectoryPreflight, DaemonError> {
    let path = Path::new(directory);
    if !path.is_absolute() {
        return Err(working_directory_error(
            operation,
            format!("{field} `{directory}` must be an absolute directory path"),
        ));
    }
    preflight_working_directory(path, operation, false, &[])
}

fn working_directory_error(operation: &'static str, message: String) -> DaemonError {
    DaemonError::LocalTransport { operation, message }
}

#[derive(Debug, Default)]
struct WorkingDirectoryProtection {
    directories: Vec<PathBuf>,
    files: Vec<PathBuf>,
}

/// A copied repository is caller workspace, never a kernel-owned exception to
/// the ordinary working-directory protections. The caller supplies a resolved
/// root so aliases through symlinked ancestors are checked at their target.
pub(crate) fn preflight_managed_repository_root(canonical_root: &Path) -> Result<(), DaemonError> {
    let operation = "preflight_managed_repository_root";
    let protection = ordinary_working_directory_protection(operation)?;
    if crate::managed_bootstrap::canonical_managed_repository_root_is_protected(canonical_root)
        || protection
            .directories
            .iter()
            .any(|root| canonical_path_is_within(canonical_root, root))
        || protection.files.iter().any(|file| file == canonical_root)
    {
        return Err(working_directory_error(
            operation,
            format!(
                "managed repository path `{}` is protected Chariox service state",
                canonical_root.display()
            ),
        ));
    }
    Ok(())
}

fn ordinary_working_directory_protection(
    operation: &'static str,
) -> Result<WorkingDirectoryProtection, DaemonError> {
    let mut protection = WorkingDirectoryProtection::default();
    if let Some(raw_home) = std::env::var_os("CHARIOX_HOME") {
        let home = configured_protected_path(&raw_home, "CHARIOX_HOME", operation)?;
        if home.file_name() == Some(std::ffi::OsStr::new(".chariox")) {
            protection.directories.push(home);
        } else {
            for name in CHARIOX_STATE_DIRECTORY_NAMES {
                protection
                    .directories
                    .push(canonical_or_lexical_path(&home.join(name), operation)?);
            }
        }
    } else if let Some(raw_home) = std::env::var_os("HOME") {
        let home = configured_protected_path(&raw_home, "HOME", operation)?;
        protection.directories.push(canonical_or_lexical_path(
            &home.join(".chariox"),
            operation,
        )?);
    }
    for name in PROTECTED_DIRECTORY_ENV_NAMES {
        if let Some(raw) = std::env::var_os(name) {
            protection
                .directories
                .push(configured_protected_path(&raw, name, operation)?);
        }
    }
    if let Some(raw_slice_root) = std::env::var_os("CHARIOX_SLICE_ROOT") {
        let slice_root =
            configured_protected_path(&raw_slice_root, "CHARIOX_SLICE_ROOT", operation)?;
        for name in SLICE_ROOT_CONTROL_DIRECTORY_NAMES {
            protection.directories.push(canonical_or_lexical_path(
                &slice_root.join(name),
                operation,
            )?);
        }
    }
    if crate::provider::managed_provider_isolation_required() {
        for name in MANAGED_ISOLATION_PROTECTED_DIRECTORY_ENV_NAMES {
            if let Some(raw) = std::env::var_os(name) {
                protection
                    .directories
                    .push(configured_protected_path(&raw, name, operation)?);
            }
        }
    }
    for name in PROTECTED_FILE_ENV_NAMES {
        if let Some(raw) = std::env::var_os(name) {
            protection
                .files
                .push(configured_protected_path(&raw, name, operation)?);
        }
    }
    protection.directories.sort();
    protection.directories.dedup();
    protection.files.sort();
    protection.files.dedup();
    Ok(protection)
}

fn configured_protected_path(
    raw: &std::ffi::OsStr,
    name: &str,
    operation: &'static str,
) -> Result<PathBuf, DaemonError> {
    let path = PathBuf::from(raw);
    if !path.is_absolute()
        || path == Path::new("/")
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(working_directory_error(
            operation,
            format!("protected Chariox path `{name}` must be absolute and path-safe"),
        ));
    }
    canonical_or_lexical_path(&path, operation)
}

fn canonical_or_lexical_path(path: &Path, operation: &'static str) -> Result<PathBuf, DaemonError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| {
                working_directory_error(
                    operation,
                    format!(
                        "cannot resolve working directory `{}`: {error}",
                        path.display()
                    ),
                )
            })?
            .join(path)
    };
    if let Ok(canonical) = absolute.canonicalize() {
        return Ok(canonical);
    }

    // Preserve canonical symlink resolution for a planned child below an
    // existing directory. This keeps protection checks aligned with Linux
    // path traversal even when the final directory is created later.
    let mut unresolved: Vec<std::ffi::OsString> = Vec::new();
    let mut ancestor = absolute.clone();
    loop {
        if let Ok(canonical) = ancestor.canonicalize() {
            let mut result = canonical;
            for component in unresolved.iter().rev() {
                result.push(component);
            }
            return Ok(result);
        }
        let Some(name) = ancestor.file_name() else {
            break;
        };
        unresolved.push(name.to_os_string());
        let Some(parent) = ancestor.parent() else {
            break;
        };
        if parent == ancestor {
            break;
        }
        ancestor = parent.to_path_buf();
    }
    lexically_normalized_absolute_path(&absolute, operation)
}

fn lexically_normalized_absolute_path(
    path: &Path,
    operation: &'static str,
) -> Result<PathBuf, DaemonError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| {
                working_directory_error(
                    operation,
                    format!(
                        "cannot resolve working directory `{}`: {error}",
                        path.display()
                    ),
                )
            })?
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

fn canonical_path_is_within(path: &Path, root: &Path) -> bool {
    path == root || path.starts_with(root)
}

/// `<Chariox home>/assistants/<assistant id>`, an assistant's own folder and working directory. An installed kernel's
/// home is `~/.chariox`, which is protected whole; only each assistant's own folder (`assistant-<32 lowercase hex>`)
/// is authorized, nothing else under `assistants/`.
fn is_assistant_id(name: &str) -> bool {
    name.strip_prefix(ASSISTANT_ID_PREFIX).is_some_and(|hex| {
        hex.len() == 32
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

pub(crate) fn kernel_owned_assistant_folder(
    canonical_path: &Path,
    operation: &'static str,
) -> Result<Option<PathBuf>, DaemonError> {
    let home = match std::env::var_os("CHARIOX_HOME") {
        Some(raw) if raw.is_empty() => return Ok(None),
        Some(raw) => PathBuf::from(raw),
        None => match std::env::var_os("HOME") {
            Some(raw) if !raw.is_empty() => PathBuf::from(raw).join(".chariox"),
            _ => return Ok(None),
        },
    };
    if !home.is_absolute() {
        return Ok(None);
    }
    let assistants = canonical_or_lexical_path(&home.join("assistants"), operation)?;
    let Ok(relative) = canonical_path.strip_prefix(&assistants) else {
        return Ok(None);
    };
    let Some(std::path::Component::Normal(name)) = relative.components().next() else {
        return Ok(None);
    };
    if !name.to_str().is_some_and(is_assistant_id) {
        return Ok(None);
    }
    Ok(Some(assistants.join(name)))
}

fn kernel_owned_workflow_runtime_instance_root(
    canonical_path: &Path,
    operation: &'static str,
) -> Result<Option<PathBuf>, DaemonError> {
    let home = std::env::var_os("CHARIOX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".chariox")));
    let Some(home) = home else {
        return Ok(None);
    };
    let mut roots = vec![(home.join("state"), false)];
    let kernels = canonical_or_lexical_path(&home.join("kernels"), operation)?;
    if let Ok(relative) = canonical_path.strip_prefix(&kernels) {
        if let Some(std::path::Component::Normal(kernel_id)) = relative.components().next() {
            roots.push((kernels.join(kernel_id), true));
        }
    }

    for (root, named_instance_only) in roots {
        let instances_root = root.join("workflow-runtime").join("instances");
        let instances_root = canonical_or_lexical_path(&instances_root, operation)?;
        let Ok(relative) = canonical_path.strip_prefix(&instances_root) else {
            continue;
        };
        let mut components = relative.components();
        let Some(std::path::Component::Normal(session_id)) = components.next() else {
            continue;
        };
        let Some(std::path::Component::Normal(instance_id)) = components.next() else {
            continue;
        };
        if named_instance_only {
            let name = instance_id.to_string_lossy();
            if !name.starts_with(WORKFLOW_SCRATCH_INSTANCE_PREFIX)
                && !name.starts_with(WORKFLOW_GIT_INSTANCE_PREFIX)
            {
                continue;
            }
        }
        let instance_root = instances_root.join(session_id).join(instance_id);
        if canonical_path_is_within(canonical_path, &instance_root) {
            return Ok(Some(instance_root));
        }
    }
    Ok(None)
}

pub(crate) fn resolve_existing_worktree(
    directory: &str,
    base_directory: impl AsRef<Path>,
    operation: &'static str,
) -> Result<String, DaemonError> {
    let resolved = resolve_target_directory(base_directory.as_ref(), directory);
    preflight_working_directory(&resolved, operation, false, &[])?;
    Ok(resolved.display().to_string())
}

/// The branch checked out in `directory`; none when HEAD is detached or it is no git worktree.
pub(crate) fn checked_out_branch(directory: impl AsRef<Path>) -> Option<String> {
    let branch = run_git(
        directory.as_ref(),
        &["symbolic-ref", "--short", "-q", "HEAD"],
        "agent.spawn",
    )
    .ok()?;
    Some(branch.trim().to_string()).filter(|branch| !branch.is_empty())
}

/// The commit checked out in `directory`; none when HEAD is unborn or it is no git worktree.
pub(crate) fn checked_out_commit(directory: impl AsRef<Path>) -> Option<String> {
    let commit = run_git(
        directory.as_ref(),
        &["rev-parse", "--verify", "-q", "HEAD"],
        "agent.spawn",
    )
    .ok()?;
    Some(commit.trim().to_string()).filter(|commit| !commit.is_empty())
}

pub(crate) fn is_git_worktree(base_directory: impl AsRef<Path>) -> bool {
    crate::process_spawn::command("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(base_directory.as_ref())
        .bounded_output()
        .is_ok_and(|output| {
            output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true"
        })
}

pub(crate) fn prepare_workflow_runtime_workspace(
    base_directory: &Path,
    instances_root: &Path,
    operation: &'static str,
) -> Result<(String, String), DaemonError> {
    let source = preflight_working_directory(base_directory, operation, false, &[])?;
    let has_git_worktree = is_git_worktree(&source.canonical_path);
    let prefix = if has_git_worktree {
        WORKFLOW_GIT_INSTANCE_PREFIX
    } else {
        WORKFLOW_SCRATCH_INSTANCE_PREFIX
    };
    let instance_id = format!("{prefix}{:032x}", rand::random::<u128>());
    let target = instances_root.join(&instance_id);
    let target_directory = target.display().to_string();
    preflight_working_directory(&target, operation, true, &[])?;
    std::fs::create_dir_all(instances_root).map_err(|error| {
        working_directory_error(
            operation,
            format!(
                "failed to create workflow instance root `{}`: {error}",
                instances_root.display()
            ),
        )
    })?;
    if has_git_worktree {
        let placement = GitWorktreePlacement {
            target_directory: Some(target_directory),
            branch: None,
            from_ref: Some("HEAD".to_string()),
        };
        let worktree = prepare_git_worktree(&placement, &source.canonical_path, None, operation)?;
        return Ok((instance_id, worktree));
    }
    std::fs::create_dir(&target).map_err(|error| {
        working_directory_error(
            operation,
            format!("failed to create workflow instance workspace `{target_directory}`: {error}"),
        )
    })?;
    Ok((instance_id, target_directory))
}

pub(crate) fn remove_workflow_runtime_worktree(
    base_directory: impl AsRef<Path>,
    worktree_directory: impl AsRef<Path>,
    instances_root: &Path,
    operation: &'static str,
) -> Result<(), DaemonError> {
    let base_directory = base_directory.as_ref();
    let worktree_directory = worktree_directory.as_ref();
    let directory = preflight_working_directory(worktree_directory, operation, true, &[])?;
    if base_directory == worktree_directory
        || std::fs::canonicalize(base_directory)
            .ok()
            .zip(std::fs::canonicalize(worktree_directory).ok())
            .is_some_and(|(base, worktree)| base == worktree)
    {
        return Ok(());
    }
    if worktree_directory
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(WORKFLOW_SCRATCH_INSTANCE_PREFIX))
    {
        let instances_root = canonical_or_lexical_path(instances_root, operation)?;
        if directory.canonical_path.parent() != Some(instances_root.as_path()) {
            return Err(working_directory_error(
                operation,
                format!(
                    "invalid workflow scratch directory `{}`",
                    worktree_directory.display()
                ),
            ));
        }
        if directory.exists {
            std::fs::remove_dir_all(worktree_directory).map_err(|error| {
                working_directory_error(
                    operation,
                    format!(
                        "failed to remove workflow scratch directory `{}`: {error}",
                        worktree_directory.display()
                    ),
                )
            })?;
        }
        return Ok(());
    }
    remove_git_worktree(base_directory, worktree_directory, operation)
}

pub(crate) fn prepare_git_worktree(
    placement: &GitWorktreePlacement,
    base_directory: impl AsRef<Path>,
    target_hint: Option<&str>,
    operation: &'static str,
) -> Result<String, DaemonError> {
    prepare_git_worktree_checked(
        placement,
        base_directory,
        target_hint,
        operation,
        |_| Ok(()),
    )
    .map(|prepared| prepared.path)
}

/// A checkout made for an agent that does not exist yet.
pub(crate) struct PreparedWorktree {
    pub(crate) path: String,
    repo_root: PathBuf,
    /// Set only when this checkout created the branch, so a branch that was already there is kept.
    created_branch: Option<String>,
    /// The base ref a newly created branch or detached checkout started from.
    pub(crate) base_ref: Option<String>,
    /// The commit checked out in the new worktree.
    pub(crate) base_commit: Option<String>,
}

impl PreparedWorktree {
    /// Removes the checkout of a spawn that failed, unless an agent registered before the failure
    /// already works in it: that agent exists and keeps its folder. Removal that fails returns what
    /// is left on disk, for the refusal to name.
    pub(crate) fn discard_unless_used(
        &self,
        agents: &[crate::agent::AgentInstance],
        operation: &'static str,
    ) -> Option<String> {
        if agents
            .iter()
            .any(|agent| agent.worktree_id() == Some(self.path.as_str()))
        {
            return None;
        }
        let error = self.discard(operation).err()?;
        let branch = self
            .created_branch
            .as_deref()
            .map(|branch| format!(" and branch `{branch}`"))
            .unwrap_or_default();
        Some(format!(
            "the failed spawn left its checkout `{}`{branch} behind ({error}); remove it with `git -C {} worktree remove --force {}`",
            self.path,
            self.repo_root.display(),
            self.path
        ))
    }

    /// Removes the checkout and the branch it created.
    fn discard(&self, operation: &'static str) -> Result<(), DaemonError> {
        remove_git_worktree(&self.repo_root, Path::new(&self.path), operation)?;
        if let Some(branch) = &self.created_branch {
            run_git_for(
                &self.repo_root,
                &["branch", "-D", branch],
                operation,
                Work::Mutation,
            )?;
        }
        Ok(())
    }
}

/// The spawn's own refusal, plus what its cleanup could not remove. Without a leftover the
/// refusal is returned unchanged.
pub(crate) fn with_leftover(error: DaemonError, leftover: Vec<String>) -> DaemonError {
    if leftover.is_empty() {
        return error;
    }
    DaemonError::LocalTransport {
        operation: "agent.spawn",
        message: format!("{error}; {}", leftover.join("; ")),
    }
}

/// `check_target` sees the resolved target directory before anything is created.
pub(crate) fn prepare_git_worktree_checked(
    placement: &GitWorktreePlacement,
    base_directory: impl AsRef<Path>,
    target_hint: Option<&str>,
    operation: &'static str,
    check_target: impl FnOnce(&Path) -> Result<(), DaemonError>,
) -> Result<PreparedWorktree, DaemonError> {
    let base_directory = base_directory.as_ref();
    preflight_working_directory(base_directory, operation, false, &[])?;
    let repo_root = run_git(base_directory, &["rev-parse", "--show-toplevel"], operation)?;
    let repo_root = PathBuf::from(repo_root.trim());
    if repo_root.as_os_str().is_empty() {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "git did not report a repository root for `{}`",
                base_directory.display()
            ),
        });
    }

    let from_ref = match placement.from_ref.as_deref() {
        Some(explicit) => explicit.to_string(),
        None => default_worktree_base_ref(&repo_root, operation),
    };
    let target_directory = placement
        .target_directory
        .as_deref()
        .or(target_hint)
        .map(|target| resolve_target_directory(base_directory, target))
        .unwrap_or_else(|| {
            let repo_name = repo_root
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("worktree");
            repo_root.parent().unwrap_or_else(|| Path::new(".")).join(
                default_worktree_directory_base(
                    repo_name,
                    placement.branch.as_deref().unwrap_or(&from_ref),
                ),
            )
        });

    check_target(&target_directory)?;
    let target = target_directory.display().to_string();
    preflight_working_directory(&target_directory, operation, true, &[])?;
    let mut created_branch = None;
    let mut base_ref = None;
    let args = if let Some(branch) = placement.branch.as_deref() {
        if git_branch_exists(&repo_root, branch, operation)? {
            vec![
                "worktree".to_string(),
                "add".to_string(),
                target.clone(),
                branch.to_string(),
            ]
        } else {
            created_branch = Some(branch.to_string());
            base_ref = Some(from_ref.clone());
            vec![
                "worktree".to_string(),
                "add".to_string(),
                "-b".to_string(),
                branch.to_string(),
                target.clone(),
                from_ref.clone(),
            ]
        }
    } else {
        base_ref = Some(from_ref.clone());
        vec![
            "worktree".to_string(),
            "add".to_string(),
            "--detach".to_string(),
            target.clone(),
            from_ref.clone(),
        ]
    };
    let arg_refs = args.iter().map(String::as_str).collect::<Vec<_>>();
    run_git_for(&repo_root, &arg_refs, operation, Work::Mutation)?;
    let prepared = |path: String| {
        let base_commit = checked_out_commit(&path);
        PreparedWorktree {
            path,
            repo_root: repo_root.clone(),
            created_branch: created_branch.clone(),
            base_ref: base_ref.clone(),
            base_commit,
        }
    };
    match resolve_existing_worktree(&target, Path::new("."), operation) {
        Ok(path) => Ok(prepared(path)),
        Err(error) => {
            let leftover = prepared(target)
                .discard(operation)
                .err()
                .map(|discard| format!("the checkout it made could not be removed ({discard})"));
            Err(with_leftover(error, leftover.into_iter().collect()))
        }
    }
}

pub(crate) fn remove_git_worktree(
    base_directory: impl AsRef<Path>,
    worktree_directory: impl AsRef<Path>,
    operation: &'static str,
) -> Result<(), DaemonError> {
    let base_directory = base_directory.as_ref();
    let worktree_directory = worktree_directory.as_ref();
    preflight_working_directory(worktree_directory, operation, true, &[])?;
    let repo_root = run_git(base_directory, &["rev-parse", "--show-toplevel"], operation)?;
    let repo_root = PathBuf::from(repo_root.trim());
    if worktree_directory == repo_root || worktree_directory.parent().is_none() {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "refusing to remove unsafe worktree path `{}`",
                worktree_directory.display()
            ),
        });
    }
    if !worktree_directory.exists() {
        run_git(&repo_root, &["worktree", "prune"], operation)?;
        return Ok(());
    }
    run_git_for(
        &repo_root,
        &[
            "worktree",
            "remove",
            "--force",
            &worktree_directory.display().to_string(),
        ],
        operation,
        Work::Mutation,
    )?;
    run_git(&repo_root, &["worktree", "prune"], operation)?;
    Ok(())
}

fn resolve_target_directory(base_directory: &Path, target: &str) -> PathBuf {
    let path = PathBuf::from(target);
    if path.is_absolute() {
        path
    } else {
        base_directory.join(path)
    }
}

fn git_branch_exists(
    repo_root: &Path,
    branch: &str,
    operation: &'static str,
) -> Result<bool, DaemonError> {
    match run_git(
        repo_root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
        operation,
    ) {
        Ok(_) => Ok(true),
        Err(error) => {
            if error.to_string().contains("git rev-parse") {
                Ok(false)
            } else {
                Err(error)
            }
        }
    }
}

fn git_commit_exists(repo_root: &Path, git_ref: &str, operation: &'static str) -> bool {
    run_git(
        repo_root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{git_ref}^{{commit}}"),
        ],
        operation,
    )
    .is_ok()
}

/// Resolve the default base ref for a new worktree when the caller did not pass `--base`/`--from`.
/// Prefers the repository's default branch (`origin/HEAD`, then `origin/main`, `origin/master`,
/// local `main`, local `master`) so a parent working on a feature branch does not silently carry
/// unrelated feature commits into a child worktree; falls back to `HEAD` when none exist.
fn default_worktree_base_ref(repo_root: &Path, operation: &'static str) -> String {
    if let Ok(origin_head) = run_git(
        repo_root,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
        operation,
    ) {
        let candidate = origin_head.trim();
        if !candidate.is_empty() && git_commit_exists(repo_root, candidate, operation) {
            return candidate.to_string();
        }
    }
    for (full_ref, short_ref) in [
        ("refs/remotes/origin/main", "origin/main"),
        ("refs/remotes/origin/master", "origin/master"),
        ("refs/heads/main", "main"),
        ("refs/heads/master", "master"),
    ] {
        if git_commit_exists(repo_root, full_ref, operation) {
            return short_ref.to_string();
        }
    }
    "HEAD".to_string()
}

fn run_git(cwd: &Path, args: &[&str], operation: &'static str) -> Result<String, DaemonError> {
    run_git_for(cwd, args, operation, Work::Query)
}

fn run_git_for(
    cwd: &Path,
    args: &[&str],
    operation: &'static str,
    work: Work,
) -> Result<String, DaemonError> {
    let output = crate::process_spawn::command("git")
        .args(args)
        .current_dir(cwd)
        .output_for(work)
        .map_err(|error| DaemonError::LocalTransport {
            operation,
            message: format!(
                "git {} failed in `{}`: {error}",
                args.join(" "),
                cwd.display()
            ),
        })?;
    if !output.status.success() {
        return Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "git {} failed in `{}`: {}",
                args.join(" "),
                cwd.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn slugify_git_branch(value: &str) -> String {
    let slug = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    if slug.is_empty() {
        "worktree".to_string()
    } else {
        slug
    }
}

fn default_worktree_directory_base(repo_name: &str, branch_or_ref: &str) -> String {
    let repo_slug = slugify_git_branch(repo_name);
    let branch_leaf = branch_or_ref
        .rsplit('/')
        .find(|segment| !segment.trim().is_empty())
        .unwrap_or(branch_or_ref);
    let branch_slug = slugify_git_branch(branch_leaf);
    let repo_prefix = format!("{}-", repo_slug.to_ascii_lowercase());
    let branch_slug_lower = branch_slug.to_ascii_lowercase();
    if branch_slug_lower == repo_slug.to_ascii_lowercase()
        || branch_slug_lower.starts_with(&repo_prefix)
    {
        branch_slug
    } else {
        format!("{repo_slug}-{branch_slug}")
    }
}

#[cfg(test)]
mod tests {
    use super::{
        default_worktree_directory_base, is_git_worktree, preflight_managed_repository_root,
        preflight_working_directory, prepare_git_worktree, prepare_workflow_runtime_workspace,
        remove_workflow_runtime_worktree, WORKFLOW_SCRATCH_INSTANCE_PREFIX,
    };
    use crate::agent::GitWorktreePlacement;
    use std::path::{Path, PathBuf};

    fn plain_temp_directory(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock should be after epoch")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "chariox-git-worktree-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).expect("temporary directory should exist");
        directory
    }

    #[test]
    fn default_worktree_directory_base_uses_branch_leaf_without_duplicate_repo_prefix() {
        assert_eq!(
            default_worktree_directory_base(
                "chariox-cloud",
                "chariox/chariox-cloud-session-1783622367"
            ),
            "chariox-cloud-session-1783622367"
        );
        assert_eq!(
            default_worktree_directory_base("chariox", "chariox/chariox-session-1779647319"),
            "chariox-session-1779647319"
        );
        assert_eq!(
            default_worktree_directory_base("chariox-cloud", "feature/worktree-name"),
            "chariox-cloud-worktree-name"
        );
    }

    #[test]
    fn git_worktree_detection_rejects_plain_directories() {
        let directory = plain_temp_directory("detection");
        assert!(!is_git_worktree(&directory));
        std::fs::remove_dir(directory).expect("temporary directory should be removable");
    }

    #[test]
    fn workflow_runtime_instance_uses_its_own_plain_directory() {
        let base = plain_temp_directory("workflow-runtime-source");
        let artifacts = plain_temp_directory("workflow-runtime-artifacts");
        std::fs::write(base.join("input.txt"), "source file").unwrap();
        let (id, workspace) =
            prepare_workflow_runtime_workspace(&base, &artifacts, "provision test workflow copy")
                .unwrap();
        assert_eq!(PathBuf::from(&workspace), artifacts.join(id));
        assert!(Path::new(&workspace).is_dir());
        assert!(!Path::new(&workspace).join("input.txt").exists());
        std::fs::write(Path::new(&workspace).join("output.txt"), "copy work").unwrap();
        assert!(!base.join("output.txt").exists());
        remove_workflow_runtime_worktree(
            &base,
            &workspace,
            &artifacts,
            "retire test workflow copy",
        )
        .unwrap();
        assert!(!Path::new(&workspace).exists());
        assert!(base.join("input.txt").is_file());
        std::fs::remove_dir_all(base).unwrap();
        std::fs::remove_dir_all(artifacts).unwrap();
    }

    #[test]
    fn worktree_checkout_with_a_slow_hook_outlives_the_query_cap() {
        use std::os::unix::fs::PermissionsExt as _;
        let repository = plain_temp_directory("slow-checkout");
        run_test_git(&repository, &["init", "-b", "main"]);
        run_test_git(
            &repository,
            &["config", "user.email", "tests@example.invalid"],
        );
        run_test_git(&repository, &["config", "user.name", "Chariox Tests"]);
        std::fs::write(repository.join("README.md"), "seed\n").unwrap();
        run_test_git(&repository, &["add", "."]);
        run_test_git(&repository, &["commit", "-m", "seed"]);
        let hook = repository.join(".git/hooks/post-checkout");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\nsleep 3\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let target = repository.with_extension("instance");
        let placement = GitWorktreePlacement {
            target_directory: Some(target.display().to_string()),
            branch: Some("slow-checkout".to_string()),
            from_ref: Some("HEAD".to_string()),
        };
        let selected = crate::runtime::bounded_process::with_test_command_limit(
            std::time::Duration::from_secs(1),
            || prepare_git_worktree(&placement, &repository, None, "prepare slow checkout"),
        )
        .expect("a checkout hook slower than the query cap must complete");
        assert!(Path::new(&selected).join("README.md").exists());
        let _ = std::fs::remove_dir_all(&target);
        let _ = std::fs::remove_dir_all(&repository);
    }

    #[test]
    fn a_failed_spawn_removes_its_checkout_unless_an_agent_is_registered_in_it() {
        let repository = plain_temp_directory("discard-unless-used");
        run_test_git(&repository, &["init", "-b", "main"]);
        run_test_git(
            &repository,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "seed",
            ],
        );
        let prepare = |name: &str| {
            let placement = GitWorktreePlacement {
                target_directory: Some(repository.join(name).display().to_string()),
                branch: Some(name.to_string()),
                from_ref: Some("HEAD".to_string()),
            };
            super::prepare_git_worktree_checked(
                &placement,
                &repository,
                None,
                "prepare test checkout",
                |_| Ok(()),
            )
            .expect("checkout should be made")
        };
        let kept = prepare("kept");
        let agent = crate::agent::AgentInstance::new(
            "agent-1",
            "ref-1",
            "room",
            None,
            "dev-stub",
            None,
            None,
            Some(kept.path.clone()),
            crate::agent::GridPosition::new(0, 0, 1, 1),
        );
        assert!(kept
            .discard_unless_used(&[agent], "discard test checkout")
            .is_none());
        assert!(
            Path::new(&kept.path).exists(),
            "a registered agent lost its folder"
        );

        let unused = prepare("unused");
        assert!(unused
            .discard_unless_used(&[], "discard test checkout")
            .is_none());
        assert!(!Path::new(&unused.path).exists());
        let branches = crate::process_spawn::command("git")
            .args(["branch", "--list", "unused"])
            .current_dir(&repository)
            .output()
            .unwrap();
        assert!(branches.stdout.is_empty(), "the branch it created is gone");
        let _ = std::fs::remove_dir_all(&repository);
    }

    #[test]
    fn a_checkout_that_cannot_be_removed_is_named_in_the_refusal() {
        let repository = plain_temp_directory("discard-leftover");
        run_test_git(&repository, &["init", "-b", "main"]);
        run_test_git(
            &repository,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "seed",
            ],
        );
        let placement = GitWorktreePlacement {
            target_directory: Some(repository.join("stuck").display().to_string()),
            branch: Some("stuck-branch".to_string()),
            from_ref: Some("HEAD".to_string()),
        };
        let checkout = super::prepare_git_worktree_checked(
            &placement,
            &repository,
            None,
            "prepare test checkout",
            |_| Ok(()),
        )
        .expect("checkout should be made");
        // A locked checkout is not removed by a single --force.
        run_test_git(&repository, &["worktree", "lock", &checkout.path]);
        let leftover = checkout
            .discard_unless_used(&[], "discard test checkout")
            .expect("a checkout that stays is reported");
        assert!(
            leftover.contains(&checkout.path) && leftover.contains("stuck-branch"),
            "{leftover}"
        );
        let refusal = super::with_leftover(
            crate::DaemonError::LocalTransport {
                operation: "agent.spawn",
                message: "the project environment file is too large".to_string(),
            },
            vec![leftover],
        )
        .to_string();
        assert!(
            refusal.contains("too large") && refusal.contains(&checkout.path),
            "{refusal}"
        );
        run_test_git(&repository, &["worktree", "unlock", &checkout.path]);
        let _ = std::fs::remove_dir_all(&repository);
    }

    #[cfg(unix)]
    #[test]
    fn runtime_instance_cleanup_preserves_a_symlinked_plain_shared_directory() {
        let directory = plain_temp_directory("shared-symlink");
        let alias = directory.with_extension("alias");
        std::os::unix::fs::symlink(&directory, &alias)
            .expect("temporary directory alias should be created");

        remove_workflow_runtime_worktree(
            &directory,
            &alias,
            &directory,
            "cleanup aliased runtime instance",
        )
        .expect("shared workspace cleanup should be a no-op through an alias");

        assert!(directory.exists());
        assert!(alias.exists());
        std::fs::remove_file(alias).expect("temporary alias should be removable");
        std::fs::remove_dir(directory).expect("temporary directory should be removable");
    }

    #[test]
    fn ordinary_and_path1_inputs_share_the_same_access_contract() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = plain_temp_directory("common-preflight");
        let home = root.join("user-home");
        let chariox_home = home.join(".chariox");
        std::fs::create_dir_all(&chariox_home).expect("test Chariox state should exist");
        let previous_home = std::env::var_os("HOME");
        let previous_chariox_home = std::env::var_os("CHARIOX_HOME");
        let previous_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        let previous_topology = std::env::var_os("CHARIOX_MANAGED_PROVIDER_TOPOLOGY");
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", &chariox_home);
        std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        std::env::remove_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY");

        // The user home and Chariox state boundary model an enrolled worker;
        // create these user-owned workspace paths afterward.
        let nested = home.join("projects").join("nested").join("new");
        std::fs::create_dir_all(&nested).expect("nested directory should exist");
        let post_enrollment_repository = home.join("projects").join("created-after-enrollment");
        std::fs::create_dir_all(&post_enrollment_repository)
            .expect("post-enrollment repository should exist");
        run_test_git(&post_enrollment_repository, &["init", "-b", "main"]);
        let existing = [
            PathBuf::from("/"),
            PathBuf::from("/home"),
            PathBuf::from("/var"),
            PathBuf::from("/usr/lib"),
            PathBuf::from("/tmp"),
            nested,
            post_enrollment_repository,
        ];

        for path in existing {
            if !path.is_dir() {
                continue;
            }
            std::env::remove_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY");
            let ordinary = preflight_working_directory(&path, "ordinary.cwd", false, &[])
                .expect("ordinary path should pass its access contract");
            std::env::set_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY", "path1");
            let path1 = preflight_working_directory(&path, "path1.cwd", false, &[])
                .expect("Path-1 path should pass the same access contract");
            assert_eq!(ordinary.canonical_path, path1.canonical_path);
            assert!(ordinary.exists && path1.exists);
        }

        let missing = root.join("created-after-preflight");
        std::env::remove_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY");
        let planned = preflight_working_directory(&missing, "ordinary.create", true, &[])
            .expect("newly-created directory should be admissible before creation");
        assert!(!planned.exists);
        std::fs::create_dir_all(&missing).expect("planned directory should be created");
        let ordinary = preflight_working_directory(&missing, "ordinary.created", false, &[])
            .expect("ordinary kernel should accept a directory after it is created");
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY", "path1");
        let path1 = preflight_working_directory(&missing, "path1.cwd", false, &[])
            .expect("Path-1 should accept the newly-created directory");
        assert_eq!(ordinary.canonical_path, path1.canonical_path);
        assert_eq!(path1.canonical_path, missing.canonicalize().unwrap());

        let missing_error =
            preflight_working_directory(&root.join("does-not-exist"), "path1.cwd", false, &[])
                .expect_err("missing working directories must fail closed");
        assert!(missing_error.to_string().contains("does not exist"));
        restore_env("HOME", previous_home);
        restore_env("CHARIOX_HOME", previous_chariox_home);
        restore_env("CHARIOX_MANAGED_PROVIDER_ISOLATION", previous_isolation);
        restore_env("CHARIOX_MANAGED_PROVIDER_TOPOLOGY", previous_topology);
        std::fs::remove_dir_all(root).expect("preflight fixture should be removable");
    }

    #[test]
    fn managed_root_preflight_reapplies_fixed_bootstrap_roots_after_canonicalization() {
        let _env = crate::env_lock::lock();
        for protected in [
            "/",
            "/var/lib/chariox",
            "/var/lib/chariox/workspaces",
            "/usr/lib/chariox/releases",
            "/home/chariox/.chariox/workspaces",
        ] {
            assert!(
                preflight_managed_repository_root(Path::new(protected)).is_err(),
                "canonical managed root {protected} must remain protected"
            );
        }
        for allowed in ["/home/chariox", "/tmp", "/var/lib", "/usr/lib"] {
            preflight_managed_repository_root(Path::new(allowed))
                .unwrap_or_else(|error| panic!("canonical managed root {allowed}: {error}"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn nonstandard_chariox_home_protects_symlinked_state_directory_target() {
        use std::os::unix::fs::symlink;

        let _env = crate::env_lock::lock();
        let root = plain_temp_directory("nonstandard-home-state-alias");
        let service_home = root.join("service-home");
        let state_target = root.join("protected-state");
        let selected = state_target.join("repository");
        std::fs::create_dir_all(&service_home).expect("create service home");
        std::fs::create_dir_all(&selected).expect("create protected repository");
        symlink(&state_target, service_home.join("state")).expect("alias state directory");
        let previous = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &service_home);

        let error = preflight_working_directory(&selected, "state-alias.cwd", false, &[])
            .expect_err("symlinked service state must remain protected");
        assert!(error
            .to_string()
            .contains("protected Chariox service state"));

        restore_env("CHARIOX_HOME", previous);
        std::fs::remove_dir_all(root).expect("remove state alias fixture");
    }

    #[test]
    fn path1_provider_home_child_uses_ordinary_cwd_contract() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = plain_temp_directory("path1-provider-home");
        let provider_home = root.join("provider-home");
        let selected = provider_home.join("selected-repository");
        let sibling = root.join("sibling-repository");
        let vault = provider_home.join("vault.json");
        std::fs::create_dir_all(&selected).expect("selected repository should exist");
        std::fs::create_dir_all(&sibling).expect("sibling repository should exist");

        let prior_topology = std::env::var_os("CHARIOX_MANAGED_PROVIDER_TOPOLOGY");
        let prior_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        let prior_provider_home = std::env::var_os("CHARIOX_MANAGED_PROVIDER_HOME");
        let prior_vault = std::env::var_os("CHARIOX_MANAGED_VAULT_PATH");
        std::env::remove_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY");
        std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        std::env::remove_var("CHARIOX_MANAGED_PROVIDER_HOME");
        std::env::set_var("CHARIOX_MANAGED_VAULT_PATH", &vault);

        let ordinary = preflight_working_directory(&selected, "ordinary.cwd", false, &[])
            .expect("ordinary provider-home child should be usable");

        std::env::set_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY", "path1");
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_HOME", &provider_home);
        preflight_working_directory(&provider_home, "path1.provider-home.parent", false, &[])
            .expect("the parent of an exact protected file must remain usable");
        let path1 = preflight_working_directory(&selected, "path1.cwd", false, &[])
            .expect("Path-1 must preserve the ordinary provider-home child cwd contract");
        assert_eq!(path1.canonical_path, ordinary.canonical_path);
        preflight_working_directory(&sibling, "path1.sibling.cwd", false, &[])
            .expect("an unrelated sibling must remain usable");
        let vault_error = preflight_working_directory(&vault, "path1.vault.cwd", true, &[])
            .expect_err("the exact managed vault path must remain protected");
        assert!(vault_error
            .to_string()
            .contains("protected Chariox control path"));

        std::env::set_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY", "shared_host");
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", "1");
        let shared_host_error =
            preflight_working_directory(&selected, "shared-host.cwd", false, &[])
                .expect_err("shared-host provider isolation must keep its provider-home boundary");
        assert!(shared_host_error
            .to_string()
            .contains("protected Chariox service state"));

        restore_env("CHARIOX_MANAGED_PROVIDER_TOPOLOGY", prior_topology);
        restore_env("CHARIOX_MANAGED_PROVIDER_ISOLATION", prior_isolation);
        restore_env("CHARIOX_MANAGED_PROVIDER_HOME", prior_provider_home);
        restore_env("CHARIOX_MANAGED_VAULT_PATH", prior_vault);
        std::fs::remove_dir_all(root).expect("provider-home fixture should be removable");
    }

    #[test]
    fn chariox_home_authorizes_only_kernel_workflow_runtime_instance_children() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = plain_temp_directory("workflow-runtime-auth");
        let instance = root
            .join("state")
            .join("workflow-runtime")
            .join("instances")
            .join("session-1")
            .join("instance-1");
        let nested = instance.join("src");
        let unrelated = root.join("state").join("unrelated");
        std::fs::create_dir_all(&nested).expect("workflow instance should exist");
        std::fs::create_dir_all(&unrelated).expect("unrelated state should exist");

        let previous_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &root);

        preflight_working_directory(&instance, "workflow.runtime.cwd", false, &[])
            .expect("the exact kernel-owned workflow instance should be authorized");
        preflight_working_directory(&nested, "workflow.runtime.nested.cwd", false, &[])
            .expect("children of the kernel-owned workflow instance should be authorized");
        preflight_working_directory(&unrelated, "workflow.unrelated.cwd", false, &[])
            .expect_err("unrelated Chariox state must remain protected");

        let local_instances = root.join("kernels/kernel-1/workflow-runtime/instances/session-1");
        let scratch = local_instances.join(format!("{WORKFLOW_SCRATCH_INSTANCE_PREFIX}1"));
        let unrelated_kernel_state = local_instances.join("ordinary-directory");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::create_dir_all(&unrelated_kernel_state).unwrap();
        std::fs::write(scratch.join("output.txt"), "temporary output").unwrap();
        preflight_working_directory(&scratch, "workflow.scratch.cwd", false, &[])
            .expect("ordinary kernels can launch workflow providers in their scratch instances");
        preflight_working_directory(&unrelated_kernel_state, "workflow.other.cwd", false, &[])
            .expect_err("ordinary kernel state must remain protected");
        remove_workflow_runtime_worktree(
            &root,
            &scratch,
            &local_instances,
            "workflow.scratch.remove",
        )
        .expect("the owned scratch directory and its outputs can be removed");
        assert!(!scratch.exists());
        assert!(unrelated_kernel_state.is_dir());

        restore_env("CHARIOX_HOME", previous_home);
        std::fs::remove_dir_all(root).expect("workflow auth fixture should be removable");
    }

    /// An installed kernel's home is `~/.chariox`, protected whole; an assistant works in its own folder there.
    #[test]
    fn a_dot_chariox_home_authorizes_only_each_assistants_own_folder() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = plain_temp_directory("assistant-folder-home");
        let home = root.join(".chariox");
        let assistants = home.join("assistants");
        let assistant = assistants.join(format!("assistant-{:032x}", 7_u128));
        let nested = assistant.join("notes");
        let not_an_assistant = assistants.join("shared");
        let empty_suffix = assistants.join("assistant-");
        let bogus_prefix = assistants.join("assistant-not-an-id");
        let uppercase_hex = assistants.join(format!("assistant-{:032X}", 0xab_u128));
        let state = home.join("state");
        for directory in [
            &nested,
            &not_an_assistant,
            &empty_suffix,
            &bogus_prefix,
            &uppercase_hex,
            &state,
        ] {
            std::fs::create_dir_all(directory).expect("fixture directory should exist");
        }
        let previous_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &home);

        preflight_working_directory(&assistant, "assistant.cwd", false, &[])
            .expect("an assistant's own folder in a ~/.chariox home is its working directory");
        preflight_working_directory(&nested, "assistant.nested.cwd", false, &[])
            .expect("a folder inside the assistant's own folder is usable");
        for protected in [
            &assistants,
            &not_an_assistant,
            &empty_suffix,
            &bogus_prefix,
            &uppercase_hex,
            &state,
            &home,
        ] {
            let error = preflight_working_directory(protected, "assistant.other.cwd", false, &[])
                .expect_err("the rest of the Chariox home stays protected");
            assert!(
                error
                    .to_string()
                    .contains("protected Chariox service state"),
                "{error}"
            );
        }

        restore_env("CHARIOX_HOME", previous_home);
        std::fs::remove_dir_all(root).expect("assistant folder fixture should be removable");
    }

    #[test]
    fn workflow_runtime_git_provisioning_reaches_kernel_owned_instance_root() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = plain_temp_directory("workflow-runtime-git");
        let chariox_home = root.join("chariox-home");
        let source = root.join("source");
        let target = chariox_home
            .join("state")
            .join("workflow-runtime")
            .join("instances")
            .join("session-1")
            .join("instance-1");
        std::fs::create_dir_all(&source).expect("source repository should exist");
        std::fs::create_dir_all(target.parent().expect("target parent should exist"))
            .expect("workflow instance parent should exist");
        run_test_git(&source, &["init", "-b", "main"]);
        run_test_git(&source, &["config", "user.email", "test@chariox.local"]);
        run_test_git(&source, &["config", "user.name", "Chariox Test"]);
        std::fs::write(source.join("README"), "workflow runtime\n")
            .expect("source fixture should be writable");
        run_test_git(&source, &["add", "README"]);
        run_test_git(&source, &["commit", "-m", "initial"]);

        let previous_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &chariox_home);
        let placement = GitWorktreePlacement {
            target_directory: Some(target.display().to_string()),
            branch: None,
            from_ref: Some("HEAD".to_string()),
        };
        let selected = prepare_git_worktree(
            &placement,
            &source,
            None,
            "provision workflow runtime test instance",
        )
        .expect("kernel-owned workflow runtime worktree should provision");
        assert_eq!(PathBuf::from(&selected), target);
        assert!(is_git_worktree(&target));

        remove_workflow_runtime_worktree(
            &source,
            &selected,
            target.parent().unwrap(),
            "cleanup workflow runtime test instance",
        )
        .expect("workflow runtime worktree should clean up");
        assert!(!target.exists());

        restore_env("CHARIOX_HOME", previous_home);
        std::fs::remove_dir_all(root).expect("workflow git fixture should be removable");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directories_follow_ordinary_kernel_resolution() {
        let root = plain_temp_directory("common-preflight-symlink");
        let target = root.join("target");
        let alias = root.join("alias");
        std::fs::create_dir_all(&target).expect("symlink target should exist");
        std::os::unix::fs::symlink(&target, &alias).expect("directory alias should exist");

        for operation in ["ordinary.cwd", "path1.cwd"] {
            let result = preflight_working_directory(&alias, operation, false, &[])
                .expect("ordinary-accepted symlinks should remain accepted");
            assert_eq!(result.requested_path, alias);
            assert_eq!(result.canonical_path, target.canonicalize().unwrap());
        }
        let planned = preflight_working_directory(
            &alias.join("created-after-enrollment").join("deeper"),
            "path1.create",
            true,
            &[],
        )
        .expect("missing children below symlinked directories should be plan-able");
        assert_eq!(
            planned.canonical_path,
            target
                .canonicalize()
                .unwrap()
                .join("created-after-enrollment")
                .join("deeper")
        );
        std::fs::remove_file(alias).expect("directory alias should be removable");
        std::fs::remove_dir_all(root).expect("symlink fixture should be removable");
    }

    #[test]
    fn home_fallback_protects_only_home_chariox_state() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = plain_temp_directory("common-preflight-home-fallback");
        let home = root.join("home");
        let chariox_state = home.join(".chariox");
        std::fs::create_dir_all(chariox_state.join("child"))
            .expect("fallback Chariox state should exist");
        std::fs::create_dir_all(home.join("state")).expect("ordinary state workspace should exist");
        std::fs::create_dir_all(home.join("sessions"))
            .expect("ordinary sessions workspace should exist");

        let prior_home = std::env::var_os("HOME");
        let prior_chariox_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("HOME", &home);
        std::env::remove_var("CHARIOX_HOME");

        preflight_working_directory(&home.join("state"), "path1.cwd", false, &[])
            .expect("HOME/state should remain an ordinary workspace");
        preflight_working_directory(&home.join("sessions"), "path1.cwd", false, &[])
            .expect("HOME/sessions should remain an ordinary workspace");
        preflight_working_directory(&chariox_state, "path1.cwd", false, &[])
            .expect_err("HOME/.chariox must remain protected");
        preflight_working_directory(&chariox_state.join("child"), "path1.cwd", false, &[])
            .expect_err("HOME/.chariox descendants must remain protected");

        restore_env("HOME", prior_home);
        restore_env("CHARIOX_HOME", prior_chariox_home);
        std::fs::remove_dir_all(root).expect("fallback fixture should be removable");
    }

    #[test]
    fn only_exact_control_state_and_service_descendants_are_rejected() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = plain_temp_directory("common-preflight-control-state");
        let service = root.join("service-state");
        let selected = service.join("selected-repository");
        let nested_selected = selected.join("nested-repository");
        let sibling = root.join("sibling");
        let control_file = root.join("bootstrap-receipt.json");
        std::fs::create_dir_all(&nested_selected).expect("selected repository should exist");
        std::fs::create_dir_all(&sibling).expect("sibling should exist");
        std::fs::write(&control_file, "control\n").expect("control file should exist");

        let prior_service = std::env::var_os("CHARIOX_MANAGED_SLICE_SERVICE_ROOT");
        let prior_publication = std::env::var_os("CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT");
        let prior_receipt = std::env::var_os("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT");
        std::env::set_var("CHARIOX_MANAGED_SLICE_SERVICE_ROOT", &service);
        std::env::set_var("CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT", &selected);
        std::env::set_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT", &control_file);

        let service_error = preflight_working_directory(&service, "ordinary.cwd", false, &[])
            .expect_err("dedicated service state must be rejected");
        assert!(service_error
            .to_string()
            .contains("protected Chariox service state"));
        let child_error =
            preflight_working_directory(&service.join("nested"), "path1.cwd", true, &[])
                .expect_err("service-state descendants must be rejected");
        assert!(child_error
            .to_string()
            .contains("protected Chariox service state"));
        preflight_working_directory(&root, "ordinary.cwd", false, &[])
            .expect("the service parent must remain usable");
        preflight_working_directory(&sibling, "path1.cwd", false, &[])
            .expect("an unrelated sibling must remain usable");
        preflight_working_directory(
            &nested_selected,
            "managed.selected.cwd",
            false,
            std::slice::from_ref(&nested_selected),
        )
        .expect("a selected managed child may be explicitly re-exposed");
        preflight_working_directory(
            &selected,
            "managed.publication.cwd",
            false,
            std::slice::from_ref(&selected),
        )
        .expect_err("a re-exposed root equal to any protected root is forbidden");
        preflight_working_directory(
            &service,
            "managed.service.cwd",
            false,
            std::slice::from_ref(&service),
        )
        .expect_err("re-exposing an entire service root must remain forbidden");
        let file_error = preflight_working_directory(&control_file, "path1.cwd", false, &[])
            .expect_err("exact control files must not become working directories");
        assert!(file_error.to_string().contains("not a directory"));

        restore_env("CHARIOX_MANAGED_SLICE_SERVICE_ROOT", prior_service);
        restore_env("CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT", prior_publication);
        restore_env("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT", prior_receipt);
        std::fs::remove_dir_all(root).expect("control-state fixture should be removable");
    }

    #[test]
    fn configured_slice_root_protects_control_paths_but_allows_workspaces() {
        let _env = crate::env_lock::lock();
        let _environment = IsolatedWorkingDirectoryEnvironment::new();
        let root = plain_temp_directory("slice-root-control-state");
        let slice_root = root.join("slices").join("development");
        let project = slice_root
            .join("development")
            .join("slice-123")
            .join("development")
            .join("repository");
        let sibling = slice_root.join("user-workspace");
        std::fs::create_dir_all(&project).expect("slice project workspace should exist");
        std::fs::create_dir_all(&sibling).expect("slice root sibling workspace should exist");
        for name in super::SLICE_ROOT_CONTROL_DIRECTORY_NAMES {
            std::fs::create_dir_all(slice_root.join(name).join("existing"))
                .expect("slice control directory should exist");
        }
        std::env::set_var("CHARIOX_SLICE_ROOT", &slice_root);

        preflight_working_directory(&slice_root, "slice.root.cwd", false, &[])
            .expect("configured slice root itself should remain a usable directory");
        preflight_managed_repository_root(&slice_root.canonicalize().unwrap())
            .expect("configured slice root itself should remain admissible");

        for name in super::SLICE_ROOT_CONTROL_DIRECTORY_NAMES {
            let control = slice_root.join(name);
            preflight_working_directory(&control, "slice.control.cwd", false, &[])
                .expect_err("slice control root must be protected");
            preflight_working_directory(
                &control.join("existing"),
                "slice.control.descendant.cwd",
                false,
                &[],
            )
            .expect_err("slice control descendant must be protected");
        }

        let managed_runtime = slice_root.join("runtime").canonicalize().unwrap();
        preflight_managed_repository_root(&managed_runtime)
            .expect_err("managed repository preflight must share slice control protection");
        let missing_control = slice_root.join("states").join("future").join("deeper");
        preflight_working_directory(&missing_control, "slice.control.create", true, &[])
            .expect_err("missing future descendants below slice control state must be protected");

        preflight_working_directory(&project, "slice.project.cwd", false, &[])
            .expect("slice development project workspace should remain a valid cwd");
        preflight_managed_repository_root(&project.canonicalize().unwrap())
            .expect("slice development project should remain a valid managed repository");
        preflight_working_directory(&sibling, "slice.sibling.cwd", false, &[])
            .expect("unrelated slice-root siblings should remain usable");
        preflight_managed_repository_root(&sibling.canonicalize().unwrap())
            .expect("unrelated slice-root siblings should remain admissible");

        #[cfg(unix)]
        {
            let alias = root.join("backup-control-alias");
            std::os::unix::fs::symlink(slice_root.join("backups"), &alias)
                .expect("control directory alias should be created");
            preflight_working_directory(&alias, "slice.control.alias.cwd", false, &[])
                .expect_err("symlink aliases to slice control state must be protected");
        }

        std::fs::remove_dir_all(root).expect("slice-root fixture should be removable");
    }

    #[test]
    fn invalid_configured_slice_root_fails_both_common_preflights() {
        let _env = crate::env_lock::lock();
        let _environment = IsolatedWorkingDirectoryEnvironment::new();
        let root = plain_temp_directory("invalid-slice-root");
        let canonical_root = root.canonicalize().unwrap();

        for invalid in ["", "relative/slices", "/", "/tmp/../slice-root"] {
            std::env::set_var("CHARIOX_SLICE_ROOT", invalid);
            let cwd_error = preflight_working_directory(&root, "slice.invalid.cwd", false, &[])
                .expect_err("invalid configured slice root must fail cwd preflight");
            assert!(cwd_error.to_string().contains("CHARIOX_SLICE_ROOT"));
            let managed_error = preflight_managed_repository_root(&canonical_root)
                .expect_err("invalid configured slice root must fail managed-root preflight");
            assert!(managed_error.to_string().contains("CHARIOX_SLICE_ROOT"));
        }

        std::fs::remove_dir_all(root).expect("invalid-root fixture should be removable");
    }

    struct IsolatedWorkingDirectoryEnvironment {
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl IsolatedWorkingDirectoryEnvironment {
        fn new() -> Self {
            let mut names = vec![
                "HOME",
                "CHARIOX_HOME",
                "CHARIOX_SLICE_ROOT",
                "CHARIOX_MANAGED_PROVIDER_ISOLATION",
            ];
            names.extend_from_slice(super::PROTECTED_DIRECTORY_ENV_NAMES);
            names.extend_from_slice(super::MANAGED_ISOLATION_PROTECTED_DIRECTORY_ENV_NAMES);
            names.extend_from_slice(super::PROTECTED_FILE_ENV_NAMES);
            names.sort_unstable();
            names.dedup();

            let saved = names
                .into_iter()
                .map(|name| {
                    let value = std::env::var_os(name);
                    std::env::remove_var(name);
                    (name, value)
                })
                .collect();
            Self { saved }
        }
    }

    impl Drop for IsolatedWorkingDirectoryEnvironment {
        fn drop(&mut self) {
            for (name, value) in self.saved.drain(..) {
                restore_env(name, value);
            }
        }
    }

    fn restore_env(name: &str, value: Option<std::ffi::OsString>) {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }

    #[test]
    fn prepare_git_worktree_defaults_to_local_main_and_supports_detached_checkouts() {
        let _env = crate::env_lock::lock();
        let _isolated = IsolatedWorkingDirectoryEnvironment::new();
        let root = crate::test_support::TestTempDir::new("worktree-default-base");
        let repository = root.path().join("repo");
        std::fs::create_dir_all(&repository).expect("repository directory should exist");
        run_test_git(&repository, &["init", "-b", "main"]);
        run_test_git(
            &repository,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "main base",
            ],
        );
        let main_commit = String::from_utf8(
            crate::process_spawn::command("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&repository)
                .output()
                .expect("git rev-parse")
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();

        // A detached checkout with no --base succeeds even while `main` is checked out in parent.
        let detached = super::prepare_git_worktree_checked(
            &GitWorktreePlacement {
                target_directory: Some(root.path().join("detached").display().to_string()),
                branch: None,
                from_ref: None,
            },
            &repository,
            None,
            "prepare detached checkout",
            |_| Ok(()),
        )
        .expect("detached checkout should succeed");
        assert_eq!(detached.base_ref.as_deref(), Some("main"));
        assert_eq!(detached.base_commit.as_deref(), Some(main_commit.as_str()));

        // Switch parent onto a feature branch with an extra commit; child without --base still
        // starts at `main`, not the parent's feature HEAD.
        run_test_git(&repository, &["checkout", "-b", "feature/parent"]);
        run_test_git(
            &repository,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "feature work",
            ],
        );
        let child = super::prepare_git_worktree_checked(
            &GitWorktreePlacement {
                target_directory: Some(root.path().join("child").display().to_string()),
                branch: Some("feat/child".to_string()),
                from_ref: None,
            },
            &repository,
            None,
            "prepare child checkout",
            |_| Ok(()),
        )
        .expect("child checkout should succeed");
        assert_eq!(child.base_ref.as_deref(), Some("main"));
        assert_eq!(child.base_commit.as_deref(), Some(main_commit.as_str()));
        assert_eq!(
            super::checked_out_commit(&child.path).as_deref(),
            Some(main_commit.as_str())
        );
    }

    fn run_test_git(directory: &std::path::Path, args: &[&str]) {
        let output = crate::process_spawn::command("git")
            .args(args)
            .current_dir(directory)
            .output()
            .expect("git test command should run");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
