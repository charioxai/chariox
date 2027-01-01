// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel-owned prompt attachment storage and exact-path lifecycle cleanup (Rows 2475 & 3042).
//!
//! Every kernel stores prompt attachments under its own state directory
//! (`<default_state_dir>/chariox-terminal-prompt-attachments/<session>/<agent>/`) with
//! user-private permissions (`0700` directories, `0600` files on Unix), never in a
//! shared `/tmp` directory. Pre-change files that already sit in the legacy shared
//! folder stay where they are and remain readable; they are removed only when the
//! conversation naming them is explicitly deleted and no other stored message still
//! references them.
//!
//! Removal is always by exact stored file path — never a directory sweep and never by age.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub mod ref_index;

use base64::Engine as _;

use crate::error::DaemonError;
use crate::provider::prompt_attachments::{
    prompt_upload_cache_root, resolve_local_attachment_path, PROMPT_UPLOAD_CACHE_RELATIVE_DIR,
};
use crate::session::PromptAttachment;

pub const INLINE_PROMPT_ATTACHMENT_DIR: &str = "chariox-terminal-prompt-attachments";

static NEXT_STAGED_ATTACHMENT_SEQ: AtomicU64 = AtomicU64::new(0);

const MAX_ATTACHMENT_DISK_FILENAME_BYTES: usize = 120;
const MAX_ATTACHMENT_EXTENSION_BYTES: usize = 16;

pub fn decode_inline_base64(raw: &str) -> Result<Vec<u8>, base64::DecodeError> {
    if raw.bytes().any(|b| b.is_ascii_whitespace()) {
        let compact: Vec<u8> = raw.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        base64::engine::general_purpose::STANDARD.decode(compact)
    } else {
        base64::engine::general_purpose::STANDARD.decode(raw)
    }
}

fn attachment_display_label(attachment: &PromptAttachment, index: usize) -> String {
    attachment
        .filename()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let url = attachment.url().trim();
            (!url.is_empty() && !url.to_ascii_lowercase().starts_with("data:"))
                .then(|| url.to_owned())
        })
        .unwrap_or_else(|| format!("attachment-{}", index + 1))
}

pub fn validate_inline_prompt_attachments(attachments: &[PromptAttachment]) -> Result<(), String> {
    for (index, attachment) in attachments.iter().enumerate() {
        if crate::prompt_notes::is_note(attachment) {
            continue;
        }
        if let Some(raw) = attachment.contents_base64() {
            if decode_inline_base64(raw).is_err() {
                let label = attachment_display_label(attachment, index);
                return Err(format!(
                    "Attachment '{label}' has unreadable base64 contents."
                ));
            }
        }
    }
    Ok(())
}

/// Result of materializing/staging a prompt's attachments.
#[derive(Debug, Clone)]
pub struct MaterializedPromptAttachments {
    pub attachments: Vec<PromptAttachment>,
    /// Files newly created inside `<state_dir>/chariox-terminal-prompt-attachments/...`
    /// during this batch; removed immediately if prompt admission fails before commit.
    pub created_files: Vec<PathBuf>,
    /// Original files inside `~/.cache/chariox-prompt-attachments/...` staged into the
    /// kernel state folder during this batch; unlinked after commit when unreferenced.
    pub staged_upload_cache_sources: Vec<PathBuf>,
}

/// Drops newly created attachment files if prompt admission fails or is cancelled
/// before the prompt is stored.
#[derive(Debug, Default)]
pub struct StagedPromptAttachmentGuard {
    created_files: Vec<PathBuf>,
    committed: bool,
}

impl StagedPromptAttachmentGuard {
    pub fn new(created_files: Vec<PathBuf>) -> Self {
        Self {
            created_files,
            committed: false,
        }
    }

    pub fn push(&mut self, path: PathBuf) {
        self.created_files.push(path);
    }

    pub fn commit(&mut self) {
        self.committed = true;
    }

    fn take_created(&mut self) -> Vec<PathBuf> {
        self.committed = true;
        std::mem::take(&mut self.created_files)
    }
}

impl Drop for StagedPromptAttachmentGuard {
    fn drop(&mut self) {
        if self.committed || self.created_files.is_empty() {
            return;
        }
        // Remove only the created files. Never unlink the agent's attachment root directory during
        // admission rollback: a running managed provider may already hold a read-only bind mount
        // on that directory inode, and unlinking it would orphan subsequent attachments until
        // restart.
        for path in &self.created_files {
            if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file()) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// The three managed attachment roots checked for exact-path deletion on Room delete:
/// 1. `<default_state_dir>/chariox-terminal-prompt-attachments` (current kernel-owned store)
/// 2. `<temp_dir>/chariox-terminal-prompt-attachments` (prior shared temp store; read/delete-by-name only)
/// 3. `<home>/.cache/chariox-prompt-attachments` (browser upload staging cache)
#[derive(Debug, Clone)]
pub struct ManagedAttachmentRoots {
    pub state_inline_root: PathBuf,
    pub shared_temp_inline_root: PathBuf,
    pub upload_cache_root: Option<PathBuf>,
}

impl ManagedAttachmentRoots {
    pub fn current() -> Self {
        Self {
            state_inline_root: inline_prompt_attachment_base_dir(),
            shared_temp_inline_root: shared_temp_prompt_attachment_base_dir(),
            upload_cache_root: prompt_upload_cache_root(),
        }
    }

    pub fn new(
        state_inline_root: PathBuf,
        shared_temp_inline_root: PathBuf,
        upload_cache_root: Option<PathBuf>,
    ) -> Self {
        Self {
            state_inline_root,
            shared_temp_inline_root,
            upload_cache_root,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManagedStoreKind {
    StateInline,
    SharedTempInline,
    UploadCache,
}

impl ManagedStoreKind {
    fn min_relative_components(self) -> usize {
        match self {
            // `<session>/<agent>/<file>` (or `<session>/<agent>/card-file-.../<file>`)
            Self::StateInline | Self::SharedTempInline => 3,
            // `<upload-uuid>/<file>` (or `<file>`)
            Self::UploadCache => 1,
        }
    }

    fn max_empty_ancestors_to_prune(self) -> usize {
        match self {
            // `<card-file-*>` / `<agent>` / `<session>`
            Self::StateInline | Self::SharedTempInline => 3,
            // `<upload-uuid>`
            Self::UploadCache => 1,
        }
    }
}

/// Kernel-owned base directory for prompt attachments: `<default_config_dir>/chariox-terminal-prompt-attachments`.
pub fn inline_prompt_attachment_base_dir() -> PathBuf {
    crate::config::default_config_dir().join(INLINE_PROMPT_ATTACHMENT_DIR)
}

/// Alias for `inline_prompt_attachment_base_dir` kept for callers imported via `boundary_helpers`.
pub fn inline_prompt_attachment_base() -> PathBuf {
    inline_prompt_attachment_base_dir()
}

/// Prior shared temp directory (`<temp_dir>/chariox-terminal-prompt-attachments`).
/// Never created or written to by new code; used only so pre-existing files remain
/// openable and are removed by exact name when their conversation is deleted.
pub fn shared_temp_prompt_attachment_base_dir() -> PathBuf {
    std::env::temp_dir().join(INLINE_PROMPT_ATTACHMENT_DIR)
}

pub fn inline_prompt_attachment_root_in(base: &Path, session_id: &str, agent_id: &str) -> PathBuf {
    base.join(sanitize_path_component(session_id))
        .join(sanitize_path_component(agent_id))
}

pub fn inline_prompt_attachment_root(session_id: &str, agent_id: &str) -> PathBuf {
    inline_prompt_attachment_root_in(&inline_prompt_attachment_base_dir(), session_id, agent_id)
}

/// Returns the pre-existing `<temp_dir>/chariox-terminal-prompt-attachments/<session>/<agent>`
/// folder ONLY if it already exists on disk, traverses no symlinks, and is owned by the
/// current kernel user. Never creates directories and never fails when another user owns
/// the shared temp directory.
pub fn existing_owned_shared_temp_prompt_attachment_root(
    session_id: &str,
    agent_id: &str,
) -> Option<PathBuf> {
    let base = shared_temp_prompt_attachment_base_dir();
    let session = base.join(sanitize_path_component(session_id));
    let agent = session.join(sanitize_path_component(agent_id));
    for dir in [&base, &session, &agent] {
        let meta = fs::symlink_metadata(dir).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            // SAFETY: geteuid has no preconditions and cannot fail.
            let euid = unsafe { libc::geteuid() };
            if meta.uid() != euid {
                return None;
            }
        }
    }
    let expected = fs::canonicalize(&base)
        .ok()?
        .join(sanitize_path_component(session_id))
        .join(sanitize_path_component(agent_id));
    let canonical = fs::canonicalize(&agent).ok()?;
    (canonical == expected).then_some(agent)
}

pub fn ensure_inline_prompt_attachment_root(
    session_id: &str,
    agent_id: &str,
) -> std::io::Result<PathBuf> {
    let config_dir = crate::config::default_config_dir();
    ensure_state_dir_exists(&config_dir)?;
    let base = config_dir.join(INLINE_PROMPT_ATTACHMENT_DIR);
    let session = base.join(sanitize_path_component(session_id));
    let agent = session.join(sanitize_path_component(agent_id));
    for path in [&base, &session, &agent] {
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "prompt attachment directory '{}' must not be a symlink",
                        path.display()
                    ),
                ));
            }
        }
        crate::agent_temp::ensure_private_directory(path)?;
    }
    Ok(agent)
}

