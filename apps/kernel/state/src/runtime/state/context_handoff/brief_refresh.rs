// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Brings an agent's handoff brief up to date before a dispatch carries the
//! derived handoff. The update runs through the target run's official harness
//! in a fresh, tool-free session that sees only the supplied text, and folds
//! the history after the brief's watermark into it, oldest first. Each folded
//! chunk is stored at once, so a later switch resumes from there. A failure or
//! the deadline leaves the stored brief and the deterministic packet.

use std::time::{Duration, Instant};

use crate::error::DaemonError;
use crate::history::{AgentHandoffBrief, HistoryEventKind};
use crate::provider::{ProviderUtilityExecutionPolicy, RuntimeProviderRun};
use crate::runtime::agent_utility_executor::{
    run_provider_utility_prompt_with_admission_and_stop, AgentUtilityPromptParts,
};

use super::super::metadata_utility_scratch::MetadataUtilityScratch;
use super::super::{KernelRuntimeOwnedState, KernelRuntimeState};
use super::brief::{
    brief_prompt, current_brief, parse_brief, restore_exact_hex_values, transcript_chunks,
};
use super::PendingAgentContextHandoff;

/// Returns cached `source_events` only when they cover the full agent history
/// under `source_revision`; resumed-session deltas carry an `after_sequence`
/// lower bound and must reload unfolded history from SQLite so durable brief
/// watermarks never skip earlier turns.
pub(super) fn reusable_source_events_for_brief(
    handoff: &PendingAgentContextHandoff,
    source_revision: u64,
) -> Option<std::sync::Arc<Vec<crate::history::HistoryEvent>>> {
    handoff.conversation.source_events.clone().filter(|_| {
        !handoff.conversation.older_history_left_out
            && handoff.conversation.history_after_sequence().is_none()
            && handoff.room_revision == Some(source_revision)
    })
}

/// How long a dispatch waits for its brief before it falls back, counted from
/// its first summary call: reading the history is not part of it.
const BRIEF_DEADLINE: Duration = Duration::from_secs(120);
#[cfg(any(test, feature = "test-support"))]
static TEST_BRIEF_DEADLINE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn brief_deadline() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    match TEST_BRIEF_DEADLINE_MS.load(std::sync::atomic::Ordering::SeqCst) {
        0 => {}
        ms => return Duration::from_millis(ms),
    }
    BRIEF_DEADLINE
}

/// Shortens the brief deadline until dropped, so a test can outlast it.
#[cfg(any(test, feature = "test-support"))]
pub struct ShortBriefDeadline;

