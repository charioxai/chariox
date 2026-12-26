use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::error::DaemonError;
use crate::session::{PromptOrigin, RuntimeSession};
use crate::terminal::TerminalOutputKind;

const SESSION_HISTORY_HARD_MAX_BYTES: u64 = 500 * 1024 * 1024;
const SESSION_HISTORY_PRUNE_TARGET_BYTES: u64 = 450 * 1024 * 1024;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionHistoryEntryKind {
    UserPrompt,
    ProviderOutput,
    ProviderReasoning,
    ProviderTool,
    ProviderError,
    ProviderStatus,
    /// Claude summarised the conversation to free context; the text is the summary.
    ContextCompacted,
    Notice,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionHistoryNoticeReason {
    AgentDeadlineReached,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistoryEntry {
    pub session_id: String,
    pub provider_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub source_attachment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_origin: Option<PromptOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_author: Option<String>,
    pub kind: SessionHistoryEntryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_reason: Option<SessionHistoryNoticeReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SessionHistoryEntrySource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_observation: Option<SessionHistoryExternalObservation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<SessionHistoryPromptAttachment>,
    pub text: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistoryExternalObservation {
    pub settles_active_prompt: bool,
    pub passive_telemetry: bool,
}

pub const EXTERNAL_PROVIDER_ACTIVE_PROMPT_STARTED_REASON: &str = "active_prompt_started";
pub const EXTERNAL_PROVIDER_ACTIVE_PROMPT_SETTLED_REASON: &str = "active_prompt_settled";
pub const EXTERNAL_PROVIDER_HISTORY_UPDATED_STATUS: &str = "external_provider_history_updated";

impl SessionHistoryExternalObservation {
    pub fn active_prompt_settled() -> Self {
        Self {
            settles_active_prompt: true,
            passive_telemetry: false,
        }
    }

    pub fn for_external_provider_state_reason(reason: &str) -> Option<Self> {
        (reason == EXTERNAL_PROVIDER_ACTIVE_PROMPT_SETTLED_REASON).then(Self::active_prompt_settled)
    }

    pub fn useful(self) -> Option<Self> {
        let normalized = Self {
            settles_active_prompt: self.settles_active_prompt,
            passive_telemetry: !self.settles_active_prompt && self.passive_telemetry,
        };
        (normalized.settles_active_prompt || normalized.passive_telemetry).then_some(normalized)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistoryPromptAttachment {
    pub url: String,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_url: Option<String>,
    /// Original file size; absent in history written before protocol 627.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// Payload of a note attachment, so a reloaded chip can be re-read and resubmitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contents_base64: Option<String>,
}

impl SessionHistoryPromptAttachment {
    /// The local file this attachment sent, when it is one.
    pub fn local_path(&self) -> Option<String> {
        local_file_url_path(&self.url)
    }

    pub fn from_prompt_attachment(attachment: &crate::session::PromptAttachment) -> Self {
        Self {
            url: attachment.url().to_string(),
            mime: attachment.mime().to_string(),
            filename: attachment.filename().map(str::to_string),
            preview_url: image_prompt_attachment_preview_url(attachment),
            size_bytes: prompt_attachment_size(attachment),
            contents_base64: crate::prompt_notes::is_note(attachment)
                .then(|| attachment.contents_base64().map(str::to_string))
                .flatten(),
        }
    }

    pub fn rehydrate_preview_url(&mut self) {
        if self.preview_url.is_some() || !self.mime.starts_with("image/") {
            return;
        }
        self.preview_url = image_attachment_preview_url_from_url(&self.url, &self.mime);
    }
}

impl SessionHistoryEntry {
    pub fn rehydrate_attachment_preview_urls(&mut self) {
        for attachment in &mut self.attachments {
            attachment.rehydrate_preview_url();
        }
    }
}

fn prompt_attachment_size(attachment: &crate::session::PromptAttachment) -> Option<u64> {
    if let Some(contents) = attachment.contents_base64() {
        let padding = contents
            .bytes()
            .rev()
            .take_while(|byte| *byte == b'=')
            .count();
        if contents.len() % 4 != 0 || padding > 2 {
            return None;
        }
        return (contents.len() / 4)
            .checked_mul(3)?
            .checked_sub(padding)
            .map(|size| size as u64);
    }
    let metadata = fs::metadata(local_file_url_path(attachment.url())?).ok()?;
    metadata.is_file().then_some(metadata.len())
}

fn image_prompt_attachment_preview_url(
    attachment: &crate::session::PromptAttachment,
) -> Option<String> {
    if !attachment.mime().starts_with("image/") {
        return None;
    }
    if let Some(contents_base64) = attachment.contents_base64() {
        return Some(format!(
            "data:{};base64,{contents_base64}",
            attachment.mime()
        ));
    }
    image_attachment_preview_url_from_url(attachment.url(), attachment.mime())
}

fn image_attachment_preview_url_from_url(url: &str, mime: &str) -> Option<String> {
    let local_path = local_file_url_path(url)?;
    let bytes = fs::read(local_path).ok()?;
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

fn local_file_url_path(url: &str) -> Option<String> {
    if url.starts_with('/') {
        return Some(url.to_string());
    }
    let stripped = url
        .strip_prefix("file://localhost")
        .or_else(|| url.strip_prefix("file://"))?;
    stripped
        .starts_with('/')
        .then(|| percent_decode_path(stripped))
}

fn percent_decode_path(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hi = decode_hex_nibble(bytes[index + 1]);
            let lo = decode_hex_nibble(bytes[index + 2]);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                decoded.push((hi << 4) | lo);
                index += 3;
                continue;
            }
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(decoded).unwrap_or_else(|_| value.to_string())
}

fn decode_hex_nibble(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionHistoryEntrySource {
    ExternalProviderObserved,
}

impl SessionHistoryEntrySource {
    pub const EXTERNAL_PROVIDER_OBSERVED_METADATA_LINE: &'static str = "external_provider_observed";

    pub fn metadata_line(self) -> &'static str {
        match self {
            Self::ExternalProviderObserved => Self::EXTERNAL_PROVIDER_OBSERVED_METADATA_LINE,
        }
    }

    pub fn metadata_text_contains(metadata_text: &str, source: Self) -> bool {
        metadata_text
            .lines()
            .any(|line| line == source.metadata_line())
    }

    pub fn metadata_text_contains_external_provider_observed(metadata_text: &str) -> bool {
        Self::metadata_text_contains(metadata_text, Self::ExternalProviderObserved)
    }
}

pub fn external_provider_observed_merge_key_prefix(
    provider: &str,
    provider_session_id: &str,
) -> String {
    let provider = normalize_external_provider_observed_provider(provider);
    let provider_session_id = provider_session_id.trim();
    format!("external:{provider}:{provider_session_id}:")
}

pub fn external_provider_observed_merge_key(
    provider: &str,
    provider_session_id: &str,
    provider_turn_id: &str,
) -> String {
    format!(
        "{}{}",
        external_provider_observed_merge_key_prefix(provider, provider_session_id),
        provider_turn_id
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalProviderObservedId {
    pub provider: String,
    pub provider_session_id: String,
    pub provider_turn_id: String,
}

pub fn parse_external_provider_observed_id(value: &str) -> Option<ExternalProviderObservedId> {
    let mut parts = value.splitn(4, ':');
    let marker = parts.next()?;
    if marker != "external" {
        return None;
    }
    let provider = normalize_external_provider_observed_provider(parts.next()?);
    let provider_session_id = parts.next()?.trim();
    let provider_turn_id = parts.next()?.trim();
    if provider.is_empty() || provider_session_id.is_empty() || provider_turn_id.is_empty() {
        return None;
    }
    Some(ExternalProviderObservedId {
        provider,
        provider_session_id: provider_session_id.to_string(),
        provider_turn_id: provider_turn_id.to_string(),
    })
}

fn normalize_external_provider_observed_provider(provider: &str) -> String {
    provider.trim().to_ascii_lowercase()
}

pub fn external_provider_observed_state_merge_key(
    provider: &str,
    provider_session_id: &str,
    reason: &str,
    latest_merge_key: &str,
) -> String {
    format!(
        "{}state:{reason}:{latest_merge_key}",
        external_provider_observed_merge_key_prefix(provider, provider_session_id)
    )
}

#[cfg(test)]
pub fn external_provider_observed_merge_key_is_state_signal(
    provider: &str,
    provider_session_id: &str,
    value: &str,
) -> bool {
    external_provider_observed_merge_key_with_prefix_is_state_signal(
        &external_provider_observed_merge_key_prefix(provider, provider_session_id),
        value,
    )
}

pub fn external_provider_observed_merge_key_with_prefix_is_state_signal(
    external_merge_key_prefix: &str,
    value: &str,
) -> bool {
    let prefix = external_merge_key_prefix
        .strip_suffix(':')
        .unwrap_or(external_merge_key_prefix);
    value.starts_with(&format!("{prefix}:state:"))
}

impl SessionHistoryEntry {
    pub fn validate_for_history_append(&self, operation: &'static str) -> Result<(), DaemonError> {
        if self.is_external_provider_observed() {
            self.validate_external_provider_observed_for_history_append(operation)?;
        }
        if self.prompt_origin.is_some() && self.source_attachment_id.is_none() {
            return Err(DaemonError::SessionHistoryFailed {
                session_id: Some(self.session_id.clone()),
                operation,
                message: "prompt-owned history entry must include source attachment".to_string(),
            });
        }
        if matches!(self.kind, SessionHistoryEntryKind::UserPrompt)
            && self.source_attachment_id.is_none()
            && !self.is_external_provider_observed()
        {
            return Err(DaemonError::SessionHistoryFailed {
                session_id: Some(self.session_id.clone()),
                operation,
                message: "user prompt history entry must include source attachment".to_string(),
            });
        }
        Ok(())
    }

    fn validate_external_provider_observed_for_history_append(
        &self,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        let missing = [
            ("external provider", self.external_provider.as_deref()),
            (
                "external provider session id",
                self.external_provider_session_id.as_deref(),
            ),
            (
                "external provider turn id",
                self.external_provider_turn_id.as_deref(),
            ),
            ("external provider merge key", self.merge_key.as_deref()),
        ]
        .into_iter()
        .find_map(|(field, value)| {
            value
                .is_none_or(|value| value.trim().is_empty())
                .then_some(field)
        });
        if let Some(field) = missing {
            return Err(DaemonError::SessionHistoryFailed {
                session_id: Some(self.session_id.clone()),
                operation,
                message: format!("external-observed history entry must include {field}"),
            });
        }
        Ok(())
    }

    pub fn is_external_provider_observed(&self) -> bool {
        self.source == Some(SessionHistoryEntrySource::ExternalProviderObserved)
    }

    /// An official transcript can echo a recovery command as a user prompt.
    /// It continues an existing turn and does not define a new answer boundary.
    pub fn is_external_recovery_envelope(&self) -> bool {
        self.kind == SessionHistoryEntryKind::UserPrompt
            && self.is_external_provider_observed()
            && {
                let text = self.text.trim_start();
                text.starts_with("[Chariox recovery operation chariox-recovery:")
                    || text.starts_with("<turn_aborted>")
            }
    }

    pub fn is_external_provider_observed_state_signal(&self) -> bool {
        if !self.is_external_provider_observed() {
            return false;
        }
        let Some(provider) = self.external_provider.as_deref() else {
            return false;
        };
        let Some(provider_session_id) = self.external_provider_session_id.as_deref() else {
            return false;
        };
        let Some(merge_key) = self.merge_key.as_deref() else {
            return false;
        };
        external_provider_observed_merge_key_with_prefix_is_state_signal(
            &external_provider_observed_merge_key_prefix(provider, provider_session_id),
            merge_key,
        )
    }

    pub fn external_provider_observed_turn_id(&self) -> Option<&str> {
        self.is_external_provider_observed()
            .then_some(self.external_provider_turn_id.as_deref())
            .flatten()
    }

    pub fn with_prompt_origin(mut self, prompt_origin: impl Into<Option<PromptOrigin>>) -> Self {
        self.prompt_origin = prompt_origin.into();
        self
    }

    pub fn with_source_attachment_id(
        mut self,
        source_attachment_id: impl Into<Option<String>>,
    ) -> Self {
        self.source_attachment_id = source_attachment_id.into();
        self
    }

    pub fn user_prompt(
        session_id: &str,
        source_attachment_id: &str,
        agent_id: &str,
        text: impl Into<String>,
    ) -> Self {
        Self::user_prompt_with_attachments(session_id, source_attachment_id, agent_id, text, &[])
    }

    pub fn user_prompt_with_attachments(
        session_id: &str,
        source_attachment_id: &str,
        agent_id: &str,
        text: impl Into<String>,
        attachments: &[crate::session::PromptAttachment],
    ) -> Self {
        Self {
            session_id: session_id.to_string(),
            provider_run_id: None,
            agent_id: Some(agent_id.to_string()),
            source_attachment_id: Some(source_attachment_id.to_string()),
            prompt_origin: Some(PromptOrigin::Chariox),
            prompt_author: None,
            kind: SessionHistoryEntryKind::UserPrompt,
            notice_reason: None,
            merge_key: None,
            source: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            observed_at_ms: None,
            external_observation: None,
            attachments: attachments
                .iter()
                .map(SessionHistoryPromptAttachment::from_prompt_attachment)
                .collect(),
            text: text.into(),
            timestamp_ms: super::unix_epoch_ms(),
        }
    }

    pub fn provider_output(
        session_id: &str,
        provider_run_id: &str,
        agent_id: Option<&str>,
        kind: TerminalOutputKind,
        merge_key: Option<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            session_id: session_id.to_string(),
            provider_run_id: Some(provider_run_id.to_string()),
            agent_id: agent_id.map(str::to_string),
            source_attachment_id: None,
            prompt_origin: None,
            prompt_author: None,
            kind: match kind {
                TerminalOutputKind::ProviderOutput => SessionHistoryEntryKind::ProviderOutput,
                TerminalOutputKind::ProviderTerminal => {
                    unreachable!("provider terminal bytes must not enter session history")
                }
                TerminalOutputKind::ProviderReasoning => SessionHistoryEntryKind::ProviderReasoning,
                TerminalOutputKind::ProviderTool => SessionHistoryEntryKind::ProviderTool,
                TerminalOutputKind::ProviderError => SessionHistoryEntryKind::ProviderError,
                TerminalOutputKind::ProviderStatus => SessionHistoryEntryKind::ProviderStatus,
                TerminalOutputKind::ContextCompacted => SessionHistoryEntryKind::ContextCompacted,
                TerminalOutputKind::PromptEcho => SessionHistoryEntryKind::UserPrompt,
            },
            notice_reason: None,
            merge_key,
            source: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            observed_at_ms: None,
            external_observation: None,
            attachments: Vec::new(),
            text: text.into(),
            timestamp_ms: super::unix_epoch_ms(),
        }
    }

    pub fn notice(
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            session_id: session_id.to_string(),
            provider_run_id: provider_run_id.map(str::to_string),
            agent_id: agent_id.map(str::to_string),
            source_attachment_id: None,
            prompt_origin: None,
            prompt_author: None,
            kind: SessionHistoryEntryKind::Notice,
            notice_reason: None,
            merge_key: None,
            source: None,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            observed_at_ms: None,
            external_observation: None,
            attachments: Vec::new(),
            text: text.into(),
            timestamp_ms: super::unix_epoch_ms(),
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing external_provider_observed operation signature and explicit context arguments"
    )]
    pub fn external_provider_observed(
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: &str,
        kind: SessionHistoryEntryKind,
        text: impl Into<String>,
        provider: &str,
        provider_session_id: &str,
        provider_turn_id: Option<String>,
        observed_at_ms: Option<u64>,
    ) -> Self {
        let provider_turn_id = provider_turn_id
            .map(|turn_id| turn_id.trim().to_string())
            .filter(|turn_id| !turn_id.is_empty());
        Self::external_provider_observed_with_merge_key(
            session_id,
            provider_run_id,
            agent_id,
            kind,
            text,
            provider,
            provider_session_id,
            provider_turn_id.as_ref().map(|turn_id| {
                external_provider_observed_merge_key(provider, provider_session_id, turn_id)
            }),
            provider_turn_id,
            observed_at_ms,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing external_provider_observed_with_merge_key operation signature and explicit context arguments"
    )]
    pub fn external_provider_observed_with_merge_key(
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: &str,
        kind: SessionHistoryEntryKind,
        text: impl Into<String>,
        provider: &str,
        provider_session_id: &str,
        merge_key: Option<String>,
        provider_turn_id: Option<String>,
        observed_at_ms: Option<u64>,
    ) -> Self {
        let observed_at_ms = observed_at_ms.unwrap_or_else(super::unix_epoch_ms);
        let provider = normalize_external_provider_observed_provider(provider);
        let provider_session_id = provider_session_id.trim().to_string();
        let provider_turn_id = provider_turn_id
            .map(|turn_id| turn_id.trim().to_string())
            .filter(|turn_id| !turn_id.is_empty());
        Self {
            session_id: session_id.to_string(),
            provider_run_id: provider_run_id.map(str::to_string),
            agent_id: Some(agent_id.to_string()),
            source_attachment_id: Some(external_provider_source_attachment_id(&provider)),
            prompt_origin: Some(PromptOrigin::External),
            prompt_author: None,
            kind,
            notice_reason: None,
            merge_key,
            source: Some(SessionHistoryEntrySource::ExternalProviderObserved),
            external_provider: Some(provider),
            external_provider_session_id: Some(provider_session_id),
            external_provider_turn_id: provider_turn_id,
            observed_at_ms: Some(observed_at_ms),
            external_observation: None,
            attachments: Vec::new(),
            text: text.into(),
            timestamp_ms: observed_at_ms,
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing external_provider_observed_state_signal operation signature and explicit context arguments"
    )]
    pub fn external_provider_observed_state_signal(
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: &str,
        provider: &str,
        provider_session_id: &str,
        reason: &str,
        latest_merge_key: &str,
        provider_turn_id: String,
        observed_at_ms: Option<u64>,
    ) -> Self {
        let merge_key = external_provider_observed_state_merge_key(
            provider,
            provider_session_id,
            reason,
            latest_merge_key,
        );
        let mut entry = Self::external_provider_observed_with_merge_key(
            session_id,
            provider_run_id,
            agent_id,
            SessionHistoryEntryKind::ProviderStatus,
            "",
            provider,
            provider_session_id,
            Some(merge_key),
            Some(provider_turn_id),
            observed_at_ms,
        );
        entry.external_observation =
            SessionHistoryExternalObservation::for_external_provider_state_reason(reason);
        entry
    }
}

fn external_provider_source_attachment_id(provider: &str) -> String {
    format!("external:{provider}")
}

#[derive(Debug, Clone)]
pub struct SessionHistoryStore {
    root: PathBuf,
    read_delay_ms: u64,
    write_lock: Arc<Mutex<()>>,
    merge_keys: Arc<Mutex<HashMap<PathBuf, HashSet<String>>>>,
    indexed_paths: Arc<Mutex<HashSet<PathBuf>>>,
}

impl SessionHistoryStore {
    pub fn new(root: PathBuf) -> Result<Self, DaemonError> {
        Self::new_with_read_delay(root, 0)
    }

    pub fn new_with_read_delay(root: PathBuf, read_delay_ms: u64) -> Result<Self, DaemonError> {
        fs::create_dir_all(&root).map_err(|error| DaemonError::SessionHistoryFailed {
            session_id: None,
            operation: "create session history directory",
            message: error.to_string(),
        })?;
        Ok(Self {
            root,
            read_delay_ms,
            write_lock: Arc::new(Mutex::new(())),
            merge_keys: Arc::new(Mutex::new(HashMap::new())),
            indexed_paths: Arc::new(Mutex::new(HashSet::new())),
        })
    }

    pub fn load(&self, session: &RuntimeSession) -> Result<Vec<SessionHistoryEntry>, DaemonError> {
        if self.read_delay_ms > 0 {
            thread::sleep(Duration::from_millis(self.read_delay_ms));
        }
        let path = self.path_for_session(session);
        if !path.exists() {
            return Ok(Vec::new());
        }

        let file = fs::File::open(&path).map_err(|error| DaemonError::SessionHistoryFailed {
            session_id: Some(session.id().to_string()),
            operation: "open session history",
            message: error.to_string(),
        })?;
        let reader = BufReader::new(file);
        let mut entries = Vec::new();
        let mut merge_key_positions = HashMap::<String, usize>::new();
        let mut merge_keys = HashSet::new();
        for line in reader.lines() {
            let line = line.map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session.id().to_string()),
                operation: "read session history",
                message: error.to_string(),
            })?;
            if line.trim().is_empty() {
                continue;
            }
            let entry = serde_json::from_str::<SessionHistoryEntry>(&line).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: Some(session.id().to_string()),
                    operation: "decode session history",
                    message: error.to_string(),
                }
            })?;
            if let Some(merge_key) = entry.merge_key.clone() {
                merge_keys.insert(merge_key.clone());
                if let Some(position) = merge_key_positions.get(&merge_key).copied() {
                    entries[position] = entry;
                    continue;
                }
                merge_key_positions.insert(merge_key, entries.len());
            }
            entries.push(entry);
        }
        self.merge_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(path.clone(), merge_keys);
        self.indexed_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(path);
        entries.iter_mut().for_each(|entry| {
            entry.rehydrate_attachment_preview_urls();
        });
        Ok(entries
            .into_iter()
            .filter(|entry| !entry.is_external_provider_observed_state_signal())
            .collect())
    }

    pub fn append(
        &self,
        session: &RuntimeSession,
        entry: &SessionHistoryEntry,
    ) -> Result<(), DaemonError> {
        self.append_many(session, std::slice::from_ref(entry))
    }

    pub fn append_many(
        &self,
        session: &RuntimeSession,
        entries: &[SessionHistoryEntry],
    ) -> Result<(), DaemonError> {
        if entries.is_empty() {
            return Ok(());
        }
        for entry in entries {
            validate_session_history_entry_for_append(session, entry)?;
        }

        let path = self.path_for_session(session);
        let path_existed = path.exists();
        let _guard = self
            .write_lock
            .lock()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session.id().to_string()),
                operation: "lock session history append",
                message: error.to_string(),
            })?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session.id().to_string()),
                operation: "prepare session history directory",
                message: error.to_string(),
            })?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session.id().to_string()),
                operation: "open session history for append",
                message: error.to_string(),
            })?;
        for entry in entries {
            let encoded = serde_json::to_string(entry).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: Some(session.id().to_string()),
                    operation: "encode session history",
                    message: error.to_string(),
                }
            })?;
            file.write_all(encoded.as_bytes())
                .and_then(|_| file.write_all(b"\n"))
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: Some(session.id().to_string()),
                    operation: "write session history",
                    message: error.to_string(),
                })?;
        }
        drop(file);
        {
            let mut merge_keys = self
                .merge_keys
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let indexed = merge_keys.entry(path.clone()).or_default();
            indexed.extend(entries.iter().filter_map(|entry| entry.merge_key.clone()));
        }
        if !path_existed {
            self.indexed_paths
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(path.clone());
        }
        self.enforce_size_budget(session, &path)
    }
}