fn ensure_state_dir_exists(state_dir: &Path) -> std::io::Result<()> {
    if state_dir.exists() {
        return Ok(());
    }
    if let Some(parent) = state_dir.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        match fs::DirBuilder::new().mode(0o700).create(state_dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(state_dir)
    }
}

pub fn materialize_inline_prompt_attachments(
    session_id: &str,
    agent_id: &str,
    attachments: Vec<PromptAttachment>,
) -> Result<Vec<PromptAttachment>, DaemonError> {
    Ok(
        materialize_inline_prompt_attachments_tracked(session_id, agent_id, attachments)?
            .attachments,
    )
}

pub fn materialize_inline_prompt_attachments_tracked(
    session_id: &str,
    agent_id: &str,
    attachments: Vec<PromptAttachment>,
) -> Result<MaterializedPromptAttachments, DaemonError> {
    let upload_cache_root = prompt_upload_cache_root();
    materialize_prompt_attachments_tracked_with_upload_cache_root(
        session_id,
        agent_id,
        attachments,
        upload_cache_root.as_deref(),
    )
}

pub fn materialize_prompt_attachments_with_upload_cache_root(
    session_id: &str,
    agent_id: &str,
    attachments: Vec<PromptAttachment>,
    upload_cache_root: Option<&Path>,
) -> Result<Vec<PromptAttachment>, DaemonError> {
    Ok(
        materialize_prompt_attachments_tracked_with_upload_cache_root(
            session_id,
            agent_id,
            attachments,
            upload_cache_root,
        )?
        .attachments,
    )
}

/// Materializes inline attachments while skipping any whose stored `contents_base64`
/// cannot be decoded, returning plain notice lines for skipped items so inbox delivery
/// never blocks behind an unreadable attachment. Disk I/O errors still return `Err`.
pub fn materialize_inline_prompt_attachments_lossy(
    session_id: &str,
    agent_id: &str,
    attachments: Vec<PromptAttachment>,
) -> Result<(Vec<PromptAttachment>, Vec<String>), DaemonError> {
    let upload_cache_root = prompt_upload_cache_root();
    let mut created_guard = StagedPromptAttachmentGuard::default();
    let mut prepared = Vec::with_capacity(attachments.len());
    let mut unreadable_notes = Vec::new();
    for (index, attachment) in attachments.into_iter().enumerate() {
        if crate::prompt_notes::is_note(&attachment) {
            prepared.push((index, attachment, None));
            continue;
        }
        if let Some(raw) = attachment.contents_base64() {
            match decode_inline_base64(raw) {
                Ok(bytes) => prepared.push((index, attachment, Some(bytes))),
                Err(_) => {
                    let label = attachment_display_label(&attachment, index);
                    unreadable_notes.push(format!(
                        "Attachment '{label}' could not be read because its base64 contents are invalid."
                    ));
                }
            }
        } else {
            prepared.push((index, attachment, None));
        }
    }
    let mut materialized = Vec::with_capacity(prepared.len());
    for (index, attachment, decoded) in prepared {
        if let Some(bytes) = decoded {
            let display_filename = attachment
                .filename()
                .and_then(preserved_attachment_filename)
                .unwrap_or_else(|| format!("attachment-{index}"));
            let disk_filename = sanitize_attachment_filename(&display_filename);
            let root =
                ensure_inline_prompt_attachment_root(session_id, agent_id).map_err(|error| {
                    DaemonError::LocalTransport {
                        operation: "create inline prompt attachment directory",
                        message: format!(
                            "Could not store your attached file in the durable attachment folder ({error}); your message was not sent."
                        ),
                    }
                })?;
            let now_ms = crate::session::unix_epoch_ms();
            let path = write_private_inline_file(&root, now_ms, index, &disk_filename, &bytes)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "write inline prompt attachment",
                    message: format!(
                        "Could not write your attached file in the durable attachment folder ({error}); your message was not sent."
                    ),
                })?;
            created_guard.push(path.clone());
            materialized.push(PromptAttachment::new(
                format!("file://{}", path.display()),
                attachment.mime().to_string(),
                Some(display_filename),
            ));
        } else if let Some(cache_root) = upload_cache_root.as_deref() {
            match stage_uploaded_prompt_attachment_from_root(
                session_id,
                agent_id,
                index,
                &attachment,
                cache_root,
            ) {
                Ok(Some((staged, dest, _source))) => {
                    created_guard.push(dest);
                    materialized.push(staged);
                }
                Ok(None) => materialized.push(attachment),
                Err(DaemonError::LocalTransport {
                    operation: "stage uploaded prompt attachment",
                    message,
                }) if message.contains("symlink") => {
                    let label = attachment_display_label(&attachment, index);
                    unreadable_notes.push(format!(
                        "Attachment '{label}' could not be read because symlinked uploads are not permitted."
                    ));
                }
                Err(error) => return Err(error),
            }
        } else {
            materialized.push(attachment);
        }
    }
    created_guard.commit();
    Ok((materialized, unreadable_notes))
}

pub fn materialize_prompt_attachments_tracked_with_upload_cache_root(
    session_id: &str,
    agent_id: &str,
    attachments: Vec<PromptAttachment>,
    upload_cache_root: Option<&Path>,
) -> Result<MaterializedPromptAttachments, DaemonError> {
    // Decode every inline attachment before writing any files so a bad base64
    // payload fails cleanly without writing sibling files to disk.
    let mut prepared = Vec::with_capacity(attachments.len());
    for (index, attachment) in attachments.into_iter().enumerate() {
        if crate::prompt_notes::is_note(&attachment) {
            prepared.push((index, attachment, None));
            continue;
        }
        let decoded = match attachment.contents_base64() {
            Some(raw) => Some(decode_inline_base64(raw).map_err(|error| {
                let label = attachment_display_label(&attachment, index);
                DaemonError::LocalTransport {
                    operation: "decode inline prompt attachment",
                    message: format!(
                        "Attachment '{label}' has unreadable base64 contents: {error}"
                    ),
                }
            })?),
            None => None,
        };
        prepared.push((index, attachment, decoded));
    }

    let mut created_guard = StagedPromptAttachmentGuard::default();
    let mut staged_upload_cache_sources = Vec::new();
    let mut out = Vec::with_capacity(prepared.len());

    for (index, attachment, decoded) in prepared {
        if crate::prompt_notes::is_note(&attachment) {
            out.push(attachment);
            continue;
        }
        let Some(bytes) = decoded else {
            if let Some(cache_root) = upload_cache_root {
                if let Some((staged, dest, source)) = stage_uploaded_prompt_attachment_from_root(
                    session_id,
                    agent_id,
                    index,
                    &attachment,
                    cache_root,
                )? {
                    created_guard.push(dest);
                    staged_upload_cache_sources.push(source);
                    out.push(staged);
                    continue;
                }
            }
            out.push(attachment);
            continue;
        };
        let display_filename = attachment
            .filename()
            .and_then(preserved_attachment_filename)
            .unwrap_or_else(|| format!("attachment-{index}"));
        let disk_filename = sanitize_attachment_filename(&display_filename);
        let root = ensure_inline_prompt_attachment_root(session_id, agent_id).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "create inline prompt attachment directory",
                message: format!(
                    "Could not store your attached file in the durable attachment folder ({error}); your message was not sent."
                ),
            }
        })?;
        let now_ms = crate::session::unix_epoch_ms();
        let path = write_private_inline_file(&root, now_ms, index, &disk_filename, &bytes).map_err(
            |error| DaemonError::LocalTransport {
                operation: "write inline prompt attachment",
                message: format!(
                    "Could not write your attached file in the durable attachment folder ({error}); your message was not sent."
                ),
            },
        )?;
        created_guard.push(path.clone());
        out.push(PromptAttachment::new(
            format!("file://{}", path.display()),
            attachment.mime().to_string(),
            Some(display_filename),
        ));
    }

    Ok(MaterializedPromptAttachments {
        attachments: out,
        created_files: created_guard.take_created(),
        staged_upload_cache_sources,
    })
}

fn write_private_inline_file(
    root: &Path,
    now_ms: u64,
    index: usize,
    filename: &str,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    let primary = root.join(format!("{now_ms}-{index}-{filename}"));
    match write_new_private_file(&primary, bytes) {
        Ok(()) => Ok(primary),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let seq = NEXT_STAGED_ATTACHMENT_SEQ.fetch_add(1, Ordering::Relaxed);
            let unique = root.join(format!("{now_ms}-{index}-{seq}-{filename}"));
            write_new_private_file(&unique, bytes)?;
            Ok(unique)
        }
        Err(error) => Err(error),
    }
}

fn write_new_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.mode(0o600);
    }
    let mut file = open.open(path)?;
    if let Err(error) = file.write_all(bytes) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