#[cfg(any(test, feature = "test-support"))]
impl ShortBriefDeadline {
    pub fn new(deadline: Duration) -> Self {
        TEST_BRIEF_DEADLINE_MS.store(
            deadline.as_millis() as u64,
            std::sync::atomic::Ordering::SeqCst,
        );
        Self
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for ShortBriefDeadline {
    fn drop(&mut self) {
        TEST_BRIEF_DEADLINE_MS.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Writes a Codex brief in about 5 s where the default gpt-5.5 took up to 19.
const CODEX_BRIEF_MODEL: &str = "gpt-6-luna";

/// Test hook: how long reading a Room's brief source stalls, to show that the
/// read never holds an async worker (the Room, then milliseconds).
#[cfg(any(test, feature = "test-support"))]
pub static SOURCE_DELAY: std::sync::Mutex<Option<(String, u64)>> = std::sync::Mutex::new(None);

impl KernelRuntimeOwnedState {
    fn require_brief_source_revision(
        &self,
        session_id: &str,
        source_revision: u64,
    ) -> Result<(), DaemonError> {
        self.room_secret_observations.require(session_id, false)?;
        if self.room_secret_observations.revision(session_id)? != source_revision {
            return Err(brief_error(
                "Room history policy changed while preparing the brief",
            ));
        }
        Ok(())
    }

    /// The protected source that a current fold has not covered. Older rendering
    /// revisions replay source once, retaining the old durable fold on failure.
    /// `loaded` is the agent's history this dispatch already read and protected
    /// under the current Room revision; without it the history is read here.
    pub fn handoff_brief_update_history(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        loaded: Option<&[crate::history::HistoryEvent]>,
    ) -> Result<(Option<AgentHandoffBrief>, Vec<crate::history::HistoryEvent>), DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some((room, millis)) = SOURCE_DELAY.lock().unwrap().clone() {
            if room == session_id {
                std::thread::sleep(std::time::Duration::from_millis(millis));
            }
        }
        let history = &self.operational_history_store;
        let stored = self.protected_stored_handoff_brief(session_id, agent_id)?;
        // Reconstruct an older-format summary from its protected source, rather
        // than preserving values that its old renderer already changed or lost.
        let stored = stored.filter(|stored| current_brief(&stored.brief));
        let clear = history.load_agent_clear_boundary(session_id, agent_id)?;
        let after = stored
            .as_ref()
            .map_or(0, |stored| stored.covered_through_sequence)
            .max(clear.as_ref().map_or(0, |clear| clear.sequence));
        let mut events = match loaded {
            Some(loaded) => loaded
                .iter()
                .filter(|event| event.sequence > after)
                .cloned()
                .collect(),
            None => self.room_secret_observations.protect_history_events(
                history.load_session_events_for_agent_sequence_range(
                    session_id,
                    agent_id,
                    after + 1,
                    i64::MAX as u64,
                )?,
            ),
        };
        if let Some(clear_prompt_id) = clear.as_ref().and_then(|clear| clear.prompt_id.as_deref()) {
            events.retain(|event| event.prompt_id.as_deref() != Some(clear_prompt_id));
        }
        // The dispatching prompt is the request itself, not history to brief.
        if let Some(end) = events
            .iter()
            .find(|event| {
                event.kind == HistoryEventKind::UserPrompt
                    && event.prompt_id.as_deref() == Some(prompt_id)
            })
            .map(|event| event.sequence)
        {
            events.retain(|event| event.sequence < end);
        }
        Ok((stored, events))
    }
}

impl KernelRuntimeState {
    /// `handoff` with its brief brought up to date through the history before
    /// the dispatching prompt, when it is a provider-switch handoff whose
    /// target harness can write one.
    #[allow(clippy::too_many_arguments)]
    pub async fn with_current_handoff_brief(
        &self,
        owned: &KernelRuntimeOwnedState,
        handoff: PendingAgentContextHandoff,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        target_run: &RuntimeProviderRun,
        prompt_is_current: impl Fn() -> bool + Send + Sync,
    ) -> PendingAgentContextHandoff {
        self.with_current_handoff_brief_until_stopped(
            owned,
            handoff,
            session_id,
            agent_id,
            prompt_id,
            target_run,
            prompt_is_current,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn with_current_handoff_brief_until_stopped(
        &self,
        owned: &KernelRuntimeOwnedState,
        mut handoff: PendingAgentContextHandoff,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        target_run: &RuntimeProviderRun,
        prompt_is_current: impl Fn() -> bool + Send + Sync,
        stop: Option<crate::provider::UtilityStop>,
    ) -> PendingAgentContextHandoff {
        if !handoff.derived || !writes_handoff_briefs(target_run) {
            return handoff;
        }
        let started = Instant::now();
        let first_call = std::sync::OnceLock::new();
        let update = self
            .update_handoff_brief(
                owned,
                &handoff,
                session_id,
                agent_id,
                prompt_id,
                target_run,
                &first_call,
                &prompt_is_current,
                stop,
            )
            .await;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match update {
            Ok((brief, calls)) => {
                crate::logging::info_with_fields(
                    "daemon.provider_context_handoff",
                    "updated the agent's handoff brief",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "target_provider_run_id": target_run.id(),
                        "elapsed_ms": elapsed_ms,
                        "utility_calls": calls,
                        "brief_bytes": brief.as_ref().map(String::len),
                    }),
                );
                handoff.conversation.brief = brief;
            }
            Err(error) => {
                // Every completed fold is durable; use it even if a later fold failed.
                handoff.conversation.brief = owned.stored_handoff_brief(session_id, agent_id);
                crate::logging::warn_with_fields(
                "daemon.provider_context_handoff",
                "failed to update the agent's handoff brief; the handoff keeps the stored brief",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "target_provider_run_id": target_run.id(),
                    "elapsed_ms": elapsed_ms,
                    "error": error.to_string(),
                }),
                );
            }
        }
        handoff
    }

    /// The brief through the history before `prompt_id`, and the utility
    /// calls it took.
    #[allow(clippy::too_many_arguments)]
    async fn update_handoff_brief(
        &self,
        owned: &KernelRuntimeOwnedState,
        handoff: &PendingAgentContextHandoff,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        target_run: &RuntimeProviderRun,
        first_call: &std::sync::OnceLock<Instant>,
        prompt_is_current: &(impl Fn() -> bool + Sync),
        stop: Option<crate::provider::UtilityStop>,
    ) -> Result<(Option<String>, usize), DaemonError> {
        let history = &owned.operational_history_store;
        let (source_revision, stored, chunks) = {
            let _guard = owned
                .room_secret_observations
                .barrier(session_id)?
                .read_owned()
                .await;
            owned.room_secret_observations.require(session_id, false)?;
            let source_revision = owned.room_secret_observations.revision(session_id)?;
            let loaded = reusable_source_events_for_brief(handoff, source_revision);
            // Reading, protecting and chunking the unfolded history is blocking
            // work that grows with the history: never on an async worker. The
            // Room barrier stays held through it.
            let (prepare, session, agent, prompt) = (
                owned.clone(),
                session_id.to_string(),
                agent_id.to_string(),
                prompt_id.to_string(),
            );
            let (stored, chunks) = tokio::task::spawn_blocking(move || {
                let (stored, events) = prepare.handoff_brief_update_history(
                    &session,
                    &agent,
                    &prompt,
                    loaded.as_deref().map(Vec::as_slice),
                )?;
                Ok::<_, DaemonError>((stored, transcript_chunks(&events)))
            })
            .await
            .map_err(|_| DaemonError::LocalTransport {
                operation: "provider.context_handoff",
                message: "The brief source could not be prepared".into(),
            })??;
            (source_revision, stored, chunks)
        };
        let mut brief = stored.map(|stored| stored.brief);
        if chunks.iter().all(|chunk| chunk.text.is_empty()) {
            return Ok((brief, 0));
        }
        let scratch = MetadataUtilityScratch::new(
            &owned
                .config_projection
                .snapshot()
                .private_runtime_state_root(),
        )?;
        let mut utility_run = target_run.clone();
        let config = owned.config_projection.snapshot();
        let configured = crate::provider::canonical_provider_family(target_run.provider())
            .and_then(|family| config.user_config.history.handoff.brief_model(family));
        utility_run.set_model(brief_model(configured, handoff, target_run));
        if owned
            .pending_agent_context_handoffs
            .brief_model_is_unavailable(&utility_run)
        {
            utility_run.set_model(target_run.model().to_string());
        }
        utility_run.set_variant(Some("low".to_string()));
        utility_run.set_metadata_only_discovery(scratch.0.clone());
        let mut calls = 0;
        for (part, chunk) in chunks.iter().enumerate() {
            if !prompt_is_current() {
                return Ok((brief, calls));
            }
            if !chunk.text.is_empty() {
                let call_stop = stop.clone();
                let (output, part_calls) = call_with_model_fallback(
                    &owned.pending_agent_context_handoffs,
                    &mut utility_run,
                    target_run,
                    brief_prompt(brief.as_deref(), chunk, part, chunks.len()),
                    calls == 0,
                    |run, mut prompt| {
                        let call_stop = call_stop.clone();
                        async move {
                            if !prompt_is_current() {
                                return Err(brief_error(
                                    "the dispatching prompt is no longer active",
                                ));
                            }
                            let guard = owned
                                .room_secret_observations
                                .barrier(session_id)?
                                .read_owned()
                                .await;
                            owned.require_brief_source_revision(session_id, source_revision)?;
                            prompt.visible_user_prompt = owned
                                .room_secret_observations
                                .scrub(session_id, prompt.visible_user_prompt)?;
                            drop(guard);
                            self.brief_call(
                                &run,
                                prompt,
                                first_call,
                                owned,
                                source_revision,
                                call_stop,
                            )
                            .await
                        }
                    },
                )
                .await?;
                calls += part_calls;
                // An in-flight utility may finish after cancellation. Its fold
                // must not race a later prompt's shared brief and watermark.
                if !prompt_is_current() {
                    return Ok((brief, calls));
                }
                // Never retain a fold of source retired while the utility ran.
                let _guard = owned
                    .room_secret_observations
                    .barrier(session_id)?
                    .read_owned()
                    .await;
                owned.require_brief_source_revision(session_id, source_revision)?;
                let folded = parse_brief(&output)
                    .ok_or_else(|| brief_error("the utility answer is not a handoff brief"))?;
                let folded = restore_exact_hex_values(
                    &folded,
                    &[chunk.text.as_str(), brief.as_deref().unwrap_or_default()],
                );
                brief = Some(owned.room_secret_observations.scrub(session_id, folded)?);
            }
            let _guard = owned
                .room_secret_observations
                .barrier(session_id)?
                .read_owned()
                .await;
            owned.require_brief_source_revision(session_id, source_revision)?;
            if let Some(brief) = &brief {
                history.save_agent_handoff_brief(
                    session_id,
                    agent_id,
                    &AgentHandoffBrief {
                        brief: brief.clone(),
                        covered_through_sequence: chunk.through_sequence,
                    },
                )?;
            }
        }
        Ok((brief, calls))
    }
}

impl KernelRuntimeState {
    /// One utility call within what is left of the brief deadline, which the
    /// first call starts.
    async fn brief_call(
        &self,
        utility_run: &RuntimeProviderRun,
        prompt: AgentUtilityPromptParts,
        first_call: &std::sync::OnceLock<Instant>,
        owned: &KernelRuntimeOwnedState,
        source_revision: u64,
        stop: Option<crate::provider::UtilityStop>,
    ) -> Result<String, DaemonError> {
        let remaining = brief_deadline()
            .checked_sub(first_call.get_or_init(Instant::now).elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| brief_error("the brief deadline passed"))?;
        let observations = owned.room_secret_observations.clone();
        let session_id = utility_run.session_id().to_string();
        let admission = crate::provider::ProviderUtilityAdmission::new(move || {
            let guard = observations
                .barrier(&session_id)?
                .try_read_owned()
                .map_err(|_| {
                    brief_error("Room history policy is being updated before utility submission")
                })?;
            observations.require(&session_id, false)?;
            if observations.revision(&session_id)? != source_revision {
                return Err(brief_error(
                    "Room history policy changed before utility submission",
                ));
            }
            Ok(Box::new(guard))
        });
        run_provider_utility_prompt_with_admission_and_stop(
            self,
            utility_run.clone(),
            prompt,
            "update handoff brief",
            ProviderUtilityExecutionPolicy::MetadataOnlyDiscovery,
            remaining,
            Some(admission),
            stop,
        )
        .await
    }
}

/// Codex app-server runs and Chariox Claude runs can run a metadata-only
/// utility turn; other harnesses fall back to the deterministic packet.
pub fn writes_handoff_briefs(run: &RuntimeProviderRun) -> bool {
    crate::provider::provider_descriptor(run.adapter_key())
        .is_some_and(|descriptor| descriptor.capabilities.blocking_handoff_brief_utility)
        || crate::provider::provider_run_uses_runtime_structured_utility_prompt(run)
}

/// The configured brief model for the target harness, else on Codex its fast
/// default, else the source model when the harness can run it, else the
/// target model.
pub fn brief_model(
    configured: Option<&str>,
    handoff: &PendingAgentContextHandoff,
    target_run: &RuntimeProviderRun,
) -> String {
    let family = crate::provider::canonical_provider_family(target_run.provider());
    configured
        .map(str::to_string)
        .or_else(|| (family == Some("codex")).then(|| CODEX_BRIEF_MODEL.to_string()))
        .or_else(|| {
            (family.is_some()
                && crate::provider::canonical_provider_family(&handoff.source_provider) == family
                && !handoff.source_model.trim().is_empty())
            .then(|| handoff.source_model.clone())
        })
        .unwrap_or_else(|| target_run.model().to_string())
}

fn brief_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "update handoff brief",
        message: message.to_string(),
    }
}

