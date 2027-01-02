// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Pure leaf helper functions shared across the `chariox-kernel-base` / `chariox-kernel` boundary.
//! Original upper modules re-export these so existing paths stay unchanged.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hmac::{Hmac, Mac as _};
use serde_json::json;
use sha2::Sha256;

use crate::boundary_constants::{ROOM_TOOL_REFUSED_CODE, ROOM_TOOL_RETRY_CODE};
use crate::config::{CredentialVaultUnlockPolicy, DaemonConfig, UserCredentialVaultConfig};
use crate::error::DaemonError;
use crate::extension::{
    ExtensionAuthority, ExtensionDefinitionOrigin, ExtensionExecutionLocation, ExtensionKind,
    RemoteExtensionTool,
};
use crate::local::{GetProviderCatalogRequest, PersonInboxNoticeAction};
use crate::provider::{ProviderRunState, RuntimeProviderRun};
use crate::runtime::projection::{AgentRuntimeActivity, RemoteRelayInventoryProjectionStore};
use crate::runtime::workspace_git_common::resolve_repo_root;
use crate::secret::VaultUnlockLease;
use crate::session::{
    bounded_display_text, unix_epoch_ms, NativeInteractionOrigin, RuntimeInteraction,
    RuntimeInteractionChoice, RuntimeInteractionCustomChoice, RuntimeInteractionKind,
    RuntimeInteractionLevel, RuntimeSession,
};
use crate::terminal::TerminalOutputKind;
use crate::transport::runtime_tools::RuntimeToolSpec;

// --- runtime::room_tool_admission ---

pub fn is_room_tool_public_code(code: &str) -> bool {
    code == ROOM_TOOL_REFUSED_CODE || code == ROOM_TOOL_RETRY_CODE
}

// --- runtime::state::runtime_interaction_owned_state::card_registry ---

const ANTIGRAVITY_PERMISSION_ARGS_MAX_CHARS: usize = 600;
const ANTIGRAVITY_QUESTION_CUSTOM_CHOICE_ID: &str = "other";
const ANTIGRAVITY_QUESTION_CUSTOM_ANSWER_MAX_CHARS: usize = 4000;
static ANTIGRAVITY_QUESTION_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn antigravity_native_permission_card(
    agent_id: &str,
    provider_title: Option<&str>,
    tool_name: &str,
    args_summary: &str,
    choices: Vec<RuntimeInteractionChoice>,
    origin: Option<NativeInteractionOrigin>,
) -> RuntimeInteraction {
    let title = provider_title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "Antigravity permission required".to_string());
    let message = if args_summary.trim().is_empty() {
        format!("Antigravity wants to run `{tool_name}`.")
    } else {
        let truncated =
            bounded_display_text(args_summary, ANTIGRAVITY_PERMISSION_ARGS_MAX_CHARS, true);
        format!("Antigravity wants to run `{tool_name}`:\n{truncated}")
    };
    RuntimeInteraction::new(
        format!("antigravity-permission-{}", unix_epoch_ms()),
        agent_id,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Warning,
        Some(title),
        message,
        choices,
        None,
        None,
        None,
    )
    .with_native_origin(origin)
}

pub fn antigravity_native_question_card(
    agent_id: &str,
    provider_title: Option<&str>,
    choices: Vec<RuntimeInteractionChoice>,
    origin: Option<NativeInteractionOrigin>,
) -> RuntimeInteraction {
    let title = provider_title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "Antigravity question".to_string());
    let message = provider_title
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "Choose an option to continue.".to_string());
    let seq = ANTIGRAVITY_QUESTION_SEQ.fetch_add(1, Ordering::Relaxed);
    RuntimeInteraction::new(
        format!("antigravity-question-{}-{seq}", unix_epoch_ms()),
        agent_id,
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        Some(title),
        message,
        choices,
        Some(RuntimeInteractionCustomChoice::new(
            ANTIGRAVITY_QUESTION_CUSTOM_CHOICE_ID,
            "Other",
            None,
            Some(1),
            Some(ANTIGRAVITY_QUESTION_CUSTOM_ANSWER_MAX_CHARS),
        )),
        None,
        None,
    )
    .with_card_type("Question")
    .with_native_origin(origin)
}

// --- runtime::state::provider_mcp_continuation_runtime & kernel_browser_runtime ---

pub const SUDO_TOOL: &str = "chariox_kernel_request";

pub fn arms_catalog_reload(tool: &str, provider: &str) -> bool {
    if tool == SUDO_TOOL {
        return false;
    }
    if tool == "chariox.events.cancel_wait" || tool == "chariox.agents.hide_sub_agents" {
        return !crate::provider::provider_descriptor_for_launch_id(provider).is_some_and(
            |descriptor| {
                descriptor
                    .capabilities
                    .refreshes_mcp_catalog_by_notification
            },
        );
    }
    true
}

pub const BROWSER_TOOL: &str = "chariox.kernel_browser";
pub const BROWSER_PASTE_TOOL: &str = "chariox.kernel_browser_paste_secret";
pub const VAULT_CAPTURE_TOOL: &str = "chariox.vault.capture_browser";
pub const VAULT_FILL_TOOL: &str = "chariox.vault.fill_field";
pub const HANDOFF_TOOL: &str = "chariox.handoff.request";
pub const COMPUTER_TOOL: &str = "chariox.kernel_computer";

pub fn listed_once_loaded(name: &str) -> bool {
    [
        BROWSER_TOOL,
        BROWSER_PASTE_TOOL,
        VAULT_CAPTURE_TOOL,
        VAULT_FILL_TOOL,
        HANDOFF_TOOL,
        COMPUTER_TOOL,
    ]
    .contains(&name)
}

// --- runtime::state::vault_unlock_request ---