fn stage_uploaded_prompt_attachment_from_root(
    session_id: &str,
    agent_id: &str,
    index: usize,
    attachment: &PromptAttachment,
    upload_cache_root: &Path,
) -> Result<Option<(PromptAttachment, PathBuf, PathBuf)>, DaemonError> {
    let Some(local_path) = resolve_local_attachment_path(attachment.url()) else {
        return Ok(None);
    };
    let Ok(canonical_cache_root) = fs::canonicalize(upload_cache_root) else {
        return Ok(None);
    };
    if !canonical_cache_root.is_dir() {
        return Ok(None);
    }
    let source = Path::new(&local_path);
    let Ok(source_meta) = fs::symlink_metadata(source) else {
        return Ok(None);
    };
    if source_meta.file_type().is_symlink() {
        if source.starts_with(upload_cache_root) || source.starts_with(&canonical_cache_root) {
            return Err(DaemonError::LocalTransport {
                operation: "stage uploaded prompt attachment",
                message: "symlinked uploaded prompt attachments are not permitted".to_string(),
            });
        }
        return Ok(None);
    }
    if !source_meta.is_file() {
        return Ok(None);
    }
    let Ok(canonical_source) = fs::canonicalize(source) else {
        return Ok(None);
    };
    if !canonical_source.starts_with(&canonical_cache_root)
        || canonical_source == canonical_cache_root
        || !canonical_source.is_file()
    {
        return Ok(None);
    }
    let display_filename = attachment
        .filename()
        .or_else(|| canonical_source.file_name().and_then(|name| name.to_str()))
        .and_then(preserved_attachment_filename)
        .unwrap_or_else(|| format!("attachment-{index}"));
    let disk_filename = sanitize_attachment_filename(&display_filename);
    let root = ensure_inline_prompt_attachment_root(session_id, agent_id).map_err(|error| {
        DaemonError::LocalTransport {
            operation: "create inline prompt attachment directory",
            message: format!(
                "Could not store your attached file in the durable attachment folder ({error}); your message was not sent."
            ),
        }
    })?;
    let seq = NEXT_STAGED_ATTACHMENT_SEQ.fetch_add(1, Ordering::Relaxed);
    let dest = root.join(format!(
        "{}-{}-{}-{}",
        crate::session::unix_epoch_ms(),
        index,
        seq,
        disk_filename
    ));
    stage_private_file(&canonical_source, &dest).map_err(|error| DaemonError::LocalTransport {
        operation: "stage uploaded prompt attachment",
        message: format!(
            "Could not copy your attached file into the durable attachment folder ({error}); your message was not sent."
        ),
    })?;
    Ok(Some((
        PromptAttachment::new(
            format!("file://{}", dest.display()),
            attachment.mime().to_string(),
            Some(display_filename),
        ),
        dest,
        canonical_source,
    )))
}

fn stage_private_file(source: &Path, dest: &Path) -> std::io::Result<()> {
    if fs::hard_link(source, dest).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(dest, fs::Permissions::from_mode(0o600));
        }
        return Ok(());
    }
    let mut reader = fs::File::open(source)?;
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.mode(0o600);
    }
    let mut writer = open.open(dest)?;
    if let Err(error) = std::io::copy(&mut reader, &mut writer) {
        drop(writer);
        let _ = fs::remove_file(dest);
        return Err(error);
    }
    Ok(())
}

/// Removes an abandoned empty upload UUID folder directly under `~/.cache/chariox-prompt-attachments`
/// when a partial upload is discarded on cancel or failure. Never sweeps or descends.
pub fn prune_empty_upload_cache_dir_if_inside(staging_path: &Path) {
    let Some(upload_cache_root) = prompt_upload_cache_root() else {
        return;
    };
    let Some(parent) = staging_path.parent() else {
        return;
    };
    let roots = [
        Some(upload_cache_root.clone()),
        fs::canonicalize(&upload_cache_root).ok(),
    ];
    let normalized_parent = fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    for root in roots.into_iter().flatten() {
        if let Ok(rel) = normalized_parent.strip_prefix(&root) {
            if rel.components().count() == 1 {
                let _ = fs::remove_dir(parent);
                break;
            }
        }
    }
}

/// Fast SQL/text substring predicate: true when `blob` might mention either managed attachment store.
pub fn json_may_reference_managed_attachment(blob: &str) -> bool {
    blob.contains(INLINE_PROMPT_ATTACHMENT_DIR) || blob.contains(PROMPT_UPLOAD_CACHE_RELATIVE_DIR)
}

/// Extracts exact normalized managed attachment paths from a serialized JSON payload
/// (history entries, durable prompt state, checkpoints, agent inbox messages, and
/// interaction delivered files).
pub fn collect_managed_attachment_paths_from_json(
    json: &str,
    roots: &ManagedAttachmentRoots,
    out: &mut BTreeSet<PathBuf>,
) {
    if !json_may_reference_managed_attachment(json) {
        return;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return;
    };
    collect_paths_from_json_value(&value, roots, out, 0);
}

fn collect_paths_from_json_value(
    value: &serde_json::Value,
    roots: &ManagedAttachmentRoots,
    out: &mut BTreeSet<PathBuf>,
    depth: usize,
) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                if matches!(key.as_str(), "url" | "path") {
                    if let Some(raw) = child.as_str() {
                        if let Some(path) = normalize_managed_attachment_path(raw, roots) {
                            out.insert(path);
                        }
                    }
                } else {
                    collect_paths_from_json_value(child, roots, out, depth);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_paths_from_json_value(item, roots, out, depth);
            }
        }
        serde_json::Value::String(text) if depth < 4 => {
            let trimmed = text.trim();
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && json_may_reference_managed_attachment(trimmed)
            {
                if let Ok(nested) = serde_json::from_str::<serde_json::Value>(trimmed) {
                    collect_paths_from_json_value(&nested, roots, out, depth + 1);
                }
            }
        }
        _ => {}
    }
}

/// Extracts exact managed attachment paths from structured handoff brief lines
/// (`Attachment: <name> (<mime>, <bytes> bytes) at <path>`).
pub fn collect_managed_attachment_paths_from_text(
    text: &str,
    roots: &ManagedAttachmentRoots,
    out: &mut BTreeSet<PathBuf>,
) {
    if !json_may_reference_managed_attachment(text) {
        return;
    }
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("Attachment:") {
            continue;
        }
        if let Some((_, raw_location)) = trimmed.rsplit_once(" at ") {
            if let Some(path) = normalize_managed_attachment_path(raw_location.trim(), roots) {
                out.insert(path);
            }
        }
    }
}

/// Normalizes a `file://` URL or absolute path into a canonical-parent path ONLY when it
/// lies strictly inside one of the three managed attachment stores.
pub fn normalize_managed_attachment_path(
    raw: &str,
    roots: &ManagedAttachmentRoots,
) -> Option<PathBuf> {
    let local = resolve_local_attachment_path(raw)?;
    let path = PathBuf::from(local);
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return None;
    }
    let normalized = normalize_existing_ancestors(&path);
    classify_managed_attachment_path(&normalized, roots).map(|_| normalized)
}

fn normalize_existing_ancestors(path: &Path) -> PathBuf {
    let Some(file_name) = path.file_name() else {
        return clean_lexical(path);
    };
    let mut suffix = vec![file_name.to_os_string()];
    let mut cursor = path.parent();
    while let Some(dir) = cursor {
        if let Ok(real) = fs::canonicalize(dir) {
            let mut result = real;
            for part in suffix.into_iter().rev() {
                result.push(part);
            }
            return result;
        }
        if let Some(name) = dir.file_name() {
            suffix.push(name.to_os_string());
        }
        cursor = dir.parent();
    }
    clean_lexical(path)
}

fn clean_lexical(path: &Path) -> PathBuf {
    let mut cleaned = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            other => cleaned.push(other),
        }
    }
    cleaned
}

fn classify_managed_attachment_path(
    normalized: &Path,
    roots: &ManagedAttachmentRoots,
) -> Option<(ManagedStoreKind, PathBuf)> {
    let candidates: [(ManagedStoreKind, Option<&Path>); 3] = [
        (
            ManagedStoreKind::StateInline,
            Some(roots.state_inline_root.as_path()),
        ),
        (
            ManagedStoreKind::SharedTempInline,
            Some(roots.shared_temp_inline_root.as_path()),
        ),
        (
            ManagedStoreKind::UploadCache,
            roots.upload_cache_root.as_deref(),
        ),
    ];
    for (kind, maybe_root) in candidates {
        let Some(root) = maybe_root else {
            continue;
        };
        let canonical_root = normalize_root_for_match(root);
        for candidate_root in [canonical_root, clean_lexical(root)] {
            if let Ok(rel) = normalized.strip_prefix(&candidate_root) {
                if rel.components().count() >= kind.min_relative_components() {
                    return Some((kind, candidate_root));
                }
            }
        }
    }
    None
}

fn normalize_root_for_match(root: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(root) {
        return real;
    }
    normalize_existing_ancestors(root)
}

/// Deletes ONLY the exact files in `candidates` that are NOT in `still_referenced` and
/// lie strictly inside one of the three managed attachment stores.
///
/// - Never scans directories or removes unknown files.
/// - Never follows symlinks or deletes directories as files.
/// - On Unix, never removes a file owned by another user.
/// - Removes immediate parent folders below the store root only when now empty.
pub fn remove_unreferenced_managed_attachment_files(
    candidates: &BTreeSet<PathBuf>,
    still_referenced: &BTreeSet<PathBuf>,
    roots: &ManagedAttachmentRoots,
) -> Result<usize, Vec<String>> {
    let mut removed = 0usize;
    let mut failures = Vec::new();

    for candidate in candidates {
        if still_referenced.contains(candidate) {
            continue;
        }
        let Some((kind, matched_root)) = classify_managed_attachment_path(candidate, roots) else {
            continue;
        };
        let metadata = match fs::symlink_metadata(candidate) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                failures.push(format!("{}: {error}", candidate.display()));
                continue;
            }
        };
        if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            // SAFETY: geteuid has no preconditions and cannot fail.
            let euid = unsafe { libc::geteuid() };
            if metadata.uid() != euid {
                continue;
            }
        }
        match fs::remove_file(candidate) {
            Ok(()) => {
                removed += 1;
                prune_empty_ancestors_below(
                    candidate,
                    &matched_root,
                    kind.max_empty_ancestors_to_prune(),
                );
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => failures.push(format!("{}: {error}", candidate.display())),
        }
    }

    if failures.is_empty() {
        Ok(removed)
    } else {
        Err(failures)
    }
}

