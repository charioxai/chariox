// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::mcp::CharioxMcpServerConfig;
use crate::session::DEFAULT_LOCAL_USER_ID;

use super::types::{
    AgentEndpointMode, ControlCapability, ControlCapabilityMode, ControlOperation,
    ProviderClientInterface,
};

/// Launch override Claude turns into `CLAUDE_CODE_AUTO_COMPACT_WINDOW`.
pub const MAX_CONTEXT_TOKENS_OVERRIDE: &str = "chariox.max_context_tokens";

/// Marks a run whose agent was started by another agent. It starts with the
/// context of a worker: the inbox tools and a short runtime note. The key is
/// Chariox-owned: no provider is handed it as configuration.
const SUB_AGENT_OVERRIDE: &str = "chariox.sub_agent";
/// Row 1134: the run hosts an assistant's thread (`docs/ASSISTANTS.md`).
const ASSISTANT_OVERRIDE: &str = "chariox.assistant";

pub fn overrides_mark_assistant(overrides: &BTreeMap<String, Value>) -> bool {
    overrides
        .get(ASSISTANT_OVERRIDE)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn overrides_mark_sub_agent(overrides: &BTreeMap<String, Value>) -> bool {
    overrides
        .get(SUB_AGENT_OVERRIDE)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn default_provider_owner_user_id() -> String {
    DEFAULT_LOCAL_USER_ID.to_string()
}

pub fn external_provider_session_providers() -> &'static [&'static str] {
    &super::PROVIDER_IDS
}

pub fn canonical_external_provider_session_id(
    provider: &str,
    provider_session_id: &str,
) -> Option<String> {
    let provider = provider.trim().to_ascii_lowercase();
    let provider_session_id = provider_session_id.trim();
    (!provider_session_id.is_empty() && super::PROVIDER_IDS.contains(&provider.as_str()))
        .then(|| format!("{provider}:{provider_session_id}"))
}

pub fn canonical_profile_external_provider_session_id(
    provider: &str,
    account_profile: &str,
    provider_session_id: &str,
) -> Option<String> {
    let provider = provider.trim().to_ascii_lowercase();
    let account_profile = account_profile.trim();
    let provider_session_id = provider_session_id.trim();
    (!account_profile.is_empty()
        && !provider_session_id.is_empty()
        && super::PROVIDER_IDS.contains(&provider.as_str()))
    .then(|| format!("{provider}:{account_profile}:{provider_session_id}"))
}

pub fn external_provider_import_model(provider: &str, requested_model: Option<String>) -> String {
    requested_model.unwrap_or_else(|| match provider.trim().to_ascii_lowercase().as_str() {
        "codex" => "default".to_string(),
        "claude" => "claude-sonnet-4-6".to_string(),
        _ => "default".to_string(),
    })
}

pub fn normalize_provider_resume_model(provider: &str, model: &str) -> String {
    let trimmed = model.trim();
    match provider.trim().to_ascii_lowercase().as_str() {
        "codex" => trimmed
            .strip_prefix("codex/")
            .unwrap_or(trimmed)
            .to_string(),
        "antigravity" => trimmed
            .strip_prefix("antigravity/")
            .unwrap_or(trimmed)
            .to_string(),
        _ => trimmed.to_string(),
    }
}

pub fn provider_resume_failure_notice(
    provider: &str,
    _provider_session_id: &str,
) -> Option<String> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "codex" => Some(
            "The previous Codex conversation is no longer available. The next turn will start fresh."
                .to_string(),
        ),
        "antigravity" => Some(
            "The previous Antigravity conversation is no longer available. The next turn will start fresh."
                .to_string(),
        ),
        _ => None,
    }
}

pub fn provider_uses_inferred_runtime_mcp_binding(provider: &str) -> bool {
    super::provider_descriptor(provider.trim().to_ascii_lowercase().as_str()).is_some()
}

pub fn default_provider_control_capabilities(
    provider: &str,
    has_runtime_mcp_binding: bool,
) -> Vec<ControlCapability> {
    let provider = provider.trim().to_ascii_lowercase();
    let mut capabilities = Vec::new();

    if provider_uses_inferred_runtime_mcp_binding(&provider) {
        capabilities.push(ControlCapability::new(
            ControlOperation::InterruptTurn,
            ControlCapabilityMode::Native,
        ));
        capabilities.push(ControlCapability::new(
            ControlOperation::CancelPrompt,
            ControlCapabilityMode::Native,
        ));
    }

    if provider == "dev-stub" {
        capabilities.push(ControlCapability::new(
            ControlOperation::AckWorkflowTurn,
            ControlCapabilityMode::AdapterEmulated,
        ));
        capabilities.push(ControlCapability::new(
            ControlOperation::ValidateWorkflowHandoff,
            ControlCapabilityMode::AdapterEmulated,
        ));
    } else if has_runtime_mcp_binding {
        capabilities.push(ControlCapability::new(
            ControlOperation::AckWorkflowTurn,
            ControlCapabilityMode::Mcp,
        ));
        capabilities.push(ControlCapability::new(
            ControlOperation::ValidateWorkflowHandoff,
            ControlCapabilityMode::Mcp,
        ));
    }

    capabilities
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderResumeState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opencode_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    codex_thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    antigravity_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    required_native_session: Option<super::RequiredNativeSession>,
    /// Native conversation links remembered per canonical provider family and account profile
    /// when the agent switches away, so switching back resumes the earlier conversation.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    remembered_sessions: BTreeMap<String, BTreeMap<String, RememberedSession>>,
}

/// A native conversation the agent left, with the model it last ran on: a model with a smaller
/// context window may not be able to resume its transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RememberedSession {
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