pub fn owner_client_lease(config: &UserCredentialVaultConfig) -> VaultUnlockLease {
    match config.unlock_policy {
        CredentialVaultUnlockPolicy::Always => VaultUnlockLease::SingleUse,
        CredentialVaultUnlockPolicy::KernelInit => VaultUnlockLease::KernelShutdown,
        CredentialVaultUnlockPolicy::Ttl => VaultUnlockLease::TtlMinutes(
            config
                .default_ttl_minutes
                .min(config.max_ttl_minutes)
                .max(1),
        ),
    }
}

// --- runtime::agent_tree_projection & session_projection_refresh ---

pub fn sees_tree_agent(
    session: &RuntimeSession,
    member: &str,
    is_viewers: &dyn Fn(&str) -> bool,
    owner: &str,
    room_id: &str,
) -> bool {
    is_viewers(owner)
        || (room_id == session.id() && session.can_view_tree_agent_owned_by(member, owner))
}

pub fn redact_agent_activity_for_session(
    mut agent_activity: BTreeMap<String, AgentRuntimeActivity>,
    session: &RuntimeSession,
    member: &str,
) -> BTreeMap<String, AgentRuntimeActivity> {
    agent_activity.retain(|agent_id, _| {
        session
            .agents()
            .iter()
            .any(|agent| agent.id() == agent_id.as_str() && agent.visible_in_freeform())
    });
    let is_viewers = |owner: &str| owner == member;
    for activity in agent_activity.values_mut() {
        activity.liveness.hide_children(|child| {
            sees_tree_agent(
                session,
                member,
                &is_viewers,
                &child.owner_user_id,
                &child.room_id,
            )
        });
    }
    agent_activity
}

// --- runtime::workspace_repo_files::image ---

#[derive(Debug, PartialEq, Eq)]
pub enum WorkspacePicture {
    Picture {
        media_type: &'static str,
        bytes: Vec<u8>,
    },
    TooLarge,
}

pub fn workspace_file_error(error: impl std::fmt::Display) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "workspace files",
        message: error.to_string(),
    }
}

