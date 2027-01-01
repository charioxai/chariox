// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard as StdMutexGuard};

use crate::error::DaemonError;
use crate::provider::RuntimeProviderRun;

pub mod brief;
pub mod brief_refresh;
pub mod builder;
pub mod facts;
pub mod protection;
pub mod remote;
use builder::{
    load_agent_conversation, load_agent_conversation_after_clear,
    load_agent_conversation_after_clear_with_source_limit,
    load_agent_conversation_after_sequence, load_agent_conversation_with_source_limit,
    AgentConversation,
};

const HIDDEN_HANDOFF_SUFFIX: &str = "The active user request is supplied separately.";
/// The packet's share of the target model's window, and the bytes it allows
/// per token: conservative, since code and paths tokenize densely.
const HANDOFF_WINDOW_PERCENT: u64 = 15;
const HANDOFF_BYTES_PER_TOKEN: u64 = crate::skill::resolver::BYTES_PER_TOKEN;
/// The prompt-prefix transport's cap, whatever the window.
const MAX_PROMPT_HANDOFF_BYTES: u64 = 256_000;

#[derive(Debug, Clone)]
pub struct PendingAgentContextHandoff {
    pub source_provider: String,
    pub source_model: String,
    pub target_provider_run_id: Option<String>,
    pub target_provider: String,
    pub target_account_profile: String,
    pub target_model: Option<String>,
    /// Captured from the target launch environment; internal, not serialized.
    target_1m_context_disabled: bool,
    conversation: AgentConversation,
    /// Derived from history for a provider switch, so it carries the agent's
    /// handoff brief.
    pub derived: bool,
    /// Durable epoch captured for this prepared compaction packet.
    compaction_revision: Option<u64>,
    /// True only when the target run actually resumes the compacted native
    /// session (holding the provider's own `/compact` summary), never for a
    /// fresh-session fallback that must reconstruct from kernel history.
    same_session_compaction: bool,
    /// Explicit snapshots cannot outlive the Room policy that protected them.
    pub room_revision: Option<u64>,
}

/// Explicit handoffs for runs that start outside the agent's own conversation:
/// a fork target and a turn substitute. Profile switches need no entry; the
/// kernel derives them from history at dispatch.
#[derive(Debug, Clone, Default)]
pub struct PendingAgentContextHandoffStore {
    inner: Arc<StdMutex<BTreeMap<String, PendingAgentContextHandoff>>>,
    /// Each agent's run known to hold its conversation, so later prompts to it
    /// skip the history checks and the derived handoff is delivered once.
    conversation_runs: Arc<StdMutex<BTreeMap<String, ConversationRun>>>,
    /// Agents whose brief is being brought up to date: one fold at a time each.
    folding_briefs: Arc<StdMutex<std::collections::BTreeSet<String>>>,
    /// Unsupported brief models are remembered only for this kernel lifetime,
    /// and only for the selected provider account and exact model.
    unavailable_brief_models: Arc<StdMutex<std::collections::BTreeSet<(String, String, String)>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ConversationRun {
    run_id: String,
    provider_session_id: Option<String>,
}

impl ConversationRun {
    fn from_run(run: &RuntimeProviderRun) -> Self {
        Self {
            run_id: run.id().to_string(),
            provider_session_id: native_session_id(run).map(str::to_string),
        }
    }
}

pub fn native_session_id(run: &RuntimeProviderRun) -> Option<&str> {
    run.provider_session_id()
        .or_else(|| run.resume_state().provider_session_id(run.adapter_key()))
}

impl PendingAgentContextHandoffStore {
    /// Claims the agent's brief fold; false while another fold runs.
    pub fn begin_brief_fold(&self, session_id: &str, agent_id: &str) -> bool {
        self.folding_briefs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(pending_handoff_key(session_id, agent_id))
    }

    pub fn end_brief_fold(&self, session_id: &str, agent_id: &str) {
        self.folding_briefs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&pending_handoff_key(session_id, agent_id));
    }

    pub fn brief_model_is_unavailable(&self, run: &RuntimeProviderRun) -> bool {
        self.unavailable_brief_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&(
                run.provider().to_string(),
                run.account_profile().to_string(),
                run.model().to_string(),
            ))
    }

    pub fn remember_unavailable_brief_model(&self, run: &RuntimeProviderRun) {
        self.unavailable_brief_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert((
                run.provider().to_string(),
                run.account_profile().to_string(),
                run.model().to_string(),
            ));
    }

    fn write(&self) -> StdMutexGuard<'_, BTreeMap<String, PendingAgentContextHandoff>> {
        self.inner
            .lock()
            .expect("pending agent context handoff mutex poisoned")
    }

    pub fn set(&self, session_id: &str, agent_id: &str, mut handoff: PendingAgentContextHandoff) {
        // A stored handoff waits for its run; it does not keep the history it was read from.
        handoff.conversation.source_events = None;
        self.write()
            .insert(pending_handoff_key(session_id, agent_id), handoff);
    }

    pub fn clear(&self, session_id: &str, agent_id: &str) {
        self.write()
            .remove(&pending_handoff_key(session_id, agent_id));
    }

    pub fn peek_matching(
        &self,
        session_id: &str,
        agent_id: &str,
        target_run: &RuntimeProviderRun,
    ) -> Option<PendingAgentContextHandoff> {
        self.write()
            .get(&pending_handoff_key(session_id, agent_id))
            .filter(|handoff| handoff.matches_target(target_run))
            .cloned()
    }

    fn run_holds_conversation(
        &self,
        session_id: &str,
        agent_id: &str,
        run: &RuntimeProviderRun,
    ) -> bool {
        self.conversation_runs
            .lock()
            .expect("agent conversation run mutex poisoned")
            .get(&pending_handoff_key(session_id, agent_id))
            .is_some_and(|holder| holder == &ConversationRun::from_run(run))
    }

    fn note_run_holds_conversation(
        &self,
        session_id: &str,
        agent_id: &str,
        run: &RuntimeProviderRun,
    ) {
        self.conversation_runs
            .lock()
            .expect("agent conversation run mutex poisoned")
            .insert(
                pending_handoff_key(session_id, agent_id),
                ConversationRun::from_run(run),
            );
    }

    pub fn consume_matching(
        &self,
        session_id: &str,
        agent_id: &str,
        target_run: &RuntimeProviderRun,
    ) -> Option<PendingAgentContextHandoff> {
        let key = pending_handoff_key(session_id, agent_id);
        let mut handoffs = self.write();
        if handoffs
            .get(&key)
            .is_some_and(|handoff| handoff.matches_target(target_run))
        {
            handoffs.remove(&key)
        } else {
            None
        }
    }
}

impl PendingAgentContextHandoff {
    /// A packet that fits keeps the verbatim history alone: a stored brief
    /// would only repeat it, maybe stale. A harness that writes briefs gets
    /// the stored one only when its packet needs one.
    fn with_stored_brief_where_needed(mut self, target_run: &RuntimeProviderRun) -> Self {
        if brief_refresh::writes_handoff_briefs(target_run) {
            let brief = self.conversation.brief.take();
            if self.needs_brief() {
                self.conversation.brief = brief;
            }
        }
        self
    }

    pub fn needs_brief(&self) -> bool {
        self.derived
            && (self.conversation.older_history_left_out
                || !self.conversation.fits_without_brief(self.budget()))
    }

    fn matches_target(&self, target_run: &RuntimeProviderRun) -> bool {
        self.target_provider == target_run.provider()
            && self.target_account_profile == target_run.account_profile()
            && self
                .target_provider_run_id
                .as_deref()
                .is_none_or(|run_id| run_id == target_run.id())
            && self
                .target_model
                .as_deref()
                .is_none_or(|model| model == target_run.model())
    }

    /// The packet size the target allows: 15% of its model's window, within
    /// the prompt transport's cap. Same-session post-compaction recovery sizes
    /// its budget so the four essentials (running task, open questions/promises,
    /// files/places, and history-search pointer) always fit whole, followed by
    /// a small recent tail so compaction is not undone on the next turn.
    fn budget(&self) -> usize {
        let window = crate::provider::effective_model_context_window_tokens(
            &self.target_provider,
            self.target_model.as_deref().unwrap_or_default(),
            self.target_1m_context_disabled,
        );
        let window_cap = (window * HANDOFF_WINDOW_PERCENT / 100 * HANDOFF_BYTES_PER_TOKEN)
            .min(MAX_PROMPT_HANDOFF_BYTES) as usize;
        if self.same_session_compaction {
            let switch_overhead = self.switch_line().len() + 2;
            self.conversation
                .post_compaction_budget(window_cap, switch_overhead)
        } else {
            window_cap
        }
    }

    fn switch_line(&self) -> String {
        format!(
            "Provider/account switch: {} ({}) -> {} [{}] ({}).",
            self.source_provider,
            model_label(Some(&self.source_model)),
            self.target_provider,
            self.target_account_profile,
            model_label(self.target_model.as_deref()),
        )
    }

    /// The handoff as the provider reads it, in at most `max_bytes`.
    fn render(&self, max_bytes: usize) -> Option<String> {
        self.render_with(max_bytes, false)
    }

    fn render_with(&self, max_bytes: usize, compact: bool) -> Option<String> {
        let switch = self.switch_line();
        let room = max_bytes.checked_sub(switch.len() + 2)?;
        let context = if compact {
            self.conversation.render_switch_summary(room)
        } else if self.same_session_compaction {
            self.conversation.render_post_compaction(room)
        } else {
            self.conversation.render(room)
        }?;
        let handoff = format!("{context}\n\n{switch}");
        crate::logging::info_with_fields(
            "daemon.provider_context_handoff",
            "rendered the agent conversation handoff",
            serde_json::json!({
                "target_provider_run_id": self.target_provider_run_id,
                "max_bytes": max_bytes,
                "context_bytes": handoff.len(),
                "brief_bytes": self.conversation.brief.as_ref().map(String::len),
                "turn_bodies_complete": self.conversation.preserves_turn_bodies(&context),
            }),
        );
        Some(handoff)
    }

    pub fn render_switch(&self, room: usize) -> String {
        let preferred = self.render(self.budget()).unwrap_or_default();
        if preferred.len() <= room {
            return preferred;
        }
        self.render_with(room, true).unwrap_or_default()
    }

    pub fn render_switch_hidden(&self, room: usize) -> String {
        let Some(room) = room.checked_sub(HIDDEN_HANDOFF_SUFFIX.len() + 2) else {
            return String::new();
        };
        let handoff = self.render_switch(room);
        if handoff.is_empty() {
            handoff
        } else {
            format!("{handoff}\n\n{HIDDEN_HANDOFF_SUFFIX}")
        }
    }

    /// The handoff as Claude native hidden context, sized to `room`: the space
    /// the turn's other hidden context leaves under the hook ceiling.
    pub fn render_hidden(&self, room: usize) -> String {
        room.min(self.budget())
            .checked_sub(HIDDEN_HANDOFF_SUFFIX.len() + 2)
            .and_then(|max_bytes| self.render(max_bytes))
            .map(|handoff| format!("{handoff}\n\n{HIDDEN_HANDOFF_SUFFIX}"))
            .unwrap_or_default()
    }
}

pub fn inject_context_handoff(prompt: &str, handoff: &PendingAgentContextHandoff) -> String {
    handoff
        .render(handoff.budget())
        .map(|context| crate::provider::encode_account_handoff(&context, prompt))
        .unwrap_or_else(|| prompt.to_string())
}

/// Like `inject_context_handoff`, but `protect` runs on the handoff alone: it
/// is the product's replay of other turns, while the prompt is the user's text.
pub fn inject_protected_context_handoff(
    prompt: &str,
    handoff: &PendingAgentContextHandoff,
    protect: impl FnOnce(String) -> Result<String, DaemonError>,
) -> Result<String, DaemonError> {
    Ok(match handoff.render(handoff.budget()) {
        Some(context) => crate::provider::encode_account_handoff(&protect(context)?, prompt),
        None => prompt.to_string(),
    })
}

impl super::KernelRuntimeOwnedState {
    /// A turn substitute runs in a new provider session, and the configured
    /// profile's own session never sees the substitute's turn. Each side of
    /// that boundary gets the conversation, even when the profiles differ only
    /// in effort.
    pub fn prepare_turn_substitute_context_handoff(
        &self,
        source_run: &RuntimeProviderRun,
        target_provider_run_id: Option<&str>,
        target_provider: &str,
        target_account_profile: &str,
        target_model: Option<&str>,
    ) {
        let Some(agent_id) = source_run.agent_instance_id() else {
            return;
        };
        self.prepare_context_handoff_for_target(
            source_run,
            source_run.session_id(),
            agent_id,
            agent_id,
            target_provider_run_id,
            (target_provider, target_account_profile, target_model, false),
        );
    }

    /// Records a durable compaction boundary before a model downshift or turn-end
    /// transition. Keeps the full switch budget until a resumed compacted native
    /// session actually consumes the boundary, so a fresh-session fallback after
    /// failed compaction never inherits the compact same-session cap.
    pub fn prepare_compacted_session_context_handoff(
        &self,
        source_run: &RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let Some(agent_id) = source_run.agent_instance_id() else {
            return Ok(());
        };
        let revision = self
            .operational_history_store
            .record_agent_compaction_boundary(
                source_run.session_id(),
                agent_id,
                source_run.provider(),
                source_run.model(),
                source_run.account_profile(),
                native_session_id(source_run),
            )?;
        self.pending_agent_context_handoffs
            .clear(source_run.session_id(), agent_id);
        let room_revision = self
            .room_secret_observations
            .revision(source_run.session_id())
            .ok();
        if let Some(conversation) = self.agent_conversation(source_run.session_id(), agent_id, None)
        {
            self.pending_agent_context_handoffs.set(
                source_run.session_id(),
                agent_id,
                PendingAgentContextHandoff {
                    source_provider: source_run.provider().to_string(),
                    source_model: source_run.model().to_string(),
                    target_provider_run_id: None,
                    target_provider: source_run.provider().to_string(),
                    target_account_profile: source_run.account_profile().to_string(),
                    target_model: None,
                    target_1m_context_disabled: crate::provider::claude_1m_context_disabled(
                        source_run,
                    ),
                    conversation,
                    derived: true,
                    compaction_revision: Some(revision),
                    same_session_compaction: false,
                    room_revision,
                },
            );
        }
        Ok(())
    }