fn prune_empty_ancestors_below(file: &Path, stop_root: &Path, max_levels: usize) {
    let mut cursor = file.parent();
    for _ in 0..max_levels {
        let Some(dir) = cursor else {
            break;
        };
        if dir == stop_root || !dir.starts_with(stop_root) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cursor = dir.parent();
    }
}

fn preserved_attachment_filename(value: &str) -> Option<String> {
    let name = Path::new(value)
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())?;
    Some(name.to_string())
}

fn sanitize_attachment_filename(value: &str) -> String {
    let file_name = Path::new(value)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("attachment");
    let sanitized = sanitize_path_component(file_name);
    truncate_ascii_filename(&sanitized, MAX_ATTACHMENT_DISK_FILENAME_BYTES)
}

fn truncate_ascii_filename(name: &str, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name.to_string();
    }
    let ext = name
        .rsplit_once('.')
        .filter(|(stem, ext)| {
            !stem.is_empty() && !ext.is_empty() && ext.len() < MAX_ATTACHMENT_EXTENSION_BYTES
        })
        .map(|(_, ext)| format!(".{ext}"));
    let stem_budget = match &ext {
        Some(ext) => max_bytes.saturating_sub(ext.len()).max(1),
        None => max_bytes.max(1),
    };
    let stem_source = match &ext {
        Some(ext) => name.strip_suffix(ext.as_str()).unwrap_or(name),
        None => name,
    };
    let cut = stem_source[..stem_source.len().min(stem_budget)].trim_end_matches(['.', '-']);
    let stem = if cut.is_empty() { "attachment" } else { cut };
    match ext {
        Some(ext) => format!("{stem}{ext}"),
        None => stem.to_string(),
    }
}