fn validate_session_history_entry_for_append(
    _session: &RuntimeSession,
    entry: &SessionHistoryEntry,
) -> Result<(), DaemonError> {
    entry.validate_for_history_append("append session history")
}

impl SessionHistoryStore {
    pub fn replace_by_merge_key(
        &self,
        session: &RuntimeSession,
        merge_key: &str,
        entry: &SessionHistoryEntry,
    ) -> Result<bool, DaemonError> {
        let path = self.path_for_session(session);
        if !path.exists() {
            return Ok(false);
        }
        validate_session_history_entry_for_append(session, entry)?;
        self.ensure_merge_key_index(session, &path)?;
        let replaced = self
            .merge_keys
            .lock()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session.id().to_string()),
                operation: "read session history merge-key index",
                message: error.to_string(),
            })?
            .get(&path)
            .is_some_and(|merge_keys| merge_keys.contains(merge_key));
        if !replaced {
            return Ok(false);
        }
        self.append(session, entry)?;
        Ok(true)
    }

    fn ensure_merge_key_index(
        &self,
        session: &RuntimeSession,
        path: &Path,
    ) -> Result<(), DaemonError> {
        if self
            .indexed_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(path)
        {
            return Ok(());
        }
        let _guard = self
            .write_lock
            .lock()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session.id().to_string()),
                operation: "lock legacy session history merge-key index",
                message: error.to_string(),
            })?;
        if self
            .indexed_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(path)
        {
            return Ok(());
        }
        let input = fs::File::open(path).map_err(|error| DaemonError::SessionHistoryFailed {
            session_id: Some(session.id().to_string()),
            operation: "open legacy session history merge-key index",
            message: error.to_string(),
        })?;
        let mut keys = HashSet::new();
        for line in BufReader::new(input).lines() {
            let line = line.map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session.id().to_string()),
                operation: "read legacy session history merge-key index",
                message: error.to_string(),
            })?;
            if let Some(merge_key) = serde_json::from_str::<SessionHistoryEntry>(&line)
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: Some(session.id().to_string()),
                    operation: "decode legacy session history merge-key index",
                    message: error.to_string(),
                })?
                .merge_key
            {
                keys.insert(merge_key);
            }
        }
        self.merge_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(path.to_path_buf(), keys);
        self.indexed_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(path.to_path_buf());
        Ok(())
    }

    pub fn path_for_session(&self, session: &RuntimeSession) -> PathBuf {
        self.root.join(history_file_name(session))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Deletes any legacy `<session_id>-*.jsonl` / `<session_id>.jsonl` transcript files
    /// on disk for a deleted conversation.
    pub fn delete_session_files(&self, session_id: &str) -> Result<usize, DaemonError> {
        if !self.root.exists() {
            return Ok(0);
        }
        let entries =
            fs::read_dir(&self.root).map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "read legacy session history directory",
                message: error.to_string(),
            })?;
        let prefix = format!("{session_id}-");
        let exact = format!("{session_id}.jsonl");
        let mut removed = 0usize;
        let mut failures = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str == exact || (name_str.starts_with(&prefix) && name_str.ends_with(".jsonl"))
            {
                let path = entry.path();
                match fs::remove_file(&path) {
                    Ok(()) => {
                        removed += 1;
                        self.merge_keys
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .remove(&path);
                        self.indexed_paths
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .remove(&path);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => failures.push(format!("{}: {error}", path.display())),
                }
            }
        }
        if !failures.is_empty() {
            return Err(DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "delete legacy session transcript files",
                message: failures.join("; "),
            });
        }
        Ok(removed)
    }

    /// Removes legacy transcript files belonging to sessions not in `surviving_sessions`.
    pub fn purge_orphaned_session_files(
        &self,
        surviving_sessions: &std::collections::BTreeSet<String>,
    ) -> Result<usize, DaemonError> {
        if !self.root.exists() {
            return Ok(0);
        }
        let entries =
            fs::read_dir(&self.root).map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "read legacy session history directory",
                message: error.to_string(),
            })?;
        let mut removed = 0usize;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let Some(stem) = name_str.strip_suffix(".jsonl") else {
                continue;
            };
            let session_id = stem
                .rsplit_once('-')
                .filter(|(_, ts)| !ts.is_empty() && ts.chars().all(|c| c.is_ascii_digit()))
                .map(|(sid, _)| sid)
                .unwrap_or(stem);
            if !session_id.is_empty() && !surviving_sessions.contains(session_id) {
                let path = entry.path();
                if fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    fn enforce_size_budget(
        &self,
        session: &RuntimeSession,
        path: &Path,
    ) -> Result<(), DaemonError> {
        let Ok(metadata) = fs::metadata(path) else {
            return Ok(());
        };
        if metadata.len() <= SESSION_HISTORY_HARD_MAX_BYTES {
            return Ok(());
        }
        let bytes_to_skip = metadata
            .len()
            .saturating_sub(SESSION_HISTORY_PRUNE_TARGET_BYTES);
        let temp_path = path.with_extension("jsonl.prune");
        let input = fs::File::open(path).map_err(|error| DaemonError::SessionHistoryFailed {
            session_id: Some(session.id().to_string()),
            operation: "open session history for prune",
            message: error.to_string(),
        })?;
        let mut output =
            fs::File::create(&temp_path).map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session.id().to_string()),
                operation: "create pruned session history",
                message: error.to_string(),
            })?;
        let mut skipped = 0_u64;
        let mut deleted_lines = 0_u64;
        for line in BufReader::new(input).split(b'\n') {
            let mut line = line.map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session.id().to_string()),
                operation: "read session history for prune",
                message: error.to_string(),
            })?;
            line.push(b'\n');
            if skipped < bytes_to_skip {
                skipped = skipped.saturating_add(line.len() as u64);
                deleted_lines = deleted_lines.saturating_add(1);
                continue;
            }
            output
                .write_all(&line)
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: Some(session.id().to_string()),
                    operation: "write pruned session history",
                    message: error.to_string(),
                })?;
        }
        output
            .flush()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session.id().to_string()),
                operation: "flush pruned session history",
                message: error.to_string(),
            })?;
        fs::rename(&temp_path, path).map_err(|error| DaemonError::SessionHistoryFailed {
            session_id: Some(session.id().to_string()),
            operation: "replace pruned session history",
            message: error.to_string(),
        })?;
        self.merge_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(path);
        self.indexed_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(path);
        crate::logging::warn_with_fields(
            "daemon.history",
            "pruned session history to enforce hard size budget",
            serde_json::json!({
                "session_id": session.id(),
                "path": path.display().to_string(),
                "deleted_lines": deleted_lines,
                "previous_size_bytes": metadata.len(),
                "max_size_bytes": SESSION_HISTORY_HARD_MAX_BYTES,
                "target_size_bytes": SESSION_HISTORY_PRUNE_TARGET_BYTES,
            }),
        );
        Ok(())
    }
}