    /// Prepares the compact post-compaction handoff right after idle `/compact`
    /// succeeded on `source_run`. Pinned to `source_run.id()` so a fresh-session
    /// fallback run never inherits the 6 KB same-session cap via `peek_matching`.
    pub fn prepare_post_compaction_handoff(
        &self,
        source_run: &RuntimeProviderRun,
    ) -> Result<Option<PendingAgentContextHandoff>, DaemonError> {
        let Some(agent_id) = source_run.agent_instance_id() else {
            return Ok(None);
        };
        let revision = self
            .operational_history_store
            .record_agent_compaction_boundary(
                source_run.session_id(),
                agent_id,
                source_run.provider(),
                source_run.model(),
                source_run.account_profile(),
                native_session_id(source_run),
            )?;
        self.pending_agent_context_handoffs
            .clear(source_run.session_id(), agent_id);
        let room_revision = self
            .room_secret_observations
            .revision(source_run.session_id())
            .ok();
        let Some(mut conversation) = self.agent_conversation_with_source_limit(
            source_run.session_id(),
            agent_id,
            None,
            builder::POST_COMPACTION_SOURCE_BYTES,
        ) else {
            return Ok(None);
        };
        conversation.brief = self.stored_handoff_brief(source_run.session_id(), agent_id);
        let handoff = PendingAgentContextHandoff {
            source_provider: source_run.provider().to_string(),
            source_model: source_run.model().to_string(),
            target_provider_run_id: Some(source_run.id().to_string()),
            target_provider: source_run.provider().to_string(),
            target_account_profile: source_run.account_profile().to_string(),
            target_model: None,
            target_1m_context_disabled: crate::provider::claude_1m_context_disabled(source_run),
            conversation,
            derived: true,
            compaction_revision: Some(revision),
            same_session_compaction: true,
            room_revision,
        }
        .with_stored_brief_where_needed(source_run);
        self.pending_agent_context_handoffs
            .set(source_run.session_id(), agent_id, handoff.clone());
        Ok(Some(handoff))
    }

    pub fn prepare_agent_fork_context_handoff(
        &self,
        source_run: &RuntimeProviderRun,
        target_agent_id: &str,
        target_run: &RuntimeProviderRun,
    ) {
        if source_run.session_id() != target_run.session_id() {
            return;
        }
        let source_agent_id = source_run.agent_instance_id().unwrap_or(target_agent_id);
        self.prepare_context_handoff_for_target(
            source_run,
            target_run.session_id(),
            source_agent_id,
            target_agent_id,
            Some(target_run.id()),
            (
                target_run.provider(),
                target_run.account_profile(),
                Some(target_run.model()),
                false,
            ),
        );
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing prepare_provider_switch_context_handoff_for_target operation signature and explicit context arguments"
    )]
    fn prepare_context_handoff_for_target(
        &self,
        source_run: &RuntimeProviderRun,
        session_id: &str,
        source_history_agent_id: &str,
        agent_id: &str,
        target_provider_run_id: Option<&str>,
        target_context: (&str, &str, Option<&str>, bool),
    ) {
        let (target_provider, target_account_profile, target_model, derived) = target_context;
        self.pending_agent_context_handoffs
            .clear(session_id, agent_id);
        let room_revision = self.room_secret_observations.revision(session_id).ok();
        if let Some(conversation) =
            self.agent_conversation(session_id, source_history_agent_id, None)
        {
            self.pending_agent_context_handoffs.set(
                session_id,
                agent_id,
                PendingAgentContextHandoff {
                    source_provider: source_run.provider().to_string(),
                    source_model: source_run.model().to_string(),
                    target_provider_run_id: target_provider_run_id.map(str::to_string),
                    target_provider: target_provider.to_string(),
                    target_account_profile: target_account_profile.to_string(),
                    target_model: target_model.map(str::to_string),
                    target_1m_context_disabled: false,
                    conversation,
                    derived,
                    compaction_revision: None,
                    same_session_compaction: false,
                    room_revision,
                },
            );
        }
    }

    pub(super) fn agent_clear_boundary(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<crate::history::AgentClearBoundary>, DaemonError> {
        self.operational_history_store
            .load_agent_clear_boundary(session_id, agent_id)
            .inspect_err(|error| {
                crate::logging::warn_with_fields(
                    "daemon.provider_context_handoff",
                    "failed to load the agent's clear boundary",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "error": error.to_string(),
                    }),
                );
            })
    }

    /// Commits the explicit `/clear` boundary once a non-steering `/clear` prompt
    /// settles cleanly: wipes cached handoffs, remembered native sessions, and any
    /// unrotated pre-`/clear` native session ID, and marks any unrotated live run
    /// stale so non-rotating providers (Codex, OpenCode, Antigravity) retire once
    /// idle and start a fresh run/thread/session on the next turn. Stored history
    /// stays intact.
    pub fn apply_completed_explicit_clear(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        prompt_text: &str,
        provider_run_id: Option<&str>,
    ) {
        if !crate::history::is_explicit_clear_prompt(prompt_text) {
            return;
        }
        let pre_clear_session = self
            .operational_history_store
            .latest_provider_session_before_prompt(session_id, agent_id, prompt_id)
            .ok()
            .flatten();
        if let Err(error) = self
            .operational_history_store
            .record_agent_clear_boundary(session_id, agent_id, prompt_id)
        {
            crate::logging::warn_with_fields(
                "daemon.provider_context_handoff",
                "failed to record the agent's explicit /clear boundary",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "prompt_id": prompt_id,
                    "error": error.to_string(),
                }),
            );
            return;
        }
        self.pending_agent_context_handoffs
            .clear(session_id, agent_id);
        let live_run_id = provider_run_id.map(str::to_string).or_else(|| {
            self.provider_store
                .get_run_for_agent(session_id, agent_id)
                .map(|run| run.id().to_string())
        });
        let live_run = live_run_id
            .as_deref()
            .and_then(|run_id| self.provider_store.get_run(run_id).ok());
        let live_run_session = live_run
            .as_ref()
            .and_then(|run| run.provider_session_id().map(str::to_string));
        // Only Claude natively rotates its provider session on /clear, and even then only
        // when the live session ID never answered this agent before /clear (so switching
        // Codex T1 -> Claude -> Codex T1 -> /clear or returning to an old Claude session
        // can never look rotated just because the last pre-clear answer was another provider).
        let live_run_is_claude = live_run.as_ref().is_some_and(|run| {
            crate::provider::canonical_provider_family(run.provider()) == Some("claude")
        });
        let session_used_before_clear = live_run_session.as_deref().is_some_and(|current| {
            pre_clear_session.as_deref() == Some(current)
                || self
                    .operational_history_store
                    .load_session_events(session_id, Some(agent_id))
                    .map(|events| {
                        events.iter().any(|event| {
                            event.prompt_id.as_deref() != Some(prompt_id)
                                && event.provider_session_id.as_deref() == Some(current)
                        })
                    })
                    .unwrap_or(true)
        });
        let rotated_native_session =
            live_run_is_claude && live_run_session.is_some() && !session_used_before_clear;
        let agent_provider =
            self.agent_store.get_agent(agent_id).ok().map(|agent| {
                crate::provider::adapter_key_for_provider(agent.provider()).to_string()
            });
        let stale_session = if rotated_native_session {
            None
        } else {
            live_run_session.as_deref().or(pre_clear_session.as_deref())
        };
        let stale_provider_session = agent_provider.as_deref().zip(stale_session);
        if let Err(error) = self
            .agent_store
            .clear_provider_resume_after_explicit_clear_durably(
                &self.durable_state_store,
                agent_id,
                stale_provider_session,
                provider_run_id,
            )
        {
            crate::logging::warn_with_fields(
                "daemon.provider_context_handoff",
                "failed to clear remembered native sessions after /clear",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "prompt_id": prompt_id,
                    "error": error.to_string(),
                }),
            );
        }
        if let Some(run_id) = live_run_id.as_deref() {
            let mut updated_projection = None;
            {
                let mut providers = self.provider_store.write();
                if let Ok(run) = providers.get_run_mut(run_id) {
                    let mut next_resume = run.resume_state().for_launch();
                    if !rotated_native_session {
                        if next_resume.required_native_session().is_none() {
                            next_resume =
                                next_resume.without_provider_session_id(run.adapter_key());
                            run.set_provider_session_id(None);
                        }
                        // Providers that do not rotate their native session on /clear (Codex,
                        // OpenCode, Antigravity, or an unrotated Claude run) still hold pre-clear
                        // conversation state in their live process. Mark ONLY this run stale so
                        // turn-end settlement retires it once idle (without interrupting active,
                        // queued, or background work) and starts a clean process for the next turn.
                        run.mark_settings_stale();
                    }
                    run.set_resume_state(next_resume);
                    run.set_usage(crate::provider::ProviderRunTokenUsage::default());
                    updated_projection = Some(run.clone());
                }
            }
            if let Some(updated) = updated_projection {
                self.provider_run_projection.update(updated);
            }
        }
    }

    fn agent_conversation(
        &self,
        session_id: &str,
        agent_id: &str,
        dispatching_prompt_id: Option<&str>,
    ) -> Option<AgentConversation> {
        self.agent_conversation_with_source_limit(
            session_id,
            agent_id,
            dispatching_prompt_id,
            builder::MAX_HANDOFF_SOURCE_BYTES,
        )
    }

    fn agent_conversation_with_source_limit(
        &self,
        session_id: &str,
        agent_id: &str,
        dispatching_prompt_id: Option<&str>,
        source_bytes: usize,
    ) -> Option<AgentConversation> {
        // Propagate read errors conservatively: never fall back to "no clear boundary"
        // and leak pre-clear conversation history into a handoff.
        let clear = self.agent_clear_boundary(session_id, agent_id).ok()?;
        let loaded = match clear {
            Some(clear) => load_agent_conversation_after_clear_with_source_limit(
                &self.operational_history_store,
                session_id,
                agent_id,
                clear.sequence,
                clear.prompt_id.as_deref(),
                dispatching_prompt_id,
                &self.room_secret_observations,
                source_bytes,
            ),
            None => load_agent_conversation_with_source_limit(
                &self.operational_history_store,
                session_id,
                agent_id,
                dispatching_prompt_id,
                &self.room_secret_observations,
                source_bytes,
            ),
        };
        loaded
            .map(|conversation| (!conversation.is_empty()).then_some(conversation))
            .unwrap_or_else(|error| {
                crate::logging::warn_with_fields(
                    "daemon.provider_context_handoff",
                    "failed to build the agent conversation handoff",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "error": error.to_string(),
                    }),
                );
                None
            })
    }

    fn agent_conversation_after_sequence(
        &self,
        session_id: &str,
        agent_id: &str,
        after_sequence: u64,
        dispatching_prompt_id: Option<&str>,
    ) -> Option<AgentConversation> {
        let clear = self.agent_clear_boundary(session_id, agent_id).ok()?;
        let loaded = match clear {
            Some(clear) if clear.sequence >= after_sequence => load_agent_conversation_after_clear(
                &self.operational_history_store,
                session_id,
                agent_id,
                clear.sequence,
                clear.prompt_id.as_deref(),
                dispatching_prompt_id,
                &self.room_secret_observations,
            ),
            _ => load_agent_conversation_after_sequence(
                &self.operational_history_store,
                session_id,
                agent_id,
                after_sequence,
                dispatching_prompt_id,
                &self.room_secret_observations,
            ),
        };
        loaded
            .map(|conversation| (!conversation.is_empty()).then_some(conversation))
            .unwrap_or_else(|error| {
                crate::logging::warn_with_fields(
                    "daemon.provider_context_handoff",
                    "failed to build the missed-turn catch-up for a resumed provider session",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "after_sequence": after_sequence,
                        "error": error.to_string(),
                    }),
                );
                None
            })
    }

    /// Whether the native session the agent resumes is the one that gave its latest answer. A
    /// session restored from an earlier account or provider has missed the turns since. An answer
    /// recorded without a session id counts as the resumed session's own, and so does one that
    /// cannot be read.
    pub fn resumes_latest_native_session(&self, agent: &crate::agent::AgentInstance) -> bool {
        let adapter_key = crate::provider::adapter_key_for_provider(agent.provider());
        let Some(resumed) = agent
            .provider_resume_state()
            .provider_session_id(adapter_key)
        else {
            return false;
        };
        match self
            .operational_history_store
            .load_latest_provider_output_event(agent.session_id(), agent.id())
        {
            Ok(latest) => latest
                .as_ref()
                .and_then(answered_session)
                .is_none_or(|latest| latest == resumed),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.provider_context_handoff",
                    "failed to read which provider session gave the agent's latest answer",
                    serde_json::json!({
                        "session_id": agent.session_id(),
                        "agent_id": agent.id(),
                        "error": error.to_string(),
                    }),
                );
                true
            }
        }
    }

    /// The handoff a prompt to `target_run` carries: an explicit fork or
    /// substitute handoff, otherwise the agent's conversation whenever the
    /// run's native session does not hold it yet. That covers provider and
    /// account switches, sessions a provider could not resume, and switches
    /// made while no run was live or across a restart. Delivery to the run, or
    /// the session's first answer, ends it. A steering prompt joins a turn that
    /// already carried it.
    pub fn context_handoff_for_dispatch(
        &self,
        session_id: &str,
        agent_id: &str,
        target_run: &RuntimeProviderRun,
        prompt_id: &str,
        steering: bool,
    ) -> Result<Option<PendingAgentContextHandoff>, DaemonError> {
        if steering {
            return Ok(None);
        }
        if self
            .operational_history_store
            .is_non_steering_clear_prompt(session_id, agent_id, prompt_id)
            .unwrap_or(false)
        {
            return Ok(None);
        }
        let started = std::time::Instant::now();
        // A compacted session retains its native ID while losing records.
        // Resolve its durable boundary before consulting answered-session IDs.
        if target_run.workflow_fresh_context_node_run_id().is_none()
            && target_run.turn_substitute().is_none()
        {
            if let Some(boundary) = self
                .operational_history_store
                .load_agent_compaction_boundary(
                    session_id,
                    agent_id,
                    target_run.provider(),
                    target_run.account_profile(),
                    native_session_id(target_run),
                )?
            {
                // The native session keeps Claude's own post-compaction summary. When the
                // kernel holds no earlier conversation to restore, the turn still starts
                // and the boundary stays pending for a later turn. Failing here blocked
                // the task behind a Resume card and lost the agent (row 449).
                // Only a run resuming the compacted native session carries the
                // provider's `/compact` summary and uses the compact 6 KB tail.
                let same_session_compaction = native_session_id(target_run).is_some();
                let source_bytes = if same_session_compaction {
                    builder::POST_COMPACTION_SOURCE_BYTES
                } else {
                    builder::MAX_HANDOFF_SOURCE_BYTES
                };
                let Some(mut conversation) = self.agent_conversation_with_source_limit(
                    session_id,
                    agent_id,
                    Some(prompt_id),
                    source_bytes,
                ) else {
                    crate::logging::warn_with_fields(
                        "daemon.provider_context_handoff",
                        "no retained conversation at the pending compaction boundary; the turn starts on the native session",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": agent_id,
                            "compaction_revision": boundary.revision,
                        }),
                    );
                    return Ok(None);
                };
                self.add_session_facts(session_id, agent_id, prompt_id, &mut conversation);
                conversation.brief = self.stored_handoff_brief(session_id, agent_id);
                let handoff = PendingAgentContextHandoff {
                    source_provider: boundary.source_provider,
                    source_model: boundary.source_model,
                    target_provider_run_id: Some(target_run.id().to_string()),
                    target_provider: target_run.provider().to_string(),
                    target_account_profile: target_run.account_profile().to_string(),
                    target_model: Some(target_run.model().to_string()),
                    target_1m_context_disabled: crate::provider::claude_1m_context_disabled(
                        target_run,
                    ),
                    conversation,
                    derived: true,
                    compaction_revision: Some(boundary.revision),
                    same_session_compaction,
                    room_revision: self.room_secret_observations.revision(session_id).ok(),
                }
                .with_stored_brief_where_needed(target_run);
                self.pending_agent_context_handoffs
                    .set(session_id, agent_id, handoff.clone());
                return Ok(Some(handoff));
            }
        }
        if let Some(mut handoff) = self
            .pending_agent_context_handoffs
            .peek_matching(session_id, agent_id, target_run)
        {
            let cleared_after_handoff = self
                .agent_clear_boundary(session_id, agent_id)?
                .is_some_and(|clear| {
                    clear.sequence >= handoff.conversation.history_through_sequence()
                });
            if cleared_after_handoff {
                self.pending_agent_context_handoffs
                    .clear(session_id, agent_id);
            } else {
                // A compacted session still needs its records if another model
                // was selected before this turn. Budget the packet for this run.
                if handoff.target_model.is_none() {
                    handoff.target_model = Some(target_run.model().to_string());
                }
                // A substitute is prepared after the failed turn was recorded and
                // receives that turn's prompt as its request.
                handoff.target_1m_context_disabled =
                    crate::provider::claude_1m_context_disabled(target_run);
                handoff.conversation = handoff.conversation.before_prompt(prompt_id);
                return Ok(Some(handoff));
            }
        }
        if target_run.workflow_fresh_context_node_run_id().is_some()
            || target_run.turn_substitute().is_some()
            || self
                .pending_agent_context_handoffs
                .run_holds_conversation(session_id, agent_id, target_run)
        {
            return Ok(None);
        }
        let latest = self
            .operational_history_store
            .load_latest_provider_output_event(session_id, agent_id)
            .inspect_err(|error| {
                crate::logging::warn_with_fields(
                    "daemon.provider_context_handoff",
                    "failed to read the agent's latest provider output",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "error": error.to_string(),
                    }),
                );
            })?;
        let run_session = native_session_id(target_run);
        // Output recorded without a provider session id is the target
        // session's own only when the same provider family answered it.
        let answered_without_session_id = |latest: &crate::history::HistoryEvent, run_session| {
            answered_session(latest).is_none()
                && answered_provider(latest).and_then(crate::provider::canonical_provider_family)
                    == Some(target_run.adapter_key())
                && self
                    .operational_history_store
                    .provider_session_answered_agent(session_id, agent_id, run_session)
                    .unwrap_or_else(|error| {
                        crate::logging::warn_with_fields(
                            "daemon.provider_context_handoff",
                            "failed to check whether the provider session answered the agent",
                            serde_json::json!({
                                "session_id": session_id,
                                "agent_id": agent_id,
                                "provider_session_id": run_session,
                                "error": error.to_string(),
                            }),
                        );
                        true
                    })
        };
        // Run ids restart with the kernel, so only an answer given since this
        // run started is its own. A session another session answered after
        // receives the turns it missed.
        let holds_conversation = |latest: &crate::history::HistoryEvent| {
            // Native /clear can replace the session without replacing the run.
            let same_session = answered_session(latest)
                .zip(run_session)
                .is_none_or(|(latest, current)| latest == current);
            (same_session
                && latest.provider_run_id.as_deref() == Some(target_run.id())
                && latest.timestamp_ms >= target_run.started_at_ms())
                || run_session.is_some_and(|run_session| {
                    answered_session(latest) == Some(run_session)
                        || answered_without_session_id(latest, run_session)
                })
        };
        // When the target run is resuming a native session that already answered
        // this agent earlier, send only the turns written after its last answer
        // (such as Talk live voice lines) instead of replaying the full history
        // or spawning a brief fold.
        let already_holds = latest.as_ref().is_some_and(holds_conversation);
        let resumed_after_sequence = if already_holds {
            None
        } else if let Some(run_session) = run_session {
            self.operational_history_store
                .load_latest_provider_session_output_sequence(session_id, agent_id, run_session)
                .inspect_err(|error| {
                    crate::logging::warn_with_fields(
                        "daemon.provider_context_handoff",
                        "failed to locate the resumed provider session's latest answer",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": agent_id,
                            "provider_session_id": run_session,
                            "error": error.to_string(),
                        }),
                    );
                })
                .ok()
                .flatten()
        } else {
            None
        };
        // An agent no provider ever answered has its prompts and errors to
        // carry; only an empty conversation leaves nothing to transfer.
        let conversation = if already_holds {
            None
        } else if let Some(after_sequence) = resumed_after_sequence {
            self.agent_conversation_after_sequence(
                session_id,
                agent_id,
                after_sequence,
                Some(prompt_id),
            )
        } else {
            self.agent_conversation(session_id, agent_id, Some(prompt_id))
        };
        let Some(mut conversation) = conversation else {
            self.pending_agent_context_handoffs
                .note_run_holds_conversation(session_id, agent_id, target_run);
            return Ok(None);
        };
        self.add_session_facts(session_id, agent_id, prompt_id, &mut conversation);
        // The packet carries the last stored brief only for a fresh session
        // that does not already hold earlier history; a resumed session only
        // catches up on the turns it missed.
        if resumed_after_sequence.is_none() {
            conversation.brief = self.stored_handoff_brief(session_id, agent_id);
        }
        let latest = latest.as_ref();
        if let Some(after_sequence) = resumed_after_sequence {
            crate::logging::info_with_fields(
                "daemon.provider_context_handoff",
                "catching up a resumed provider session with missed turns",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "source_provider_run_id": latest.and_then(|latest| latest.provider_run_id.as_deref()),
                    "source_provider_session_id": latest.and_then(answered_session),
                    "target_provider_run_id": target_run.id(),
                    "target_provider_session_id": run_session,
                    "after_sequence": after_sequence,
                    "derive_ms": started.elapsed().as_millis() as u64,
                }),
            );
        } else {
            crate::logging::info_with_fields(
                "daemon.provider_context_handoff",
                "transferring the agent conversation to a new provider session",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "source_provider_run_id": latest.and_then(|latest| latest.provider_run_id.as_deref()),
                    "source_provider_session_id": latest.and_then(answered_session),
                    "target_provider_run_id": target_run.id(),
                    "derive_ms": started.elapsed().as_millis() as u64,
                }),
            );
        }
        Ok(Some(
            PendingAgentContextHandoff {
                source_provider: latest
                    .and_then(|latest| latest.provider.clone())
                    .unwrap_or_default(),
                source_model: latest
                    .and_then(|latest| latest.model.clone())
                    .unwrap_or_default(),
                target_provider_run_id: Some(target_run.id().to_string()),
                target_provider: target_run.provider().to_string(),
                target_account_profile: target_run.account_profile().to_string(),
                target_model: Some(target_run.model().to_string()),
                target_1m_context_disabled: crate::provider::claude_1m_context_disabled(target_run),
                conversation,
                derived: true,
                compaction_revision: None,
                same_session_compaction: false,
                room_revision: self.room_secret_observations.revision(session_id).ok(),
            }
            .with_stored_brief_where_needed(target_run),
        ))
    }

    pub fn fresh_agent_switch_brief(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
    ) -> Result<String, DaemonError> {
        let protection = &self.room_secret_observations;
        let _guard = protection
            .barrier(&task.room_id)?
            .try_read_owned()
            .map_err(|_| DaemonError::LocalTransport {
                operation: "start a fresh agent",
                message: "Room history is being updated. Try again when it finishes.".into(),
            })?;
        protection.require(&task.room_id, false)?;
        let events = protection.protect_history_events(
            self.operational_history_store
                .load_session_events(&task.room_id, Some(&task.agent_id))?,
        );
        let request = events
            .iter()
            .rev()
            .find(|event| {
                event.kind == crate::history::HistoryEventKind::UserPrompt
                    && event.prompt_id.as_deref() == Some(task.prompt_id.as_str())
            })
            .and_then(|event| event.content.as_deref())
            .unwrap_or_default()
            .to_string();
        let prior_events = match self.agent_clear_boundary(&task.room_id, &task.agent_id)? {
            Some(boundary) => events
                .into_iter()
                .filter(|event| {
                    event.sequence > boundary.sequence
                        && boundary
                            .prompt_id
                            .as_deref()
                            .is_none_or(|clear_id| event.prompt_id.as_deref() != Some(clear_id))
                })
                .collect(),
            None => events,
        };
        let mut prior =
            AgentConversation::from_events(&prior_events).before_prompt(&task.prompt_id);
        prior.brief = self
            .protected_stored_handoff_brief(&task.room_id, &task.agent_id)?
            .map(|stored| stored.brief);
        let brief = builder::truncate_bytes(
            task.goal
                .as_ref()
                .map_or_else(|| prior.task_brief(), |goal| goal.objective.clone())
                .as_str(),
            4_000,
        );
        let request = builder::truncate_bytes(&request, 1_600);
        protection.scrub(&task.room_id, format!(
            "Continue the work using this brief from the previous agent. Check existing work before repeating it.\n\n{brief}\n\nLatest request (excerpt):\n{request}"
        ))
    }

    pub fn stall_recovery_notes(&self, room: &str, agent: &str, prompt: &str) -> Option<String> {
        const NOTES_BYTES: usize = 16_000;
        let brief = self.stored_handoff_brief(room, agent);
        match self.agent_conversation(room, agent, Some(prompt)) {
            Some(mut conversation) => {
                conversation.brief = brief;
                conversation.render(NOTES_BYTES)
            }
            None => brief,
        }
    }

    pub fn stored_handoff_brief(&self, session_id: &str, agent_id: &str) -> Option<String> {
        self.protected_stored_handoff_brief(session_id, agent_id)
            .inspect_err(|error| {
                crate::logging::warn_with_fields(
                    "daemon.provider_context_handoff",
                    "failed to load the agent's handoff brief",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "error": error.to_string(),
                    }),
                );
            })
            .ok()
            .flatten()
            .map(|stored| stored.brief)
    }

    /// All persisted brief consumers share current Room cache policy. A rejected
    /// cache cannot keep a watermark that skips the now-protected source history.
    fn protected_stored_handoff_brief(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<crate::history::AgentHandoffBrief>, crate::error::DaemonError> {
        let Some(mut stored) = self
            .operational_history_store
            .load_agent_handoff_brief(session_id, agent_id)?
        else {
            return Ok(None);
        };
        if self
            .operational_history_store
            .load_agent_clear_boundary(session_id, agent_id)?
            .is_some_and(|clear| stored.covered_through_sequence <= clear.sequence)
        {
            self.operational_history_store
                .delete_agent_handoff_brief(session_id, agent_id)?;
            return Ok(None);
        }
        match self
            .room_secret_observations
            .scrub_cached_result(session_id, stored.brief)
        {
            Ok(brief) => {
                stored.brief = brief;
                Ok(Some(stored))
            }
            Err(_) => {
                self.operational_history_store
                    .delete_agent_handoff_brief(session_id, agent_id)?;
                Ok(None)
            }
        }
    }

    /// The agent's open interactions and prompts queued behind `prompt_id`.
    fn add_session_facts(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        conversation: &mut AgentConversation,
    ) {
        let Ok(session) = self.session_store.get_session(session_id) else {
            return;
        };
        conversation.facts.open_interactions = session
            .active_interactions()
            .iter()
            .filter(|interaction| interaction.agent_id() == Some(agent_id))
            .map(|interaction| match interaction.title() {
                Some(title) => format!("{title}: {}", interaction.message()),
                None => interaction.message().to_string(),
            })
            .collect();
        let (_, queued) = self.prompt_state_owner.state_parts(&session, agent_id);
        conversation.facts.queued_prompts = queued
            .iter()
            .filter(|queued| queued.id() != prompt_id)
            .map(|queued| queued.prompt().to_string())
            .collect();
        let facts = (
            std::mem::take(&mut conversation.facts.open_interactions),
            std::mem::take(&mut conversation.facts.queued_prompts),
        );
        let (interactions, prompts) = self
            .room_secret_observations
            .scrub_cached_result(session_id, facts)
            .unwrap_or_default();
        conversation.facts.open_interactions = interactions;
        conversation.facts.queued_prompts = prompts;
    }

    pub fn prompt_with_pending_context_handoff(
        &self,
        session_id: &str,
        agent_id: &str,
        target_run: &RuntimeProviderRun,
        prompt_id: &str,
        prompt: &str,
        steering: bool,
    ) -> Result<String, DaemonError> {
        Ok(self
            .context_handoff_for_dispatch(session_id, agent_id, target_run, prompt_id, steering)?
            .map(|handoff| inject_context_handoff(prompt, &handoff))
            .unwrap_or_else(|| prompt.to_string()))
    }

    /// The run received the prompt, and with it any handoff it carried.
    pub fn consume_pending_context_handoff(
        &self,
        session_id: &str,
        agent_id: &str,
        target_run: &RuntimeProviderRun,
    ) {
        if let Some(revision) = self
            .pending_agent_context_handoffs
            .consume_matching(session_id, agent_id, target_run)
            .and_then(|handoff| handoff.compaction_revision)
        {
            if let Err(error) = self
                .operational_history_store
                .deliver_agent_compaction_boundary(session_id, agent_id, revision)
            {
                // A failed acknowledgement retains the durable boundary for retry.
                crate::logging::warn_with_fields(
                    "daemon.provider_context_handoff",
                    "failed to acknowledge compaction recovery",
                    serde_json::json!({ "session_id": session_id, "agent_id": agent_id, "error": error.to_string() }),
                );
            }
        }
        if target_run.turn_substitute().is_none() {
            self.pending_agent_context_handoffs
                .note_run_holds_conversation(session_id, agent_id, target_run);
        }
    }
}