fn sanitize_path_component(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches(['.', '-']);
    if trimmed.is_empty() {
        "attachment".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::DurableKernelStateStore;
    use crate::history::{
        HistoryEvent, HistoryEventTurnContext, OperationalHistoryStore, SessionHistoryEntry,
    };
    use crate::machine_files::StateGuard;
    use crate::test_support::TestTempDir;

    struct ScopedEnv {
        _lock: crate::env_lock::EnvGuard,
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl ScopedEnv {
        fn set(vars: &[(&'static str, Option<&Path>)]) -> Self {
            let lock = crate::env_lock::lock();
            let mut saved = Vec::with_capacity(vars.len());
            for (key, value) in vars {
                saved.push((*key, std::env::var_os(key)));
                match value {
                    Some(path) => std::env::set_var(key, path),
                    None => std::env::remove_var(key),
                }
            }
            Self { _lock: lock, saved }
        }
    }

    impl Drop for ScopedEnv {
        fn drop(&mut self) {
            for (key, prev) in self.saved.drain(..).rev() {
                match prev {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    #[test]
    fn stores_attachments_in_kernel_state_dir_with_private_modes_and_rolls_back_failed_writes() {
        let dir = TestTempDir::new("row2475-state-dir-storage");
        let chariox_home = dir.path().join("user-two-home");
        fs::create_dir_all(&chariox_home).expect("create chariox home");
        let _env = ScopedEnv::set(&[("CHARIOX_HOME", Some(&chariox_home))]);

        let good = PromptAttachment::new(
            "chariox-cloud://artifact/1",
            "text/plain",
            Some("hello.txt".to_string()),
        )
        .with_contents_base64(
            base64::engine::general_purpose::STANDARD.encode("kernel state copy"),
        );

        let tracked =
            materialize_inline_prompt_attachments_tracked("room-1", "agent-alpha", vec![good.clone()])
                .expect("materialize into kernel state dir");
        assert_eq!(tracked.attachments.len(), 1);
        assert_eq!(tracked.created_files.len(), 1);
        let written = &tracked.created_files[0];
        let expected_base = chariox_home.join(INLINE_PROMPT_ATTACHMENT_DIR);
        assert!(
            written.starts_with(&expected_base),
            "expected file under kernel home dir ({expected_base:?}), got {written:?}"
        );
        assert_eq!(
            fs::read_to_string(written).expect("read written attachment"),
            "kernel state copy"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::symlink_metadata(written).unwrap().permissions().mode() & 0o777,
                0o600
            );
            let agent_dir = written.parent().unwrap();
            let session_dir = agent_dir.parent().unwrap();
            for folder in [&expected_base, session_dir, agent_dir] {
                assert_eq!(
                    fs::symlink_metadata(folder).unwrap().permissions().mode() & 0o777,
                    0o700,
                    "folder {} must be 0700",
                    folder.display()
                );
            }
        }

        // StateGuard permits reading the exact attachment file, while refusing listing
        // its directories, writing/deleting it, or escaping to sibling state files.
        let guard = StateGuard::new(None);
        assert!(guard.check(written).is_ok());
        assert!(guard.check(written.parent().unwrap()).is_err());
        assert!(guard.check(&expected_base).is_err());
        assert!(guard.check_write(written).is_err());
        assert!(guard.check_replace(&chariox_home.join("state")).is_err());
        assert!(guard
            .check(&written.parent().unwrap().join("../../../state.db"))
            .is_err());

        // Dropping an uncommitted StagedPromptAttachmentGuard removes its created files at once.
        {
            let _guard = StagedPromptAttachmentGuard::new(tracked.created_files.clone());
        }
        assert!(
            !written.exists(),
            "uncommitted staged attachment must be removed on drop"
        );

        // If a later attachment in the same batch fails decode, earlier files in that batch are removed immediately.
        let bad = PromptAttachment::new(
            "chariox-cloud://artifact/2",
            "text/plain",
            Some("broken.txt".to_string()),
        )
        .with_contents_base64("!!!not-valid-base64!!!");
        let err =
            materialize_inline_prompt_attachments_tracked("room-2", "agent-2", vec![good, bad]);
        assert!(err.is_err());
        let room2_dir = expected_base.join("room-2").join("agent-2");
        if room2_dir.exists() {
            assert_eq!(
                fs::read_dir(&room2_dir).unwrap().count(),
                0,
                "failed batch must leave zero files behind"
            );
        }
    }

    #[test]
    fn room_deletion_removes_exact_unreferenced_files_across_both_stores_and_preserves_shared() {
        let dir = TestTempDir::new("row2475-3042-exact-delete");
        let state_inline_root = dir.path().join("state").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let legacy_inline_root = dir
            .path()
            .join("legacy-tmp")
            .join(INLINE_PROMPT_ATTACHMENT_DIR);
        let upload_cache_root = dir.path().join("home/.cache/chariox-prompt-attachments");
        let roots = ManagedAttachmentRoots::new(
            state_inline_root.clone(),
            legacy_inline_root.clone(),
            Some(upload_cache_root.clone()),
        );

        let room_a_dir = state_inline_root.join("room-a").join("agent-a");
        let legacy_a_dir = legacy_inline_root.join("room-a").join("agent-a");
        let cache_only_dir = upload_cache_root.join("upload-only");
        let cache_shared_dir = upload_cache_root.join("upload-shared");
        for folder in [
            &room_a_dir,
            &legacy_a_dir,
            &cache_only_dir,
            &cache_shared_dir,
        ] {
            fs::create_dir_all(folder).expect("create test dirs");
        }

        let file_a_only = room_a_dir.join("1-0-only.txt");
        let file_shared = room_a_dir.join("2-0-shared.txt");
        let file_unrelated = room_a_dir.join("3-0-unrelated.txt");
        let legacy_prechange = legacy_a_dir.join("4-0-prechange.txt");
        let cache_a_only = cache_only_dir.join("large-only.bin");
        let cache_shared = cache_shared_dir.join("large-shared.bin");
        let cache_unrelated = upload_cache_root.join("upload-unrelated/keep.bin");
        fs::create_dir_all(cache_unrelated.parent().unwrap()).expect("create unrelated cache dir");
        for (path, body) in [
            (&file_a_only, "a only"),
            (&file_shared, "shared across rooms"),
            (&file_unrelated, "never sweep me"),
            (&legacy_prechange, "pre-change legacy file"),
            (&cache_a_only, "cache a only"),
            (&cache_shared, "cache shared"),
            (&cache_unrelated, "cache never sweep me"),
        ] {
            fs::write(path, body).expect("write fixture file");
        }

        let history = OperationalHistoryStore::open(dir.path().join("operational.db"))
            .expect("open operational history");
        history.set_attachment_roots_for_tests(roots.clone());
        let durable =
            DurableKernelStateStore::open(dir.path().join("state.db")).expect("open durable state");
        durable.set_attachment_roots_for_tests(roots.clone());

        assert!(history.is_managed_attachment_index_ready().unwrap());
        assert!(durable.is_managed_attachment_index_ready().unwrap());

        // Room A references: file_a_only, file_shared, legacy_prechange, cache_a_only, cache_shared.
        let room_a_entry = SessionHistoryEntry::user_prompt_with_attachments(
            "room-a",
            "att-a",
            "agent-a",
            "check all files",
            &[
                PromptAttachment::new(
                    format!("file://{}", file_a_only.display()),
                    "text/plain",
                    Some("only.txt".into()),
                ),
                PromptAttachment::new(
                    format!("file://{}", file_shared.display()),
                    "text/plain",
                    Some("shared.txt".into()),
                ),
                PromptAttachment::new(
                    format!("file://{}", legacy_prechange.display()),
                    "text/plain",
                    Some("prechange.txt".into()),
                ),
                PromptAttachment::new(
                    format!("file://{}", cache_a_only.display()),
                    "application/octet-stream",
                    Some("large-only.bin".into()),
                ),
                PromptAttachment::new(
                    format!("file://{}", cache_shared.display()),
                    "application/octet-stream",
                    Some("large-shared.bin".into()),
                ),
            ],
        );
        history
            .append(&HistoryEvent::transcript(
                1,
                &room_a_entry,
                HistoryEventTurnContext::default(),
            ))
            .expect("append room-a entry");

        // Room B also names file_shared and cache_shared.
        let room_b_entry = SessionHistoryEntry::user_prompt_with_attachments(
            "room-b",
            "att-b",
            "agent-b",
            "forwarded files",
            &[
                PromptAttachment::new(
                    format!("file://{}", file_shared.display()),
                    "text/plain",
                    Some("shared.txt".into()),
                ),
                PromptAttachment::new(
                    format!("file://{}", cache_shared.display()),
                    "application/octet-stream",
                    Some("large-shared.bin".into()),
                ),
            ],
        );
        history
            .append(&HistoryEvent::transcript(
                2,
                &room_b_entry,
                HistoryEventTurnContext::default(),
            ))
            .expect("append room-b entry");

        // Helper matching the background reaper's indexed O(1) pending-delete pass.
        let reap_indexed = || -> usize {
            let history_pending = history.list_pending_managed_attachment_deletes(64).unwrap();
            let durable_pending = durable.list_pending_managed_attachment_deletes(64).unwrap();
            let mut pending = BTreeSet::new();
            pending.extend(history_pending.iter().map(|e| e.path.clone()));
            pending.extend(durable_pending.iter().map(|e| e.path.clone()));
            let mut still_referenced = BTreeSet::new();
            for path in &pending {
                if history.is_managed_attachment_referenced(path).unwrap()
                    || durable.is_managed_attachment_referenced(path).unwrap()
                {
                    still_referenced.insert(path.clone());
                }
            }
            let removed =
                remove_unreferenced_managed_attachment_files(&pending, &still_referenced, &roots)
                    .expect("remove unreferenced files");
            let _ = history.clear_pending_managed_attachment_deletes(&history_pending);
            let _ = durable.clear_pending_managed_attachment_deletes(&durable_pending);
            removed
        };

        // Delete Room A: purge atomically enqueues Room A's indexed attachment paths BEFORE row deletion.
        history
            .purge_session_history("room-a", &["agent-a".into()])
            .expect("purge room-a history");
        let removed_a = reap_indexed();
        assert_eq!(
            removed_a, 3,
            "only room-a exclusive files should be deleted"
        );
        assert!(!file_a_only.exists());
        assert!(!legacy_prechange.exists());
        assert!(!cache_a_only.exists());
        assert!(
            !cache_only_dir.exists(),
            "empty upload UUID dir should be pruned"
        );
        assert!(
            file_shared.exists(),
            "shared state file must survive while Room B holds it"
        );
        assert!(
            cache_shared.exists(),
            "shared cache file must survive while Room B holds it"
        );
        assert!(
            file_unrelated.exists(),
            "unrelated file must never be swept"
        );
        assert!(
            cache_unrelated.exists(),
            "unrelated cache file must never be swept"
        );

        // Now delete Room B: shared files are finally unreferenced and removed; unrelated files stay.
        history
            .purge_session_history("room-b", &["agent-b".into()])
            .expect("purge room-b history");
        let removed_b = reap_indexed();
        assert_eq!(removed_b, 2);
        assert!(!file_shared.exists());
        assert!(!cache_shared.exists());
        assert!(!cache_shared_dir.exists());
        assert!(
            file_unrelated.exists(),
            "unrelated state file must still never be swept"
        );
        assert!(
            cache_unrelated.exists(),
            "unrelated cache file must still never be swept"
        );
    }

    #[test]
    fn files_list_refuses_card_file_dirs_while_allowing_exact_file_read() {
        use crate::local::{ListKernelDirectoryRequest, ReadKernelFileRequest};
        use crate::runtime::kernel_files;

        let dir = TestTempDir::new("row2475-card-file-guard");
        let chariox_home = dir.path().join("kernel-home");
        fs::create_dir_all(&chariox_home).expect("create chariox home");
        let _env = ScopedEnv::set(&[("CHARIOX_HOME", Some(&chariox_home))]);

        let root = ensure_inline_prompt_attachment_root("room-card", "agent-card")
            .expect("create attachment root");
        let card_dir = root.join("card-file-1000-0");
        fs::create_dir(&card_dir).expect("create card-file dir");
        let card_file = card_dir.join("delivered.txt");
        fs::write(&card_file, "delivered via card").expect("write delivered file");

        let guard = StateGuard::new(None);
        let read_resp = kernel_files::read(
            &ReadKernelFileRequest {
                path: card_file.display().to_string(),
                offset: 0,
                length: 1024,
            },
            &guard,
        )
        .expect("reading exact delivered file inside card-file-* must succeed");
        assert!(matches!(
            read_resp,
            crate::local::LocalDaemonResponse::KernelFileChunk { .. }
        ));

        assert!(
            guard.check(&card_dir).is_err(),
            "StateGuard::check must refuse card-file-* directory itself"
        );
        let list_err = kernel_files::list(
            &ListKernelDirectoryRequest {
                path: card_dir.display().to_string(),
                offset: 0,
            },
            &guard,
        )
        .expect_err("kernel_files::list must refuse card-file-* directory");
        assert!(
            list_err.to_string().contains("kernel's own state"),
            "unexpected list error: {list_err}"
        );
        assert!(
            guard.check_write(&card_file).is_err(),
            "StateGuard::check_write must refuse files inside card-file-*"
        );
    }

    #[test]
    fn rollback_preserves_mounted_agent_attachment_root_inode_for_next_attachment() {
        let dir = TestTempDir::new("row2475-rollback-preserves-root");
        let chariox_home = dir.path().join("kernel-home");
        fs::create_dir_all(&chariox_home).expect("create chariox home");
        let _env = ScopedEnv::set(&[("CHARIOX_HOME", Some(&chariox_home))]);

        // Provider launch creates and bind-mounts the agent attachment root before any prompt runs.
        let root = ensure_inline_prompt_attachment_root("room-mounted", "agent-mounted")
            .expect("create mounted agent attachment root");
        #[cfg(unix)]
        let inode_before = {
            use std::os::unix::fs::MetadataExt;
            fs::metadata(&root).expect("root metadata before").ino()
        };

        let good = PromptAttachment::new(
            "chariox-cloud://artifact/good",
            "text/plain",
            Some("first.txt".to_string()),
        )
        .with_contents_base64("aGVsbG8=");
        let bad = PromptAttachment::new(
            "chariox-cloud://artifact/bad",
            "text/plain",
            Some("broken.txt".to_string()),
        )
        .with_contents_base64("!!!not-valid-base64!!!");

        assert!(
            materialize_inline_prompt_attachments_tracked(
                "room-mounted",
                "agent-mounted",
                vec![good.clone(), bad],
            )
            .is_err(),
            "second attachment decode failure must roll back the batch"
        );
        assert!(
            root.is_dir(),
            "rollback must preserve the mounted agent attachment root directory"
        );
        assert_eq!(
            fs::read_dir(&root).unwrap().count(),
            0,
            "rolled-back file must be deleted"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                fs::metadata(&root).expect("root metadata after").ino(),
                inode_before,
                "agent attachment root inode must remain unchanged across rollback"
            );
        }

        // Next valid submission must land in the exact same mounted directory inode.
        let tracked = materialize_inline_prompt_attachments_tracked(
            "room-mounted",
            "agent-mounted",
            vec![good],
        )
        .expect("subsequent valid attachment must succeed");
        assert_eq!(tracked.created_files.len(), 1);
        assert_eq!(tracked.created_files[0].parent(), Some(root.as_path()));
        assert_eq!(
            fs::read_to_string(&tracked.created_files[0]).expect("read follow-up attachment"),
            "hello"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                fs::metadata(&root).expect("root metadata final").ino(),
                inode_before,
                "follow-up attachment must use the same mounted directory inode"
            );
        }
    }

    #[test]
    fn attachment_lookup_rows_and_vm_steps_do_not_grow_with_history_size() {
        use rusqlite::Connection;
        use std::sync::atomic::AtomicUsize;

        let dir = TestTempDir::new("row3100-indexed-o1");
        let state_inline_root = dir.path().join("state").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let legacy_inline_root = dir.path().join("legacy").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let roots =
            ManagedAttachmentRoots::new(state_inline_root.clone(), legacy_inline_root, None);
        let target_dir = state_inline_root.join("room-target").join("agent-target");
        fs::create_dir_all(&target_dir).expect("create target dir");
        let target_file = target_dir.join("1-0-doc.txt");
        fs::write(&target_file, "important").expect("write target file");

        let seed_and_measure = |db_name: &str, filler_rows: usize| -> (usize, Vec<String>) {
            let db_path = dir.path().join(db_name);
            let history = OperationalHistoryStore::open(db_path.clone()).expect("open history");
            history.set_attachment_roots_for_tests(roots.clone());

            let entry = SessionHistoryEntry::user_prompt_with_attachments(
                "room-target",
                "att-1",
                "agent-target",
                "keep this file",
                &[PromptAttachment::new(
                    format!("file://{}", target_file.display()),
                    "text/plain",
                    Some("doc.txt".into()),
                )],
            );
            history
                .append(&HistoryEvent::transcript(
                    1,
                    &entry,
                    HistoryEventTurnContext::default(),
                ))
                .expect("append target entry");

            // Bulk-insert synthetic filler rows directly into history_events.
            let conn = Connection::open(&db_path).expect("open raw conn");
            {
                let tx = conn.unchecked_transaction().expect("tx");
                let mut stmt = tx
                    .prepare(
                        "INSERT INTO history_events (
                            event_id, sequence, timestamp_ms, kind, session_id, agent_id,
                            content, event_json
                         ) VALUES (?1, ?2, ?3, 'provider_output', 'room-filler', 'agent-filler', ?4, ?5)",
                    )
                    .expect("prepare filler");
                for i in 0..filler_rows {
                    let seq = (i + 10) as i64;
                    let json = format!(
                        "{{\"event_id\":\"f-{i}\",\"sequence\":{seq},\"kind\":\"provider_output\",\"content\":\"filler text {i}\"}}"
                    );
                    stmt.execute(rusqlite::params![
                        format!("f-{i}"),
                        seq,
                        1_700_000_000_000_i64 + seq,
                        format!("filler text {i}"),
                        json
                    ])
                    .expect("insert filler");
                }
                drop(stmt);
                tx.commit().expect("commit filler");
            }

            // Inspect EXPLAIN QUERY PLAN for the indexed reference lookup: must never SCAN history_events.
            let mut plans = Vec::new();
            {
                let mut plan_stmt = conn
                    .prepare(
                        "EXPLAIN QUERY PLAN
                         SELECT EXISTS(
                             SELECT 1 FROM managed_attachment_refs WHERE attachment_path = ?1 LIMIT 1
                         )",
                    )
                    .expect("prepare explain");
                let rows = plan_stmt
                    .query_map([target_file.to_str().unwrap()], |row| {
                        row.get::<_, String>(3)
                    })
                    .expect("query explain");
                for r in rows {
                    plans.push(r.expect("plan detail"));
                }
            }

            // Count exact SQLite VM opcodes executed by is_attachment_referenced.
            let steps = std::sync::Arc::new(AtomicUsize::new(0));
            let steps_cb = std::sync::Arc::clone(&steps);
            let _ = conn.progress_handler(
                1,
                Some(move || {
                    steps_cb.fetch_add(1, Ordering::Relaxed);
                    false
                }),
            );
            assert!(
                ref_index::is_attachment_referenced(&conn, &target_file).expect("check referenced"),
                "target file must be found in managed_attachment_refs"
            );
            let _ = conn.progress_handler(0, None::<fn() -> bool>);
            (steps.load(Ordering::Relaxed), plans)
        };

        let (steps_small, plans_small) = seed_and_measure("small.db", 50);
        let (steps_large, plans_large) = seed_and_measure("large.db", 2_500);
        for plans in [&plans_small, &plans_large] {
            assert!(
                plans.iter().all(|plan| !plan.contains("SCAN history_events")
                    && !plan.contains("SCAN managed_attachment_refs")),
                "attachment lookup must never scan history_events or managed_attachment_refs: {plans:?}"
            );
            assert!(
                plans
                    .iter()
                    .any(|plan| plan.contains("SEARCH managed_attachment_refs")),
                "attachment lookup must use managed_attachment_refs index: {plans:?}"
            );
        }
        assert!(
            steps_large <= steps_small + 10,
            "SQLite VM work must stay O(1) as history grows 50x: small={steps_small}, large={steps_large}"
        );
    }

    #[test]
    fn pending_attachment_delete_survives_crash_and_finishes_on_restart() {
        let dir = TestTempDir::new("row3100-crash-resume");
        let state_inline_root = dir.path().join("state").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let legacy_inline_root = dir.path().join("legacy").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let roots =
            ManagedAttachmentRoots::new(state_inline_root.clone(), legacy_inline_root, None);
        let room_dir = state_inline_root.join("room-crash").join("agent-crash");
        fs::create_dir_all(&room_dir).expect("create room dir");
        let file_path = room_dir.join("1-0-crash.txt");
        fs::write(&file_path, "delete me after restart").expect("write file");

        let db_path = dir.path().join("operational.db");
        {
            let history = OperationalHistoryStore::open(db_path.clone()).expect("open history");
            history.set_attachment_roots_for_tests(roots.clone());
            let entry = SessionHistoryEntry::user_prompt_with_attachments(
                "room-crash",
                "att-c",
                "agent-crash",
                "crash test",
                &[PromptAttachment::new(
                    format!("file://{}", file_path.display()),
                    "text/plain",
                    Some("crash.txt".into()),
                )],
            );
            history
                .append(&HistoryEvent::transcript(
                    1,
                    &entry,
                    HistoryEventTurnContext::default(),
                ))
                .expect("append");
            // Purge commits pending_managed_attachment_deletes BEFORE deleting rows.
            history
                .purge_session_history("room-crash", &["agent-crash".into()])
                .expect("purge");
            // Simulate immediate crash BEFORE background reaper runs: file still on disk.
            assert!(file_path.exists());
        }

        // Restart: reopen operational.db and verify pending delete survived and finishes cleanly.
        let reopened = OperationalHistoryStore::open(db_path).expect("reopen history");
        reopened.set_attachment_roots_for_tests(roots.clone());
        let pending = reopened
            .list_pending_managed_attachment_deletes(64)
            .expect("list pending after restart");
        let canonical = normalize_managed_attachment_path(file_path.to_str().unwrap(), &roots)
            .expect("normalize path");
        assert!(
            pending.iter().any(|entry| entry.path == canonical),
            "pending delete must survive crash/restart: {pending:?}"
        );
        assert!(
            !reopened
                .is_managed_attachment_referenced(&canonical)
                .expect("check ref"),
            "deleted room ref must be gone after purge"
        );
        let pending_set: BTreeSet<PathBuf> =
            pending.iter().map(|entry| entry.path.clone()).collect();
        let removed =
            remove_unreferenced_managed_attachment_files(&pending_set, &BTreeSet::new(), &roots)
                .expect("remove after restart");
        assert_eq!(removed, 1);
        reopened
            .clear_pending_managed_attachment_deletes(&pending)
            .expect("clear pending");
        assert!(
            !file_path.exists(),
            "file must be removed after restart reap"
        );
        assert!(reopened
            .list_pending_managed_attachment_deletes(64)
            .expect("list after clear")
            .is_empty());
    }

    #[test]
    fn preindex_backfill_runs_in_bounded_chunks_and_protects_old_files_until_complete() {
        use rusqlite::Connection;

        let dir = TestTempDir::new("row3100-preindex-backfill");
        let state_inline_root = dir.path().join("state").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let legacy_inline_root = dir.path().join("legacy").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let roots =
            ManagedAttachmentRoots::new(state_inline_root.clone(), legacy_inline_root, None);
        let shared_dir = state_inline_root.join("room-old-a").join("agent-old-a");
        fs::create_dir_all(&shared_dir).expect("create old dir");
        let shared_file = shared_dir.join("1-0-old-shared.txt");
        fs::write(&shared_file, "pre-index shared").expect("write old file");
        let canonical_shared =
            normalize_managed_attachment_path(shared_file.to_str().unwrap(), &roots)
                .expect("normalize shared");

        // Seed a pre-index operational.db (before managed_attachment_refs existed).
        let op_path = dir.path().join("operational.db");
        {
            let history = OperationalHistoryStore::open(op_path.clone()).expect("init schema");
            drop(history);
            let conn = Connection::open(&op_path).expect("raw open");
            // Simulate pre-index state: drop attachment meta/refs and insert 12 raw pre-index rows.
            conn.execute_batch(
                "DELETE FROM managed_attachment_refs;
                 DELETE FROM managed_attachment_index_meta;",
            )
            .expect("reset index meta");
            for i in 1..=12 {
                let (sid, aid, json) = if i == 3 {
                    (
                        "room-old-a",
                        "agent-old-a",
                        serde_json::json!({
                            "event_id": format!("old-{i}"),
                            "sequence": i,
                            "kind": "user_prompt",
                            "session_id": "room-old-a",
                            "agent_id": "agent-old-a",
                            "attachments": [{"url": format!("file://{}", shared_file.display()), "mime": "text/plain"}]
                        })
                        .to_string(),
                    )
                } else if i == 11 {
                    (
                        "room-old-b",
                        "agent-old-b",
                        serde_json::json!({
                            "event_id": format!("old-{i}"),
                            "sequence": i,
                            "kind": "user_prompt",
                            "session_id": "room-old-b",
                            "agent_id": "agent-old-b",
                            "attachments": [{"url": format!("file://{}", shared_file.display()), "mime": "text/plain"}]
                        })
                        .to_string(),
                    )
                } else {
                    (
                        "room-other",
                        "agent-other",
                        serde_json::json!({
                            "event_id": format!("old-{i}"),
                            "sequence": i,
                            "kind": "provider_output",
                            "session_id": "room-other",
                            "agent_id": "agent-other",
                            "content": format!("plain row {i}")
                        })
                        .to_string(),
                    )
                };
                conn.execute(
                    "INSERT INTO history_events (event_id, sequence, timestamp_ms, kind, session_id, agent_id, event_json)
                     VALUES (?1, ?2, ?3, 'user_prompt', ?4, ?5, ?6)",
                    rusqlite::params![format!("old-{i}"), i, 1_700_000_000_000_i64 + i, sid, aid, json],
                )
                .expect("insert pre-index row");
            }
        }

        // Open upgraded operational.db: backfill must start pending (never blocking startup).
        let history = OperationalHistoryStore::open(op_path).expect("open upgraded history");
        history.set_attachment_roots_for_tests(roots.clone());
        assert!(
            !history.is_managed_attachment_index_ready().unwrap(),
            "upgraded non-empty DB must start with backfill pending"
        );

        // Run chunked backfill with chunk_size = 5: must take multiple bounded chunks.
        let mut chunks = 0usize;
        let mut total_refs = 0usize;
        loop {
            let step = history
                .backfill_managed_attachment_refs_chunk(5)
                .expect("backfill chunk");
            chunks += 1;
            total_refs += step.refs_indexed;
            assert!(
                step.rows_scanned <= 5,
                "chunk must stay bounded at <= 5 rows"
            );
            if step.complete {
                break;
            }
            assert!(chunks < 20, "backfill should converge promptly");
        }
        assert!(
            chunks >= 3,
            "12 rows with chunk 5 must run in multiple chunks"
        );
        assert_eq!(
            total_refs, 2,
            "both room-old-a and room-old-b refs must be backfilled"
        );
        assert!(history.is_managed_attachment_index_ready().unwrap());
        assert!(history
            .is_managed_attachment_referenced(&canonical_shared)
            .unwrap());

        // Deleting room-old-a keeps shared_file referenced by room-old-b.
        history
            .purge_session_history("room-old-a", &["agent-old-a".into()])
            .expect("purge room-old-a");
        assert!(
            history
                .is_managed_attachment_referenced(&canonical_shared)
                .unwrap(),
            "room-old-b must still hold a reference to shared_file"
        );

        // Deleting room-old-b removes the last reference.
        history
            .purge_session_history("room-old-b", &["agent-old-b".into()])
            .expect("purge room-old-b");
        assert!(
            !history
                .is_managed_attachment_referenced(&canonical_shared)
                .unwrap(),
            "last reference gone must leave attachment unreferenced"
        );
    }

    #[test]
    fn new_attachment_index_schema_stays_compatible_with_v013_state_and_history() {
        use rusqlite::Connection;

        let dir = TestTempDir::new("row3100-v013-compat");
        let state_inline_root = dir.path().join("state").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let legacy_inline_root = dir.path().join("legacy").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let roots =
            ManagedAttachmentRoots::new(state_inline_root.clone(), legacy_inline_root, None);
        let room_dir = state_inline_root.join("room-v13").join("agent-v13");
        fs::create_dir_all(&room_dir).expect("create room dir");
        let file_path = room_dir.join("1-0-compat.txt");
        fs::write(&file_path, "compat").expect("write file");
        let canonical =
            normalize_managed_attachment_path(file_path.to_str().unwrap(), &roots).unwrap();

        let op_path = dir.path().join("operational.db");
        let state_path = dir.path().join("state.db");
        {
            let history = OperationalHistoryStore::open(op_path.clone()).expect("open history");
            history.set_attachment_roots_for_tests(roots.clone());
            let durable = DurableKernelStateStore::open(state_path.clone()).expect("open durable");
            durable.set_attachment_roots_for_tests(roots.clone());

            let entry = SessionHistoryEntry::user_prompt_with_attachments(
                "room-v13",
                "att-v13",
                "agent-v13",
                "compat prompt",
                &[PromptAttachment::new(
                    format!("file://{}", file_path.display()),
                    "text/plain",
                    Some("compat.txt".into()),
                )],
            );
            history
                .append(&HistoryEvent::transcript(
                    1,
                    &entry,
                    HistoryEventTurnContext::default(),
                ))
                .expect("append history");
            assert!(history
                .is_managed_attachment_referenced(&canonical)
                .unwrap());
        }

        // Simulate v0.1.3 opening both databases cleanly:
        // 1) state.db user_version MUST remain 1 (v0.1.3 rejects > 1).
        let state_conn = Connection::open(&state_path).expect("v0.1.3 open state.db");
        let user_version: i32 = state_conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read user_version");
        assert_eq!(
            user_version, 1,
            "state.db user_version must remain 1 for v0.1.3"
        );
        state_conn
            .execute(
                "INSERT INTO durable_state_events (event_id, kind, subject_id, timestamp_ms, payload_json)
                 VALUES ('v013-evt', 'session.updated', 'room-v13', 1700000000000, '{\"ok\":true}')",
                [],
            )
            .expect("v0.1.3 insert into durable_state_events must succeed");
        state_conn
            .execute(
                "DELETE FROM durable_state_events WHERE event_id = 'v013-evt'",
                [],
            )
            .expect("v0.1.3 delete from durable_state_events must succeed");

        // 2) operational.db allows v0.1.3 inserts & deletes, and standard SQLite AFTER DELETE
        //    triggers clean up managed_attachment_refs without custom functions.
        let op_conn = Connection::open(&op_path).expect("v0.1.3 open operational.db");
        op_conn
            .execute(
                "INSERT INTO history_events (event_id, sequence, timestamp_ms, kind, session_id, agent_id, event_json)
                 VALUES ('v013-op-evt', 99, 1700000000099, 'provider_output', 'room-v13', 'agent-v13', '{\"ok\":true}')",
                [],
            )
            .expect("v0.1.3 insert into history_events must succeed");
        op_conn
            .execute(
                "DELETE FROM history_events WHERE session_id = 'room-v13'",
                [],
            )
            .expect("v0.1.3 delete from history_events must succeed");
        assert!(
            !ref_index::is_attachment_referenced(&op_conn, &canonical).unwrap(),
            "standard AFTER DELETE trigger must remove managed_attachment_refs even on v0.1.3 delete"
        );
    }

    #[test]
    fn backfill_concurrent_delete_and_snapshot_scrub_do_not_leave_phantom_refs() {
        use rusqlite::Connection;
        use std::sync::Arc;
        use std::time::Duration;

        let dir = TestTempDir::new("row3100-backfill-race");
        let state_inline_root = dir.path().join("state").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let legacy_inline_root = dir.path().join("legacy").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let roots =
            ManagedAttachmentRoots::new(state_inline_root.clone(), legacy_inline_root, None);
        let race_dir = state_inline_root.join("room-race").join("agent-race");
        let keep_dir = state_inline_root.join("room-keep").join("agent-keep");
        fs::create_dir_all(&race_dir).expect("create race dir");
        fs::create_dir_all(&keep_dir).expect("create keep dir");
        let race_file = race_dir.join("1-0-race.txt");
        let keep_file = keep_dir.join("2-0-keep.txt");
        fs::write(&race_file, "race").expect("write race");
        fs::write(&keep_file, "keep").expect("write keep");
        let canonical_race =
            normalize_managed_attachment_path(race_file.to_str().unwrap(), &roots).unwrap();
        let canonical_keep =
            normalize_managed_attachment_path(keep_file.to_str().unwrap(), &roots).unwrap();

        // Part A: OperationalHistoryStore backfill vs concurrent Room delete.
        let op_path = dir.path().join("operational.db");
        {
            let history = OperationalHistoryStore::open(op_path.clone()).expect("init op schema");
            drop(history);
            let conn = Connection::open(&op_path).expect("raw op");
            conn.execute_batch(
                "DELETE FROM managed_attachment_refs;
                 DELETE FROM managed_attachment_index_meta;",
            )
            .expect("reset op meta");
            let race_json = serde_json::json!({
                "event_id": "evt-race",
                "sequence": 1,
                "kind": "user_prompt",
                "session_id": "room-race",
                "agent_id": "agent-race",
                "attachments": [{"url": format!("file://{}", race_file.display()), "mime": "text/plain"}]
            })
            .to_string();
            conn.execute(
                "INSERT INTO history_events (event_id, sequence, timestamp_ms, kind, session_id, agent_id, event_json)
                 VALUES ('evt-race', 1, 1700000000001, 'user_prompt', 'room-race', 'agent-race', ?1)",
                [race_json],
            )
            .expect("insert pre-index op row");
        }
        let history = Arc::new(OperationalHistoryStore::open(op_path.clone()).expect("open op"));
        history.set_attachment_roots_for_tests(roots.clone());
        assert!(!history.is_managed_attachment_index_ready().unwrap());

        // Hold BEGIN IMMEDIATE so backfill reads evt-race on its read connection, then blocks
        // before committing until after evt-race has been deleted.
        let raw_op = Connection::open(&op_path).expect("raw op lock");
        raw_op
            .busy_timeout(Duration::from_secs(5))
            .expect("busy timeout");
        raw_op
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("begin immediate op");
        let history_bg = Arc::clone(&history);
        let op_handle =
            std::thread::spawn(move || history_bg.backfill_managed_attachment_refs_chunk(5));
        std::thread::sleep(Duration::from_millis(60));
        raw_op
            .execute(
                "DELETE FROM history_events WHERE session_id = 'room-race'",
                [],
            )
            .expect("delete room-race mid-backfill");
        raw_op.execute_batch("COMMIT;").expect("commit op delete");
        op_handle
            .join()
            .expect("join op backfill")
            .expect("op backfill ok");
        assert!(
            !history
                .is_managed_attachment_referenced(&canonical_race)
                .unwrap(),
            "operational backfill must not insert phantom ref for a row deleted mid-chunk"
        );

        // Part B: DurableKernelStateStore backfill vs concurrent event delete and snapshot scrub.
        let state_path = dir.path().join("state.db");
        {
            let durable = DurableKernelStateStore::open(state_path.clone()).expect("init state");
            drop(durable);
            let conn = Connection::open(&state_path).expect("raw state");
            conn.execute_batch(
                "DELETE FROM managed_attachment_refs;
                 DELETE FROM managed_attachment_index_meta;",
            )
            .expect("reset state meta");
            let evt_json = serde_json::json!({
                "session_id": "room-race",
                "agent_id": "agent-race",
                "url": format!("file://{}", race_file.display()),
            })
            .to_string();
            conn.execute(
                "INSERT INTO durable_state_events (event_id, kind, subject_id, timestamp_ms, payload_json)
                 VALUES ('durable-race', 'prompt.submitted', 'room-race', 1700000000001, ?1)",
                [evt_json],
            )
            .expect("insert pre-index durable event");
            let snap_json = serde_json::json!({
                "sessions": [
                    {"id": "room-race", "url": format!("file://{}", race_file.display())},
                    {"id": "room-keep", "url": format!("file://{}", keep_file.display())}
                ]
            })
            .to_string();
            conn.execute(
                "INSERT INTO durable_state_snapshots (snapshot_id, sequence, timestamp_ms, payload_json)
                 VALUES (1, 1, 1700000000001, ?1)",
                [snap_json],
            )
            .expect("insert pre-index snapshot");
        }
        let durable =
            Arc::new(DurableKernelStateStore::open(state_path.clone()).expect("open state"));
        durable.set_attachment_roots_for_tests(roots.clone());
        assert!(!durable.is_managed_attachment_index_ready().unwrap());

        // Stage 0 (durable_state_events): delete durable-race between read and commit.
        let raw_state = Connection::open(&state_path).expect("raw state lock");
        raw_state
            .busy_timeout(Duration::from_secs(5))
            .expect("busy timeout");
        raw_state
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("begin immediate stage 0");
        let durable_bg = Arc::clone(&durable);
        let st0 = std::thread::spawn(move || durable_bg.backfill_managed_attachment_refs_chunk(5));
        std::thread::sleep(Duration::from_millis(60));
        raw_state
            .execute(
                "DELETE FROM durable_state_events WHERE event_id = 'durable-race'",
                [],
            )
            .expect("delete durable-race mid-backfill");
        raw_state.execute_batch("COMMIT;").expect("commit stage 0");
        st0.join().expect("join stage 0").expect("stage 0 ok");

        // Advance Stages 1 & 2 (empty checkpoint tables) to reach Stage 3 (snapshots).
        durable
            .backfill_managed_attachment_refs_chunk(5)
            .expect("stage 1");
        durable
            .backfill_managed_attachment_refs_chunk(5)
            .expect("stage 2");

        // Stage 3 (durable_state_snapshots): scrub room-race from snapshot between read and commit.
        raw_state
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("begin immediate stage 3");
        let durable_bg2 = Arc::clone(&durable);
        let st3 = std::thread::spawn(move || durable_bg2.backfill_managed_attachment_refs_chunk(5));
        std::thread::sleep(Duration::from_millis(60));
        let scrubbed_snap = serde_json::json!({
            "sessions": [
                {"id": "room-keep", "url": format!("file://{}", keep_file.display())}
            ]
        })
        .to_string();
        raw_state
            .execute(
                "UPDATE durable_state_snapshots SET payload_json = ?1 WHERE snapshot_id = 1",
                [scrubbed_snap],
            )
            .expect("scrub snapshot mid-backfill");
        raw_state.execute_batch("COMMIT;").expect("commit stage 3");
        st3.join().expect("join stage 3").expect("stage 3 ok");

        assert!(
            !durable
                .is_managed_attachment_referenced(&canonical_race)
                .unwrap(),
            "durable backfill must not insert phantom ref for deleted event or scrubbed snapshot"
        );
        assert!(
            durable
                .is_managed_attachment_referenced(&canonical_keep)
                .unwrap(),
            "surviving room-keep ref in scrubbed snapshot must still be indexed"
        );
    }

    #[test]
    fn pending_delete_aba_race_does_not_leak_shared_attachment_when_second_room_deletes_mid_reap() {
        let dir = TestTempDir::new("row3100-pending-aba");
        let state_inline_root = dir.path().join("state").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let legacy_inline_root = dir.path().join("legacy").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let roots =
            ManagedAttachmentRoots::new(state_inline_root.clone(), legacy_inline_root, None);
        let shared_dir = state_inline_root.join("room-a").join("agent-a");
        fs::create_dir_all(&shared_dir).expect("create shared dir");
        let shared_file = shared_dir.join("1-0-shared.txt");
        fs::write(&shared_file, "shared aba").expect("write shared");
        let canonical =
            normalize_managed_attachment_path(shared_file.to_str().unwrap(), &roots).unwrap();

        let history =
            OperationalHistoryStore::open(dir.path().join("operational.db")).expect("open history");
        history.set_attachment_roots_for_tests(roots.clone());
        let att = PromptAttachment::new(
            format!("file://{}", shared_file.display()),
            "text/plain",
            Some("shared.txt".into()),
        );
        let entry_a = SessionHistoryEntry::user_prompt_with_attachments(
            "room-a",
            "att-a",
            "agent-a",
            "prompt a",
            std::slice::from_ref(&att),
        );
        let entry_b = SessionHistoryEntry::user_prompt_with_attachments(
            "room-b",
            "att-b",
            "agent-b",
            "prompt b",
            &[att],
        );
        history
            .append(&HistoryEvent::transcript(
                1,
                &entry_a,
                HistoryEventTurnContext::default(),
            ))
            .expect("append a");
        history
            .append(&HistoryEvent::transcript(
                2,
                &entry_b,
                HistoryEventTurnContext::default(),
            ))
            .expect("append b");

        // 1. Room A deletes -> enqueues shared_file.
        history
            .purge_session_history("room-a", &["agent-a".into()])
            .expect("purge room-a");
        let snap_after_a = history
            .list_pending_managed_attachment_deletes(64)
            .expect("list after room-a");
        assert_eq!(snap_after_a.len(), 1);
        assert!(
            history
                .is_managed_attachment_referenced(&canonical)
                .unwrap(),
            "Room B still holds reference"
        );

        // 2. Mid-reap (before reaper clears snap_after_a), Room B also deletes!
        history
            .purge_session_history("room-b", &["agent-b".into()])
            .expect("purge room-b");
        assert!(
            !history
                .is_managed_attachment_referenced(&canonical)
                .unwrap(),
            "no room references shared_file now"
        );

        // 3. Reaper attempts to clear the stale snapshot from step 1.
        history
            .clear_pending_managed_attachment_deletes(&snap_after_a)
            .expect("clear stale snapshot");

        // Room B's newer pending delete must NOT have been wiped!
        let remaining = history
            .list_pending_managed_attachment_deletes(64)
            .expect("list remaining");
        assert!(
            !remaining.is_empty(),
            "stale clear must not wipe Room B's newer pending delete (ABA leak)"
        );
        // Clearing with the fresh snapshot succeeds.
        history
            .clear_pending_managed_attachment_deletes(&remaining)
            .expect("clear fresh snapshot");
        assert!(history
            .list_pending_managed_attachment_deletes(64)
            .expect("list after fresh clear")
            .is_empty());
    }

    #[test]
    fn replace_transcript_by_merge_key_updates_managed_attachment_refs() {
        let dir = TestTempDir::new("row3100-replace-merge-key");
        let state_inline_root = dir.path().join("state").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let legacy_inline_root = dir.path().join("legacy").join(INLINE_PROMPT_ATTACHMENT_DIR);
        let roots =
            ManagedAttachmentRoots::new(state_inline_root.clone(), legacy_inline_root, None);
        let room_dir = state_inline_root.join("room-mk").join("agent-mk");
        fs::create_dir_all(&room_dir).expect("create room dir");
        let file_a = room_dir.join("1-0-old.txt");
        let file_b = room_dir.join("2-0-new.txt");
        fs::write(&file_a, "old").expect("write old");
        fs::write(&file_b, "new").expect("write new");
        let canonical_a =
            normalize_managed_attachment_path(file_a.to_str().unwrap(), &roots).unwrap();
        let canonical_b =
            normalize_managed_attachment_path(file_b.to_str().unwrap(), &roots).unwrap();

        let history =
            OperationalHistoryStore::open(dir.path().join("operational.db")).expect("open history");
        history.set_attachment_roots_for_tests(roots.clone());

        let entry_old = SessionHistoryEntry::user_prompt_with_attachments(
            "room-mk",
            "att-mk",
            "agent-mk",
            "before replace",
            &[PromptAttachment::new(
                format!("file://{}", file_a.display()),
                "text/plain",
                Some("old.txt".into()),
            )],
        );
        let mut initial =
            HistoryEvent::transcript(1, &entry_old, HistoryEventTurnContext::default());
        initial.metadata.insert(
            "merge_key".to_string(),
            serde_json::Value::String("mk-1".to_string()),
        );
        history.append(&initial).expect("append initial");
        assert!(history
            .is_managed_attachment_referenced(&canonical_a)
            .unwrap());
        assert!(!history
            .is_managed_attachment_referenced(&canonical_b)
            .unwrap());

        let entry_new = SessionHistoryEntry::user_prompt_with_attachments(
            "room-mk",
            "att-mk",
            "agent-mk",
            "after replace",
            &[PromptAttachment::new(
                format!("file://{}", file_b.display()),
                "text/plain",
                Some("new.txt".into()),
            )],
        );
        let replaced = history
            .replace_transcript_by_merge_key(
                "room-mk",
                Some("agent-mk"),
                "mk-1",
                &entry_new,
                HistoryEventTurnContext::default(),
            )
            .expect("replace by merge_key");
        assert!(replaced.is_some(), "expected matching row to be replaced");
        assert!(
            !history
                .is_managed_attachment_referenced(&canonical_a)
                .unwrap(),
            "old attachment ref must be removed after replace_transcript_by_merge_key"
        );
        assert!(
            history
                .is_managed_attachment_referenced(&canonical_b)
                .unwrap(),
            "new attachment ref must be indexed after replace_transcript_by_merge_key"
        );
    }
}