impl ProviderResumeState {
    fn normalized_account_key(account_profile: &str) -> String {
        let trimmed = account_profile.trim();
        if trimmed.is_empty() {
            "default".to_string()
        } else {
            trimmed.to_string()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.opencode_session_id.is_none()
            && self.codex_thread_id.is_none()
            && self.claude_session_id.is_none()
            && self.antigravity_session_id.is_none()
            && self.required_native_session.is_none()
    }

    pub fn is_serialization_empty(&self) -> bool {
        self.is_empty() && self.remembered_sessions.is_empty()
    }

    /// Returns only the active provider session identity for launching a provider run.
    pub fn for_launch(&self) -> Self {
        Self {
            opencode_session_id: self.opencode_session_id.clone(),
            codex_thread_id: self.codex_thread_id.clone(),
            claude_session_id: self.claude_session_id.clone(),
            antigravity_session_id: self.antigravity_session_id.clone(),
            required_native_session: self.required_native_session.clone(),
            remembered_sessions: BTreeMap::new(),
        }
    }

    /// Preserves remembered links from `previous` when an active run reports its resolved session.
    pub fn with_preserved_remembered_sessions(&self, previous: &Self) -> Self {
        let mut next = self.clone();
        for (provider, accounts) in &previous.remembered_sessions {
            let entry = next
                .remembered_sessions
                .entry(provider.clone())
                .or_default();
            for (account, session) in accounts {
                entry
                    .entry(account.clone())
                    .or_insert_with(|| session.clone());
            }
        }
        next
    }

    pub fn remembered_session_id(&self, provider: &str, account_profile: &str) -> Option<&str> {
        let family = super::canonical_provider_family(provider).unwrap_or_else(|| provider.trim());
        let account = Self::normalized_account_key(account_profile);
        self.remembered_sessions
            .get(family)
            .and_then(|accounts| accounts.get(&account))
            .map(|session| session.session_id.as_str())
    }

    fn remember_session(
        &mut self,
        provider_family: &str,
        account_profile: &str,
        model: Option<&str>,
        session_id: &str,
    ) {
        let trimmed = session_id.trim();
        if provider_family.is_empty() || trimmed.is_empty() {
            return;
        }
        self.remembered_sessions
            .entry(provider_family.to_string())
            .or_default()
            .insert(
                Self::normalized_account_key(account_profile),
                RememberedSession {
                    session_id: trimmed.to_string(),
                    model: model.map(str::to_string),
                },
            );
    }

    /// The remembered link the target can resume. It stays remembered when the target model's
    /// window is smaller than that of the model the conversation ran on: the transcript may not
    /// fit, so the target starts fresh with the kernel's own handoff.
    fn take_remembered_session(
        &mut self,
        provider_family: &str,
        account_profile: &str,
        model: Option<&str>,
    ) -> Option<String> {
        let account = Self::normalized_account_key(account_profile);
        let window = |model: Option<&str>| {
            super::model_context_window_tokens(provider_family, model.unwrap_or("default"))
        };
        let remembered = self
            .remembered_sessions
            .get(provider_family)?
            .get(&account)?;
        if window(model) < window(remembered.model.as_deref()) {
            return None;
        }
        let removed = self
            .remembered_sessions
            .get_mut(provider_family)
            .and_then(|accounts| accounts.remove(&account));
        if self
            .remembered_sessions
            .get(provider_family)
            .is_some_and(BTreeMap::is_empty)
        {
            self.remembered_sessions.remove(provider_family);
        }
        removed.map(|session| session.session_id)
    }

    pub fn required_native_session(&self) -> Option<&super::RequiredNativeSession> {
        self.required_native_session.as_ref()
    }

    pub fn requiring_native_session(
        mut self,
        provider: &str,
        session_id: &str,
        checkpoint: Option<super::NativeCheckpointBinding>,
    ) -> Self {
        self.required_native_session = Some(super::RequiredNativeSession {
            provider: provider.to_string(),
            session_id: session_id.to_string(),
            checkpoint,
        });
        self
    }

    pub fn record_native_resume_accepted(&mut self, provider: &str, session_id: &str) {
        if self
            .required_native_session
            .as_ref()
            .is_some_and(|required| {
                required.provider == provider && required.session_id == session_id
            })
        {
            self.required_native_session = None;
        }
    }

    fn required_without_provider(&self, provider: &str) -> Option<super::RequiredNativeSession> {
        self.required_native_session
            .as_ref()
            .filter(|required| required.provider != provider)
            .cloned()
    }

    pub fn from_opencode_session_id(session_id: impl Into<String>) -> Self {
        let mut state = Self::default();
        state.set_opencode_session_id(session_id);
        state
    }

    pub fn from_codex_thread_id(thread_id: impl Into<String>) -> Self {
        let mut state = Self::default();
        state.set_codex_thread_id(thread_id);
        state
    }

    pub fn from_claude_session_id(session_id: impl Into<String>) -> Self {
        let mut state = Self::default();
        state.set_claude_session_id(session_id);
        state
    }

    pub fn from_antigravity_session_id(session_id: impl Into<String>) -> Self {
        let mut state = Self::default();
        state.set_antigravity_session_id(session_id);
        state
    }

    pub fn opencode_session_id(&self) -> Option<&str> {
        self.opencode_session_id.as_deref()
    }

    pub fn codex_thread_id(&self) -> Option<&str> {
        self.codex_thread_id.as_deref()
    }

    pub fn claude_session_id(&self) -> Option<&str> {
        self.claude_session_id.as_deref()
    }

    pub fn antigravity_session_id(&self) -> Option<&str> {
        self.antigravity_session_id.as_deref()
    }

    pub fn provider_session_id(&self, provider: &str) -> Option<&str> {
        match provider.trim().to_ascii_lowercase().as_str() {
            "codex" => self.codex_thread_id(),
            "opencode" => self.opencode_session_id(),
            "claude" => self.claude_session_id(),
            "antigravity" => self.antigravity_session_id(),
            _ => None,
        }
    }

    pub fn set_opencode_session_id(&mut self, session_id: impl Into<String>) {
        self.opencode_session_id = Some(session_id.into());
    }

    pub fn set_codex_thread_id(&mut self, thread_id: impl Into<String>) {
        self.codex_thread_id = Some(thread_id.into());
    }

    pub fn set_claude_session_id(&mut self, session_id: impl Into<String>) {
        self.claude_session_id = Some(session_id.into());
    }

    pub fn set_antigravity_session_id(&mut self, session_id: impl Into<String>) {
        self.antigravity_session_id = Some(session_id.into());
    }

    pub fn set_provider_session_id(
        &mut self,
        provider: &str,
        session_id: impl Into<String>,
    ) -> bool {
        let session_id = session_id.into();
        match provider.trim().to_ascii_lowercase().as_str() {
            "codex" => self.set_codex_thread_id(session_id),
            "opencode" => self.set_opencode_session_id(session_id),
            "claude" => self.set_claude_session_id(session_id),
            "antigravity" => self.set_antigravity_session_id(session_id),
            _ => return false,
        }
        true
    }

    pub fn without_opencode_session_id(&self) -> Self {
        Self {
            opencode_session_id: None,
            codex_thread_id: self.codex_thread_id.clone(),
            claude_session_id: self.claude_session_id.clone(),
            antigravity_session_id: self.antigravity_session_id.clone(),
            required_native_session: self.required_without_provider("opencode"),
            remembered_sessions: self.remembered_sessions.clone(),
        }
    }

    pub fn without_codex_thread_id(&self) -> Self {
        Self {
            opencode_session_id: self.opencode_session_id.clone(),
            codex_thread_id: None,
            claude_session_id: self.claude_session_id.clone(),
            antigravity_session_id: self.antigravity_session_id.clone(),
            required_native_session: self.required_without_provider("codex"),
            remembered_sessions: self.remembered_sessions.clone(),
        }
    }

    pub fn without_claude_session_id(&self) -> Self {
        Self {
            opencode_session_id: self.opencode_session_id.clone(),
            codex_thread_id: self.codex_thread_id.clone(),
            claude_session_id: None,
            antigravity_session_id: self.antigravity_session_id.clone(),
            required_native_session: self.required_without_provider("claude"),
            remembered_sessions: self.remembered_sessions.clone(),
        }
    }

    pub fn without_antigravity_session_id(&self) -> Self {
        Self {
            opencode_session_id: self.opencode_session_id.clone(),
            codex_thread_id: self.codex_thread_id.clone(),
            claude_session_id: self.claude_session_id.clone(),
            antigravity_session_id: None,
            required_native_session: self.required_without_provider("antigravity"),
            remembered_sessions: self.remembered_sessions.clone(),
        }
    }

    pub fn without_provider_session_id(&self, provider: &str) -> Self {
        match provider.trim().to_ascii_lowercase().as_str() {
            "codex" => self.without_codex_thread_id(),
            "opencode" => self.without_opencode_session_id(),
            "claude" => self.without_claude_session_id(),
            "antigravity" => self.without_antigravity_session_id(),
            _ => self.clone(),
        }
    }

    /// The resume state an agent keeps across a profile change. Every official
    /// harness resumes its native session under another model or effort, so the
    /// provider keeps the whole conversation; a different provider or account
    /// cannot read that session, so the kernel remembers the outgoing link per
    /// `(provider, account)` and restores any earlier link for the target.
    pub fn after_profile_change(
        &self,
        from_provider: &str,
        from_account_profile: &str,
        from_model: Option<&str>,
        to_provider: &str,
        to_account_profile: &str,
        to_model: Option<&str>,
    ) -> Self {
        let from_family =
            super::canonical_provider_family(from_provider).unwrap_or_else(|| from_provider.trim());
        let to_family =
            super::canonical_provider_family(to_provider).unwrap_or_else(|| to_provider.trim());
        let same_provider = super::canonical_provider_family(from_provider)
            .is_some_and(|family| super::canonical_provider_family(to_provider) == Some(family));
        if same_provider
            && Self::normalized_account_key(from_account_profile)
                == Self::normalized_account_key(to_account_profile)
        {
            return self.clone();
        }
        let mut next = self
            .without_provider_session_id(from_family)
            .without_provider_session_id(to_family);
        if let Some(session_id) = self.provider_session_id(from_family) {
            next.remember_session(from_family, from_account_profile, from_model, session_id);
        }
        if let Some(restored) =
            next.take_remembered_session(to_family, to_account_profile, to_model)
        {
            let _ = next.set_provider_session_id(to_family, restored);
        }
        next
    }

    pub fn replacement_after_provider_resume_failure(
        &self,
        provider: &str,
        operation: &str,
    ) -> Option<Self> {
        self.provider_session_id(provider)?;
        if self.required_native_session.is_some() {
            return None;
        }
        match (
            provider.trim().to_ascii_lowercase().as_str(),
            operation.trim(),
        ) {
            ("codex", "codex_thread_resume" | "thread/resume") => {
                Some(self.without_provider_session_id(provider))
            }
            ("antigravity", "antigravity_session_not_found") => {
                Some(self.without_provider_session_id(provider))
            }
            ("opencode", "provider_stream/network_error") => {
                Some(self.without_provider_session_id(provider))
            }
            ("opencode", "provider_stream/empty_idle_assistant") => {
                Some(self.without_provider_session_id(provider))
            }
            ("opencode", "provider_stream/compaction_failed") => {
                Some(self.without_provider_session_id(provider))
            }
            _ => None,
        }
    }

    pub fn with_opencode_resume_state(&self, opencode_resume_state: &Self) -> Self {
        Self {
            opencode_session_id: opencode_resume_state.opencode_session_id.clone(),
            required_native_session: self.required_native_session.clone(),
            codex_thread_id: self.codex_thread_id.clone(),
            claude_session_id: self.claude_session_id.clone(),
            antigravity_session_id: self.antigravity_session_id.clone(),
            remembered_sessions: self.remembered_sessions.clone(),
        }
    }

    pub fn from_external_provider_session(
        provider: &str,
        provider_session_id: impl Into<String>,
    ) -> Self {
        match provider.trim().to_ascii_lowercase().as_str() {
            "codex" => Self::from_codex_thread_id(provider_session_id),
            "opencode" => Self::from_opencode_session_id(provider_session_id),
            "claude" => Self::from_claude_session_id(provider_session_id),
            "antigravity" => Self::from_antigravity_session_id(provider_session_id),
            _ => Self::default(),
        }
    }

    pub fn external_provider_sessions(&self) -> Vec<(&'static str, &str)> {
        let mut sessions = Vec::new();
        if let Some(provider_session_id) = self.codex_thread_id() {
            sessions.push(("codex", provider_session_id));
        }
        if let Some(provider_session_id) = self.claude_session_id() {
            sessions.push(("claude", provider_session_id));
        }
        if let Some(provider_session_id) = self.opencode_session_id() {
            sessions.push(("opencode", provider_session_id));
        }
        if let Some(provider_session_id) = self.antigravity_session_id() {
            sessions.push(("antigravity", provider_session_id));
        }
        sessions
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalProviderObservedCursor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_merge_key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub chariox_owned_observed_prompt_turn_ids: BTreeSet<String>,
}

impl ExternalProviderObservedCursor {
    pub fn new(
        last_observed_turn_id: Option<String>,
        last_observed_at_ms: Option<u64>,
        last_observed_merge_key: Option<String>,
    ) -> Self {
        Self {
            last_observed_turn_id,
            last_observed_at_ms,
            last_observed_merge_key,
            chariox_owned_observed_prompt_turn_ids: BTreeSet::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.last_observed_turn_id.is_none()
            && self.last_observed_at_ms.is_none()
            && self.last_observed_merge_key.is_none()
            && self.chariox_owned_observed_prompt_turn_ids.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalProviderImportMetadata {
    pub external_provider_session_id: String,
    pub external_provider: String,
    pub external_provider_session_provider_id: String,
    #[serde(default = "default_external_provider_account_profile")]
    pub account_profile: String,
    #[serde(
        default,
        skip_serializing_if = "ExternalProviderObservedCursor::is_empty"
    )]
    pub observed_cursor: ExternalProviderObservedCursor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_at_ms: Option<u64>,
    pub imported_at_ms: u64,
}

impl ExternalProviderImportMetadata {
    pub fn observed_history(
        external_provider_session_id: impl Into<String>,
        external_provider: impl Into<String>,
        external_provider_session_provider_id: impl Into<String>,
    ) -> Self {
        let external_provider = external_provider.into().trim().to_ascii_lowercase();
        let external_provider_session_provider_id = external_provider_session_provider_id
            .into()
            .trim()
            .to_string();
        let external_provider_session_id = external_provider_session_id.into().trim().to_string();
        let external_provider_session_id = canonical_profile_external_provider_session_id(
            &external_provider,
            "default",
            &external_provider_session_provider_id,
        )
        .unwrap_or(external_provider_session_id);
        Self {
            external_provider_session_id,
            external_provider,
            external_provider_session_provider_id,
            account_profile: "default".to_string(),
            observed_cursor: ExternalProviderObservedCursor::default(),
            last_observed_turn_id: None,
            last_observed_at_ms: None,
            imported_at_ms: crate::session::unix_epoch_ms(),
        }
    }

    pub fn observed_history_for_profile(
        external_provider: impl Into<String>,
        account_profile: &str,
        external_provider_session_provider_id: impl Into<String>,
    ) -> Self {
        let external_provider = external_provider.into().trim().to_ascii_lowercase();
        let provider_session_id = external_provider_session_provider_id
            .into()
            .trim()
            .to_string();
        let external_provider_session_id = canonical_profile_external_provider_session_id(
            &external_provider,
            account_profile,
            &provider_session_id,
        )
        .or_else(|| {
            canonical_external_provider_session_id(&external_provider, &provider_session_id)
        })
        .unwrap_or_else(|| format!("{external_provider}:{provider_session_id}"));
        Self {
            external_provider_session_id,
            external_provider,
            external_provider_session_provider_id: provider_session_id,
            account_profile: account_profile.to_string(),
            observed_cursor: ExternalProviderObservedCursor::default(),
            last_observed_turn_id: None,
            last_observed_at_ms: None,
            imported_at_ms: crate::session::unix_epoch_ms(),
        }
    }

    pub fn with_cursor(mut self, cursor: ExternalProviderObservedCursor) -> Self {
        self.last_observed_turn_id = cursor.last_observed_turn_id.clone();
        self.last_observed_at_ms = cursor.last_observed_at_ms;
        self.observed_cursor = cursor;
        self
    }

    pub fn same_observed_provider_session(&self, other: &Self) -> bool {
        self.external_provider_session_id == other.external_provider_session_id
            && self.external_provider == other.external_provider
            && self.account_profile == other.account_profile
            && self.external_provider_session_provider_id
                == other.external_provider_session_provider_id
    }

    pub fn import_order_key(&self) -> (u64, &str) {
        (
            self.imported_at_ms,
            self.external_provider_session_id.as_str(),
        )
    }
}

fn default_external_provider_account_profile() -> String {
    "default".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchProviderRequest {
    pub session_id: String,
    pub agent_id: Option<String>,
    #[serde(skip)]
    pub fixture_agent_alias: Option<String>,
    #[serde(default = "default_provider_owner_user_id")]
    pub owner_user_id: String,
    pub adapter_key: String,
    pub provider: String,
    pub account_profile: String,
    pub model: String,
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    pub working_directory: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspace_live_sync_roots: Vec<PathBuf>,
    /// Execution-bound skill cache a managed provider may read; never serialized.
    #[serde(skip)]
    pub skill_cache_roots: Vec<PathBuf>,
    #[serde(skip)]
    pub agent_cli_endpoint: Option<String>,
    pub runtime_mcp_binding: Option<RuntimeMcpBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<CharioxMcpServerConfig>,
    #[serde(
        default,
        skip_serializing_if = "crate::extension::RemoteExtensionManifest::is_empty"
    )]
    pub remote_extension_manifest: crate::extension::RemoteExtensionManifest,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_config_overrides: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider_env_remove: Vec<String>,
    /// Host-local account-root environment resolved from `account_profile`.
    /// It is never serialized across client or relay boundaries; each
    /// execution kernel resolves the stable profile id against its registry.
    #[serde(skip)]
    pub provider_account_env: BTreeMap<String, String>,
    /// MP-08/MP-10/MP-11: execution-kernel account authority, derived from
    /// its current lease binding on every preparation/reload. Clients cannot
    /// supply it and provider runs do not persist a stale namespace decision.
    #[serde(skip)]
    pub provider_account_owner_user_id: Option<String>,
    /// Selected kernel-local namespace survives subsequent preparation passes.
    #[serde(skip)]
    pub resolved_provider_account: Option<crate::account_profile::ResolvedProviderAccount>,
    /// Vault-resolved values for this in-flight launch. This is excluded from
    /// every serialized request shape and uses a redacted debug projection.
    #[serde(skip)]
    pub provider_credential_env: super::ProviderCredentialEnvironment,
    /// Non-secret Project Environment `PATH` and `CHARIOX_*_BIN` overrides for
    /// resolving and running this Room's provider CLI without kernel-wide env mutation.
    #[serde(skip)]
    pub provider_cli_env: super::executable_resolution::ProviderCliEnvironment,
    #[serde(skip)]
    pub project_environment_revision: Option<String>,
    /// Host-side preparation HOME/PATH supplied by the kernel for an
    /// environment setup discovery or validation turn. This never crosses a
    /// provider request boundary; it is applied to the fresh runtime launch.
    #[serde(skip)]
    pub preparation_environment: Option<(String, String)>,
    /// Kernel-supplied local endpoint for the agent CLI. It grants no authority on its own.
    #[serde(skip)]
    pub local_access_socket: Option<PathBuf>,
    /// A process given a kernel credential (a job) runs `chariox` by name, so its
    /// namespace gets the command, read-only, wherever the command is installed.
    #[serde(skip)]
    pub chariox_command: bool,
    /// Host-local Node.js for Claude hooks resolved once off async worker threads and locks before
    /// launch (`None` = not pre-resolved yet, `Some(Some(path))` = resolved executable,
    /// `Some(None)` = no trusted Node found, fall back to plain `node`).
    #[serde(skip)]
    pub resolved_hook_node: Option<Option<PathBuf>>,
    #[serde(
        default,
        skip_serializing_if = "ProviderWriteAccessMode::is_unrestricted"
    )]
    pub write_access_mode: ProviderWriteAccessMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<AgentExecutionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_level: Option<AgentPermissionLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_state: Option<ProviderResumeState>,
    #[serde(skip)]
    pub native_checkpoint: Option<super::ProviderNativeCheckpoint>,
    #[serde(skip)]
    pub agent_move_preparation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "ProviderClientInterface::is_chariox")]
    pub client_interface: ProviderClientInterface,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider_import: Option<ExternalProviderImportMetadata>,
    /// Runtime-only: this launch reruns one failed turn on an agent substitute.
    #[serde(skip)]
    pub turn_substitute: Option<TurnSubstitute>,
}