fn history_file_name(session: &RuntimeSession) -> String {
    format!("{}-{}.jsonl", session.id(), session.created_at_ms())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_provider_observed_merge_keys_are_centralized() {
        assert_eq!(
            external_provider_observed_merge_key_prefix(" Codex ", " thread-1 "),
            "external:codex:thread-1:"
        );
        assert_eq!(
            external_provider_observed_merge_key(" Codex ", " thread-1 ", "item-1"),
            "external:codex:thread-1:item-1"
        );
        assert_eq!(
            parse_external_provider_observed_id("external: CODEX : thread-1 : item-1"),
            Some(ExternalProviderObservedId {
                provider: "codex".to_string(),
                provider_session_id: "thread-1".to_string(),
                provider_turn_id: "item-1".to_string(),
            })
        );
        assert_eq!(parse_external_provider_observed_id("external:codex"), None);
        assert_eq!(parse_external_provider_observed_id("prompt-1"), None);
        let observed = SessionHistoryEntry::external_provider_observed(
            "session-1",
            Some("run-1"),
            "agent-1",
            SessionHistoryEntryKind::ProviderOutput,
            "observed",
            " CODEX ",
            " thread-1 ",
            Some(" item-1 ".to_string()),
            Some(1_000),
        );
        assert_eq!(observed.external_provider.as_deref(), Some("codex"));
        assert_eq!(
            observed.external_provider_session_id.as_deref(),
            Some("thread-1")
        );
        assert_eq!(
            observed.external_provider_turn_id.as_deref(),
            Some("item-1")
        );
        assert_eq!(
            observed.merge_key.as_deref(),
            Some("external:codex:thread-1:item-1")
        );
        assert_eq!(
            external_provider_observed_state_merge_key(
                " Codex ",
                " thread-1 ",
                "settled",
                "external:codex:thread-1:item-1"
            ),
            "external:codex:thread-1:state:settled:external:codex:thread-1:item-1"
        );
        assert!(external_provider_observed_merge_key_is_state_signal(
            "codex",
            "thread-1",
            "external:codex:thread-1:state:settled:external:codex:thread-1:item-1"
        ));
        assert!(!external_provider_observed_merge_key_is_state_signal(
            "codex",
            "thread-1",
            "external:codex:thread-1:item-1"
        ));
        let state_signal = SessionHistoryEntry::external_provider_observed_state_signal(
            "session-1",
            Some("run-1"),
            "agent-1",
            "codex",
            "thread-1",
            EXTERNAL_PROVIDER_ACTIVE_PROMPT_SETTLED_REASON,
            "external:codex:thread-1:item-1",
            "item-1".to_string(),
            Some(2_000),
        );
        assert!(state_signal.is_external_provider_observed_state_signal());
        assert!(!observed.is_external_provider_observed_state_signal());
    }

    #[test]
    fn external_provider_state_reasons_define_observation_metadata() {
        assert_eq!(
            SessionHistoryExternalObservation::for_external_provider_state_reason(
                EXTERNAL_PROVIDER_ACTIVE_PROMPT_STARTED_REASON
            ),
            None
        );
        assert_eq!(
            SessionHistoryExternalObservation::for_external_provider_state_reason(
                EXTERNAL_PROVIDER_ACTIVE_PROMPT_SETTLED_REASON
            ),
            Some(SessionHistoryExternalObservation::active_prompt_settled())
        );

        let entry = SessionHistoryEntry::external_provider_observed_state_signal(
            "session-1",
            Some("run-1"),
            "agent-1",
            "codex",
            "thread-1",
            EXTERNAL_PROVIDER_ACTIVE_PROMPT_SETTLED_REASON,
            "external:codex:thread-1:item-1",
            "turn-1".to_string(),
            Some(2_000),
        );
        assert_eq!(entry.kind, SessionHistoryEntryKind::ProviderStatus);
        assert_eq!(entry.text, "");
        assert_eq!(
            entry.merge_key.as_deref(),
            Some(
                "external:codex:thread-1:state:active_prompt_settled:external:codex:thread-1:item-1"
            )
        );
        assert_eq!(entry.external_provider_turn_id.as_deref(), Some("turn-1"));
        assert_eq!(
            entry.external_observation,
            Some(SessionHistoryExternalObservation::active_prompt_settled())
        );
    }
}