/// One fold, with a single retry only for a definite model rejection.
async fn call_with_model_fallback<F, Fut>(
    store: &super::PendingAgentContextHandoffStore,
    utility_run: &mut RuntimeProviderRun,
    target_run: &RuntimeProviderRun,
    prompt: AgentUtilityPromptParts,
    allow_fallback: bool,
    mut call: F,
) -> Result<(String, usize), DaemonError>
where
    F: FnMut(RuntimeProviderRun, AgentUtilityPromptParts) -> Fut,
    Fut: std::future::Future<Output = Result<String, DaemonError>>,
{
    match call(utility_run.clone(), prompt.clone()).await {
        Err(error)
            if allow_fallback
                && fallback_after_unavailable_model(store, utility_run, target_run, &error) =>
        {
            crate::logging::warn_with_fields(
                "daemon.provider_context_handoff",
                "the brief model is unavailable; briefing with the target model",
                serde_json::json!({"brief_model": utility_run.model(), "target_provider_run_id": target_run.id(), "error": error.to_string()}),
            );
            utility_run.set_model(target_run.model().to_string());
            call(utility_run.clone(), prompt)
                .await
                .map(|output| (output, 2))
        }
        result => result.map(|output| (output, 1)),
    }
}

/// Only a definite unsupported-model rejection justifies changing models.
/// Network, quota, timeout and other transient failures retain the configured model.
fn fallback_after_unavailable_model(
    store: &super::PendingAgentContextHandoffStore,
    utility_run: &RuntimeProviderRun,
    target_run: &RuntimeProviderRun,
    error: &DaemonError,
) -> bool {
    if utility_run.model() == target_run.model() {
        return false;
    }
    let message = error.to_string().to_ascii_lowercase();
    let unsupported = [
        "unsupported model",
        "model_not_found",
        "model not found",
        "model does not exist",
        "model is not supported",
        "model is not available for this account",
        "not supported when using codex with a chatgpt account",
    ]
    .iter()
    .any(|reason| message.contains(reason))
        || (message.contains("there's an issue with the selected model (")
            && message.contains("it may not exist or you may not have access to it."));
    if unsupported {
        store.remember_unavailable_brief_model(utility_run);
    }
    unsupported
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(account: &str, model: &str) -> RuntimeProviderRun {
        provider_run("codex", account, model)
    }

    fn provider_run(provider: &str, account: &str, model: &str) -> RuntimeProviderRun {
        RuntimeProviderRun::new(
            "run",
            &crate::provider::LaunchProviderRequest::new("s", provider, provider, account, model),
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: provider.into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        )
    }

    #[tokio::test]
    async fn the_first_fold_retries_an_unavailable_model_once_but_not_a_transient_error() {
        let store = super::super::PendingAgentContextHandoffStore::default();
        let target = run("work", "gpt-5.5");
        let mut utility = run("work", "gpt-6-luna");
        let mut models = Vec::new();
        let prompt = || AgentUtilityPromptParts {
            visible_user_prompt: "fold".into(),
            hidden_system_context: "brief".into(),
        };
        let (output, calls) = call_with_model_fallback(
            &store,
            &mut utility,
            &target,
            prompt(),
            true,
            |run, input| {
                models.push(run.model().to_string());
                assert_eq!(input.visible_user_prompt, "fold");
                std::future::ready(if run.model() == "gpt-6-luna" {
                    Err(brief_error("unsupported model gpt-6-luna"))
                } else {
                    Ok("folded".into())
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(output, "folded");
        assert_eq!(calls, 2);
        assert_eq!(models, ["gpt-6-luna", "gpt-5.5"]);
        assert!(store.brief_model_is_unavailable(&run("work", "gpt-6-luna")));
        let mut calls = 0;
        let result = call_with_model_fallback(
            &store,
            &mut run("personal", "gpt-6-luna"),
            &target,
            prompt(),
            true,
            |_, _| {
                calls += 1;
                std::future::ready(Err(brief_error("rate limit exceeded")))
            },
        )
        .await;
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }

    #[test]
    fn unavailable_model_fallback_is_account_scoped_and_transient_errors_do_not_switch() {
        let store = super::super::PendingAgentContextHandoffStore::default();
        let utility = run("work", "gpt-6-luna");
        let target = run("work", "gpt-5.5");
        for message in [
            "network timeout",
            "rate limit exceeded",
            "quota exhausted",
            "server overloaded",
            "model is not available at this time",
        ] {
            assert!(!fallback_after_unavailable_model(
                &store,
                &utility,
                &target,
                &brief_error(message)
            ));
            assert!(!store.brief_model_is_unavailable(&utility));
        }
        assert!(fallback_after_unavailable_model(
            &store,
            &utility,
            &target,
            &brief_error("unsupported model gpt-6-luna")
        ));
        assert!(store.brief_model_is_unavailable(&utility));
        assert!(!store.brief_model_is_unavailable(&run("personal", "gpt-6-luna")));
        assert!(!store.brief_model_is_unavailable(&run("work", "different-model")));
        assert!(!fallback_after_unavailable_model(
            &store,
            &target,
            &target,
            &brief_error("unsupported model")
        ));
    }

    #[tokio::test]
    async fn claude_native_model_rejection_retries_once_and_is_remembered() {
        let store = super::super::PendingAgentContextHandoffStore::default();
        let override_model = "ctxfix-unsupported-brief-model-mp08";
        let target = provider_run("claude", "work", "haiku");
        let mut utility = provider_run("claude", "work", override_model);
        utility
            .set_metadata_only_discovery(std::env::temp_dir().join("ctxfix-native-model-fallback"));
        let mut models = Vec::new();
        let result = call_with_model_fallback(
            &store,
            &mut utility,
            &target,
            AgentUtilityPromptParts {
                visible_user_prompt: "fold".into(),
                hidden_system_context: "brief".into(),
            },
            true,
            |run, _| {
                // Exercise the actual CLI selection, not just the logical run field.
                let native_model = run.pty_args().windows(2)
                    .find(|args| args[0] == "--model").unwrap()[1].clone();
                models.push(native_model.clone());
                std::future::ready(if native_model == override_model {
                    Err(brief_error("There's an issue with the selected model (ctxfix-unsupported-brief-model-mp08). It may not exist or you may not have access to it. Run --model to pick a different model."))
                } else {
                    Ok("folded".into())
                })
            },
        )
        .await;
        assert_eq!(result.unwrap(), ("folded".into(), 2));
        assert_eq!(models, [override_model, "haiku"]);
        assert!(store.brief_model_is_unavailable(&provider_run("claude", "work", override_model)));
        assert!(!store.brief_model_is_unavailable(&provider_run(
            "claude",
            "personal",
            override_model
        )));
        assert!(!fallback_after_unavailable_model(
            &store,
            &provider_run("claude", "work", "another-model"),
            &target,
            &brief_error(
                "There's an issue with the selected model (another-model): network timeout"
            )
        ));
    }
}