/// The provider session an answer came from. A turn the kernel observed in the
/// provider's own transcript (as restart recovery does) names it only in its
/// observation metadata.
fn answered_session(event: &crate::history::HistoryEvent) -> Option<&str> {
    event.provider_session_id.as_deref().or_else(|| {
        event
            .metadata
            .get("external_provider_session_id")
            .and_then(serde_json::Value::as_str)
    })
}

fn answered_provider(event: &crate::history::HistoryEvent) -> Option<&str> {
    event.provider.as_deref().or_else(|| {
        event
            .metadata
            .get("external_provider")
            .and_then(serde_json::Value::as_str)
    })
}

fn pending_handoff_key(session_id: &str, agent_id: &str) -> String {
    format!("{session_id}\n{agent_id}")
}

fn model_label(model: Option<&str>) -> &str {
    let Some(model) = model else {
        return "unknown model";
    };
    if model.trim().is_empty() {
        "unknown model"
    } else {
        model
    }
}

#[cfg(test)]
mod tests {
    mod brief_protection;
    mod compaction_recovery_review;
    mod revalidation_review;
    use super::builder::MAX_HANDOFF_BYTES;
    use super::*;
    use crate::runtime::state::KernelRuntimeState;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    async fn owned_runtime_state(app: &Arc<Mutex<crate::DaemonApp>>) -> KernelRuntimeState {
        let (
            config_projection,
            session_state,
            agents,
            attachments,
            providers,
            provider_process_tracking,
            slices,
            session_state_projection,
            provider_run_projection,
            operational_history,
            durable_state,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        ) = {
            let app_locked = app.lock().await;
            (
                app_locked.config_projection_store(),
                app_locked.session_state_store(),
                app_locked.agents().clone(),
                app_locked.attachments().clone(),
                app_locked.providers().clone(),
                app_locked.provider_process_tracking_store(),
                app_locked.slices(),
                app_locked.session_state_projection_store(),
                app_locked.provider_run_projection_store(),
                app_locked.operational_history_store(),
                app_locked.durable_state_store(),
                app_locked.prompt_state_owner(),
                app_locked.active_turn_store(),
                app_locked.prompt_activity_store(),
                app_locked.prompt_workspace_claim_store(),
                app_locked.structured_output_record_store(),
                app_locked.terminal_stream_store(),
                app_locked.workflow_design_event_store(),
                app_locked.metaagent_event_store(),
                app_locked.workspace_coordinator(),
            )
        };
        KernelRuntimeState::new_with_owned_state(
            Arc::clone(app),
            config_projection,
            session_state,
            agents,
            attachments,
            providers,
            provider_process_tracking,
            slices,
            session_state_projection,
            provider_run_projection,
            operational_history,
            durable_state,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        )
    }