pub fn workspace_file_root(path: &str) -> Result<(PathBuf, bool), DaemonError> {
    let root = std::fs::canonicalize(path).map_err(workspace_file_error)?;
    if !root.is_dir() {
        return Err(workspace_file_error("workspace root is not a directory"));
    }
    for ancestor in root.ancestors() {
        match std::fs::symlink_metadata(ancestor.join(".git")) {
            Ok(_) => return resolve_repo_root(path).map(|root| (root, true)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(workspace_file_error(error)),
        }
    }
    Ok((root, false))
}

pub fn read_workspace_picture(
    workspace: &Path,
    path: &Path,
    max_bytes: usize,
) -> Option<WorkspacePicture> {
    let (root, _) = workspace_file_root(workspace.to_str()?).ok()?;
    let root = std::fs::canonicalize(root).ok()?;
    let file = std::fs::canonicalize(workspace.join(path)).ok()?;
    if !file.starts_with(&root) || !file.is_file() {
        return None;
    }
    let mut file = std::fs::File::open(file).ok()?;
    let size = file.metadata().ok()?.len();
    let mut header = Vec::new();
    file.by_ref().take(12).read_to_end(&mut header).ok()?;
    let media_type = picture_media_type(&header)?;
    if size > max_bytes as u64 {
        return Some(WorkspacePicture::TooLarge);
    }
    let mut bytes = header;
    file.take(max_bytes as u64 + 1 - bytes.len() as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > max_bytes {
        return Some(WorkspacePicture::TooLarge);
    }
    Some(WorkspacePicture::Picture { media_type, bytes })
}

fn picture_media_type(header: &[u8]) -> Option<&'static str> {
    if header.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if header.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if header.len() >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

// --- runtime::agent_actor::prompt_attachment_materialization ---

pub mod prompt_attachment_materialization {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use base64::Engine as _;

    use crate::error::DaemonError;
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

    pub fn validate_inline_prompt_attachments(
        attachments: &[PromptAttachment],
    ) -> Result<(), String> {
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

    pub fn materialize_inline_prompt_attachments(
        session_id: &str,
        agent_id: &str,
        attachments: Vec<PromptAttachment>,
    ) -> Result<Vec<PromptAttachment>, DaemonError> {
        let upload_cache_root = crate::provider::prompt_attachments::prompt_upload_cache_root();
        materialize_prompt_attachments_with_upload_cache_root(
            session_id,
            agent_id,
            attachments,
            upload_cache_root.as_deref(),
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
        let upload_cache_root = crate::provider::prompt_attachments::prompt_upload_cache_root();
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
                materialized.push(write_materialized_inline_attachment(
                    session_id,
                    agent_id,
                    index,
                    &attachment,
                    &bytes,
                )?);
            } else if let Some(cache_root) = upload_cache_root.as_deref() {
                match stage_uploaded_prompt_attachment_from_root(
                    session_id,
                    agent_id,
                    index,
                    &attachment,
                    cache_root,
                ) {
                    Ok(Some(staged)) => materialized.push(staged),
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
        Ok((materialized, unreadable_notes))
    }

    pub fn materialize_prompt_attachments_with_upload_cache_root(
        session_id: &str,
        agent_id: &str,
        attachments: Vec<PromptAttachment>,
        upload_cache_root: Option<&Path>,
    ) -> Result<Vec<PromptAttachment>, DaemonError> {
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
        prepared
            .into_iter()
            .map(|(index, attachment, decoded)| {
                if crate::prompt_notes::is_note(&attachment) {
                    return Ok(attachment);
                }
                if let Some(bytes) = decoded {
                    return write_materialized_inline_attachment(
                        session_id,
                        agent_id,
                        index,
                        &attachment,
                        &bytes,
                    );
                }
                if let Some(cache_root) = upload_cache_root {
                    if let Some(staged) = stage_uploaded_prompt_attachment_from_root(
                        session_id,
                        agent_id,
                        index,
                        &attachment,
                        cache_root,
                    )? {
                        return Ok(staged);
                    }
                }
                Ok(attachment)
            })
            .collect()
    }

    fn unwritable_attachment_dir_error(error: std::io::Error) -> DaemonError {
        DaemonError::LocalTransport {
            operation: "create inline prompt attachment directory",
            message: format!(
                "Could not store your attached file in the durable attachment folder ({error}); your message was not sent."
            ),
        }
    }

    fn write_materialized_inline_attachment(
        session_id: &str,
        agent_id: &str,
        index: usize,
        attachment: &PromptAttachment,
        bytes: &[u8],
    ) -> Result<PromptAttachment, DaemonError> {
        let display_filename = attachment
            .filename()
            .and_then(preserved_attachment_filename)
            .unwrap_or_else(|| format!("attachment-{index}"));
        let disk_filename = sanitize_attachment_filename(&display_filename);
        let root = ensure_inline_prompt_attachment_root(session_id, agent_id)
            .map_err(unwritable_attachment_dir_error)?;
        let seq = NEXT_STAGED_ATTACHMENT_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(
            "{}-{}-{}",
            crate::session::unix_epoch_ms(),
            seq,
            disk_filename
        ));
        fs::write(&path, bytes).map_err(|error| DaemonError::LocalTransport {
            operation: "write inline prompt attachment",
            message: format!(
                "Could not write your attached file in the durable attachment folder ({error}); your message was not sent."
            ),
        })?;
        Ok(PromptAttachment::new(
            format!("file://{}", path.display()),
            attachment.mime().to_string(),
            Some(display_filename),
        ))
    }

    fn stage_uploaded_prompt_attachment_from_root(
        session_id: &str,
        agent_id: &str,
        index: usize,
        attachment: &PromptAttachment,
        upload_cache_root: &Path,
    ) -> Result<Option<PromptAttachment>, DaemonError> {
        let Some(local_path) =
            crate::provider::prompt_attachments::resolve_local_attachment_path(attachment.url())
        else {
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
        let root = ensure_inline_prompt_attachment_root(session_id, agent_id)
            .map_err(unwritable_attachment_dir_error)?;
        let seq = NEXT_STAGED_ATTACHMENT_SEQ.fetch_add(1, Ordering::Relaxed);
        let dest = root.join(format!(
            "{}-{}-{}",
            crate::session::unix_epoch_ms(),
            seq,
            disk_filename
        ));
        if fs::hard_link(&canonical_source, &dest).is_err() {
            fs::copy(&canonical_source, &dest).map_err(|error| DaemonError::LocalTransport {
                operation: "stage uploaded prompt attachment",
                message: format!(
                    "Could not copy your attached file into the durable attachment folder ({error}); your message was not sent."
                ),
            })?;
        }
        Ok(Some(PromptAttachment::new(
            format!("file://{}", dest.display()),
            attachment.mime().to_string(),
            Some(display_filename),
        )))
    }

    /// Durable parent folder for materialized prompt attachments, directly inside the kernel home.
    pub fn inline_prompt_attachment_base() -> PathBuf {
        crate::config::default_config_dir().join(INLINE_PROMPT_ATTACHMENT_DIR)
    }

    pub fn inline_prompt_attachment_root(session_id: &str, agent_id: &str) -> PathBuf {
        inline_prompt_attachment_base()
            .join(sanitize_path_component(session_id))
            .join(sanitize_path_component(agent_id))
    }

    pub fn ensure_inline_prompt_attachment_root(
        session_id: &str,
        agent_id: &str,
    ) -> std::io::Result<PathBuf> {
        let base = inline_prompt_attachment_base();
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
}

// --- transport::relay_client helpers ---

pub fn paired_cloud_origin(api_url: &str) -> Option<String> {
    let url = url::Url::parse(api_url).ok()?;
    let loopback = matches!(
        url.host(),
        Some(url::Host::Ipv4(ip)) if ip.is_loopback()
    ) || url.host_str() == Some("localhost");
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return None;
    }
    let origin = url.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

pub fn peer_reply_unreadable(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport {
            operation: "decode relay peer response" | "decode temporary relay peer response",
            ..
        }
    )
}

pub fn retain_remembered_machines(
    host_machine_id: &str,
    projection: &RemoteRelayInventoryProjectionStore,
) -> Result<(), DaemonError> {
    DaemonConfig::update_machine_registry(|registry| {
        projection.retain_remembered(crate::runtime::machine_presence::reconcile(
            registry,
            Vec::new(),
            &projection.online_machine_ids(),
            host_machine_id,
            unix_epoch_ms(),
        ));
    })
}

pub fn retire_cloud_directory_machines(
    host_machine_id: &str,
    projection: &RemoteRelayInventoryProjectionStore,
) -> Result<u64, DaemonError> {
    let mut generation = 0;
    DaemonConfig::update_machine_registry(|registry| {
        generation =
            projection.retire_cloud_directory(crate::runtime::machine_presence::reconcile(
                registry,
                Vec::new(),
                &projection.online_machine_ids(),
                host_machine_id,
                unix_epoch_ms(),
            ));
    })?;
    Ok(generation)
}

// --- runtime_transport local auth & agent_cli token ---

pub static KERNEL_LOCAL_AUTH_TOKEN: OnceLock<Option<Arc<str>>> = OnceLock::new();

pub fn configured_kernel_local_auth_token() -> Option<Arc<str>> {
    KERNEL_LOCAL_AUTH_TOKEN.get().cloned().flatten()
}

const AGENT_CLI_PREFIX: &str = "chx_act_";
const AGENT_CLI_LABEL: &[u8] = b"chariox-agent-cli-v1\0";

pub fn agent_cli_authenticator(run: &RuntimeProviderRun) -> Option<Hmac<Sha256>> {
    if run.state() == ProviderRunState::Ended {
        return None;
    }
    run.runtime_mcp_server_url()?;
    let agent = run.agent_instance_id()?;
    let key = run.runtime_mcp_auth_token()?;
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).ok()?;
    for component in [
        AGENT_CLI_LABEL,
        run.id().as_bytes(),
        b"\0",
        agent.as_bytes(),
    ] {
        mac.update(component);
    }
    Some(mac)
}

pub fn agent_cli_token_for_run(run: &RuntimeProviderRun) -> Option<String> {
    let signature = URL_SAFE_NO_PAD.encode(agent_cli_authenticator(run)?.finalize().into_bytes());
    Some(format!("{AGENT_CLI_PREFIX}{}.{signature}", run.id()))
}

// --- runtime::state::tool_dispatch::app::view_agent ---

pub const APP_VIEW_CATALOG_TOOL: &str = "chariox.app_view_catalog";
const APP_VIEW_INVOKE_TOOL: &str = "chariox.app_view_invoke";
const APP_VIEW_STATE_TOOL: &str = "chariox.app_view_state";
const APP_VIEW_CHANGES_TOOL: &str = "chariox.app_view_changes";
const APP_VIEW_BATCH_TOOL: &str = "chariox.app_view_batch";
const APP_VIEW_CHANGES_MAX_WAIT_MS: u64 = 10_000;
const APP_VIEW_MAX_BATCH_STEPS: usize = 32;
const APP_VIEW_REMOTE_NAME: &str = "chariox.app_views";

pub fn app_view_specs() -> Vec<RuntimeToolSpec> {
    let view = json!({"type": "string", "description": "A view id from chariox.app_view_catalog"});
    let input =
        json!({"type": "object", "description": "The action's input, as its inputSchema declares"});
    vec![
        RuntimeToolSpec {
            name: APP_VIEW_CATALOG_TOOL.into(),
            description: "List granted backend-served Apps in this Room: each view's declared actions (name, description, input schema), what they do, the person's switch for them, and the current state. Run actions with chariox.app_view_invoke.".into(),
            input_schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: APP_VIEW_INVOKE_TOOL.into(),
            description: "Run one declared action in a granted App view, as you. The person decides per group of actions: allowed ones run at once, others wait for the person's yes on a card, which nobody else can give (/sudo covers it), and an action they turned off is refused. Read the changed state with chariox.app_view_state.".into(),
            input_schema: json!({"type": "object", "properties": {"view": view, "action": {"type": "string"}, "input": input}, "required": ["view", "action"], "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: APP_VIEW_STATE_TOOL.into(),
            description: "Read a granted App view's current state snapshot.".into(),
            input_schema: json!({"type": "object", "properties": {"view": view}, "required": ["view"], "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: APP_VIEW_CHANGES_TOOL.into(),
            description: "Read the changes a granted App view announced after `since` (0 for all buffered). With wait_ms, wait for the first one. `dropped: true` means some were lost: read the state again.".into(),
            input_schema: json!({"type": "object", "properties": {"view": view, "since": {"type": "integer", "minimum": 0},
                "wait_ms": {"type": "integer", "minimum": 0, "maximum": APP_VIEW_CHANGES_MAX_WAIT_MS}}, "required": ["view"], "additionalProperties": false}),
        },
        RuntimeToolSpec {
            name: APP_VIEW_BATCH_TOOL.into(),
            description: format!("Run several declared actions in order in one view. Every step is checked before the first runs. It stops at the first error and at the first action the person has to be asked about, which it does not run (run that one with chariox.app_view_invoke); it reports the steps that completed. Nothing is rolled back. At most {APP_VIEW_MAX_BATCH_STEPS} steps."),
            input_schema: json!({"type": "object", "properties": {"view": view, "steps": {"type": "array", "maxItems": APP_VIEW_MAX_BATCH_STEPS,
                "items": {"type": "object", "properties": {"action": {"type": "string"}, "input": input}, "required": ["action"], "additionalProperties": false}}},
                "required": ["view", "steps"], "additionalProperties": false}),
        },
    ]
}

pub fn app_view_specs_naming(off: &[String]) -> Vec<RuntimeToolSpec> {
    let mut specs = app_view_specs();
    if !off.is_empty() {
        for spec in specs
            .iter_mut()
            .filter(|spec| spec.name == APP_VIEW_CATALOG_TOOL)
        {
            spec.description
                .push_str(&format!(" Turned off by the person: {}.", off.join("; ")));
        }
    }
    specs
}

pub fn remote_app_view_tools(
    agent: &crate::agent::AgentInstance,
    off: &[String],
) -> Vec<RemoteExtensionTool> {
    if agent.archived()
        || !agent
            .extension_grants()
            .iter()
            .any(|grant| grant.kind == ExtensionKind::App)
    {
        return Vec::new();
    }
    app_view_specs_naming(off)
        .into_iter()
        .map(|spec| RemoteExtensionTool {
            kind: ExtensionKind::App,
            name: APP_VIEW_REMOTE_NAME.into(),
            tool_name: spec.name,
            description: spec.description,
            input_schema: spec.input_schema,
            authority: ExtensionAuthority::Home,
            definition_origin: ExtensionDefinitionOrigin::Home,
            execution_location: ExtensionExecutionLocation::Home,
            safety: None,
            timeout_sec: None,
            version_hash: Some("1".into()),
        })
        .collect()
}

// --- runtime::state::call_read & call_room ---

const CALL_NOT_KEPT: &str = "What was said on the call is not kept in this Room.";
const CALL_IN_RECENTS: &str = "The text of this call is in Recents.";
const CALL_TURN_PREFIX: &str = "phone-call-";
const TOOLS_ON_A_CALL: [&str; 7] = [
    "answer",
    "hand_over",
    "hang_up",
    "note",
    "place",
    "send_dtmf",
    "speak",
];
const ROW_WITHOUT_WORDS: [&str; 11] = [
    "background",
    "finished_at_ms",
    "id",
    "input",
    "output",
    "server",
    "started_at_ms",
    "status",
    "tool",
    "type",
    "work_id",
];

pub fn row_without_call_words(kind: &TerminalOutputKind, bytes: &[u8]) -> Option<Vec<u8>> {
    if *kind != TerminalOutputKind::ProviderTool {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    if !text.contains("call") {
        return None;
    }
    let mut row: serde_json::Value = serde_json::from_str(text).ok()?;
    if works_on_a_call(&row) {
        return without_words(row);
    }
    // Every record of a call has its id; a refusal has none and stays readable.
    if !text.contains("call_id") {
        return None;
    }
    let holds_a_call = |value: &serde_json::Value| value.to_string().contains("call_id");
    if !holds_a_call(row.get("output")?) || !reads_calls(&row) {
        return None;
    }
    row["output"] = CALL_NOT_KEPT.into();
    for copy in ["raw", "text"] {
        row.as_object_mut()?.remove(copy);
    }
    serde_json::to_vec(&row).ok()
}

pub fn without_words(mut row: serde_json::Value) -> Option<Vec<u8>> {
    let refused = matches!(row["status"].as_str(), Some("error" | "failed"))
        && works_on_a_call(&row)
        && !row["output"].to_string().contains("call_id");
    let fields = row.as_object_mut()?;
    fields.retain(|field, _| ROW_WITHOUT_WORDS.contains(&field.as_str()));
    if refused {
        fields.insert("input".into(), serde_json::json!({}));
        return serde_json::to_vec(&row).ok();
    }
    for (field, words) in [
        ("input", serde_json::json!({})),
        ("output", CALL_IN_RECENTS.into()),
    ] {
        if let Some(value) = fields.get_mut(field).filter(|value| !value.is_null()) {
            *value = words;
        }
    }
    serde_json::to_vec(&row).ok()
}

fn compact_call_name(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_lowercase()
}

fn chariox_tool(row: &serde_json::Value) -> Option<String> {
    let tool = compact_call_name(row["tool"].as_str().unwrap_or_default());
    (tool.contains("chariox")
        || tool == "callmcptool"
        || row["title"].as_str().map(compact_call_name).as_deref() == Some("chariox"))
    .then_some(tool)
}

fn works_on_a_call(row: &serde_json::Value) -> bool {
    let Some(tool) = chariox_tool(row) else {
        return false;
    };
    TOOLS_ON_A_CALL
        .iter()
        .any(|name| tool.ends_with(&format!("call{}", compact_call_name(name))))
        || ((tool == "callmcptool" || tool.ends_with("toolsfind")) && {
            let input = row["input"].to_string();
            TOOLS_ON_A_CALL.iter().any(|name| {
                input.contains(&format!("chariox.call.{name}"))
                    || input.contains(&format!("chariox_call_{name}"))
            })
        })
}

fn reads_calls(row: &serde_json::Value) -> bool {
    let Some(tool) = chariox_tool(row) else {
        return false;
    };
    if tool.ends_with("callread") {
        return true;
    }
    let input = row["input"].to_string().replace('\\', "");
    ["chariox.call.read", "chariox_call_read", "\"Call\":"]
        .iter()
        .any(|name| input.contains(name))
        || ["\"calls", "\"recents"].iter().any(|command| {
            input
                .split(command)
                .skip(1)
                .any(|rest| rest.starts_with([' ', '"']))
        })
}

fn kept_of_a_call<'a>(
    kind: &TerminalOutputKind,
    bytes: &'a [u8],
) -> Option<std::borrow::Cow<'a, [u8]>> {
    match kind {
        TerminalOutputKind::ProviderError => Some(bytes.into()),
        TerminalOutputKind::ProviderTool => serde_json::from_slice(bytes)
            .ok()
            .and_then(without_words)
            .map(std::borrow::Cow::Owned),
        _ => None,
    }
}

pub fn room_keeps_with_call_flags<'a>(
    call_flags: &(dyn Fn(&str, &str) -> (bool, bool) + Send + Sync),
    session_id: &str,
    agent_id: Option<&str>,
    prompt: Option<&crate::session::PromptQueueItem>,
    kind: &TerminalOutputKind,
    bytes: &'a [u8],
) -> Option<std::borrow::Cow<'a, [u8]>> {
    match kind {
        TerminalOutputKind::ProviderTerminal | TerminalOutputKind::PromptEcho => Some(bytes.into()),
        _ if agent_id.is_some_and(|agent| {
            let (has_active, has_any) = call_flags(session_id, agent);
            if has_active {
                true
            } else {
                match prompt {
                    Some(prompt) => {
                        prompt.id().starts_with(CALL_TURN_PREFIX)
                            && prompt.person_asked_at_ms().is_none()
                    }
                    None => has_any,
                }
            }
        }) =>
        {
            kept_of_a_call(kind, bytes)
        }
        _ => {
            Some(row_without_call_words(kind, bytes).map_or(bytes.into(), std::borrow::Cow::Owned))
        }
    }
}

// --- runtime::app_snapshot_broker ---

#[allow(
    clippy::unnecessary_cast,
    reason = "f_bavail is u32 on macOS and u64 on Linux"
)]
#[cfg(unix)]
pub fn free_bytes(path: &Path) -> Option<u64> {
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    let stat = unsafe { stat.assume_init() };
    Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

// --- runtime::person_inbox::sms ---

const SMS_TARGET_PREFIX: &str = "chariox://open-messages/";

pub fn text_link_for_thread(link: &str, thread: &str) -> Option<String> {
    let target = link.strip_prefix(SMS_TARGET_PREFIX)?;
    let (encoded, text) = target.split_at(
        target
            .find(crate::durable_state::SMS_NOTICE_TEXT_ID)
            .unwrap_or(target.len()),
    );
    let bytes = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let mut action = serde_json::from_slice::<PersonInboxNoticeAction>(&bytes).ok()?;
    let PersonInboxNoticeAction::OpenMessages { thread_id, .. } = &mut action else {
        return None;
    };
    *thread_id = thread.to_owned();
    let encoded = serde_json::to_vec(&action).ok()?;
    Some(format!(
        "{SMS_TARGET_PREFIX}{}{text}",
        URL_SAFE_NO_PAD.encode(encoded)
    ))
}

// --- runtime::provider_catalog_control ---

pub fn provider_catalog_cache_key(
    owner_user_id: &str,
    request: &GetProviderCatalogRequest,
) -> String {
    format!(
        "{}:{}",
        owner_user_id,
        serde_json::to_string(request).expect("provider catalog request serializes")
    )
}

// --- runtime::state::restart_recovery_runtime ---

/// Prefix stamped onto the `source_attachment_id` of every kernel-internal
/// restart-recovery dispatch. It identifies an envelope that carries provider
/// resume text (not user input) so downstream fanout can suppress it.
pub const KERNEL_RECOVERY_ATTACHMENT_PREFIX: &str = "kernel-recovery:";

/// Whether an attachment id belongs to a kernel-internal restart-recovery
/// dispatch. Kept as a shared helper so every fanout/persistence boundary
/// checks the same marker.
pub fn is_internal_recovery_prompt_attachment(attachment_id: &str) -> bool {
    attachment_id.starts_with(KERNEL_RECOVERY_ATTACHMENT_PREFIX)
}

// --- transport::relay_client::connector ---

/// The relay refused the request outright, so nothing reached the other kernel.
pub fn relay_refusal(error: &DaemonError) -> bool {
    relay_refused_token(&error.to_string())
}

/// The relay says this token is no good; the kernel does not present it again.
pub fn relay_refused_token(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("invalid relay token")
        || (message.contains("relay token")
            && (message.contains("expired")
                || message.contains("revoked")
                || message.contains("does not allow")
                || message.contains("does not match")))
}

// --- runtime::state::call_texts ---

/// Whether a guest, or an agent of theirs, wrote in this turn.
pub fn a_guest_wrote(
    turn: &crate::session::PromptQueueItem,
    clients: &crate::attachment::AttachmentServiceStore,
    config: &crate::runtime::projection::DaemonConfigProjectionStore,
) -> bool {
    turn.a_guest_wrote()
        || turn
            .source_user_id()
            .map(str::to_owned)
            .or_else(|| {
                let client = clients.get_attachment(turn.source_attachment_id()).ok()?;
                Some(client.owner_user_id().to_owned())
            })
            .is_some_and(|user| !config.is_the_kernel_owners_login(&user))
}

/// The guest whose words are in this turn: who began it, or wrote into it (row 3317).
pub fn guest_in_turn(
    turn: &crate::session::PromptQueueItem,
    clients: &crate::attachment::AttachmentServiceStore,
    config: &crate::runtime::projection::DaemonConfigProjectionStore,
) -> Option<crate::session::TurnGuest> {
    let began = turn
        .source_user_id()
        .map(str::to_owned)
        .or_else(|| {
            let client = clients.get_attachment(turn.source_attachment_id()).ok()?;
            Some(client.owner_user_id().to_owned())
        })
        .filter(|user| !config.is_the_kernel_owners_login(user))
        .map(crate::session::TurnGuest::named);
    crate::session::TurnGuest::joined(began, turn.marked_guest())
}

/// The guest this agent asks for now: it is theirs, it was started for them, or they wrote in the turn it works on. What
/// a turn left running still asks for whoever wrote in it, until the agent's next turn begins. Who visits the page of a
/// trigger is a guest without a name.
pub fn guest_behind_agent(
    agent: &crate::agent::AgentInstance,
    durable: &crate::durable_state::DurableKernelStateStore,
    sessions: &crate::session::SessionStateStore,
    turns: &crate::runtime::prompt_state::PromptStateOwner,
    clients: &crate::attachment::AttachmentServiceStore,
    config: &crate::runtime::projection::DaemonConfigProjectionStore,
) -> Option<crate::session::TurnGuest> {
    let room = sessions.get_session(agent.session_id()).ok();
    guest_behind_agent_in(room.as_ref(), agent, durable, turns, clients, config)
}

/// [`guest_behind_agent`] with the agent's own Room already read. It takes no lock on the Rooms, so it can be asked while
/// one is held.
pub fn guest_behind_agent_in(
    room: Option<&RuntimeSession>,
    agent: &crate::agent::AgentInstance,
    durable: &crate::durable_state::DurableKernelStateStore,
    turns: &crate::runtime::prompt_state::PromptStateOwner,
    clients: &crate::attachment::AttachmentServiceStore,
    config: &crate::runtime::projection::DaemonConfigProjectionStore,
) -> Option<crate::session::TurnGuest> {
    let turn = room.and_then(|room| turns.running_or_last_turn(room, agent.id()));
    guest_behind_turn(room, agent, turn.as_ref(), durable, clients, config)
}

/// The guest behind this agent in `turn`, or behind the agent itself.
pub fn guest_behind_turn(
    room: Option<&RuntimeSession>,
    agent: &crate::agent::AgentInstance,
    turn: Option<&crate::session::PromptQueueItem>,
    durable: &crate::durable_state::DurableKernelStateStore,
    clients: &crate::attachment::AttachmentServiceStore,
    config: &crate::runtime::projection::DaemonConfigProjectionStore,
) -> Option<crate::session::TurnGuest> {
    use crate::session::TurnGuest;
    let owner = agent.owner_user_id();
    // On a kernel that is signed out its owner's login is not known, but whose Room it is stays known: nobody is a guest
    // for their own agent in their own Room.
    let at_home = room.is_some_and(|room| room.owner_user_id() == owner);
    let stranger = |guest: &TurnGuest| !(at_home && guest.user_id() == Some(owner));
    let theirs = if agent.answers_visitor() {
        Some(TurnGuest::unnamed())
    } else if at_home || config.is_the_kernel_owners_login(owner) {
        agent.guest().cloned().filter(stranger)
    } else {
        Some(TurnGuest::named(owner))
    };
    let wrote = room.zip(turn).and_then(|(room, turn)| {
        TurnGuest::joined(
            guest_in_turn(turn, clients, config).filter(stranger),
            guest_in_workflow(room, turn, durable, config).filter(stranger),
        )
    });
    TurnGuest::joined(theirs, wrote)
}

/// The guest behind the workflow that began this turn: they started the run, made a part of the workflow or wrote words
/// in it.
fn guest_in_workflow(
    session: &RuntimeSession,
    turn: &crate::session::PromptQueueItem,
    durable: &crate::durable_state::DurableKernelStateStore,
    config: &crate::runtime::projection::DaemonConfigProjectionStore,
) -> Option<crate::session::TurnGuest> {
    use crate::session::TurnGuest;
    let run = session.workflow_run(turn.workflow_run_id()?)?;
    let named =
        |user: &str| (!config.is_the_kernel_owners_login(user)).then(|| TurnGuest::named(user));
    let started = run.queue_item_id().and_then(|queued| {
        match durable.workflow_invocation_owner(session.host_daemon_id(), session.id(), queued) {
            Ok(user) => named(&user?),
            // Who started it cannot be read: nobody is taken for the owner.
            Err(_) => Some(TurnGuest::unnamed()),
        }
    });
    let agent = run
        .created_by_agent_id()
        .and_then(|id| session.agents().iter().find(|agent| agent.id() == id));
    let agents = agent.and_then(|agent| {
        let theirs = agent.guest().cloned();
        TurnGuest::joined(theirs, named(agent.owner_user_id()))
    });
    let workflow = session
        .workflows()
        .iter()
        .find(|workflow| workflow.id() == run.workflow_id());
    let made = workflow.into_iter().flat_map(|workflow| {
        let nodes = workflow
            .nodes()
            .iter()
            .map(|node| node.created_by_user_id());
        let edges = workflow
            .edges()
            .iter()
            .map(|edge| edge.created_by_user_id());
        nodes.chain(edges)
    });
    let wrote = TurnGuest::joined(
        workflow.and_then(|workflow| workflow.guest_who_wrote()),
        run.guest().cloned(),
    );
    made.map(named)
        .chain([wrote])
        .fold(TurnGuest::joined(started, agents), TurnGuest::joined)
}

/// Puts what starts this agent on it: every way to create an agent asks here, before the agent is there.
pub fn mark_started_for_a_guest(
    request: &mut crate::agent::CreateAgentRequest,
    durable: &crate::durable_state::DurableKernelStateStore,
    agents: &crate::agent::AgentServiceStore,
    sessions: &crate::session::SessionStateStore,
    turns: &crate::runtime::prompt_state::PromptStateOwner,
    clients: &crate::attachment::AttachmentServiceStore,
    config: &crate::runtime::projection::DaemonConfigProjectionStore,
) {
    request.works_for_a_guest |=
        is_started_for_a_guest(request, agents, sessions, turns, clients, config);
    let guest = request
        .parent_agent_id
        .as_ref()
        .and_then(|parent| agents.get_agent(parent.agent_id()).ok())
        .and_then(|parent| {
            // The owner may start one below an agent that rests after a guest's turn: only a running turn counts.
            let room = sessions.get_session(parent.session_id()).ok();
            let turn =
                (room.as_ref()).and_then(|room| turns.active_prompt_for_agent(room, parent.id()));
            guest_behind_turn(
                room.as_ref(),
                &parent,
                turn.as_ref(),
                durable,
                clients,
                config,
            )
        });
    request.guest = crate::session::TurnGuest::joined(request.guest.take(), guest);
}

/// Whether the agent that starts this one works for a guest now: the new agent then does for its whole life. Every way
/// to create an agent asks here, before the agent is there.
pub fn is_started_for_a_guest(
    request: &crate::agent::CreateAgentRequest,
    agents: &crate::agent::AgentServiceStore,
    sessions: &crate::session::SessionStateStore,
    turns: &crate::runtime::prompt_state::PromptStateOwner,
    clients: &crate::attachment::AttachmentServiceStore,
    config: &crate::runtime::projection::DaemonConfigProjectionStore,
) -> bool {
    request
        .parent_agent_id
        .as_ref()
        .and_then(|parent| agents.get_agent(parent.agent_id()).ok())
        .is_some_and(|parent| {
            parent.works_for_a_guest()
                || !config.is_the_kernel_owners_login(parent.owner_user_id())
                || sessions
                    .get_session(parent.session_id())
                    .ok()
                    .and_then(|session| turns.active_prompt_for_agent(&session, parent.id()))
                    .is_some_and(|turn| a_guest_wrote(&turn, clients, config))
        })
}

// --- runtime::state::agent_settings_change ---

/// Shared eligibility check for whether a worker already holds a usable credential to relaunch a
/// leased Claude run mid-turn.
pub fn can_relaunch_run_with_held_credential(
    config: &DaemonConfig,
    provider_account_profiles: &crate::account_profile::ProviderAccountProfileRegistry,
    is_leased_provider_run: bool,
    agent: &crate::agent::AgentInstance,
) -> bool {
    if !is_leased_provider_run
        || crate::provider::canonical_provider_family(agent.provider()).unwrap_or(agent.provider())
            != "claude"
    {
        return true;
    }
    crate::account_profile::provider_account_authority_owner_for_profile(
        config,
        provider_account_profiles,
        agent.owner_user_id(),
        agent.provider(),
        agent.provider_account_profile(),
    )
    .and_then(|owner| {
        provider_account_profiles.get(&owner, agent.provider(), agent.provider_account_profile())
    })
    .is_ok_and(|profile| {
        profile.auth_state == crate::account_profile::ProviderAccountAuthState::Authenticated
    })
}

/// Whether a live Chariox run must be retired before starting the next turn: either it was
/// explicitly marked `settings_stale`, or (defense-in-depth, e.g. after a hot reload) a
/// non-substitute run's canonical provider family or concrete account profile no longer matches
/// the agent's configured profile.
pub fn run_profile_is_stale_for_agent(
    run: &RuntimeProviderRun,
    agent: &crate::agent::AgentInstance,
) -> bool {
    if !run.client_interface().is_chariox() || run.state() == ProviderRunState::Ended {
        return false;
    }
    if run.settings_stale() {
        return true;
    }
    if run.turn_substitute().is_some() {
        return false;
    }
    let expected_provider = crate::provider::provider_id_for_launch(agent.provider());
    if let (Some(run_family), Some(agent_family)) = (
        crate::provider::canonical_provider_family(run.provider()),
        crate::provider::canonical_provider_family(expected_provider),
    ) {
        if run_family != agent_family {
            return true;
        }
    }
    if crate::provider::canonical_provider_family(expected_provider).is_some() {
        let agent_account = agent.provider_account_profile();
        if agent_account != "default"
            && run.account_profile() != agent_account
            && crate::account_profile::provider_account_selection_for_run(run) != agent_account
        {
            return true;
        }
    }
    false
}

/// Shared mid-turn swap eligibility check: only a live, stale Chariox run in the same provider
/// family whose adapter resumes conversations in a new process and whose credential is already
/// held may swap mid-turn; all other stale runs defer to turn end.
pub fn run_eligible_for_mid_turn_settings_swap(
    run: &RuntimeProviderRun,
    agent: &crate::agent::AgentInstance,
    adapter_resumes_conversation_in_new_process: bool,
    relaunchable_with_held_credential: bool,
) -> bool {
    if !run.settings_stale()
        || run.state() == ProviderRunState::Ended
        || !run.client_interface().is_chariox()
        || agent.remote_execution().is_some()
        || !adapter_resumes_conversation_in_new_process
    {
        return false;
    }
    let same_family = crate::provider::canonical_provider_family(run.provider())
        .unwrap_or(run.provider())
        == crate::provider::canonical_provider_family(agent.provider()).unwrap_or(agent.provider());
    same_family && relaunchable_with_held_credential
}

pub fn coalesce_history_page_entries(
    entries: Vec<crate::session_history_page::SessionHistoryPageEntry>,
) -> Vec<crate::session_history_page::SessionHistoryPageEntry> {
    crate::session_history_page::coalesce_history_page_entries(entries)
}

pub fn agent_settings_of(
    agent: &crate::agent::AgentInstance,
    instructions: Option<crate::agent::AgentInstructions>,
) -> crate::local::AgentSettings {
    crate::local::AgentSettings::of(agent, instructions)
}

impl crate::local::UpdateAgentConfigRequest {
    /// Whether it changes a setting other than the instructions and the usage-limit stop.
    pub fn changes_config(&self) -> bool {
        self.execution_mode.is_some()
            || self.clear_execution_mode
            || self.permission_level.is_some()
            || self.clear_permission_level
            || self.max_context_tokens.is_some()
            || self.clear_max_context_tokens
            || self.workspace_id.is_some()
            || self.clear_workspace_id
            || self.worktree_id.is_some()
            || self.clear_worktree_id
    }
}

/// A call card's wording from its registered copy (docs/runtime-card-types.json), with its `{placeholders}` filled.
pub fn call_card_copy(card_type: &str, key: &str, values: &[(&str, &str)]) -> String {
    let mut rest = crate::session::runtime_card_copy(card_type, key)
        .unwrap_or_else(|| panic!("card {card_type} has no registered copy `{key}`"));
    // One pass: a value that itself reads like a placeholder (an App chooses some of them) stays as it is.
    let mut text = String::with_capacity(rest.len());
    while let Some(at) = rest.find('{') {
        text.push_str(&rest[..at]);
        let open = &rest[at + 1..];
        let filled = values
            .iter()
            .find_map(|(name, value)| Some((value, open.strip_prefix(name)?.strip_prefix('}')?)));
        match filled {
            Some((value, after)) => {
                text.push_str(value);
                rest = after;
            }
            None => {
                text.push('{');
                rest = open;
            }
        }
    }
    text.push_str(rest);
    text
}

impl crate::local::CallCard {
    pub fn new(call: &crate::local::CallSnapshot, config: &crate::DaemonConfig) -> Self {
        Self {
            number: call.number.clone(),
            contact_name: call
                .contact_name
                .clone()
                .filter(|name| !name.trim().is_empty()),
            machine_id: config.host_machine_id.clone(),
            machine_name: config.machine_name(),
            agent_unavailable: None,
        }
    }

    pub fn title(&self, card_type: &str) -> String {
        let caller = self
            .contact_name
            .as_deref()
            .or(self.number.as_deref())
            .unwrap_or_else(|| {
                crate::session::runtime_card_copy(card_type, "unknown_caller")
                    .expect("registered call card")
            });
        call_card_copy(card_type, "title", &[("caller", caller)])
    }
}

// --- transport::relay_client::connector ---

pub fn cloud_retry_hint(message: &str) -> Option<std::time::Duration> {
    let after = message.split_once("retry in ")?.1;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    let seconds: u64 = digits.parse().ok()?;
    after[digits.len()..]
        .trim_start()
        .starts_with("second")
        .then(|| std::time::Duration::from_secs(seconds.min(3_600)))
}

// --- owner_managed_bootstrap ---

pub fn admit_api_url(value: &str) -> Result<String, DaemonError> {
    let err = || DaemonError::LocalTransport {
        operation: "owner-managed bootstrap",
        message: "owner-managed enrollment or bound relay readiness failed".into(),
    };
    let url = url::Url::parse(value).map_err(|_| err())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))))
    {
        return Err(err());
    }
    Ok(value.trim_end_matches('/').into())
}