/// Marks a provider run that reruns the failed turn `prompt_id` on an agent
/// substitute. `tried` lists the substitutes this turn has run on, in order;
/// the last is this run's. The run serves only that turn; the next turn
/// starts on the agent's configured profile again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSubstitute {
    pub prompt_id: String,
    pub tried: Vec<crate::agent::AgentSubstituteProfile>,
}

impl TurnSubstitute {
    /// The turn a workflow node's substitute serves: the node run, whose
    /// output follow-ups continue the same turn on the same provider session.
    pub fn workflow_node_turn(workflow_node_run_id: &str) -> String {
        format!("pending:{workflow_node_run_id}")
    }

    /// The turn `prompt` belongs to: its workflow node run, or the prompt itself.
    pub fn turn_of(prompt: &crate::session::PromptQueueItem) -> String {
        prompt
            .workflow_node_run_id()
            .map_or_else(|| prompt.id().to_string(), Self::workflow_node_turn)
    }

    /// Whether `prompt` is part of the turn this substitute was admitted for.
    pub fn serves(&self, prompt: &crate::session::PromptQueueItem) -> bool {
        self.prompt_id == prompt.id() || self.prompt_id == Self::turn_of(prompt)
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentExecutionMode {
    #[default]
    Build,
    Plan,
}

impl AgentExecutionMode {
    pub fn is_build(&self) -> bool {
        matches!(self, Self::Build)
    }

    /// A plan-mode agent cannot start a build-mode child; build may start either.
    pub fn permits(self, child: Self) -> bool {
        self == Self::Build || child == Self::Plan
    }

    /// The lower of two modes: what an agent may run in under both limits.
    pub fn lower(self, other: Self) -> Self {
        if self.permits(other) {
            other
        } else {
            self
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "build" => Some(Self::Build),
            "plan" => Some(Self::Plan),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Plan => "plan",
        }
    }
}

impl fmt::Display for AgentExecutionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentPermissionLevel {
    Required,
    #[default]
    Yolo,
}

impl AgentPermissionLevel {
    pub fn is_yolo(&self) -> bool {
        matches!(self, Self::Yolo)
    }

    /// An agent that must ask cannot start a child that does not ask.
    pub fn permits(self, child: Self) -> bool {
        self == Self::Yolo || child == Self::Required
    }

    /// The lower of two levels: what an agent may do under both limits.
    pub fn lower(self, other: Self) -> Self {
        if self.permits(other) {
            other
        } else {
            self
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "required" => Some(Self::Required),
            "yolo" => Some(Self::Yolo),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Yolo => "yolo",
        }
    }
}

impl fmt::Display for AgentPermissionLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderWriteAccessMode {
    #[default]
    Unrestricted,
    WorkspaceLiveSyncManaged,
    WorkspaceLiveSyncTracked,
}

impl ProviderWriteAccessMode {
    pub fn is_unrestricted(&self) -> bool {
        matches!(self, Self::Unrestricted)
    }

    pub fn requires_workspace_live_sync(&self) -> bool {
        matches!(self, Self::WorkspaceLiveSyncManaged)
    }

    pub fn tracks_workspace_live_sync(&self) -> bool {
        matches!(self, Self::WorkspaceLiveSyncTracked)
    }

    pub fn uses_workspace_live_sync(&self) -> bool {
        self.requires_workspace_live_sync() || self.tracks_workspace_live_sync()
    }

    pub fn from_config_mode(mode: crate::config::WorkspaceLiveSyncMode) -> Self {
        match mode {
            crate::config::WorkspaceLiveSyncMode::Managed => Self::WorkspaceLiveSyncManaged,
            crate::config::WorkspaceLiveSyncMode::Tracked => Self::WorkspaceLiveSyncTracked,
            crate::config::WorkspaceLiveSyncMode::Unrestricted => Self::Unrestricted,
        }
    }
}

impl LaunchProviderRequest {
    pub fn new(
        session_id: impl Into<String>,
        adapter_key: impl Into<String>,
        provider: impl Into<String>,
        account_profile: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            agent_id: None,
            fixture_agent_alias: None,
            owner_user_id: default_provider_owner_user_id(),
            adapter_key: adapter_key.into(),
            provider: provider.into(),
            account_profile: account_profile.into(),
            model: model.into(),
            variant: None,
            service_tier: None,
            working_directory: None,
            workspace_live_sync_roots: Vec::new(),
            skill_cache_roots: Vec::new(),
            agent_cli_endpoint: None,
            runtime_mcp_binding: None,
            mcp_servers: Vec::new(),
            remote_extension_manifest: crate::extension::RemoteExtensionManifest::default(),
            provider_config_overrides: BTreeMap::new(),
            provider_env_remove: Vec::new(),
            provider_account_env: BTreeMap::new(),
            provider_account_owner_user_id: None,
            resolved_provider_account: None,
            provider_credential_env: super::ProviderCredentialEnvironment::default(),
            provider_cli_env: super::executable_resolution::ProviderCliEnvironment::default(),
            project_environment_revision: None,
            preparation_environment: None,
            local_access_socket: None,
            chariox_command: false,
            resolved_hook_node: None,
            write_access_mode: ProviderWriteAccessMode::Unrestricted,
            execution_mode: None,
            permission_level: None,
            resume_state: None,
            native_checkpoint: None,
            agent_move_preparation: None,
            structured_endpoint: None,
            client_interface: ProviderClientInterface::Chariox,
            external_provider_import: None,
            turn_substitute: None,
        }
    }

    pub fn with_variant(mut self, variant: Option<String>) -> Self {
        self.variant = variant.and_then(|value| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_string())
        });
        self
    }

    pub fn with_service_tier(mut self, service_tier: Option<String>) -> Self {
        self.service_tier = service_tier.and_then(|value| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_string())
        });
        self
    }

    pub fn with_agent_id(mut self, agent_id: impl Into<String>) -> Self {
        self.agent_id = Some(agent_id.into());
        self
    }

    pub fn with_owner_user_id(mut self, owner_user_id: impl Into<String>) -> Self {
        self.owner_user_id = owner_user_id.into();
        self
    }

    /// Marks a launch that reruns one turn on a substitute. The agent's saved
    /// provider sessions belong to its configured profile, so the substitute
    /// resumes only its own session for this turn, the one a restart
    /// interrupted, or starts a new one (`Some(empty)` suppresses the agent's
    /// during launch preparation) and receives the conversation as a context
    /// handoff.
    pub fn with_turn_substitute(
        mut self,
        turn_substitute: Option<(TurnSubstitute, ProviderResumeState)>,
    ) -> Self {
        if let Some((turn, resume_state)) = turn_substitute {
            self.resume_state = Some(resume_state);
            self.turn_substitute = Some(turn);
        }
        self
    }

    pub fn with_working_directory(mut self, working_directory: PathBuf) -> Self {
        self.working_directory = Some(working_directory);
        self
    }

    pub fn with_workspace_live_sync_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.workspace_live_sync_roots = roots;
        self
    }

    pub fn with_skill_cache_root(mut self, root: PathBuf) -> Self {
        self.skill_cache_roots = vec![root];
        self
    }

    pub fn with_runtime_mcp_binding(mut self, binding: RuntimeMcpBinding) -> Self {
        self.runtime_mcp_binding = Some(binding);
        self
    }

    pub fn with_mcp_servers(mut self, mcp_servers: Vec<CharioxMcpServerConfig>) -> Self {
        self.mcp_servers = mcp_servers;
        self
    }

    pub fn with_remote_extension_manifest(
        mut self,
        manifest: crate::extension::RemoteExtensionManifest,
    ) -> Self {
        self.remote_extension_manifest = manifest;
        self
    }

    pub fn with_provider_config_override(mut self, key: impl Into<String>, value: Value) -> Self {
        self.provider_config_overrides.insert(key.into(), value);
        self
    }

    /// Where the provider compacts the conversation, for the providers that take
    /// it; nothing is set when the agent has none.
    pub fn with_max_context_tokens(self, max_context_tokens: Option<u64>) -> Self {
        let Some(tokens) = max_context_tokens else {
            return self;
        };
        match crate::provider::canonical_provider_family(&self.provider) {
            Some("claude") => self.with_provider_config_override(
                MAX_CONTEXT_TOKENS_OVERRIDE,
                serde_json::json!(tokens),
            ),
            // Codex reads its own config key from the thread configuration.
            Some("codex") => self.with_provider_config_override(
                "model_auto_compact_token_limit",
                serde_json::json!(tokens),
            ),
            _ => self,
        }
    }

    /// What the agent's own settings decide about its provider run.
    pub fn with_agent_settings(mut self, agent: &crate::agent::AgentInstance) -> Self {
        if super::is_structured_fixture(&self.adapter_key, &self.model) {
            self.fixture_agent_alias = agent.alias().map(str::to_owned);
        }
        self.with_max_context_tokens(agent.max_context_tokens())
            .with_sub_agent(agent.is_sub_agent())
    }

    /// Row 1134: an assistant's run gets the assistant's instructions instead of a Room agent's.
    pub fn with_assistant(self) -> Self {
        self.with_provider_config_override(ASSISTANT_OVERRIDE, serde_json::json!(true))
    }

    /// Every provider's worker starts with the short worker note.
    pub fn with_sub_agent(self, is_sub_agent: bool) -> Self {
        if !is_sub_agent {
            return self;
        }
        self.with_provider_config_override(SUB_AGENT_OVERRIDE, serde_json::json!(true))
    }

    pub fn with_provider_config_overrides(mut self, overrides: BTreeMap<String, Value>) -> Self {
        self.provider_config_overrides = overrides;
        self
    }

    pub fn with_provider_env_remove(mut self, env_remove: Vec<String>) -> Self {
        self.provider_env_remove = env_remove;
        self
    }

    pub fn with_provider_account_env(mut self, environment: BTreeMap<String, String>) -> Self {
        self.provider_account_env = environment;
        self
    }

    pub fn with_provider_credential_env(
        mut self,
        environment: super::ProviderCredentialEnvironment,
    ) -> Self {
        self.provider_credential_env = environment;
        self
    }

    pub fn with_preparation_environment(
        mut self,
        home: impl Into<String>,
        path: impl Into<String>,
    ) -> Self {
        self.preparation_environment = Some((home.into(), path.into()));
        self
    }

    pub fn with_workspace_live_sync_managed(mut self) -> Self {
        self.write_access_mode = ProviderWriteAccessMode::WorkspaceLiveSyncManaged;
        self
    }

    pub fn with_workspace_live_sync_mode(
        mut self,
        mode: crate::config::WorkspaceLiveSyncMode,
    ) -> Self {
        self.write_access_mode = ProviderWriteAccessMode::from_config_mode(mode);
        self
    }

    pub fn with_execution_mode(mut self, execution_mode: AgentExecutionMode) -> Self {
        self.execution_mode = Some(execution_mode);
        self
    }

    pub fn with_permission_level(mut self, permission_level: AgentPermissionLevel) -> Self {
        self.permission_level = Some(permission_level);
        self
    }

    pub fn requires_workspace_live_sync(&self) -> bool {
        self.write_access_mode.requires_workspace_live_sync()
    }

    pub fn tracks_workspace_live_sync(&self) -> bool {
        self.write_access_mode.tracks_workspace_live_sync()
    }

    pub fn uses_workspace_live_sync(&self) -> bool {
        self.write_access_mode.uses_workspace_live_sync()
    }

    pub fn with_native_checkpoint(mut self, checkpoint: super::ProviderNativeCheckpoint) -> Self {
        self.native_checkpoint = Some(checkpoint);
        self
    }

    pub fn with_native_checkpoint_binding(
        mut self,
        binding: super::NativeCheckpointBinding,
    ) -> Self {
        let mut state = self.resume_state.take().unwrap_or_default();
        state.required_native_session = Some(binding.requirement());
        self.resume_state = Some(state);
        self
    }

    pub fn with_resume_state(mut self, resume_state: ProviderResumeState) -> Self {
        self.resume_state = (!resume_state.is_empty()).then_some(resume_state);
        self
    }

    pub fn with_structured_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.structured_endpoint = Some(endpoint.into());
        self
    }

    pub fn with_client_interface(mut self, client_interface: ProviderClientInterface) -> Self {
        self.client_interface = client_interface;
        self
    }

    pub fn with_external_provider_import(mut self, import: ExternalProviderImportMetadata) -> Self {
        self.external_provider_import = Some(import);
        self
    }

    pub fn matches_existing_run_selection(&self, run: &super::RuntimeProviderRun) -> bool {
        run.project_environment_revision() == self.project_environment_revision.as_deref()
            && run.session_id() == self.session_id
            && run.agent_instance_id() == self.agent_id.as_deref()
            && run.owner_user_id() == self.owner_user_id
            && run.adapter_key() == self.adapter_key
            && run.provider() == self.provider
            && run.account_profile() == self.account_profile
            && run.model() == self.model
            && run.variant() == self.variant.as_deref()
            && run.service_tier() == self.service_tier.as_deref()
            && run.client_interface() == self.client_interface
            && run.working_directory() == self.working_directory.as_ref()
            && run.write_access_mode() == self.write_access_mode
            && run.execution_mode() == self.execution_mode.unwrap_or_default()
            && run.permission_level() == self.permission_level.unwrap_or_default()
            && run.provider_config_overrides() == &self.provider_config_overrides
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeMcpBinding {
    pub server_url: String,
    pub auth_token: String,
}

impl RuntimeMcpBinding {
    pub fn new(server_url: impl Into<String>, auth_token: impl Into<String>) -> Self {
        Self {
            server_url: server_url.into(),
            auth_token: auth_token.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderLaunchResult {
    pub endpoint_mode: AgentEndpointMode,
    pub process_label: String,
    pub pty_target: Option<String>,
    pub pty_program: Option<String>,
    pub pty_args: Vec<String>,
    pub pty_env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pty_env_remove: Vec<String>,
    pub working_directory: Option<PathBuf>,
    pub structured_endpoint: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{
        default_provider_control_capabilities, external_provider_import_model,
        normalize_provider_resume_model, provider_resume_failure_notice,
        provider_uses_inferred_runtime_mcp_binding, ExternalProviderImportMetadata,
        LaunchProviderRequest, ProviderResumeState,
    };
    use crate::provider::{ControlCapabilityMode, ControlOperation};
    use zeroize::Zeroizing;

    #[test]
    fn only_a_claude_run_of_an_agent_another_agent_started_is_marked_a_sub_agent() {
        let agent = |parent: Option<&str>| {
            let mut agent = crate::agent::AgentInstance::new(
                "agent-2",
                "agent-2",
                "session-1",
                None,
                "claude",
                None,
                None,
                None,
                crate::agent::GridPosition::new(0, 0, 1, 1),
            );
            agent.set_parent_agent(parent.map(crate::agent::AgentRef::local));
            agent
        };
        let marked = |provider: &str, agent: &crate::agent::AgentInstance| {
            super::overrides_mark_sub_agent(
                &LaunchProviderRequest::new("session-1", provider, provider, "default", "model")
                    .with_agent_settings(agent)
                    .provider_config_overrides,
            )
        };
        assert!(marked("claude", &agent(Some("agent-1"))));
        assert!(!marked("claude", &agent(None)));
        assert!(marked("codex", &agent(Some("agent-1"))));
        assert!(marked("opencode", &agent(Some("agent-1"))));
        assert!(!marked("codex", &agent(None)));
    }

    #[test]
    fn provider_credentials_are_absent_from_wire_and_debug_shapes() {
        let mut credentials = super::super::ProviderCredentialEnvironment::default();
        credentials.insert(
            "CLAUDE_CODE_OAUTH_TOKEN",
            Zeroizing::new("setup-token-secret".to_string()),
        );
        let request = LaunchProviderRequest::new("session-1", "claude", "claude", "work", "sonnet")
            .with_provider_credential_env(credentials);

        let encoded = serde_json::to_string(&request).expect("launch request should serialize");
        let debug = format!("{request:?}");
        assert!(!encoded.contains("CLAUDE_CODE_OAUTH_TOKEN"));
        assert!(!encoded.contains("setup-token-secret"));
        assert!(!debug.contains("CLAUDE_CODE_OAUTH_TOKEN"));
        assert!(!debug.contains("setup-token-secret"));
    }

    #[test]
    fn launch_request_tracks_managed_workspace_live_sync_mode() {
        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "default")
                .with_workspace_live_sync_managed();

        assert!(request.requires_workspace_live_sync());
        let json = serde_json::to_value(&request).expect("request should serialize");
        assert_eq!(json["write_access_mode"], "workspace_live_sync_managed");
    }

    #[test]
    fn launch_request_tracks_tracked_workspace_live_sync_mode() {
        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "default")
                .with_workspace_live_sync_mode(crate::config::WorkspaceLiveSyncMode::Tracked);

        assert!(!request.requires_workspace_live_sync());
        assert!(request.tracks_workspace_live_sync());
        let json = serde_json::to_value(&request).expect("request should serialize");
        assert_eq!(json["write_access_mode"], "workspace_live_sync_tracked");
    }

    #[test]
    fn external_provider_import_identity_ignores_cursor_and_import_time() {
        let mut first =
            ExternalProviderImportMetadata::observed_history("codex:thread-1", "codex", "thread-1");
        first.imported_at_ms = 1;
        let mut second = first
            .clone()
            .with_cursor(super::ExternalProviderObservedCursor {
                last_observed_turn_id: Some("turn-2".to_string()),
                last_observed_at_ms: Some(2),
                last_observed_merge_key: Some("merge-2".to_string()),
                chariox_owned_observed_prompt_turn_ids: std::collections::BTreeSet::new(),
            });
        second.imported_at_ms = 2;
        let different =
            ExternalProviderImportMetadata::observed_history("codex:thread-2", "codex", "thread-2");

        assert!(first.same_observed_provider_session(&second));
        assert!(!first.same_observed_provider_session(&different));
        assert_eq!(first.import_order_key(), (1, "codex:default:thread-1"));
    }

    #[test]
    fn external_provider_import_identity_is_canonicalized() {
        let import = ExternalProviderImportMetadata::observed_history(
            " Codex : stale-thread ",
            " Codex ",
            " thread-1 ",
        );

        assert_eq!(
            import.external_provider_session_id,
            "codex:default:thread-1"
        );
        assert_eq!(import.external_provider, "codex");
        assert_eq!(import.external_provider_session_provider_id, "thread-1");
    }

    #[test]
    fn external_provider_import_model_uses_provider_contract_defaults() {
        assert_eq!(
            external_provider_import_model("codex", None),
            "default".to_string()
        );
        assert_eq!(
            external_provider_import_model(" Codex ", None),
            "default".to_string()
        );
        assert_eq!(
            external_provider_import_model("claude", None),
            "claude-sonnet-4-6".to_string()
        );
        assert_eq!(
            external_provider_import_model("opencode", None),
            "default".to_string()
        );
        assert_eq!(
            external_provider_import_model("unknown", None),
            "default".to_string()
        );
        assert_eq!(
            external_provider_import_model("claude", Some("custom-model".to_string())),
            "custom-model".to_string()
        );
    }

    #[test]
    fn provider_resume_state_maps_provider_keys_to_session_ids() {
        let mut state = ProviderResumeState::from_codex_thread_id("codex-thread");
        state.set_claude_session_id("claude-session");
        state.set_opencode_session_id("opencode-session");

        assert_eq!(state.provider_session_id(" Codex "), Some("codex-thread"));
        assert_eq!(state.provider_session_id("CLAUDE"), Some("claude-session"));
        assert_eq!(
            state.provider_session_id("opencode"),
            Some("opencode-session")
        );
        assert_eq!(state.provider_session_id("unknown"), None);
    }

    #[test]
    fn provider_resume_state_removes_only_requested_provider_session() {
        let mut state = ProviderResumeState::from_codex_thread_id("codex-thread");
        state.set_claude_session_id("claude-session");
        state.set_opencode_session_id("opencode-session");

        let without_codex = state.without_provider_session_id("codex");
        assert_eq!(without_codex.codex_thread_id(), None);
        assert_eq!(without_codex.claude_session_id(), Some("claude-session"));
        assert_eq!(
            without_codex.opencode_session_id(),
            Some("opencode-session")
        );

        assert_eq!(
            state
                .without_provider_session_id("unknown")
                .provider_session_id("codex"),
            Some("codex-thread")
        );
    }

    #[test]
    fn provider_resume_state_keeps_the_native_session_across_a_model_change() {
        let mut state = ProviderResumeState::from_codex_thread_id("thread-1");
        state.set_claude_session_id("claude-1");

        let model_change = state.after_profile_change("codex", "work", None, "codex", "work", None);
        let account_change =
            state.after_profile_change("codex", "work", None, "codex", "personal", None);
        let provider_change =
            state.after_profile_change("codex", "work", None, "claude", "work", None);

        assert_eq!(model_change.codex_thread_id(), Some("thread-1"));
        assert_eq!(account_change.codex_thread_id(), None);
        assert_eq!(account_change.claude_session_id(), Some("claude-1"));
        assert_eq!(provider_change.codex_thread_id(), None);
        assert_eq!(provider_change.claude_session_id(), None);
    }

    // MP-08 / MP-10 / MP-11: provider mode names must not retain another account's conversation.
    #[test]
    fn provider_resume_state_clears_claude_modes_across_accounts() {
        for from in ["claude", "claude-p", "claude-headless"] {
            for to in ["claude", "claude-p", "claude-headless"] {
                let mut state = ProviderResumeState::from_claude_session_id("previous-account");
                state.set_codex_thread_id("unrelated-thread");
                let changed = state.after_profile_change(from, "work", None, to, "personal", None);
                assert_eq!(changed.claude_session_id(), None, "{from} -> {to}");
                assert_eq!(changed.codex_thread_id(), Some("unrelated-thread"));
            }
        }
    }

    #[test]
    fn provider_resume_state_clears_both_families_across_claude_modes() {
        for mode in ["claude-p", "claude-headless"] {
            let mut state = ProviderResumeState::from_claude_session_id("claude-account");
            state.set_codex_thread_id("codex-account");
            for (from, to) in [("codex", mode), (mode, "codex")] {
                let changed = state.after_profile_change(from, "work", None, to, "personal", None);
                assert!(changed.is_empty(), "{from} -> {to}");
            }
        }
    }

    #[test]
    fn provider_resume_state_preserves_same_account_across_claude_modes() {
        let state = ProviderResumeState::from_claude_session_id("same-account");
        assert_eq!(
            state.after_profile_change("claude-p", "work", None, "claude-headless", "work", None),
            state
        );
    }

    #[test]
    fn row_463_provider_resume_state_restores_conversation_link_when_switching_back() {
        let initial = ProviderResumeState::from_claude_session_id("claude-default-1");

        // Accidental tap to another provider and right back without running a turn.
        let switched_to_codex =
            initial.after_profile_change("claude", "default", None, "codex", "default", None);
        assert!(switched_to_codex.is_empty());
        assert!(!switched_to_codex.is_serialization_empty());
        assert_eq!(
            switched_to_codex.remembered_session_id("claude", "default"),
            Some("claude-default-1")
        );
        assert!(switched_to_codex.for_launch().is_serialization_empty());

        // Survives durable JSON serialization while switched away.
        let persisted: ProviderResumeState =
            serde_json::from_slice(&serde_json::to_vec(&switched_to_codex).unwrap()).unwrap();
        let back_to_claude =
            persisted.after_profile_change("codex", "default", None, "claude", "default", None);
        assert_eq!(back_to_claude.claude_session_id(), Some("claude-default-1"));
        assert_eq!(back_to_claude.codex_thread_id(), None);
        assert!(back_to_claude
            .remembered_session_id("claude", "default")
            .is_none());

        // Running a turn on the second provider keeps both links when bouncing back and forth.
        let codex_active = ProviderResumeState::from_codex_thread_id("codex-default-1")
            .with_preserved_remembered_sessions(&switched_to_codex);
        let back_from_codex =
            codex_active.after_profile_change("codex", "default", None, "claude", "default", None);
        assert_eq!(
            back_from_codex.claude_session_id(),
            Some("claude-default-1")
        );
        assert_eq!(back_from_codex.codex_thread_id(), None);
        assert_eq!(
            back_from_codex.remembered_session_id("codex", "default"),
            Some("codex-default-1")
        );
        let back_to_codex = back_from_codex
            .after_profile_change("claude", "default", None, "codex", "default", None);
        assert_eq!(back_to_codex.codex_thread_id(), Some("codex-default-1"));
        assert_eq!(back_to_codex.claude_session_id(), None);

        // Switching accounts on the same provider isolates links per account and restores on return.
        let work_claude =
            back_from_codex.after_profile_change("claude", "default", None, "claude", "work", None);
        assert_eq!(work_claude.claude_session_id(), None);
        assert_eq!(
            work_claude.remembered_session_id("claude", "default"),
            Some("claude-default-1")
        );
        let work_with_session = ProviderResumeState::from_claude_session_id("claude-work-1")
            .with_preserved_remembered_sessions(&work_claude);
        let back_to_default_claude = work_with_session
            .after_profile_change("claude", "work", None, "claude", "default", None);
        assert_eq!(
            back_to_default_claude.claude_session_id(),
            Some("claude-default-1")
        );
        assert_eq!(
            back_to_default_claude.remembered_session_id("claude", "work"),
            Some("claude-work-1")
        );
    }

    #[test]
    fn row_463_a_smaller_window_never_resumes_a_conversation_of_a_larger_one() {
        let large = ProviderResumeState::from_claude_session_id("claude-large")
            .after_profile_change(
                "claude",
                "default",
                Some("sonnet"),
                "codex",
                "default",
                Some("gpt-6"),
            );
        let back_on = |state: &ProviderResumeState, model: Option<&str>| {
            state.after_profile_change(
                "codex",
                "default",
                Some("gpt-6"),
                "claude",
                "default",
                model,
            )
        };

        let smaller = back_on(&large, Some("haiku"));
        assert_eq!(smaller.claude_session_id(), None);
        assert_eq!(
            smaller.remembered_session_id("claude", "default"),
            Some("claude-large"),
            "a model with the larger window can still return to it"
        );
        for model in [Some("sonnet"), Some("opus"), None] {
            assert_eq!(
                back_on(&large, model).claude_session_id(),
                Some("claude-large"),
                "{model:?}"
            );
        }

        // The model survives a restart, and a conversation of the smaller window resumes on both.
        let persisted: ProviderResumeState =
            serde_json::from_slice(&serde_json::to_vec(&large).unwrap()).unwrap();
        assert_eq!(back_on(&persisted, Some("haiku")).claude_session_id(), None);
        let small = ProviderResumeState::from_claude_session_id("claude-small")
            .after_profile_change("claude", "default", Some("haiku"), "codex", "default", None);
        for model in ["haiku", "sonnet"] {
            assert_eq!(
                back_on(&small, Some(model)).claude_session_id(),
                Some("claude-small"),
                "{model}"
            );
        }
    }

    #[test]
    fn provider_resume_state_from_external_provider_session_normalizes_provider_key() {
        assert_eq!(
            ProviderResumeState::from_external_provider_session(" Codex ", "thread-1")
                .codex_thread_id(),
            Some("thread-1")
        );
        assert_eq!(
            ProviderResumeState::from_external_provider_session("CLAUDE", "session-1")
                .claude_session_id(),
            Some("session-1")
        );
        assert!(
            ProviderResumeState::from_external_provider_session("unknown", "session-1").is_empty()
        );
    }

    #[test]
    fn provider_resume_state_replacement_after_resume_failure_is_provider_policy() {
        let mut state = ProviderResumeState::from_codex_thread_id("codex-thread");
        state.set_opencode_session_id("opencode-session");

        let replacement = state
            .replacement_after_provider_resume_failure("codex", "codex_thread_resume")
            .expect("Codex resume failures should clear the stale Codex thread id");

        assert_eq!(replacement.codex_thread_id(), None);
        assert_eq!(replacement.opencode_session_id(), Some("opencode-session"));
        assert_eq!(
            state.replacement_after_provider_resume_failure("codex", "other_operation"),
            None
        );
        assert!(state
            .replacement_after_provider_resume_failure("codex", "thread/resume")
            .is_some_and(|replacement| replacement.codex_thread_id().is_none()));
        assert_eq!(
            state.replacement_after_provider_resume_failure("opencode", "codex_thread_resume"),
            None
        );
        let replacement = state
            .replacement_after_provider_resume_failure("opencode", "provider_stream/network_error")
            .expect("OpenCode stream failures should retire the failed provider session");
        assert_eq!(replacement.opencode_session_id(), None);
        assert_eq!(replacement.codex_thread_id(), Some("codex-thread"));
        let notice = provider_resume_failure_notice("codex", "codex-thread").unwrap();
        assert_eq!(notice, "The previous Codex conversation is no longer available. The next turn will start fresh.");
        assert!(!notice.contains("codex-thread"));
        assert_eq!(
            provider_resume_failure_notice("opencode", "session-1"),
            None
        );
    }

    #[test]
    fn provider_resume_model_normalization_is_provider_contract_policy() {
        assert_eq!(
            normalize_provider_resume_model("codex", " codex/gpt-test "),
            "gpt-test"
        );
        assert_eq!(
            normalize_provider_resume_model("claude", " claude/sonnet "),
            "claude/sonnet"
        );
    }

    #[test]
    fn provider_control_capability_defaults_are_provider_contract_policy() {
        assert!(provider_uses_inferred_runtime_mcp_binding("codex"));
        assert!(provider_uses_inferred_runtime_mcp_binding("CLAUDE"));
        assert!(provider_uses_inferred_runtime_mcp_binding("opencode"));
        assert!(!provider_uses_inferred_runtime_mcp_binding("dev-stub"));

        let codex = default_provider_control_capabilities("codex", true);
        assert!(codex.iter().any(|capability| {
            capability.operation() == ControlOperation::InterruptTurn
                && capability.mode() == ControlCapabilityMode::Native
        }));
        assert!(codex.iter().any(|capability| {
            capability.operation() == ControlOperation::CancelPrompt
                && capability.mode() == ControlCapabilityMode::Native
        }));
        assert!(codex.iter().any(|capability| {
            capability.operation() == ControlOperation::AckWorkflowTurn
                && capability.mode() == ControlCapabilityMode::Mcp
        }));

        let dev_stub = default_provider_control_capabilities("dev-stub", true);
        assert_eq!(
            dev_stub
                .iter()
                .filter(|capability| capability.mode() == ControlCapabilityMode::AdapterEmulated)
                .count(),
            2
        );

        assert!(default_provider_control_capabilities("unknown", false).is_empty());
    }
}