    // MP-08 / MP-10 / MP-11: hosted profile changes and local queue promotion
    // can use different routers over the same kernel-owned stores.
    #[tokio::test]
    async fn post_compaction_handoff_is_shared_with_another_kernel_router() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(
            1,
            "Keep the named assistant proposal separate from decisions.",
        );
        fixture.output(
            2,
            "source",
            "claude",
            Some("native"),
            "Assistant proposal: Continuity Ledger.",
        );
        let mut source = fixture
            .run("source", "claude", Some("native"))
            .projected_for_home_agent_with_id(
                "source".to_string(),
                fixture.session_id.clone(),
                fixture.agent_id.clone(),
            );
        source.set_model("sonnet");
        fixture
            .runtime
            .owned
            .prepare_compacted_session_context_handoff(&source)
            .unwrap();
        let mut target = fixture
            .run("target", "claude", Some("native"))
            .projected_for_home_agent_with_id(
                "target".to_string(),
                fixture.session_id.clone(),
                fixture.agent_id.clone(),
            );
        target.set_model("haiku");
        assert!(
            fixture
                .runtime
                .owned
                .pending_agent_context_handoffs
                .peek_matching(&fixture.session_id, &fixture.agent_id, &target)
                .is_some(),
            "source compaction must first prepare this session's handoff"
        );
        let another_router = owned_runtime_state(&fixture.runtime.app).await;
        let handoff = another_router
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &target,
                "next-turn",
                false,
            )
            .unwrap()
            .expect("the next router lost the compacted session's kernel history");
        assert!(handoff.render_hidden(24_000).contains("Continuity Ledger"));
        another_router.owned.consume_pending_context_handoff(
            &fixture.session_id,
            &fixture.agent_id,
            &target,
        );
        assert!(
            fixture
                .runtime
                .owned
                .pending_agent_context_handoffs
                .peek_matching(&fixture.session_id, &fixture.agent_id, &target)
                .is_none(),
            "delivery through another router must consume the same handoff"
        );
    }

    #[tokio::test]
    async fn post_compaction_handoff_stays_with_its_kernel() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "Keep this kernel's conversation private.");
        fixture.output(
            2,
            "source",
            "claude",
            Some("native"),
            "Assistant proposal: Continuity Ledger.",
        );
        let source = fixture
            .run("source", "claude", Some("native"))
            .projected_for_home_agent_with_id(
                "source".to_string(),
                fixture.session_id.clone(),
                fixture.agent_id.clone(),
            );
        fixture
            .runtime
            .owned
            .prepare_compacted_session_context_handoff(&source)
            .unwrap();
        let another_kernel = DerivedHandoffFixture::new().await;
        assert!(another_kernel
            .runtime
            .owned
            .pending_agent_context_handoffs
            .peek_matching(&fixture.session_id, &fixture.agent_id, &source)
            .is_none());
        assert!(fixture
            .runtime
            .owned
            .pending_agent_context_handoffs
            .peek_matching(&fixture.session_id, &fixture.agent_id, &source)
            .is_some());
    }

    #[tokio::test]
    async fn row_3205_post_compaction_handoff_carries_small_recent_tail_not_full_switch_budget() {
        let fixture = DerivedHandoffFixture::new().await;
        let filler = "invented-project-notes-".repeat(120);
        for turn in 1..=20u64 {
            fixture.user(
                turn * 2 - 1,
                &format!("Turn {turn} question about notebook {filler}"),
            );
            fixture.output(
                turn * 2,
                "source",
                "claude",
                Some("native"),
                &format!("Turn {turn} answer with details {filler}"),
            );
        }
        fixture.user(41, "Latest short question before pause: check pantry.");
        fixture.output(
            42,
            "source",
            "claude",
            Some("native"),
            "Latest short answer: pantry is stocked.",
        );
        let mut source = fixture
            .run("source", "claude", Some("native"))
            .projected_for_home_agent_with_id(
                "source".to_string(),
                fixture.session_id.clone(),
                fixture.agent_id.clone(),
            );
        source.set_model("claude-sonnet-5-5[1m]");
        fixture
            .runtime
            .owned
            .prepare_compacted_session_context_handoff(&source)
            .unwrap();
        let handoff = fixture
            .runtime
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &source,
                "next-turn-after-compact",
                false,
            )
            .unwrap()
            .expect("compacted native session should carry its compact recent tail");
        let rendered = handoff.render_hidden(256_000);
        assert!(
            rendered.len() <= 6_000,
            "post-compaction handoff must carry a small ~6 KB recent tail, not {} bytes",
            rendered.len()
        );
        assert!(
            rendered.contains("pantry is stocked"),
            "post-compaction handoff must preserve the latest turn: {rendered}"
        );
        let stored = fixture
            .runtime
            .owned
            .operational_history_store
            .load_session_events(&fixture.session_id, Some(&fixture.agent_id))
            .unwrap();
        assert!(
            stored.len() >= 42,
            "full history must stay intact on disk (found {} events)",
            stored.len()
        );
        assert!(
            rendered.contains("chariox.history.search"),
            "omitted earlier turns must point to chariox.history.search: {rendered}"
        );
    }

    #[tokio::test]
    async fn row_3205_fresh_session_fallback_after_failed_compaction_keeps_full_budget() {
        let fixture = DerivedHandoffFixture::new().await;
        let filler = "coding-context-segment-".repeat(120);
        for turn in 1..=10u64 {
            fixture.user(turn * 2 - 1, &format!("Turn {turn} file audit {filler}"));
            fixture.output(
                turn * 2,
                "source",
                "claude",
                Some("native-old"),
                &format!("Turn {turn} recorded result {filler}"),
            );
        }
        let mut source = fixture
            .run("source", "claude", Some("native-old"))
            .projected_for_home_agent_with_id(
                "source".to_string(),
                fixture.session_id.clone(),
                fixture.agent_id.clone(),
            );
        source.set_model("claude-sonnet-5-5[1m]");
        fixture
            .runtime
            .owned
            .prepare_compacted_session_context_handoff(&source)
            .unwrap();
        // Simulated failed /compact: next run starts a brand-new native session (no native ID).
        let mut fresh = fixture
            .run("fresh-fallback", "claude", None)
            .projected_for_home_agent_with_id(
                "fresh-fallback".to_string(),
                fixture.session_id.clone(),
                fixture.agent_id.clone(),
            );
        fresh.set_model("claude-sonnet-5-5[1m]");
        let handoff = fixture
            .runtime
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &fresh,
                "next-turn-fresh",
                false,
            )
            .unwrap()
            .expect("fresh fallback session must receive full kernel handoff");
        let rendered = handoff.render_hidden(256_000);
        assert!(
            rendered.len() > 10_000,
            "fresh-session fallback without native /compact summary must keep full switch budget, got {} bytes",
            rendered.len()
        );
    }

    #[test]
    fn pending_handoff_is_consumed_once() {
        let store = PendingAgentContextHandoffStore::default();
        store.set(
            "session",
            "agent",
            PendingAgentContextHandoff {
                source_provider: "opencode".to_string(),
                source_model: "model-old".to_string(),
                target_provider_run_id: Some("run-new".to_string()),
                target_provider: "codex".to_string(),
                target_account_profile: "default".to_string(),
                target_model: Some("model-new".to_string()),
                target_1m_context_disabled: false,
                conversation: conversation("prior context"),
                derived: false,
                compaction_revision: None,
                same_session_compaction: false,
                room_revision: Some(0),
            },
        );

        let target_run = test_run("run-new", "session", "agent", "codex", "model-new");
        let first = store.peek_matching("session", "agent", &target_run);
        let consumed = store.consume_matching("session", "agent", &target_run);
        let second = store.peek_matching("session", "agent", &target_run);

        assert!(first.is_some());
        assert!(consumed.is_some());
        assert!(second.is_none());
        let first = first.unwrap();
        let protected = inject_protected_context_handoff("next request", &first, |context| {
            Ok(context.replace("prior context", "[redacted]"))
        })
        .unwrap();
        assert!(protected.contains("[redacted]") && !protected.contains("prior context"));
        assert!(protected.contains("<user_request>\nnext request\n</user_request>"));
        let injected = inject_context_handoff("next request", &first);
        assert!(injected.contains("prior context"));
        assert!(injected.contains("<user_request>\nnext request\n</user_request>"));
        assert_eq!(
            crate::provider::normalized_observed_prompt_text(&injected),
            Some("next request".to_string())
        );
    }

    #[tokio::test]
    async fn fork_context_handoff_uses_source_agent_history_for_target_agent() {
        let mut app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, source_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-fork-handoff",
                "worktree-fork-handoff",
            ))
            .expect("session should be created");
        let forked_agent = app
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("forked"),
            )
            .expect("fork target should spawn");
        let source_run = app
            .providers
            .start_run_provider_only(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "model-source",
                )
                .with_agent_id(source_agent.id()),
            )
            .expect("source provider should start")
            .into_run();
        let target_run = app
            .providers
            .start_run_provider_only(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "model-source",
                )
                .with_agent_id(forked_agent.id()),
            )
            .expect("target provider should start")
            .into_run();
        let history = app.operational_history_store();
        let prompt_entry = crate::history::SessionHistoryEntry::user_prompt(
            session.id(),
            "attachment-1",
            source_agent.id(),
            "remember source context",
        );
        history
            .append(&crate::history::HistoryEvent::transcript(
                1,
                &prompt_entry,
                crate::history::HistoryEventTurnContext {
                    provider: Some(source_run.provider().to_string()),
                    model: Some(source_run.model().to_string()),
                    provider_run_id: Some(source_run.id().to_string()),
                    prompt_id: Some("prompt-1".to_string()),
                    turn_id: Some("turn-1".to_string()),
                    ..crate::history::HistoryEventTurnContext::default()
                },
            ))
            .expect("source prompt history should append");
        let output_entry = crate::history::SessionHistoryEntry::provider_output(
            session.id(),
            source_run.id(),
            Some(source_agent.id()),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            None,
            "source answer for fork handoff",
        );
        history
            .append(&crate::history::HistoryEvent::transcript(
                2,
                &output_entry,
                crate::history::HistoryEventTurnContext {
                    provider: Some(source_run.provider().to_string()),
                    model: Some(source_run.model().to_string()),
                    provider_run_id: Some(source_run.id().to_string()),
                    prompt_id: Some("prompt-1".to_string()),
                    turn_id: Some("turn-1".to_string()),
                    ..crate::history::HistoryEventTurnContext::default()
                },
            ))
            .expect("source output history should append");

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime.owned.prepare_agent_fork_context_handoff(
            &source_run,
            forked_agent.id(),
            &target_run,
        );

        let handoff = runtime
            .owned
            .pending_agent_context_handoffs
            .peek_matching(session.id(), forked_agent.id(), &target_run)
            .expect("fork target should receive pending source context handoff");
        assert_eq!(handoff.source_provider, source_run.provider());
        assert_eq!(
            handoff.target_provider_run_id.as_deref(),
            Some(target_run.id())
        );
        let context = handoff.render(MAX_HANDOFF_BYTES).unwrap();
        assert!(context.contains("remember source context"));
        assert!(context.contains("source answer for fork handoff"));
        assert!(runtime
            .owned
            .pending_agent_context_handoffs
            .peek_matching(session.id(), source_agent.id(), &target_run)
            .is_none());
    }

    struct DerivedHandoffFixture {
        runtime: KernelRuntimeState,
        history: crate::history::OperationalHistoryStore,
        session_id: String,
        agent_id: String,
    }

    impl DerivedHandoffFixture {
        async fn new() -> Self {
            let mut app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
                .expect("daemon bootstrap should succeed");
            let (session, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(crate::session::CreateSessionRequest::new(
                    "workspace-derived-handoff",
                    "worktree-derived-handoff",
                ))
                .expect("session should be created");
            let history = app.operational_history_store();
            let app = Arc::new(Mutex::new(app));
            Self {
                runtime: owned_runtime_state(&app).await,
                history,
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
            }
        }

        fn user(&self, sequence: u64, prompt: &str) {
            self.user_at(sequence, prompt, None);
        }

        fn user_at(&self, sequence: u64, prompt: &str, timestamp_ms: Option<u64>) {
            self.append(
                sequence,
                crate::history::SessionHistoryEntry::user_prompt(
                    &self.session_id,
                    "attachment-1",
                    &self.agent_id,
                    prompt,
                ),
                crate::history::HistoryEventTurnContext {
                    prompt_id: Some(format!("prompt-{sequence}")),
                    ..crate::history::HistoryEventTurnContext::default()
                },
                timestamp_ms,
            );
        }

        fn error(&self, sequence: u64, run_id: &str, text: &str) {
            self.append(
                sequence,
                crate::history::SessionHistoryEntry::provider_output(
                    &self.session_id,
                    run_id,
                    Some(&self.agent_id),
                    crate::terminal::TerminalOutputKind::ProviderError,
                    None,
                    text,
                ),
                crate::history::HistoryEventTurnContext {
                    provider: Some("codex".to_string()),
                    provider_run_id: Some(run_id.to_string()),
                    prompt_id: Some(format!("prompt-{}", sequence - 1)),
                    ..crate::history::HistoryEventTurnContext::default()
                },
                None,
            );
        }

        /// The handoff a dispatch of the prompt recorded at `sequence` carries.
        fn dispatch(&self, run: &RuntimeProviderRun, sequence: u64) -> Option<String> {
            self.runtime
                .owned
                .context_handoff_for_dispatch(
                    &self.session_id,
                    &self.agent_id,
                    run,
                    &format!("prompt-{sequence}"),
                    false,
                )
                .unwrap()
                .and_then(|handoff| handoff.render(MAX_HANDOFF_BYTES))
        }

        fn output(
            &self,
            sequence: u64,
            run_id: &str,
            provider: &str,
            provider_session_id: Option<&str>,
            text: &str,
        ) {
            self.output_at(sequence, run_id, provider, provider_session_id, text, None);
        }

        fn output_at(
            &self,
            sequence: u64,
            run_id: &str,
            provider: &str,
            provider_session_id: Option<&str>,
            text: &str,
            timestamp_ms: Option<u64>,
        ) {
            self.append(
                sequence,
                crate::history::SessionHistoryEntry::provider_output(
                    &self.session_id,
                    run_id,
                    Some(&self.agent_id),
                    crate::terminal::TerminalOutputKind::ProviderOutput,
                    None,
                    text,
                ),
                crate::history::HistoryEventTurnContext {
                    provider: Some(provider.to_string()),
                    model: Some(
                        if provider == "codex" {
                            "gpt-5.5"
                        } else {
                            "sonnet"
                        }
                        .to_string(),
                    ),
                    provider_run_id: Some(run_id.to_string()),
                    provider_session_id: provider_session_id.map(str::to_string),
                    prompt_id: Some(format!("prompt-{sequence}")),
                    ..crate::history::HistoryEventTurnContext::default()
                },
                timestamp_ms,
            );
        }

        /// One answer row of the turn that began with `prompt_id`.
        fn answer_of(&self, sequence: u64, prompt_id: &str, text: &str) {
            self.append(
                sequence,
                crate::history::SessionHistoryEntry::provider_output(
                    &self.session_id,
                    "run-old",
                    Some(&self.agent_id),
                    crate::terminal::TerminalOutputKind::ProviderOutput,
                    None,
                    text,
                ),
                crate::history::HistoryEventTurnContext {
                    provider: Some("codex".to_string()),
                    model: Some("gpt-5.5".to_string()),
                    provider_run_id: Some("run-old".to_string()),
                    prompt_id: Some(prompt_id.to_string()),
                    ..crate::history::HistoryEventTurnContext::default()
                },
                None,
            );
        }

        fn append(
            &self,
            sequence: u64,
            entry: crate::history::SessionHistoryEntry,
            context: crate::history::HistoryEventTurnContext,
            timestamp_ms: Option<u64>,
        ) {
            let mut event = crate::history::HistoryEvent::transcript(sequence, &entry, context);
            if let Some(timestamp_ms) = timestamp_ms {
                event.timestamp_ms = timestamp_ms;
            }
            self.history.append(&event).expect("history should append");
        }

        fn prompt(&self, run: &RuntimeProviderRun) -> String {
            self.runtime
                .owned
                .prompt_with_pending_context_handoff(
                    &self.session_id,
                    &self.agent_id,
                    run,
                    "prompt-next",
                    "next",
                    false,
                )
                .unwrap()
        }

        fn run(
            &self,
            run_id: &str,
            provider: &str,
            provider_session_id: Option<&str>,
        ) -> RuntimeProviderRun {
            let model = if provider == "codex" {
                "gpt-6"
            } else {
                "sonnet"
            };
            test_run_in_session(run_id, &self.agent_id, provider, model, provider_session_id)
        }
    }

    #[tokio::test]
    async fn native_model_switch_keeps_user_next_step_and_later_assistant_risk_distinct() {
        let fixture = DerivedHandoffFixture::new().await;
        // Shape of the real Codex audit: an explicit next step followed by a
        // later assistant risk summary, then a no-tool recall after a model
        // change. The observed paraphrase must not be mistaken for a brief
        // dropping or superseding the user's words.
        let next_step = "Next step: check queued delivery ordering. Inspect queued-prompt promotion logic and summarize the ownership guard.";
        let risk = "With restart continuity prioritized, the main audit risks remain launch-policy ID clearing and unverified serialization between profile changes and queued promotion; persisted metadata and history provide supporting source evidence, not live recall proof.";
        fixture.user(1, next_step);
        fixture.output(2, "run-source", "codex", Some("thread-audit"), "These checks guard against stale delivery, but the inspected source does not establish serialization with profile changes.");
        fixture.user(
            3,
            "Assess the documented protocol contract and list the remaining audit risks.",
        );
        fixture.output(4, "run-source", "codex", Some("thread-audit"), risk);
        fixture.user(5, "Without tools or reading any file, recall our audit conversation. Preserve the original short decision phrases; do not infer missing facts.");

        let resumed = test_run_in_session(
            "run-target",
            &fixture.agent_id,
            "codex",
            "gpt-6-sol",
            Some("thread-audit"),
        );
        assert!(fixture.dispatch(&resumed, 5).is_none());

        // A genuinely fresh session would instead receive both statements in
        // their original order, without treating the risk as a user update.
        let fresh = fixture.run("run-fresh", "codex", None);
        let packet = fixture.dispatch(&fresh, 5).unwrap();
        assert!(packet.contains(next_step), "{packet}");
        assert!(packet.contains(risk), "{packet}");
        assert!(packet.find(next_step).unwrap() < packet.find(risk).unwrap());
    }

    #[tokio::test]
    async fn new_provider_session_receives_the_conversation_until_it_answers() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "remember the codename amber-kestrel");
        fixture.output(2, "run-old", "codex", Some("thread-old"), "OK");

        let resumed = fixture.run("run-resumed", "codex", Some("thread-old"));
        assert_eq!(fixture.prompt(&resumed), "next");

        let fresh = fixture.run("run-new", "claude", None);
        let transferred = fixture.prompt(&fresh);
        assert!(transferred.contains("amber-kestrel"), "{transferred}");
        assert!(transferred
            .contains("Provider/account switch: codex (gpt-5.5) -> claude [default] (sonnet)."));
        assert_eq!(
            crate::provider::normalized_observed_prompt_text(&transferred),
            Some("next".to_string())
        );

        fixture.output(
            3,
            "run-new",
            "claude",
            Some("claude-session"),
            "codename amber-kestrel",
        );
        let answered = fixture.run("run-new-restarted", "claude", Some("claude-session"));
        assert_eq!(fixture.prompt(&answered), "next");
        // A session that answered this agent before still receives the turns
        // another provider session answered since.
        assert!(fixture.prompt(&resumed).contains("codename amber-kestrel"));
    }

    #[tokio::test]
    async fn a_returning_native_session_receives_intervening_provider_turns() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "accepted decision: preserve native sessions");
        fixture.output(2, "run-codex", "codex", Some("thread-codex"), "recorded");
        fixture.user(3, "new decision: validate queued prompts once");
        fixture.output(
            4,
            "run-claude",
            "claude",
            Some("thread-claude"),
            "new decision recorded",
        );
        let returning = fixture.run("run-return", "codex", Some("thread-codex"));
        let handoff = fixture
            .dispatch(&returning, 5)
            .expect("an older native session must receive work performed by another provider");
        assert!(
            handoff.contains("validate queued prompts once"),
            "{handoff}"
        );
        assert_eq!(
            returning.resume_state().provider_session_id("codex"),
            Some("thread-codex")
        );
        fixture.runtime.owned.consume_pending_context_handoff(
            &fixture.session_id,
            &fixture.agent_id,
            &returning,
        );
        assert!(
            fixture.dispatch(&returning, 5).is_none(),
            "deliver intervening history once"
        );
    }

    #[tokio::test]
    async fn a_native_session_reset_invalidates_the_cached_run_conversation() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "accepted decision: preserve native sessions");
        fixture.output(2, "run-native", "claude", Some("session-old"), "recorded");
        let old = fixture.run("run-native", "claude", Some("session-old"));
        assert!(fixture.dispatch(&old, 3).is_none());
        // Native /clear changes the session while retaining the kernel run.
        let reset = fixture.run("run-native", "claude", Some("session-reset"));
        let handoff = fixture
            .dispatch(&reset, 3)
            .expect("the fresh native session lost the old conversation");
        assert!(handoff.contains("preserve native sessions"), "{handoff}");
        fixture.runtime.owned.consume_pending_context_handoff(
            &fixture.session_id,
            &fixture.agent_id,
            &reset,
        );
        assert!(
            fixture.dispatch(&reset, 4).is_none(),
            "transfer once to this native session"
        );
    }

    #[tokio::test]
    async fn a_native_session_reset_does_not_inherit_same_run_output() {
        let fixture = DerivedHandoffFixture::new().await;
        let reset = fixture.run("run-native", "claude", Some("session-reset"));
        fixture.user(1, "accepted decision: preserve native sessions");
        fixture.output_at(
            2,
            reset.id(),
            "claude",
            Some("session-old"),
            "recorded",
            Some(reset.started_at_ms().saturating_add(1)),
        );
        assert!(fixture
            .dispatch(&reset, 3)
            .expect("run identity alone cannot prove native continuity")
            .contains("preserve native sessions"));
    }

    #[tokio::test]
    async fn row_3349_explicit_clear_starts_clean_and_keeps_full_history_readable() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "invented workshop gate code 4791");
        fixture.output(2, "run-native", "claude", Some("session-old"), "noted 4791");
        fixture
            .runtime
            .owned
            .operational_history_store
            .save_agent_handoff_brief(
                &fixture.session_id,
                &fixture.agent_id,
                &crate::history::AgentHandoffBrief {
                    brief: "Prior brief mentioning gate code 4791.".into(),
                    covered_through_sequence: 2,
                },
            )
            .unwrap();
        fixture
            .runtime
            .owned
            .operational_history_store
            .record_agent_compaction_boundary(
                &fixture.session_id,
                &fixture.agent_id,
                "claude",
                "sonnet",
                "default",
                Some("session-old"),
            )
            .unwrap();

        // Explicit user /clear rotates the native session without deleting history.
        fixture.user(3, "/clear");
        fixture.answer_of(
            4,
            "prompt-3",
            "<local-command-stdout>Cleared</local-command-stdout>",
        );
        fixture.runtime.owned.apply_completed_explicit_clear(
            &fixture.session_id,
            &fixture.agent_id,
            "prompt-3",
            "/clear",
            None,
        );
        let cleared = fixture.run("run-native", "claude", Some("session-cleared"));
        assert!(
            fixture.dispatch(&cleared, 5).is_none(),
            "next turn after explicit /clear must start clean without replaying old history"
        );
        // Even switching to another provider before any post-clear turn must stay clean.
        let switched = fixture.run("run-codex", "codex", Some("thread-fresh"));
        assert!(
            fixture.dispatch(&switched, 5).is_none(),
            "provider switch immediately after /clear must not replay pre-clear history"
        );
        // Nothing in stored history was deleted; history remains readable to its beginning.
        let stored = fixture
            .runtime
            .owned
            .operational_history_store
            .load_session_events(&fixture.session_id, Some(&fixture.agent_id))
            .unwrap();
        assert!(
            stored
                .iter()
                .any(|e| e.content.as_deref() == Some("invented workshop gate code 4791")),
            "pre-clear history must remain readable from the beginning"
        );
    }

    #[tokio::test]
    async fn row_3349_provider_switch_after_clear_replays_only_post_clear_turns() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "pre-clear secret 4791");
        fixture.output(2, "run-native", "claude", Some("session-old"), "old reply");
        fixture.user(3, "  /clear  ");
        fixture.answer_of(4, "prompt-3", "cleared");
        fixture.runtime.owned.apply_completed_explicit_clear(
            &fixture.session_id,
            &fixture.agent_id,
            "prompt-3",
            "  /clear  ",
            None,
        );
        fixture.user(5, "post-clear fresh topic mango");
        fixture.output(
            6,
            "run-native",
            "claude",
            Some("session-cleared"),
            "fresh reply mango",
        );

        let switched = fixture.run("run-codex", "codex", Some("thread-new"));
        let handoff = fixture
            .dispatch(&switched, 7)
            .expect("post-clear turns must carry across a later provider switch");
        assert!(
            handoff.contains("post-clear fresh topic mango"),
            "{handoff}"
        );
        assert!(handoff.contains("fresh reply mango"), "{handoff}");
        assert!(
            !handoff.contains("4791"),
            "pre-clear history leaked: {handoff}"
        );
        assert!(
            !handoff.contains("/clear"),
            "clear command leaked: {handoff}"
        );
    }

    #[tokio::test]
    async fn row_3349_prompt_mentioning_clear_is_not_a_clear_boundary() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "keep this context 8812");
        fixture.output(2, "run-native", "claude", Some("session-old"), "kept");
        fixture.user(3, "Please explain what /clear does");
        fixture.output(4, "run-native", "claude", Some("session-old"), "It resets.");
        fixture.runtime.owned.apply_completed_explicit_clear(
            &fixture.session_id,
            &fixture.agent_id,
            "prompt-3",
            "Please explain what /clear does",
            None,
        );

        let reset = fixture.run("run-native", "claude", Some("session-reset"));
        let handoff = fixture
            .dispatch(&reset, 5)
            .expect("unintended native reset without standalone /clear must still recover");
        assert!(handoff.contains("keep this context 8812"), "{handoff}");
    }

    #[tokio::test]
    async fn row_3349_clear_wipes_remembered_native_sessions_and_unrotated_session() {
        let fixture = DerivedHandoffFixture::new().await;
        let claude_resume =
            crate::provider::ProviderResumeState::from_claude_session_id("claude-pre-clear");
        let switched_to_codex = claude_resume.after_profile_change(
            "claude",
            "default",
            Some("sonnet"),
            "codex",
            "default",
            Some("gpt-5.5"),
        );
        let mut codex_with_remembered = switched_to_codex.clone();
        let _ = codex_with_remembered.set_provider_session_id("codex", "codex-pre-clear");
        fixture
            .runtime
            .owned
            .agent_store
            .write()
            .set_agent_runtime_profile_with_account_profile(
                &fixture.agent_id,
                "codex",
                Some("gpt-5.5".into()),
                None,
                Some("default".into()),
                codex_with_remembered,
            )
            .unwrap();
        fixture.user(1, "pre-clear alpha 4791");
        fixture.output(2, "run-codex", "codex", Some("codex-pre-clear"), "done");
        let mut live_run = fixture
            .run("run-codex", "codex", Some("codex-pre-clear"))
            .projected_for_home_agent_with_id(
                "run-codex",
                fixture.session_id.clone(),
                fixture.agent_id.clone(),
            );
        live_run.set_provider_session_id(Some("codex-pre-clear".into()));
        fixture
            .runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(live_run);
        fixture.user(3, "/clear");
        fixture.answer_of(4, "prompt-3", "cleared");
        fixture.runtime.owned.apply_completed_explicit_clear(
            &fixture.session_id,
            &fixture.agent_id,
            "prompt-3",
            "/clear",
            Some("run-codex"),
        );
        let cleared_run = fixture
            .runtime
            .owned
            .provider_store
            .get_run("run-codex")
            .unwrap();
        assert_eq!(
            cleared_run.provider_session_id(),
            None,
            "unrotated live run provider_session_id must be cleared so settings swaps cannot resurrect it"
        );
        assert_eq!(
            native_session_id(&cleared_run),
            None,
            "native_session_id on unrotated live run must be None after /clear"
        );
        let agent = fixture
            .runtime
            .owned
            .agent_store
            .get_agent(&fixture.agent_id)
            .unwrap();
        assert_eq!(
            agent
                .provider_resume_state()
                .remembered_session_id("claude", "default"),
            None,
            "remembered pre-clear Claude session must be wiped so switching back cannot resurrect it"
        );
        assert_eq!(
            agent.provider_resume_state().provider_session_id("codex"),
            None,
            "unrotated pre-clear native session must be cleared"
        );
        let back_to_claude = agent.provider_resume_state().after_profile_change(
            "codex",
            "default",
            Some("gpt-5.5"),
            "claude",
            "default",
            Some("sonnet"),
        );
        assert_eq!(back_to_claude.provider_session_id("claude"), None);
    }

    #[tokio::test]
    async fn row_3349_fresh_agent_switch_brief_excludes_pre_clear_history() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "pre-clear secret 4791");
        fixture.output(2, "run-native", "claude", Some("session-old"), "old reply");
        fixture.user(3, "/clear");
        fixture.answer_of(4, "prompt-3", "cleared");
        fixture.runtime.owned.apply_completed_explicit_clear(
            &fixture.session_id,
            &fixture.agent_id,
            "prompt-3",
            "/clear",
            None,
        );
        fixture.user(5, "fresh post-clear task banana");
        let task = crate::durable_state::agent_lifecycle::AgentTaskExecution {
            goal: None,
            task_id: "w1".into(),
            room_id: fixture.session_id.clone(),
            owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            agent_id: fixture.agent_id.clone(),
            prompt_id: "prompt-5".into(),
            provider_run_id: Some("run-native".into()),
            revision: 1,
            blocked_revision: 0,
            state: crate::durable_state::agent_lifecycle::ExecutionState::Working,
            reason: String::new(),
            owner_action: None,
            question_reply: None,
            unblock: None,
            obligations: Vec::new(),
            wait: None,
            last_progress_at_ms: 0,
            correction_used: false,
            pending_prompt_id: None,
            for_a_guest: false,
        };
        let brief = fixture
            .runtime
            .owned
            .fresh_agent_switch_brief(&task)
            .unwrap();
        assert!(
            !brief.contains("4791"),
            "fresh_agent_switch_brief leaked pre-clear history: {brief}"
        );
        assert!(brief.contains("fresh post-clear task banana"), "{brief}");
    }

    #[tokio::test]
    async fn row_3349_recreated_remote_lease_excludes_pre_clear_history() {
        let fixture = DerivedHandoffFixture::new().await;
        let binding = crate::agent::RemoteAgentBinding {
            worker_kernel_id: "worker-1".into(),
            worker_machine_id: "machine-1".into(),
            execution_lease_id: "exec-1".into(),
            leased_agent_id: "lease-1".into(),
            active_worker_provider_run_id: None,
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: None,
            worker_worktree_id: None,
        };
        fixture.user(1, "pre-clear remote secret 4791");
        fixture.output(2, "run-remote", "claude", Some("session-old"), "old reply");
        fixture.user(3, "/clear");
        fixture.answer_of(4, "prompt-3", "cleared");
        fixture.runtime.owned.apply_completed_explicit_clear(
            &fixture.session_id,
            &fixture.agent_id,
            "prompt-3",
            "/clear",
            None,
        );
        fixture
            .runtime
            .owned
            .operational_history_store
            .mark_remote_lease_context_pending(&fixture.session_id, &fixture.agent_id, &binding)
            .unwrap();
        let mut agent = fixture
            .runtime
            .owned
            .agent_store
            .get_agent(&fixture.agent_id)
            .unwrap();
        agent.set_remote_execution(Some(binding));
        let hidden = fixture
            .runtime
            .owned
            .remote_prompt_hidden_context(&agent, "lease-1", "prompt-5", "", false, true)
            .unwrap();
        assert!(
            !hidden.contains("4791"),
            "recreated remote lease leaked pre-clear history: {hidden}"
        );
    }

    #[tokio::test]
    async fn row_3349_steered_or_failed_clear_does_not_stamp_clear_boundary() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "active conversation fact 9931");
        fixture.output(2, "run-native", "claude", Some("session-old"), "noted 9931");
        // A steered /clear written while a turn is running (or a failed /clear that never
        // completes cleanly) must NOT stamp a clear boundary.
        let mut metadata = std::collections::BTreeMap::new();
        metadata.insert(
            "merge_key".to_string(),
            serde_json::Value::String(crate::history::steering_prompt_merge_key("steer-clear")),
        );
        fixture
            .runtime
            .owned
            .operational_history_store
            .append_operational_event(
                crate::history::HistoryEventKind::UserPrompt,
                Some(crate::history::HistoryEventRole::User),
                Some("/clear".to_string()),
                metadata,
                crate::history::HistoryEventTurnContext {
                    session_id: Some(fixture.session_id.clone()),
                    agent_id: Some(fixture.agent_id.clone()),
                    prompt_id: Some("prompt-1".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        // A non-steering /clear that fails before settling also leaves no boundary.
        fixture.user(4, "/clear");
        let reset = fixture.run("run-native", "claude", Some("session-reset"));
        let handoff = fixture
            .dispatch(&reset, 5)
            .expect("uncompleted or steered /clear must not wipe prior conversation recovery");
        assert!(
            handoff.contains("active conversation fact 9931"),
            "{handoff}"
        );
    }

    #[tokio::test]
    async fn row_3349_non_rotating_providers_mark_live_run_stale_and_retire_for_clean_restart() {
        for (provider, old_session) in [
            ("codex", "thread-old"),
            ("opencode", "ses-old"),
            ("antigravity", "conv-old"),
        ] {
            let fixture = DerivedHandoffFixture::new().await;
            fixture
                .runtime
                .owned
                .agent_store
                .write()
                .set_agent_runtime_profile_with_account_profile(
                    &fixture.agent_id,
                    provider,
                    None,
                    None,
                    None,
                    crate::provider::ProviderResumeState::default(),
                )
                .unwrap();
            fixture.user(1, "pre-clear secret 4791");
            fixture.output(2, "run-live", provider, Some(old_session), "noted 4791");
            let live_run = fixture
                .run("run-live", provider, Some(old_session))
                .projected_for_home_agent(fixture.session_id.clone(), fixture.agent_id.clone());
            fixture
                .runtime
                .owned
                .provider_store
                .write()
                .insert_run_for_test(live_run);
            assert!(
                !fixture
                    .runtime
                    .owned
                    .local_run_settings_stale_for_next_turn(&fixture.session_id, &fixture.agent_id)
                    .unwrap(),
                "{provider}: live run must not be stale before /clear"
            );

            fixture.user(3, "/clear");
            fixture.answer_of(4, "prompt-3", "cleared");
            fixture.runtime.owned.apply_completed_explicit_clear(
                &fixture.session_id,
                &fixture.agent_id,
                "prompt-3",
                "/clear",
                Some("run-live"),
            );

            let after_clear = fixture
                .runtime
                .owned
                .provider_store
                .get_run("run-live")
                .unwrap();
            assert!(
                after_clear.settings_stale(),
                "{provider}: unrotated live run must be marked settings_stale after /clear"
            );
            assert_eq!(
                after_clear.provider_session_id(),
                None,
                "{provider}: unrotated provider_session_id must be cleared"
            );
            assert!(
                fixture
                    .runtime
                    .owned
                    .local_run_settings_stale_for_next_turn(&fixture.session_id, &fixture.agent_id)
                    .unwrap(),
                "{provider}: next turn must treat unrotated post-/clear run as stale"
            );

            // Turn-end retirement terminates the unrotated run once idle so the next turn launches
            // a brand-new process/thread/session with zero pre-clear in-process memory.
            fixture
                .runtime
                .retire_stale_local_run_after_turn_end(&fixture.session_id, &fixture.agent_id)
                .await;
            let retired = fixture
                .runtime
                .owned
                .provider_store
                .get_run("run-live")
                .unwrap();
            assert_eq!(
                retired.state(),
                crate::provider::ProviderRunState::Ended,
                "{provider}: unrotated run must be retired at turn end after /clear"
            );
        }

        // Control: a Claude run that DID natively rotate its session ID during /clear stays warm.
        let claude = DerivedHandoffFixture::new().await;
        claude
            .runtime
            .owned
            .agent_store
            .write()
            .set_agent_runtime_profile_with_account_profile(
                &claude.agent_id,
                "claude",
                None,
                None,
                None,
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
        claude.user(1, "pre-clear secret 4791");
        claude.output(2, "run-claude", "claude", Some("session-old"), "noted");
        let rotated_run = claude
            .run("run-claude", "claude", Some("session-new"))
            .projected_for_home_agent(claude.session_id.clone(), claude.agent_id.clone());
        claude
            .runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(rotated_run);
        claude.user(3, "/clear");
        claude.answer_of(4, "prompt-3", "cleared");
        claude.runtime.owned.apply_completed_explicit_clear(
            &claude.session_id,
            &claude.agent_id,
            "prompt-3",
            "/clear",
            Some("run-claude"),
        );
        let kept = claude
            .runtime
            .owned
            .provider_store
            .get_run("run-claude")
            .unwrap();
        assert!(
            !kept.settings_stale(),
            "Claude run that rotated its native session on /clear should stay warm"
        );
        assert!(
            !claude
                .runtime
                .owned
                .local_run_settings_stale_for_next_turn(&claude.session_id, &claude.agent_id)
                .unwrap(),
            "Claude run that rotated its native session on /clear must not be retired"
        );
        assert_eq!(kept.provider_session_id(), Some("session-new"));
    }

    #[tokio::test]
    async fn row_3349_switch_back_to_prior_provider_then_clear_still_retires_run() {
        // Order from review: Codex T1 answers -> Claude S1 answers -> switch back to Codex
        // (restoring T1) -> /clear as the very first prompt. T1 differs from the LAST answering
        // session (Claude S1), yet T1 is an old unrotated Codex thread and MUST be retired.
        let fixture = DerivedHandoffFixture::new().await;
        fixture
            .runtime
            .owned
            .agent_store
            .write()
            .set_agent_runtime_profile_with_account_profile(
                &fixture.agent_id,
                "codex",
                None,
                None,
                None,
                crate::provider::ProviderResumeState::from_codex_thread_id("thread-T1"),
            )
            .unwrap();
        fixture.user(1, "codex secret 8812");
        fixture.output(2, "run-codex-1", "codex", Some("thread-T1"), "noted 8812");
        fixture.user(3, "claude turn");
        fixture.output(4, "run-claude-1", "claude", Some("claude-S1"), "ok");

        // Switch back to Codex: live run restored with thread-T1, then /clear is the first prompt.
        let restored_codex = fixture
            .run("run-codex-return", "codex", Some("thread-T1"))
            .projected_for_home_agent(fixture.session_id.clone(), fixture.agent_id.clone());
        fixture
            .runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(restored_codex);
        fixture.user(5, "/clear");
        fixture.answer_of(6, "prompt-5", "cleared");
        fixture.runtime.owned.apply_completed_explicit_clear(
            &fixture.session_id,
            &fixture.agent_id,
            "prompt-5",
            "/clear",
            Some("run-codex-return"),
        );

        let after_clear = fixture
            .runtime
            .owned
            .provider_store
            .get_run("run-codex-return")
            .unwrap();
        assert!(
            after_clear.settings_stale(),
            "returning to prior Codex thread T1 and running /clear must mark the live run stale"
        );
        assert_eq!(
            after_clear.provider_session_id(),
            None,
            "returning to prior Codex thread T1 and running /clear must clear provider_session_id"
        );
        fixture
            .runtime
            .retire_stale_local_run_after_turn_end(&fixture.session_id, &fixture.agent_id)
            .await;
        let retired = fixture
            .runtime
            .owned
            .provider_store
            .get_run("run-codex-return")
            .unwrap();
        assert_eq!(
            retired.state(),
            crate::provider::ProviderRunState::Ended,
            "restored Codex thread T1 must retire at turn end so the next turn starts a new thread"
        );
    }

    #[tokio::test]
    async fn row_3349_clear_boundary_read_error_never_leaks_pre_clear_history() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "pre-clear secret 4791");
        fixture.output(2, "run-native", "claude", Some("session-old"), "old reply");
        fixture.user(3, "/clear");
        fixture.answer_of(4, "prompt-3", "cleared");
        fixture.runtime.owned.apply_completed_explicit_clear(
            &fixture.session_id,
            &fixture.agent_id,
            "prompt-3",
            "/clear",
            None,
        );

        // Simulate a storage read failure on the clear-boundary table.
        let db_path = fixture
            .runtime
            .owned
            .operational_history_store
            .path()
            .to_path_buf();
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("DROP TABLE history_agent_clear_boundaries;")
            .unwrap();
        drop(conn);

        assert!(
            fixture
                .runtime
                .owned
                .agent_clear_boundary(&fixture.session_id, &fixture.agent_id)
                .is_err(),
            "clear boundary read error must propagate instead of falling back to None"
        );
        assert!(
            fixture
                .runtime
                .owned
                .agent_conversation(&fixture.session_id, &fixture.agent_id, Some("prompt-5"))
                .is_none(),
            "clear boundary read error must not leak pre-clear conversation history"
        );
    }

    #[tokio::test]
    async fn an_account_return_receives_intervening_same_provider_turns() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "initial audit decision");
        fixture.output(2, "run-first", "codex", Some("thread-first"), "recorded");
        fixture.user(3, "new decision made on the second account");
        fixture.output(4, "run-second", "codex", Some("thread-second"), "updated");
        let returning = fixture.run("run-return", "codex", Some("thread-first"));
        assert!(fixture
            .dispatch(&returning, 5)
            .expect("the old account missed newer work")
            .contains("new decision made on the second account"));
    }

    #[tokio::test]
    async fn resumed_session_receives_only_missed_voice_turns_not_prior_history_or_brief_fold() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(
            1,
            "PRIOR-HISTORY-ALREADY-IN-SID-OLD: remember secret codename velvet-otter",
        );
        fixture.output(
            2,
            "run-before-restart",
            "claude-p",
            Some("sid-old"),
            "Confirmed velvet-otter",
        );
        // Make the prior history already held by sid-old larger than
        // MAX_PROMPT_HANDOFF_BYTES (256 KiB) so a full-history rebuild exceeds
        // the packet budget and spawns a background brief fold.
        let padding = "x".repeat(8_000);
        let mut seq = 3u64;
        for turn in 0..24 {
            fixture.user(seq, &format!("prior question {turn}: {padding}"));
            seq += 1;
            fixture.output(
                seq,
                "run-before-restart",
                "claude-p",
                Some("sid-old"),
                &format!("prior answer {turn}: {padding}"),
            );
            seq += 1;
        }
        fixture
            .history
            .save_agent_handoff_brief(
                &fixture.session_id,
                &fixture.agent_id,
                &crate::history::AgentHandoffBrief {
                    brief: "## Goal\nSTORED-BRIEF-SHOULD-NOT-REPLAY\n".to_string(),
                    covered_through_sequence: seq - 1,
                },
            )
            .unwrap();

        // After a kernel restart, Talk live voice writes one missed exchange
        // into the assistant's history under a voice run id.
        let voice_user_seq = seq;
        fixture.user(
            voice_user_seq,
            "MISSED-VOICE-QUESTION: what is the weather in Madrid?",
        );
        fixture.output(
            voice_user_seq + 1,
            "voice:assistant-1:42",
            "voice",
            None,
            "MISSED-VOICE-ANSWER: 18 degrees and sunny.",
        );
        let next_prompt_seq = voice_user_seq + 2;

        // Resuming sid-old must deliver ONLY the missed voice turn, without
        // replaying prior history or the stored brief, and without needing a
        // brief fold.
        let resumed = fixture.run("run-after-restart", "claude-p", Some("sid-old"));
        assert_eq!(native_session_id(&resumed), Some("sid-old"));
        let handoff = fixture
            .runtime
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &resumed,
                &format!("prompt-{next_prompt_seq}"),
                false,
            )
            .unwrap()
            .expect("resumed session must receive the missed voice turn");
        assert!(
            !handoff.needs_brief(),
            "a short missed voice delta must not trigger a brief fold"
        );
        let rendered = handoff
            .render(handoff.budget())
            .expect("delta handoff must render");
        assert!(rendered.contains("MISSED-VOICE-QUESTION"), "{rendered}");
        assert!(rendered.contains("MISSED-VOICE-ANSWER"), "{rendered}");
        assert!(
            !rendered.contains("PRIOR-HISTORY-ALREADY-IN-SID-OLD"),
            "resumed session already holds earlier turns: {rendered}"
        );
        assert!(
            !rendered.contains("prior question 0:"),
            "resumed session must not replay prior turns: {rendered}"
        );
        assert!(
            !rendered.contains("STORED-BRIEF-SHOULD-NOT-REPLAY"),
            "resumed session must not replay old brief: {rendered}"
        );

        // A genuinely fresh session that never answered this agent still
        // receives the full history and stored brief.
        let fresh = fixture.run("run-fresh", "claude-p", Some("sid-brand-new"));
        let fresh_handoff = fixture
            .runtime
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &fresh,
                &format!("prompt-{next_prompt_seq}"),
                false,
            )
            .unwrap()
            .expect("fresh session must receive the full conversation");
        assert!(
            fresh_handoff.needs_brief(),
            "fresh session with large prior history still needs a brief"
        );
        let fresh_rendered = fresh_handoff
            .render(fresh_handoff.budget())
            .expect("fresh handoff must render");
        assert!(
            fresh_rendered.contains("STORED-BRIEF-SHOULD-NOT-REPLAY"),
            "{fresh_rendered}"
        );
        assert!(
            fresh_rendered.contains("MISSED-VOICE-ANSWER"),
            "{fresh_rendered}"
        );
    }

    #[tokio::test]
    async fn resumed_observed_session_delta_survives_policy_revalidation() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "PRIOR-OBSERVED-TURN-ALREADY-HELD");
        let mut observed = crate::history::HistoryEvent::transcript(
            2,
            &crate::history::SessionHistoryEntry::provider_output(
                &fixture.session_id,
                "",
                Some(&fixture.agent_id),
                crate::terminal::TerminalOutputKind::ProviderOutput,
                None,
                "PRIOR-OBSERVED-ANSWER",
            ),
            crate::history::HistoryEventTurnContext::default(),
        );
        observed.provider = None;
        observed.provider_run_id = None;
        observed.provider_session_id = None;
        observed
            .metadata
            .insert("external_provider".into(), serde_json::json!("claude"));
        observed.metadata.insert(
            "external_provider_session_id".into(),
            serde_json::json!("sid-observed"),
        );
        fixture.history.append(&observed).unwrap();

        fixture.user(3, "VOICE-DELTA-PROMPT with VOICE-SECRET-99");
        fixture.output(
            4,
            "voice:assistant-1:9",
            "voice",
            None,
            "VOICE-DELTA-ANSWER",
        );

        let resumed = fixture.run("provider-run-2", "claude-p", Some("sid-observed"));
        assert_eq!(native_session_id(&resumed), Some("sid-observed"));
        let handoff = fixture
            .runtime
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &resumed,
                "prompt-5",
                false,
            )
            .unwrap()
            .expect("resumed observed session must receive the missed voice turn");
        assert_eq!(handoff.conversation.history_after_sequence(), Some(2));
        // Advance the Room's secret-observation policy revision so
        // revalidate_context_handoff executes its policy_changed rebuild path.
        fixture
            .runtime
            .owned
            .room_secret_observations
            .register(&fixture.session_id, "VOICE-SECRET-99")
            .unwrap();
        let revalidated = fixture
            .runtime
            .owned
            .revalidate_context_handoff(handoff, &fixture.session_id, &fixture.agent_id, "prompt-5")
            .unwrap();
        assert_eq!(revalidated.conversation.history_after_sequence(), Some(2));
        let rendered = revalidated
            .render(revalidated.budget())
            .expect("revalidated delta handoff must render");
        assert!(rendered.contains("VOICE-DELTA-PROMPT"), "{rendered}");
        assert!(rendered.contains("VOICE-DELTA-ANSWER"), "{rendered}");
        assert!(
            !rendered.contains("VOICE-SECRET-99"),
            "revalidation must scrub newly registered secret: {rendered}"
        );
        assert!(
            !rendered.contains("PRIOR-OBSERVED-TURN-ALREADY-HELD"),
            "revalidation must keep the after_sequence boundary: {rendered}"
        );
    }

    #[tokio::test]
    async fn large_resumed_delta_brief_refresh_does_not_skip_earlier_history_watermark() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "EARLY-UNFOLDED-TURN-1");
        fixture.output(
            2,
            "run-before",
            "claude-p",
            Some("sid-old"),
            "EARLY-ANSWER-1",
        );
        // Append missed voice turns exceeding MAX_PROMPT_HANDOFF_BYTES (256 KiB)
        // while staying under MAX_HANDOFF_SOURCE_BYTES (1024 KiB) so
        // older_history_left_out is false yet needs_brief() is true.
        let padding = "v".repeat(8_000);
        let mut seq = 3u64;
        for turn in 0..20 {
            fixture.user(seq, &format!("voice delta q{turn}: {padding}"));
            seq += 1;
            fixture.output(
                seq,
                "voice:assistant-1:99",
                "voice",
                None,
                &format!("voice delta a{turn}: {padding}"),
            );
            seq += 1;
        }
        let resumed = fixture.run("run-after", "claude-p", Some("sid-old"));
        let handoff = fixture
            .runtime
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &resumed,
                &format!("prompt-{seq}"),
                false,
            )
            .unwrap()
            .expect("resumed session receives missed delta");
        assert_eq!(handoff.conversation.history_after_sequence(), Some(2));
        assert!(!handoff.conversation.older_history_left_out);
        assert!(handoff.needs_brief());
        // Call brief_refresh's actual reuse guard: a delta handoff with an
        // after_sequence lower bound must NOT reuse delta-only source_events
        // for durable brief folding, so earlier unfolded turns stay included.
        let source_revision = fixture
            .runtime
            .owned
            .room_secret_observations
            .revision(&fixture.session_id)
            .unwrap();
        let reused = brief_refresh::reusable_source_events_for_brief(&handoff, source_revision);
        assert!(
            reused.is_none(),
            "delta source_events must not be passed as full history to brief folding"
        );
        let (_stored, unfolded) = fixture
            .runtime
            .owned
            .handoff_brief_update_history(
                &fixture.session_id,
                &fixture.agent_id,
                &format!("prompt-{seq}"),
                reused.as_deref().map(Vec::as_slice),
            )
            .unwrap();
        assert!(
            unfolded.iter().any(|event| {
                event
                    .content
                    .as_deref()
                    .is_some_and(|text| text.contains("EARLY-UNFOLDED-TURN-1"))
            }),
            "durable brief fold must still read earlier unfolded turns before after_sequence"
        );
    }

    #[tokio::test]
    async fn a_new_session_receives_the_conversation_once() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "remember the codename amber-kestrel");
        fixture.output(2, "run-old", "codex", Some("thread-old"), "OK");
        let fresh = fixture.run("run-new", "claude", None);
        assert!(fixture.prompt(&fresh).contains("amber-kestrel"));
        fixture.runtime.owned.consume_pending_context_handoff(
            &fixture.session_id,
            &fixture.agent_id,
            &fresh,
        );

        // A queued prompt, or the next one after a first turn that failed,
        // reaches the same session before it has answered.
        assert_eq!(fixture.prompt(&fresh), "next");
    }

    #[tokio::test]
    async fn a_resumed_session_receives_retained_intervening_work() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "remember the codename amber-kestrel");
        fixture.output_at(2, "run-old", "codex", Some("thread-old"), "OK", Some(1_000));
        fixture.user(3, "and the port 41000");
        fixture.output(4, "run-sub", "claude", Some("substitute-session"), "OK");
        fixture
            .history
            .prune_events_before(2_000, true)
            .expect("retention should prune the old answer");

        let resumed = fixture.run("run-resumed", "codex", Some("thread-old"));
        assert!(fixture.prompt(&resumed).contains("port 41000"));
    }

    #[tokio::test]
    async fn a_switch_from_output_without_a_session_id_still_transfers() {
        let fixture = DerivedHandoffFixture::new().await;
        let old = fixture.run("run-old", "codex", None);
        fixture.user(1, "remember the codename amber-kestrel");
        fixture.output(2, "run-old", "codex", None, "OK");

        assert_eq!(fixture.prompt(&old), "next");
        let fresh = fixture.run("run-new", "claude", None);
        assert!(fixture.prompt(&fresh).contains("amber-kestrel"));
    }

    #[tokio::test]
    async fn a_run_id_reused_after_a_restart_does_not_hold_the_conversation() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "remember the codename amber-kestrel");
        // Run ids restart with the kernel: the answer came from an earlier
        // process's `provider-run-1`, not from the run that now has that id.
        fixture.output_at(
            2,
            "provider-run-1",
            "codex",
            Some("thread-old"),
            "OK",
            Some(1_000),
        );

        let fresh = fixture.run("provider-run-1", "claude", None);
        assert!(fixture.prompt(&fresh).contains("amber-kestrel"));
    }

    /// After a restart the kernel reconciles an interrupted turn from Claude's
    /// own transcript; such observed answers name their session only in their
    /// observation metadata. A run resuming that session holds the
    /// conversation: it resumes natively, with no handoff rebuilt.
    #[tokio::test]
    async fn a_run_resuming_the_session_of_an_observed_answer_holds_the_conversation() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "remember the codename amber-kestrel");
        let mut observed = crate::history::HistoryEvent::transcript(
            2,
            &crate::history::SessionHistoryEntry::provider_output(
                &fixture.session_id,
                "",
                Some(&fixture.agent_id),
                crate::terminal::TerminalOutputKind::ProviderOutput,
                None,
                "OK",
            ),
            crate::history::HistoryEventTurnContext::default(),
        );
        observed.provider = None;
        observed.provider_run_id = None;
        observed.provider_session_id = None;
        observed
            .metadata
            .insert("external_provider".into(), serde_json::json!("claude"));
        observed.metadata.insert(
            "external_provider_session_id".into(),
            serde_json::json!("claude-session-1"),
        );
        fixture.history.append(&observed).unwrap();

        let resumed = fixture.run("provider-run-1", "claude", Some("claude-session-1"));
        assert_eq!(fixture.prompt(&resumed), "next");
        let other = fixture.run("provider-run-2", "claude", Some("claude-session-2"));
        assert!(fixture.prompt(&other).contains("amber-kestrel"));
    }

    /// C-FALLBACK / C-HIST: a rebuilt handoff reads only the newest history,
    /// the same amount however long the history grows; older work reaches the
    /// new session through the brief.
    #[tokio::test]
    async fn a_rebuilt_handoff_reads_the_same_newest_history_whatever_its_length() {
        let fixture = DerivedHandoffFixture::new().await;
        let filler = "x".repeat(100_000);
        let mut read = Vec::new();
        for round in 0..2u64 {
            for turn in 0..20u64 {
                let sequence = round * 100 + turn + 1;
                fixture.user(sequence, &format!("turn {sequence} {filler}"));
            }
            let conversation = load_agent_conversation(
                &fixture.history,
                &fixture.session_id,
                &fixture.agent_id,
                None,
                &fixture.runtime.owned.room_secret_observations,
            )
            .unwrap();
            assert!(conversation.older_history_left_out);
            let events = conversation.source_events.unwrap();
            let newest = format!("turn {} ", round * 100 + 20);
            assert!(events.iter().any(|event| event
                .content
                .as_deref()
                .unwrap_or_default()
                .starts_with(&newest)));
            read.push(events.len());
        }
        assert!(read[0] < 20, "older turns are left to the brief: {read:?}");
        assert_eq!(read[0], read[1], "the read does not grow with the history");
    }

    /// The newest turn's opening prompt can lie outside the bounded read: its
    /// work stays as a leading turn that names its prompt, whether a new
    /// prompt follows it or the same prompt is retried.
    #[tokio::test]
    async fn one_long_turn_whose_prompt_fell_outside_the_read_keeps_its_work() {
        for dispatching in ["prompt-20", "prompt-1"] {
            let fixture = DerivedHandoffFixture::new().await;
            fixture.user(1, "carry out the long migration");
            let filler = "y".repeat(100_000);
            for sequence in 2..=14u64 {
                fixture.answer_of(sequence, "prompt-1", &format!("step {sequence} {filler}"));
            }
            fixture.user(20, "continue");
            let conversation = load_agent_conversation(
                &fixture.history,
                &fixture.session_id,
                &fixture.agent_id,
                Some(dispatching),
                &fixture.runtime.owned.room_secret_observations,
            )
            .unwrap();
            assert!(conversation.older_history_left_out, "{dispatching}");
            assert!(
                !conversation.is_empty(),
                "the turn's work was dropped with its prompt ({dispatching})"
            );
            let packet = conversation
                .render(MAX_PROMPT_HANDOFF_BYTES as usize)
                .unwrap();
            // The turn's work is in the packet, without the prompt that fell outside the read.
            assert!(
                packet.contains("step "),
                "{dispatching}: no work in the packet"
            );
            assert!(
                !packet.contains("carry out the long migration"),
                "{dispatching}: the packet names a prompt the read left out"
            );
        }
    }

    #[tokio::test]
    async fn a_steering_prompt_joins_the_turn_that_carried_the_handoff() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "remember the codename amber-kestrel");
        fixture.output(2, "run-old", "codex", Some("thread-old"), "OK");
        let fresh = fixture.run("run-new", "claude", None);
        let steer = |steering| {
            fixture
                .runtime
                .owned
                .context_handoff_for_dispatch(
                    &fixture.session_id,
                    &fixture.agent_id,
                    &fresh,
                    "prompt-next",
                    steering,
                )
                .unwrap()
        };

        assert!(steer(true).is_none());
        assert!(steer(false).is_some());
    }

    #[tokio::test]
    async fn a_claude_handoff_fits_any_room_the_turn_leaves() {
        let fixture = DerivedHandoffFixture::new().await;
        for index in 0..60u64 {
            fixture.user(
                index * 2 + 1,
                &format!("prior prompt {index} {}", "x".repeat(900)),
            );
            fixture.output(
                index * 2 + 2,
                "run-old",
                "codex",
                Some("thread-old"),
                &format!("prior answer {index} {}", "y".repeat(900)),
            );
        }
        fixture.user(1_000, "latest question about amber-kestrel");
        let fresh = fixture.run("run-new", "claude-headless", None);
        let handoff = fixture
            .runtime
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &fresh,
                "prompt-next",
                false,
            )
            .unwrap()
            .expect("the new session receives the conversation");

        for room in [0, 100, 1_000, 9_000, 18_000, 48_000] {
            let hidden = handoff.render_hidden(room);
            assert!(
                hidden.len() <= room.min(handoff.budget()),
                "{} > {room}",
                hidden.len()
            );
            if room >= 1_000 {
                assert!(
                    hidden.contains("latest question about amber-kestrel"),
                    "{room}"
                );
                assert!(hidden.ends_with(HIDDEN_HANDOFF_SUFFIX));
            }
        }
        assert!(handoff.render_hidden(18_000).contains("prior prompt 59"));
    }

    #[tokio::test]
    async fn the_dispatching_prompt_travels_once_as_the_request() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "remember the codename amber-kestrel");
        fixture.output(
            2,
            "run-old",
            "codex",
            Some("thread-old"),
            "OK, amber-kestrel noted",
        );
        fixture.user(3, "what is the codename?");

        let handoff = fixture
            .dispatch(&fixture.run("run-new", "claude", None), 3)
            .expect("the new session receives the conversation");

        assert!(!handoff.contains("what is the codename?"), "{handoff}");
        assert!(
            handoff.contains("Latest turn:\n- User: remember the codename amber-kestrel"),
            "{handoff}"
        );
    }

    #[tokio::test]
    async fn a_conversation_no_provider_answered_still_transfers() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "first request");
        assert_eq!(
            fixture.dispatch(&fixture.run("run-old", "codex", None), 1),
            None
        );
        fixture.error(2, "run-old", "codex login expired");
        fixture.user(3, "migrate the schema to v7");
        fixture.error(4, "run-old", "quota exhausted until 18:00");
        fixture.user(5, "try again on claude");

        let handoff = fixture
            .dispatch(&fixture.run("run-new", "claude", None), 5)
            .expect("the failed turns travel to the new session");

        assert!(handoff.contains("first request"), "{handoff}");
        assert!(handoff.contains("migrate the schema to v7"), "{handoff}");
        assert!(handoff.contains("quota exhausted until 18:00"), "{handoff}");
        assert!(!handoff.contains("try again on claude"), "{handoff}");
    }

    #[tokio::test]
    async fn a_switch_carries_the_stored_brief_and_the_packet_fits_the_target_window() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "remember the codename amber-kestrel");
        fixture.output(2, "run-old", "codex", Some("thread-old"), "OK");
        fixture
            .history
            .save_agent_handoff_brief(
                &fixture.session_id,
                &fixture.agent_id,
                &crate::history::AgentHandoffBrief {
                    brief: "## Goal\nShip amber-kestrel.\n## Next Steps\nTest.".to_string(),
                    covered_through_sequence: 2,
                },
            )
            .unwrap();

        let handoff = fixture
            .runtime
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.run("run-new", "claude", None),
                "prompt-next",
                false,
            )
            .unwrap()
            .expect("the new session receives the conversation");

        let handoff = fixture
            .runtime
            .with_current_handoff_brief(
                &fixture.runtime.owned,
                handoff,
                &fixture.session_id,
                &fixture.agent_id,
                "prompt-next",
                &fixture.run("run-new", "claude", None),
                || true,
            )
            .await;
        assert!(handoff.derived);
        assert_eq!(handoff.budget(), MAX_PROMPT_HANDOFF_BYTES as usize);
        assert!(handoff
            .render(handoff.budget())
            .unwrap()
            .contains("Ship amber-kestrel."));
        let codex = PendingAgentContextHandoff {
            target_provider: "codex".to_string(),
            ..handoff
        };
        assert_eq!(codex.budget(), 116_280);
    }

    #[tokio::test]
    async fn claude_handoff_budget_uses_the_target_accounts_effective_context_cap() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "remember amber-kestrel");
        let request = crate::provider::LaunchProviderRequest::new(
            &fixture.session_id,
            "claude",
            "claude",
            "default",
            "sonnet",
        )
        .with_agent_id(&fixture.agent_id);
        let mut target = RuntimeProviderRun::new(
            "capped-target",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "fixture".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: [("CLAUDE_CODE_DISABLE_1M_CONTEXT".into(), "1".into())].into(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        target.mark_running();
        let capped = fixture
            .runtime
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &target,
                "next",
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            capped.budget(),
            90_000,
            "the account's 200k cap must constrain the handoff"
        );
        assert!(capped
            .render(capped.budget())
            .unwrap()
            .contains("amber-kestrel"));
    }

    fn test_run_in_session(
        run_id: &str,
        agent_id: &str,
        provider: &str,
        model: &str,
        provider_session_id: Option<&str>,
    ) -> RuntimeProviderRun {
        let adapter_key = crate::provider::adapter_key_for_provider(provider);
        let mut resume_state = crate::provider::ProviderResumeState::default();
        if let Some(session_id) = provider_session_id {
            resume_state.set_provider_session_id(adapter_key, session_id);
        }
        test_run_from_request(
            run_id,
            crate::provider::LaunchProviderRequest::new(
                "session",
                adapter_key,
                provider,
                "default",
                model,
            )
            .with_agent_id(agent_id)
            .with_resume_state(resume_state),
        )
    }

    #[test]
    fn codex_briefs_default_to_the_fast_model_and_configuration_wins() {
        let handoff = |source_provider: &str, source_model: &str| PendingAgentContextHandoff {
            source_provider: source_provider.to_string(),
            source_model: source_model.to_string(),
            target_provider_run_id: None,
            target_provider: String::new(),
            target_account_profile: "default".to_string(),
            target_model: None,
            target_1m_context_disabled: false,
            conversation: AgentConversation::default(),
            derived: true,
            compaction_revision: None,
            same_session_compaction: false,
            room_revision: Some(0),
        };
        let codex = test_run_in_session("run", "agent", "codex", "gpt-5.5", None);
        let claude = test_run_in_session("run", "agent", "claude", "opus", None);
        let brief_model = super::brief_refresh::brief_model;

        assert_eq!(
            brief_model(None, &handoff("claude", "sonnet"), &codex),
            "gpt-6-luna"
        );
        assert_eq!(
            brief_model(None, &handoff("codex", "gpt-6"), &codex),
            "gpt-6-luna"
        );
        assert_eq!(
            brief_model(Some("gpt-5.6-luna"), &handoff("claude", "sonnet"), &codex),
            "gpt-5.6-luna"
        );
        assert_eq!(
            brief_model(None, &handoff("claude", "sonnet"), &claude),
            "sonnet"
        );
        assert_eq!(
            brief_model(Some("haiku"), &handoff("claude", "sonnet"), &claude),
            "haiku"
        );
        assert_eq!(
            brief_model(None, &handoff("claude-headless", "sonnet"), &claude),
            "sonnet"
        );
        assert_eq!(brief_model(None, &handoff("claude", "  "), &claude), "opus");
        assert_eq!(
            brief_model(None, &handoff("codex", "gpt-6"), &claude),
            "opus"
        );
    }

    // MP-08 / MP-10 / MP-11: a legacy fold can already have lost an early exact
    // proposal; its watermark must not hide the source needed to repair it.
    #[tokio::test]
    async fn a_brief_rendering_change_replays_covered_source_once() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(1, "Remember the assistant proposal verbatim.");
        fixture.output(
            2,
            "old",
            "codex",
            Some("old-thread"),
            "proposal=Switch Queue Continuity\nChecks follow later.",
        );
        fixture.user(3, "Continue the real investigation.");
        let legacy = "## Goal\nAudit.\n## Next Steps\nContinue.";
        fixture
            .history
            .save_agent_handoff_brief(
                &fixture.session_id,
                &fixture.agent_id,
                &crate::history::AgentHandoffBrief {
                    brief: legacy.into(),
                    covered_through_sequence: 2,
                },
            )
            .unwrap();
        let (stored, events) = fixture
            .runtime
            .owned
            .handoff_brief_update_history(
                &fixture.session_id,
                &fixture.agent_id,
                "next-dispatch",
                None,
            )
            .unwrap();
        assert!(
            stored.is_none(),
            "the old fold cannot acknowledge the corrected source format"
        );
        let rebuilt_source = super::brief::transcript_chunks(&events);
        assert!(rebuilt_source.iter().any(|chunk| chunk
            .text
            .contains("proposal=Switch Queue Continuity\\nChecks")));
        let current = super::brief::parse_brief(legacy).unwrap();
        fixture
            .history
            .save_agent_handoff_brief(
                &fixture.session_id,
                &fixture.agent_id,
                &crate::history::AgentHandoffBrief {
                    brief: current.clone(),
                    covered_through_sequence: 2,
                },
            )
            .unwrap();
        let (stored, events) = fixture
            .runtime
            .owned
            .handoff_brief_update_history(
                &fixture.session_id,
                &fixture.agent_id,
                "next-dispatch",
                None,
            )
            .unwrap();
        assert_eq!(stored.unwrap().brief, current);
        assert!(events.iter().all(|event| event.sequence > 2));
        assert!(events
            .iter()
            .any(|event| event.content.as_deref() == Some("Continue the real investigation.")));
    }

    #[tokio::test]
    async fn a_failed_refresh_uses_the_last_stored_brief() {
        let fixture = DerivedHandoffFixture::new().await;
        fixture.user(
            1,
            &format!("remember amber-kestrel {}", "notes ".repeat(500)),
        );
        fixture.output(2, "old", "codex", Some("old-thread"), "OK");
        let target = fixture.run("new", "claude", None);
        let handoff = fixture
            .runtime
            .owned
            .context_handoff_for_dispatch(
                &fixture.session_id,
                &fixture.agent_id,
                &target,
                "prompt-next",
                false,
            )
            .unwrap()
            .unwrap();
        // A successful fold is durable even when the next utility call fails.
        let brief = "## Goal\nShip amber-kestrel.\n## Next Steps\nTest.";
        fixture
            .history
            .save_agent_handoff_brief(
                &fixture.session_id,
                &fixture.agent_id,
                &crate::history::AgentHandoffBrief {
                    brief: brief.into(),
                    covered_through_sequence: 1,
                },
            )
            .unwrap();
        // No target runtime: the utility fails, as a later chunk can in production.
        let handoff = fixture
            .runtime
            .with_current_handoff_brief(
                &fixture.runtime.owned,
                handoff,
                &fixture.session_id,
                &fixture.agent_id,
                "prompt-next",
                &target,
                || true,
            )
            .await;
        assert_eq!(handoff.conversation.brief.as_deref(), Some(brief));
    }

    #[test]
    fn handoff_injection_is_source_agnostic() {
        let store = PendingAgentContextHandoffStore::default();
        store.set(
            "session",
            "agent",
            PendingAgentContextHandoff {
                source_provider: "opencode".to_string(),
                source_model: "model-old".to_string(),
                target_provider_run_id: None,
                target_provider: "codex".to_string(),
                target_account_profile: "default".to_string(),
                target_model: None,
                target_1m_context_disabled: false,
                conversation: conversation("workflow context"),
                derived: false,
                compaction_revision: None,
                same_session_compaction: false,
                room_revision: Some(0),
            },
        );

        let target_run = test_run("run-new", "session", "agent", "codex", "model-new");
        let handoff = store.consume_matching("session", "agent", &target_run);

        assert!(handoff.is_some());
        let injected = inject_context_handoff("run workflow node", &handoff.unwrap());
        assert!(injected.contains("workflow context"));
        assert!(store
            .consume_matching("session", "agent", &target_run)
            .is_none());
    }

    #[test]
    fn handoff_hidden_context_does_not_duplicate_active_user_request() {
        let handoff = PendingAgentContextHandoff {
            source_provider: "codex".to_string(),
            source_model: "gpt-5.5".to_string(),
            target_provider_run_id: None,
            target_provider: "claude-headless".to_string(),
            target_account_profile: "default".to_string(),
            target_model: Some("claude-opus-4-7".to_string()),
            target_1m_context_disabled: false,
            conversation: conversation("prior context"),
            derived: false,
            compaction_revision: None,
            same_session_compaction: false,
            room_revision: Some(0),
        };
        let hidden = handoff.render_hidden(MAX_HANDOFF_BYTES);

        assert!(hidden.contains("<chariox_context_handoff>"));
        assert!(hidden.contains("- User: prior context"));
        assert!(hidden.contains(
            "Provider/account switch: codex (gpt-5.5) -> claude-headless [default] (claude-opus-4-7)."
        ));
        assert!(hidden.contains("The active user request is supplied separately."));
        assert!(!hidden.contains("<user_request>"));
    }

    #[test]
    fn handoff_ignores_mismatched_target_provider() {
        let store = PendingAgentContextHandoffStore::default();
        store.set(
            "session",
            "agent",
            PendingAgentContextHandoff {
                source_provider: "claude".to_string(),
                source_model: "opus".to_string(),
                target_provider_run_id: None,
                target_provider: "codex".to_string(),
                target_account_profile: "default".to_string(),
                target_model: Some("gpt-5".to_string()),
                target_1m_context_disabled: false,
                conversation: conversation("prior context"),
                derived: false,
                compaction_revision: None,
                same_session_compaction: false,
                room_revision: Some(0),
            },
        );

        let wrong_provider = test_run("run-new", "session", "agent", "opencode", "gpt-5");
        let right_provider = test_run("run-new", "session", "agent", "codex", "gpt-5");

        assert!(store
            .consume_matching("session", "agent", &wrong_provider)
            .is_none());
        assert!(store
            .consume_matching("session", "agent", &right_provider)
            .is_some());
    }

    fn conversation(prompt: &str) -> AgentConversation {
        AgentConversation::from_events(&[crate::history::HistoryEvent::transcript(
            1,
            &crate::history::SessionHistoryEntry::user_prompt(
                "session",
                "attachment",
                "agent",
                prompt,
            ),
            crate::history::HistoryEventTurnContext::default(),
        )])
    }

    fn test_run(
        run_id: &str,
        session_id: &str,
        agent_id: &str,
        provider: &str,
        model: &str,
    ) -> RuntimeProviderRun {
        test_run_with_account(run_id, session_id, agent_id, provider, model, "default")
    }

    fn test_run_with_account(
        run_id: &str,
        session_id: &str,
        agent_id: &str,
        provider: &str,
        model: &str,
        account_profile: &str,
    ) -> RuntimeProviderRun {
        let request = crate::provider::LaunchProviderRequest::new(
            session_id,
            "dev-stub",
            provider,
            account_profile,
            model,
        )
        .with_agent_id(agent_id);
        test_run_from_request(run_id, request)
    }

    fn test_run_from_request(
        run_id: &str,
        request: crate::provider::LaunchProviderRequest,
    ) -> RuntimeProviderRun {
        let provider = request.provider.clone();
        RuntimeProviderRun::new(
            run_id,
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: provider.to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        )
    }
}
