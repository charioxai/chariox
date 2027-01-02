// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Bounded provider-switch context reconstruction from operational history.

use crate::error::DaemonError;
use crate::history::{HistoryEvent, HistoryEventKind, OperationalHistoryStore};

use super::facts::{KernelFacts, ToolCall};

/// The handoff size the tests render at: the old fixed budget.
#[cfg(any(test, feature = "test-support"))]
pub const MAX_HANDOFF_BYTES: usize = 24_000;
/// The newest stored history a rebuilt handoff reads: four packets' worth,
/// enough for the packet's turns and their tool output, the same for any
/// history length. Older work reaches the new session through the brief.
pub const MAX_HANDOFF_SOURCE_BYTES: usize = 4 * super::MAX_PROMPT_HANDOFF_BYTES as usize;
/// Same-session post-compaction recovery carries the four essentials (task, open
/// questions/promises, files/places, history-search pointer) plus a small recent tail.
/// Reading 128 KiB of recent events keeps SQLite reads fast while still capturing
/// modified/read file records for `KernelFacts` on long coding jobs.
pub const POST_COMPACTION_SOURCE_BYTES: usize = 128_000;
const MAX_LATEST_TURN_BYTES: usize = 6_500;
const MAX_LATEST_ITEM_BYTES: usize = 1_500;
const MAX_PRIOR_USER_BYTES: usize = 1_000;
const MAX_PRIOR_ASSISTANT_BYTES: usize = 600;
/// The prior turns right before the latest keep longer answers: the verbatim
/// recent tail a new session continues from.
const RECENT_TAIL_TURNS: usize = 3;
const MAX_RECENT_ASSISTANT_BYTES: usize = 3_000;
/// Minimum byte budget for same-session post-compaction handoffs (small voice/chat turns),
/// and the recent-tail allowance added on top of the four essential sections when a long
/// coding job's task, open questions/promises, and files exceed the base floor.
pub(super) const POST_COMPACTION_BASE_BYTES: usize = 6_000;
const POST_COMPACTION_RECENT_TAIL_BYTES: usize = 4_000;

const HANDOFF_OPEN: &str = "<chariox_context_handoff>";
const HANDOFF_CLOSE: &str = "</chariox_context_handoff>";
const HANDOFF_LEAD: &str = "Kernel history after a provider switch: background, not a new request.";
const HANDOFF_COPY_RULES: &str = "Decode prior bodies' JSON escapes to recover exact lines and spacing. Copy named values and proposals verbatim from original turns; only explicit user changes revise them.";
const BRIEF_HEADER: &str =
    "Handoff brief (written by a model from the conversation; turn excerpts below may be shortened):\n";
const FACTS_HEADER: &str = "Recorded by the Chariox kernel:\n";
const PRIOR_TURNS_HEADER: &str = "Prior turns:\n";
const LATEST_TURN_HEADER: &str = "Latest turn:\n";
const TRUNCATED: &str = "\n[truncated]";

/// An agent's protected conversation with the kernel's facts about it and
/// its handoff brief, rendered on demand within a byte budget.
#[derive(Debug, Clone, Default)]
pub struct AgentConversation {
    turns: Vec<HandoffTurn>,
    // MP-08 / MP-10 / MP-11: raw history boundary for policy revalidation,
    // including explicit snapshots whose target is a different agent and
    // resumed-session catch-up deltas with an exclusive lower bound.
    history_source: Option<(String, Option<u64>, u64)>,
    /// Prompt ID of an explicit `/clear` command excluded from post-clear handoffs.
    excluded_prompt_id: Option<String>,
    /// The protected events this conversation was read from, under the Room
    /// revision the handoff records: the brief update reads its unfolded
    /// source from them instead of reading the history again.
    pub source_events: Option<std::sync::Arc<Vec<HistoryEvent>>>,
    /// The read left the agent's older history out: only a brief carries it.
    pub older_history_left_out: bool,
    pub facts: KernelFacts,
    pub brief: Option<String>,
}

pub fn load_agent_conversation(
    history_store: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    dispatching_prompt_id: Option<&str>,
    protection: &super::super::room_secret_observation::RoomSecretObservations,
) -> Result<AgentConversation, DaemonError> {
    load_agent_conversation_with_source_limit(
        history_store,
        session_id,
        agent_id,
        dispatching_prompt_id,
        protection,
        MAX_HANDOFF_SOURCE_BYTES,
    )
}

pub fn load_agent_conversation_with_source_limit(
    history_store: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    dispatching_prompt_id: Option<&str>,
    protection: &super::super::room_secret_observation::RoomSecretObservations,
    source_bytes: usize,
) -> Result<AgentConversation, DaemonError> {
    let (events, older_left_out) =
        history_store.load_newest_agent_events(session_id, agent_id, source_bytes)?;
    let events = protection.protect_history_events(events);
    let mut conversation = AgentConversation::from_events_window(&events, older_left_out);
    conversation.history_source = Some((
        agent_id.into(),
        None,
        events.iter().map(|event| event.sequence).max().unwrap_or(0),
    ));
    conversation.source_events = Some(std::sync::Arc::new(events));
    Ok(match dispatching_prompt_id {
        Some(prompt_id) => conversation.before_prompt(prompt_id),
        None => conversation,
    })
}

/// Only the events strictly after `after_sequence`: used when a resumed native
/// provider session already holds everything through `after_sequence` and only
/// needs missed turns written by another source (such as Talk live voice).
pub fn load_agent_conversation_after_sequence(
    history_store: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    after_sequence: u64,
    dispatching_prompt_id: Option<&str>,
    protection: &super::super::room_secret_observation::RoomSecretObservations,
) -> Result<AgentConversation, DaemonError> {
    let (events, delta_left_out) = history_store.load_newest_agent_events_after_sequence(
        session_id,
        agent_id,
        after_sequence,
        MAX_HANDOFF_SOURCE_BYTES,
    )?;
    let events = protection.protect_history_events(events);
    let mut conversation = AgentConversation::from_events_after_sequence(&events, delta_left_out);
    conversation.history_source = Some((
        agent_id.into(),
        Some(after_sequence),
        events
            .iter()
            .map(|event| event.sequence)
            .max()
            .unwrap_or(after_sequence),
    ));
    conversation.source_events = Some(std::sync::Arc::new(events));
    Ok(match dispatching_prompt_id {
        Some(prompt_id) => conversation.before_prompt(prompt_id),
        None => conversation,
    })
}

/// Only the events strictly after an explicit `/clear` boundary, excluding any
/// provider output/status emitted for the `/clear` command itself.
pub fn load_agent_conversation_after_clear(
    history_store: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    clear_sequence: u64,
    clear_prompt_id: Option<&str>,
    dispatching_prompt_id: Option<&str>,
    protection: &super::super::room_secret_observation::RoomSecretObservations,
) -> Result<AgentConversation, DaemonError> {
    load_agent_conversation_after_clear_with_source_limit(
        history_store,
        session_id,
        agent_id,
        clear_sequence,
        clear_prompt_id,
        dispatching_prompt_id,
        protection,
        MAX_HANDOFF_SOURCE_BYTES,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn load_agent_conversation_after_clear_with_source_limit(
    history_store: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    clear_sequence: u64,
    clear_prompt_id: Option<&str>,
    dispatching_prompt_id: Option<&str>,
    protection: &super::super::room_secret_observation::RoomSecretObservations,
    source_bytes: usize,
) -> Result<AgentConversation, DaemonError> {
    let (mut events, older_left_out) = history_store.load_newest_agent_events_after_sequence(
        session_id,
        agent_id,
        clear_sequence,
        source_bytes,
    )?;
    if let Some(clear_prompt_id) = clear_prompt_id {
        events.retain(|event| event.prompt_id.as_deref() != Some(clear_prompt_id));
    }
    let events = protection.protect_history_events(events);
    let mut conversation = AgentConversation::from_events_window(&events, older_left_out);
    conversation.history_source = Some((
        agent_id.into(),
        Some(clear_sequence),
        events
            .iter()
            .map(|event| event.sequence)
            .max()
            .unwrap_or(clear_sequence),
    ));
    conversation.excluded_prompt_id = clear_prompt_id.map(str::to_string);
    conversation.source_events = Some(std::sync::Arc::new(events));
    Ok(match dispatching_prompt_id {
        Some(prompt_id) => conversation.before_prompt(prompt_id),
        None => conversation,
    })
}

impl AgentConversation {
    /// Exclusive lower sequence bound when this conversation carries only missed
    /// turns after a resumed native session's latest answer.
    pub fn history_after_sequence(&self) -> Option<u64> {
        self.history_source
            .as_ref()
            .and_then(|(_, after, _)| *after)
    }

    pub fn history_through_sequence(&self) -> u64 {
        self.history_source
            .as_ref()
            .map_or(0, |(_, _, through)| *through)
    }

    /// Protect raw source events before any clipping; preserve the capture boundary.
    pub fn rebuild_under_current_policy(
        &self,
        history: &OperationalHistoryStore,
        session_id: &str,
        protection: &super::super::room_secret_observation::RoomSecretObservations,
    ) -> Result<Self, DaemonError> {
        let Some((source_agent, after_sequence, through)) = &self.history_source else {
            return Err(DaemonError::LocalTransport {
                operation: "provider.context_handoff",
                message: "Handoff has no source history boundary".into(),
            });
        };
        let mut events = history.load_session_events(session_id, Some(source_agent))?;
        events.retain(|event| {
            after_sequence.is_none_or(|after| event.sequence > after)
                && event.sequence <= *through
                && self
                    .excluded_prompt_id
                    .as_deref()
                    .is_none_or(|excluded| event.prompt_id.as_deref() != Some(excluded))
        });
        let events = protection.protect_history_events(events);
        let mut conversation = if self.excluded_prompt_id.is_some() {
            Self::from_events_window(&events, self.older_history_left_out)
        } else if after_sequence.is_some() {
            Self::from_events_after_sequence(&events, self.older_history_left_out)
        } else {
            Self::from_events(&events)
        };
        conversation.history_source = self.history_source.clone();
        conversation.excluded_prompt_id = self.excluded_prompt_id.clone();
        Ok(conversation)
    }

    pub fn from_events(events: &[HistoryEvent]) -> Self {
        Self::from_events_window(events, false)
    }

    /// `older_left_out`: the events are only the newest ones, so the first
    /// turn's work can begin after its opening prompt was left out.
    pub fn from_events_window(events: &[HistoryEvent], older_left_out: bool) -> Self {
        let mut sorted = events.to_vec();
        sorted.sort_by_key(|event| event.sequence);
        Self {
            turns: collect_turns(&sorted, older_left_out),
            history_source: None,
            excluded_prompt_id: None,
            source_events: None,
            older_history_left_out: older_left_out,
            facts: KernelFacts::from_events(&sorted),
            brief: None,
        }
    }

    /// Missed turns after a resumed session's last answer: a leading output
    /// without a prompt in the delta window is still kept, while
    /// `older_history_left_out` reflects only whether the delta itself was
    /// truncated by the source byte budget.
    pub fn from_events_after_sequence(events: &[HistoryEvent], delta_left_out: bool) -> Self {
        let mut sorted = events.to_vec();
        sorted.sort_by_key(|event| event.sequence);
        Self {
            turns: collect_turns(&sorted, true),
            history_source: None,
            excluded_prompt_id: None,
            source_events: None,
            older_history_left_out: delta_left_out,
            facts: KernelFacts::from_events(&sorted),
            brief: None,
        }
    }

    /// The conversation a dispatch of `prompt_id` continues. History records a
    /// prompt before its dispatch, and the provider receives that prompt as the
    /// request itself. An interrupted trailing attempt keeps its output and
    /// details, with only the duplicated user line removed.
    pub fn before_prompt(mut self, prompt_id: &str) -> Self {
        if self
            .turns
            .last()
            .is_some_and(|turn| turn.prompt_id.as_deref() == Some(prompt_id))
        {
            let turn = self.turns.last_mut().unwrap();
            if turn.has_provider_attempt {
                // The retry supplies the request, but needs the half-applied work
                // and the failure that interrupted it.
                turn.user_prompt.clear();
            } else {
                self.turns.pop();
            }
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    /// Whether the deterministic packet keeps every prompt, answer and bounded
    /// tool/status summary without shortening them. Prior bodies use JSON string escaping to preserve value boundaries.
    pub fn fits_without_brief(&self, max_bytes: usize) -> bool {
        let Some(packet) = self.render(max_bytes) else {
            return self.is_empty();
        };
        // Quoted source text is data, not a renderer omission/truncation marker.
        if packet.contains(TRUNCATED)
            || packet.lines().any(|line| {
                line.starts_with("- (")
                    && (line.ends_with(
                        " earlier turns omitted; find them with chariox.history.search and chariox.history.read.)",
                    ) || line == EARLIER_HISTORY_OMITTED_LINE)
            })
        {
            return false;
        }
        self.preserves_turn_bodies(&packet)
            && self.turns.iter().enumerate().all(|(index, turn)| {
                let latest = index + 1 == self.turns.len();
                turn.latest_details.iter().all(|(_, detail)| {
                    let detail = if latest {
                        detail.clone()
                    } else {
                        transcript_text(detail)
                    };
                    packet.contains(&detail)
                })
            })
    }

    /// Diagnostic fidelity of protected source bodies, independent of tool-summary folds.
    pub fn preserves_turn_bodies(&self, packet: &str) -> bool {
        self.turns.iter().enumerate().all(|(index, turn)| {
            let latest = index + 1 == self.turns.len();
            [&turn.user_prompt, &turn.answer()].iter().all(|text| {
                let text = if latest {
                    text.trim().to_string()
                } else {
                    transcript_text(text)
                };
                packet.contains(&text)
            })
        })
    }

    /// The handoff packet in at most `max_bytes`: the brief, the kernel's
    /// facts, the prior turns and the latest turn. Under a tight budget prior
    /// turns give way first, then the facts, the latest turn's details and the
    /// brief; `None` when not even the frame fits.
    pub fn render(&self, max_bytes: usize) -> Option<String> {
        self.render_framed(
            max_bytes,
            &format!("{HANDOFF_OPEN}\n{HANDOFF_LEAD} {HANDOFF_COPY_RULES}\n\n"),
            false,
            false,
        )
    }

    /// Post-compaction handoff budget sized from the four essentials first
    /// (running task, open questions/promises, files/places, and history-search
    /// pointer) plus a bounded recent tail, never below `POST_COMPACTION_BASE_BYTES`
    /// and never above `window_cap`.
    pub fn post_compaction_budget(&self, window_cap: usize, extra_overhead: usize) -> usize {
        let open = format!("{HANDOFF_OPEN}\n{HANDOFF_LEAD} {HANDOFF_COPY_RULES}\n\n");
        let fallback_brief;
        let (brief_header, brief) = if let Some(brief) = self.brief.as_deref() {
            (BRIEF_HEADER, brief.trim())
        } else {
            fallback_brief = self.task_brief();
            ("Task brief:\n", fallback_brief.as_str())
        };
        let brief_bytes = if brief.is_empty() {
            0
        } else {
            brief_header.len() + brief.len() + 2
        };
        let facts = self.facts.render(window_cap);
        let facts_bytes = if facts.is_empty() {
            0
        } else {
            FACTS_HEADER.len() + facts.len() + 2
        };
        let prior_len = self.turns.len().saturating_sub(1);
        let omission_bytes = if prior_len > 0 {
            PRIOR_TURNS_HEADER.len() + omitted_turns_line(prior_len).len() + 4
        } else if self.older_history_left_out {
            PRIOR_TURNS_HEADER.len() + EARLIER_HISTORY_OMITTED_LINE.len() + 4
        } else {
            0
        };
        let essentials = open.len()
            + HANDOFF_CLOSE.len()
            + extra_overhead
            + brief_bytes
            + facts_bytes
            + omission_bytes;
        essentials
            .saturating_add(POST_COMPACTION_RECENT_TAIL_BYTES)
            .max(POST_COMPACTION_BASE_BYTES)
            .min(window_cap)
    }

    /// Post-compaction handoff that always preserves the four essentials whole
    /// first (brief/task, kernel facts/files, history-search omission sentence),
    /// then the latest turn's words, then any remaining room for earlier turns.
    pub fn render_post_compaction(&self, max_bytes: usize) -> Option<String> {
        self.render_framed(
            max_bytes,
            &format!("{HANDOFF_OPEN}\n{HANDOFF_LEAD} {HANDOFF_COPY_RULES}\n\n"),
            false,
            true,
        )
    }

    pub fn task_brief(&self) -> String {
        self.brief.clone().unwrap_or_else(|| {
            self.turns
                .iter()
                .find(|turn| !turn.user_prompt.trim().is_empty())
                .map(|turn| {
                    format!(
                        "Original request: {}",
                        truncate_bytes(turn.user_prompt.trim(), 1_200)
                    )
                })
                .unwrap_or_else(|| "The active request supplies the task.".into())
        })
    }

    pub fn render_switch_summary(&self, max_bytes: usize) -> Option<String> {
        let open = format!(
            "{HANDOFF_OPEN}\n{HANDOFF_LEAD} {HANDOFF_COPY_RULES}\n\nThe switch shortened the handoff. Bulky tool output and older turns may be omitted. Use chariox.history.search and chariox.history.read for the original records.\n\n"
        );
        self.render_framed(max_bytes, &open, true, false)
    }

    fn render_framed(
        &self,
        max_bytes: usize,
        open: &str,
        compact: bool,
        keep_essentials_whole: bool,
    ) -> Option<String> {
        let fallback_brief;
        let use_fallback_brief = (compact || keep_essentials_whole) && self.brief.is_none();
        let brief = if use_fallback_brief {
            fallback_brief = self.task_brief();
            fallback_brief.as_str()
        } else {
            self.brief.as_deref().unwrap_or_default()
        };
        let facts = self.facts.render(max_bytes);
        let (latest, prior) = self.turns.split_last()?;
        let mut packet = open.to_string();
        let mut room = max_bytes.checked_sub(packet.len() + HANDOFF_CLOSE.len())?;
        let section = |header: &str, text: String, room: &mut usize| {
            if !text.is_empty() {
                *room -= header.len() + text.len() + 2;
            }
            text
        };
        let fit = |header: &str, room: usize| room.saturating_sub(header.len() + 2);
        let brief_header = if use_fallback_brief {
            "Task brief:\n"
        } else {
            BRIEF_HEADER
        };
        let brief_limit = if keep_essentials_whole {
            fit(brief_header, room)
        } else {
            fit(brief_header, room) / 2
        };
        let brief = section(
            brief_header,
            truncate_bytes(brief.trim(), brief_limit),
            &mut room,
        );
        // Reserve kernel-recorded facts (active tasks, open questions, promises,
        // files) and any history-omission pointer before the latest turn so a
        // verbose turn under a tight post-compaction budget cannot drop them.
        let facts_limit = if keep_essentials_whole {
            fit(FACTS_HEADER, room)
        } else {
            fit(FACTS_HEADER, room) / if compact { 4 } else { 3 }
        };
        let facts = section(FACTS_HEADER, truncate_bytes(&facts, facts_limit), &mut room);
        let prior_pointer_floor = if !prior.is_empty() {
            PRIOR_TURNS_HEADER.len() + omitted_turns_line(prior.len()).len() + 4
        } else if self.older_history_left_out {
            PRIOR_TURNS_HEADER.len() + EARLIER_HISTORY_OMITTED_LINE.len() + 4
        } else {
            0
        };
        // Under tiny stress budgets (< 1 KB), the latest request takes priority
        // over reserving space for a prior-turns omission pointer; in post-compaction
        // mode the omission pointer is always reserved whole before the latest turn.
        let latest_room = if keep_essentials_whole || room > prior_pointer_floor.saturating_add(512)
        {
            room.saturating_sub(prior_pointer_floor)
        } else {
            room
        };
        let latest = section(
            LATEST_TURN_HEADER,
            format_latest_turn(
                latest,
                fit(LATEST_TURN_HEADER, latest_room).min(MAX_LATEST_TURN_BYTES),
                !compact,
            ),
            &mut room,
        );
        if compact && (brief.is_empty() || latest.is_empty()) {
            return None;
        }
        let prior = format_prior_turns(
            prior,
            fit(PRIOR_TURNS_HEADER, room),
            !compact,
            self.older_history_left_out,
        );
        if latest.is_empty() && prior.is_empty() {
            return None;
        }
        for (header, text) in [
            (brief_header, brief),
            (FACTS_HEADER, facts),
            (PRIOR_TURNS_HEADER, prior),
            (LATEST_TURN_HEADER, latest),
        ] {
            if !text.is_empty() {
                packet.push_str(header);
                packet.push_str(&text);
                packet.push_str("\n\n");
            }
        }
        packet.push_str(HANDOFF_CLOSE);
        Some(packet)
    }
}

// MP-08 / MP-10 / MP-11: a recreated worker lease receives the same packet a
// provider switch carries, in the frame the worker's native fitter recognizes.
pub fn build_recreated_lease_context(
    events: &[HistoryEvent],
    prompt_id: &str,
    max_bytes: usize,
) -> Option<String> {
    let open = format!(
        "{}{HANDOFF_COPY_RULES}\n\n",
        crate::prompt_assembly::RECREATED_LEASE_CONTEXT_OPEN
    );
    AgentConversation::from_events(events)
        .before_prompt(prompt_id)
        .render_framed(max_bytes, &open, false, false)
}

#[derive(Debug, Clone, Default)]
struct HandoffTurn {
    prompt_id: Option<String>,
    is_external: bool,
    external_turn_id: Option<String>,
    timestamp_ms: u64,
    user_prompt: String,
    user_prompt_text: Option<String>,
    user_prompt_attachments: Vec<String>,
    /// One entry per answer item: a streamed item's deltas, or a whole block.
    assistant_outputs: Vec<String>,
    /// Non-external (Chariox-owned) answer items in this turn, used to suppress
    /// external echoes without dropping distinct-ID external messages.
    chariox_owned_outputs: Vec<String>,
    /// Index in `assistant_outputs` for each externally-observed output merge
    /// key so complete-snapshot replays update in place instead of concatenating.
    external_output_indices: std::collections::HashMap<String, usize>,
    /// Whether the most recently appended output item came from external
    /// observation (complete snapshots must not be concatenated with deltas).
    last_output_is_external: bool,
    /// The merge key of the item the last output row extended.
    output_item: Option<Option<String>>,
    /// Each detail line with the tool call id it reports, if any.
    latest_details: Vec<(Option<String>, String)>,
    // Notices are attributed by sequence and do not prove this request ran.
    has_provider_attempt: bool,
}

impl HandoffTurn {
    /// Merge prompt text and attachment references for a turn (including repeated sightings of the
    /// same external turn): new text replaces old text, new attachments replace old attachments,
    /// and whichever part a later sighting omits stays intact.
    fn merge_user_prompt(&mut self, text: Option<String>, attachments: Vec<String>) {
        if text.is_some() {
            self.user_prompt_text = text;
        }
        if !attachments.is_empty() {
            self.user_prompt_attachments = attachments;
        }
        let mut parts = Vec::with_capacity(
            usize::from(self.user_prompt_text.is_some()) + self.user_prompt_attachments.len(),
        );
        if let Some(ref prompt_text) = self.user_prompt_text {
            parts.push(prompt_text.as_str());
        }
        for attachment in &self.user_prompt_attachments {
            parts.push(attachment.as_str());
        }
        self.user_prompt = parts.join("\n");
    }

    /// Deltas of one streamed item join as written; separate items, or text
    /// on either side of a tool call, start a new line.
    fn push_output(&mut self, event: &HistoryEvent, content: &str) {
        let is_external = event.is_external_provider_observed();
        let item = answer_item(event).map(str::to_string);
        if is_external {
            let trimmed = content.trim();
            if !trimmed.is_empty()
                && (self
                    .chariox_owned_outputs
                    .iter()
                    .any(|existing| existing.trim() == trimmed)
                    || self.chariox_owned_outputs.join("\n").trim() == trimmed)
            {
                return;
            }
            // Externally-observed provider outputs are complete snapshots, not
            // streamed deltas: an immediate or later replay with the same merge
            // key replaces in place rather than concatenating.
            if let Some(key) = item.as_deref() {
                if let Some(&existing_index) = self.external_output_indices.get(key) {
                    self.assistant_outputs[existing_index] = content.to_string();
                    self.output_item = Some(item);
                    self.last_output_is_external = true;
                    return;
                }
                let index = self.assistant_outputs.len();
                self.assistant_outputs.push(content.to_string());
                self.external_output_indices.insert(key.to_string(), index);
            } else {
                self.assistant_outputs.push(content.to_string());
            }
            self.output_item = Some(item);
            self.last_output_is_external = true;
            return;
        }
        let extends_last = !self.last_output_is_external
            && self.assistant_outputs.last().is_some()
            && self.output_item.as_ref() == Some(&item);
        if extends_last {
            if let Some(output) = self.assistant_outputs.last_mut() {
                output.push_str(content);
            }
            if let Some(output) = self.chariox_owned_outputs.last_mut() {
                output.push_str(content);
            }
        } else {
            self.assistant_outputs.push(content.to_string());
            self.chariox_owned_outputs.push(content.to_string());
        }
        self.output_item = Some(item);
        self.last_output_is_external = false;
    }

    fn answer(&self) -> String {
        self.assistant_outputs.join("\n")
    }

    /// A tool call reads as one line, what ran and how it ended, and its
    /// later updates replace that line.
    fn add_detail(&mut self, kind: HistoryEventKind, content: &str) {
        let call = (kind == HistoryEventKind::ProviderTool)
            .then(|| ToolCall::parse(content))
            .flatten();
        let Some(call) = call else {
            self.latest_details
                .push((None, format!("{}: {content}", event_kind_label(kind))));
            return;
        };
        let line = format!("tool: {}", call.transcript_line(MAX_LATEST_ITEM_BYTES));
        match self
            .latest_details
            .iter()
            .position(|(id, _)| id.is_some() && *id == call.id)
        {
            Some(index) => self.latest_details[index].1 = line,
            None => self.latest_details.push((call.id, line)),
        }
    }
}

fn event_external_turn_id(event: &HistoryEvent) -> Option<&str> {
    event
        .metadata
        .get("external_provider_turn_id")
        .and_then(serde_json::Value::as_str)
        .or(event.turn_id.as_deref())
}

fn target_turn_mut<'a>(
    turns: &'a mut [HandoffTurn],
    event: &HistoryEvent,
) -> Option<&'a mut HandoffTurn> {
    if event.is_external_provider_observed() {
        if let Some(ext_turn_id) = event_external_turn_id(event) {
            if let Some(index) = turns.iter().rposition(|turn| {
                turn.is_external && turn.external_turn_id.as_deref() == Some(ext_turn_id)
            }) {
                return turns.get_mut(index);
            }
            if let Some(index) = turns.iter().rposition(|turn| !turn.is_external) {
                return turns.get_mut(index);
            }
        }
        return turns.last_mut();
    }
    if let Some(prompt_id) = event.prompt_id.as_deref() {
        if let Some(index) = turns
            .iter()
            .rposition(|turn| !turn.is_external && turn.prompt_id.as_deref() == Some(prompt_id))
        {
            return turns.get_mut(index);
        }
    }
    if let Some(index) = turns.iter().rposition(|turn| !turn.is_external) {
        return turns.get_mut(index);
    }
    turns.last_mut()
}

fn compact_prompt_key(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The turns of `sorted`. With `leading_partial` (the read left older history
/// out), provider work that comes before any prompt belongs to a turn whose
/// opening prompt was left out: it is kept as a turn with no prompt text, by its
/// prompt id, so its work is not lost with the prompt.
fn collect_turns(sorted: &[HistoryEvent], leading_partial: bool) -> Vec<HandoffTurn> {
    let mut turns: Vec<HandoffTurn> = Vec::new();
    for event in sorted {
        if leading_partial
            && turns.is_empty()
            && matches!(
                event.kind,
                HistoryEventKind::ProviderOutput
                    | HistoryEventKind::ProviderTool
                    | HistoryEventKind::ProviderError
                    | HistoryEventKind::ProviderStatus
            )
        {
            let is_external = event.is_external_provider_observed();
            turns.push(HandoffTurn {
                prompt_id: event.prompt_id.clone(),
                is_external,
                external_turn_id: is_external
                    .then(|| event_external_turn_id(event).map(str::to_string))
                    .flatten(),
                timestamp_ms: event.timestamp_ms,
                ..HandoffTurn::default()
            });
        }
        match event.kind {
            HistoryEventKind::UserPrompt => {
                let text = non_empty_content(event);
                let attachments: Vec<crate::history::SessionHistoryPromptAttachment> = event
                    .metadata
                    .get("attachments")
                    .cloned()
                    .and_then(|value| serde_json::from_value(value).ok())
                    .unwrap_or_default();
                let mut attachment_refs = Vec::new();
                for attachment in &attachments {
                    if attachment.mime == crate::prompt_notes::NOTE_ATTACHMENT_MIME {
                        continue;
                    }
                    let local_path =
                        crate::provider::prompt_attachments::resolve_local_attachment_path(
                            &attachment.url,
                        );
                    let location = local_path.as_deref().unwrap_or(&attachment.url);
                    attachment_refs.push(
                        crate::provider::prompt_attachments::format_file_attachment_reference_parts(
                            attachment.filename.as_deref(),
                            &attachment.mime,
                            attachment.size_bytes,
                            location,
                        ),
                    );
                }
                if text.is_some() || !attachment_refs.is_empty() {
                    let is_external = event.is_external_provider_observed();
                    let external_turn_id = is_external
                        .then(|| event_external_turn_id(event).map(str::to_string))
                        .flatten();
                    if is_external {
                        if let Some(ref ext_id) = external_turn_id {
                            if let Some(existing) = turns.iter_mut().rev().find(|turn| {
                                turn.is_external
                                    && turn.external_turn_id.as_deref() == Some(ext_id.as_str())
                            }) {
                                existing.merge_user_prompt(text, attachment_refs);
                                continue;
                            }
                        }
                    }
                    let mut turn = HandoffTurn {
                        prompt_id: event.prompt_id.clone(),
                        is_external,
                        external_turn_id,
                        timestamp_ms: event.timestamp_ms,
                        ..HandoffTurn::default()
                    };
                    turn.merge_user_prompt(text, attachment_refs);
                    turns.push(turn);
                }
            }
            HistoryEventKind::ProviderOutput => {
                // Answers stream as deltas whose spacing is part of the text.
                if let (Some(turn), Some(content)) =
                    (target_turn_mut(&mut turns, event), event.content.as_ref())
                {
                    turn.has_provider_attempt |= !content.trim().is_empty();
                    turn.push_output(event, content);
                }
            }
            HistoryEventKind::ProviderTool
            | HistoryEventKind::ProviderError
            | HistoryEventKind::ProviderStatus
            | HistoryEventKind::Notice => {
                if let (Some(turn), Some(content)) =
                    (target_turn_mut(&mut turns, event), non_empty_content(event))
                {
                    if event.kind == HistoryEventKind::ProviderTool {
                        turn.output_item = None;
                    }
                    turn.has_provider_attempt |= event.kind != HistoryEventKind::Notice;
                    turn.add_detail(event.kind, &content);
                }
            }
            HistoryEventKind::ProviderReasoning => {
                // Claude -p shares the text merge key across blocks. Thinking
                // between them is a block boundary, not an answer delta.
                if let Some(turn) = target_turn_mut(&mut turns, event) {
                    turn.output_item = None;
                }
            }
            HistoryEventKind::ContextCompacted
            | HistoryEventKind::PromptInput
            | HistoryEventKind::SessionCreated
            | HistoryEventKind::AgentCreated
            | HistoryEventKind::AgentMoved
            | HistoryEventKind::WorkflowStarted
            | HistoryEventKind::WorkflowNodeStarted
            | HistoryEventKind::WorkflowNodeCompleted
            | HistoryEventKind::McpGranted
            | HistoryEventKind::SkillGranted
            | HistoryEventKind::RemoteMachineConnected
            | HistoryEventKind::RemoteMachineDisconnected
            | HistoryEventKind::ArtifactStored
            | HistoryEventKind::GitCommitDetected
            | HistoryEventKind::GitWorktreeChanged
            | HistoryEventKind::GitWorktreeDirty
            | HistoryEventKind::GitWorktreeClean
            | HistoryEventKind::GitPushDetected
            | HistoryEventKind::WorkspaceLiveSyncModeChanged => {}
        }
    }
    // Leave out an externally-observed duplicate turn only when its Chariox-owned
    // original is already present in this history window (1:1 and within 60 s so
    // a genuinely repeated later outside turn is never dropped).
    let mut owned_originals: Vec<(String, String, u64, bool)> = turns
        .iter()
        .filter(|turn| !turn.is_external)
        .map(|turn| {
            (
                compact_prompt_key(&turn.user_prompt),
                turn.answer().trim().to_string(),
                turn.timestamp_ms,
                false,
            )
        })
        .collect();
    turns.retain(|turn| {
        if !turn.is_external {
            return true;
        }
        let ext_prompt = compact_prompt_key(&turn.user_prompt);
        if ext_prompt.is_empty() {
            return true;
        }
        let ext_answer = turn.answer().trim().to_string();
        let matched =
            owned_originals
                .iter_mut()
                .find(|(orig_prompt, orig_answer, orig_ts, used)| {
                    !*used
                        && *orig_prompt == ext_prompt
                        && turn.timestamp_ms > 0
                        && *orig_ts > 0
                        && turn.timestamp_ms.abs_diff(*orig_ts) <= 60_000
                        && (ext_answer.is_empty()
                            || orig_answer.is_empty()
                            || *orig_answer == ext_answer)
                });
        if let Some((_, _, _, used)) = matched {
            *used = true;
            false
        } else {
            true
        }
    });
    // Place late-observed external turns in chronological order without moving
    // non-external turns relative to one another.
    for index in 1..turns.len() {
        if !turns[index].is_external || turns[index].timestamp_ms == 0 {
            continue;
        }
        let mut position = index;
        while position > 0 && turns[position - 1].timestamp_ms > turns[position].timestamp_ms {
            turns.swap(position - 1, position);
            position -= 1;
        }
    }
    turns
}

/// Prefer complete turns, including their bounded tool/status summaries, so a
/// fitting source transcript needs no lossy model brief. When it does not fit,
/// every prior turn keeps its prompt before any keeps its answer; answers fill the rest from the
/// newest turn back. Turns that do not fit stay reachable through recall. Every
/// line is charged with its newline, and the omitted-turns line up front.
/// A turn's prompt as prior history shows it; a turn whose opening prompt was
/// left out of the read says so.
fn prompt_text(turn: &HandoffTurn, max_bytes: usize) -> String {
    if turn.user_prompt.is_empty() {
        return "(its opening prompt is older than the history kept)".into();
    }
    truncate_bytes(&transcript_text(&turn.user_prompt), max_bytes)
}

fn format_prior_turns(
    turns: &[HandoffTurn],
    budget: usize,
    include_details: bool,
    older_history_left_out: bool,
) -> String {
    if turns.is_empty() {
        return if older_history_left_out && budget >= EARLIER_HISTORY_OMITTED_LINE.len() {
            EARLIER_HISTORY_OMITTED_LINE.to_string()
        } else {
            String::new()
        };
    }
    let prefix = older_history_left_out.then_some(EARLIER_HISTORY_OMITTED_LINE);
    let complete_budget = match prefix {
        Some(line) => budget.checked_sub(line.len() + 1),
        None => Some(budget),
    };
    // MP-08 / MP-10 / MP-11: shortening is a budget fallback. A generous
    // target window must not replace a remembered filename or result with a
    // clipped copy while describing the transcript as verbatim.
    let complete = |include_details| {
        let complete_budget = complete_budget?;
        turns
            .iter()
            .flat_map(move |turn| {
                let user = format!("- User: {}", prompt_text(turn, usize::MAX));
                let answer = transcript_text(&turn.answer());
                std::iter::once(user)
                    .chain((!answer.is_empty()).then(|| format!("  Assistant: {answer}")))
                    .chain(
                        turn.latest_details
                            .iter()
                            .filter(move |_| include_details)
                            .map(|(_, detail)| {
                                format!("  Tool/status: {}", transcript_text(detail))
                            }),
                    )
            })
            .try_fold(String::new(), |mut packet, line| {
                let separator = usize::from(!packet.is_empty());
                if packet
                    .len()
                    .saturating_add(separator)
                    .saturating_add(line.len())
                    > complete_budget
                {
                    return None;
                }
                if separator != 0 {
                    packet.push('\n');
                }
                packet.push_str(&line);
                Some(packet)
            })
            .map(|body| match prefix {
                Some(line) => format!("{line}\n{body}"),
                None => body,
            })
    };
    // Bulk tools must not push a fitting original answer into the clipped fallback.
    if let Some(complete) = include_details
        .then(|| complete(true))
        .flatten()
        .or_else(|| complete(false))
    {
        return complete;
    }
    let omitted_all = omitted_turns_line(turns.len());
    let Some(mut room) = budget.checked_sub(omitted_all.len() + 1) else {
        return if budget >= omitted_all.len() {
            omitted_all
        } else {
            String::new()
        };
    };
    let users = turns
        .iter()
        .map(|turn| format!("- User: {}", prompt_text(turn, MAX_PRIOR_USER_BYTES)))
        .collect::<Vec<_>>();
    let recent_from = turns.len().saturating_sub(RECENT_TAIL_TURNS);
    let answers = turns
        .iter()
        .enumerate()
        .map(|(index, turn)| {
            let max_bytes = if index >= recent_from {
                MAX_RECENT_ASSISTANT_BYTES
            } else {
                MAX_PRIOR_ASSISTANT_BYTES
            };
            let answer = truncate_bytes(&transcript_text(&turn.answer()), max_bytes);
            (!answer.is_empty()).then(|| format!("  Assistant: {answer}"))
        })
        .collect::<Vec<_>>();
    let mut first = turns.len();
    let mut recent_answers = 0;
    if !include_details {
        for (user, answer) in users.iter().zip(&answers).skip(recent_from).rev() {
            let cost = user.len() + 1 + answer.as_ref().map_or(0, |line| line.len() + 1);
            if cost > room {
                break;
            }
            room -= cost;
            first -= 1;
            recent_answers += 1;
        }
    }
    while first > 0 && users[first - 1].len() < room {
        first -= 1;
        room -= users[first].len() + 1;
    }
    let mut answered_from = turns.len() - recent_answers;
    while answered_from > first {
        let cost = answers[answered_from - 1]
            .as_ref()
            .map_or(0, |answer| answer.len() + 1);
        if cost > room {
            break;
        }
        answered_from -= 1;
        room -= cost;
    }

    let mut lines = Vec::new();
    if first > 0 {
        lines.push(omitted_turns_line(first));
    } else if older_history_left_out {
        lines.push(EARLIER_HISTORY_OMITTED_LINE.to_string());
    }
    for (index, (user, answer)) in users.into_iter().zip(answers).enumerate().skip(first) {
        lines.push(user);
        lines.extend(answer.filter(|_| index >= answered_from));
    }
    lines.join("\n")
}

const EARLIER_HISTORY_OMITTED_LINE: &str =
    "- (Earlier turns omitted; find them with chariox.history.search and chariox.history.read.)";

fn omitted_turns_line(count: usize) -> String {
    format!(
        "- ({count} earlier turns omitted; find them with chariox.history.search and chariox.history.read.)"
    )
}

fn format_latest_turn(turn: &HandoffTurn, max_bytes: usize, include_details: bool) -> String {
    let mut complete = vec![if turn.user_prompt.is_empty() {
        "- Interrupted attempt of the current request:".to_string()
    } else {
        format!("- User: {}", turn.user_prompt.trim())
    }];
    let answer = turn.answer();
    if !answer.trim().is_empty() {
        complete.push(format!("- Assistant output: {}", answer.trim()));
    }
    let details = if include_details {
        turn.latest_details
            .iter()
            .map(|(_, line)| line.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    };
    if !details.is_empty() {
        complete.push(format!(
            "- Latest-turn tool/status/error details:\n{details}"
        ));
    }
    let complete = complete.join("\n");
    if complete.len() <= max_bytes {
        return complete;
    }
    let mut lines = Vec::new();
    if turn.user_prompt.is_empty() {
        lines.push("- Interrupted attempt of the current request:".to_string());
    } else {
        lines.push(format!(
            "- User: {}",
            truncate_bytes(turn.user_prompt.trim(), MAX_LATEST_ITEM_BYTES)
        ));
    }
    let assistant = truncate_bytes(&turn.answer(), MAX_LATEST_ITEM_BYTES * 2);
    if !assistant.trim().is_empty() {
        lines.push(format!("- Assistant output: {}", assistant.trim()));
    }
    let details = truncate_bytes(&details, MAX_LATEST_ITEM_BYTES * 2);
    if !details.trim().is_empty() {
        lines.push(format!(
            "- Latest-turn tool/status/error details:\n{}",
            details.trim()
        ));
    }
    truncate_bytes(&lines.join("\n"), max_bytes)
}

/// The streamed item or whole block an answer row belongs to.
pub fn answer_item(event: &HistoryEvent) -> Option<&str> {
    event
        .metadata
        .get("merge_key")
        .and_then(serde_json::Value::as_str)
}

fn non_empty_content(event: &HistoryEvent) -> Option<String> {
    event
        .content
        .as_deref()
        .map(str::trim)
        .filter(|content| !content.is_empty())
        .map(str::to_string)
}

fn event_kind_label(kind: HistoryEventKind) -> &'static str {
    match kind {
        HistoryEventKind::ProviderTool => "tool",
        HistoryEventKind::ProviderError => "error",
        HistoryEventKind::ProviderStatus => "status",
        HistoryEventKind::Notice => "notice",
        _ => "event",
    }
}

pub fn transcript_text(text: &str) -> String {
    let escaped = serde_json::to_string(text.trim()).expect("a string is JSON serializable");
    escaped[1..escaped.len() - 1].to_string()
}

pub fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The start and end of `text` in at most `max_bytes`, on one line.
pub fn excerpt(text: &str, max_bytes: usize) -> String {
    bounded_excerpt(&single_line(text), max_bytes)
}

/// The start and end of text without changing its value boundaries or spacing.
pub fn bounded_excerpt(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let half = max_bytes.saturating_sub(5) / 2;
    let mut head = half;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - half;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{} ... {}", &text[..head], &text[tail..])
}

/// At most `max_bytes`, marker included.
pub fn truncate_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let Some(mut end) = max_bytes.checked_sub(TRUNCATED.len()) else {
        return String::new();
    };
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{TRUNCATED}", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{HistoryEventTurnContext, SessionHistoryEntry};
    use crate::terminal::TerminalOutputKind;

    #[test]
    fn switch_summary_preserves_the_task_and_recent_turns_before_tool_output() {
        let mut conversation = AgentConversation {
            turns: (0..12)
                .map(|index| HandoffTurn {
                    user_prompt: format!("request {index} {}", "input ".repeat(80)),
                    assistant_outputs: vec![format!("answer {index} {}", "work ".repeat(80))],
                    latest_details: vec![(
                        None,
                        format!("tool output {index} {}", "log ".repeat(200)),
                    )],
                    ..HandoffTurn::default()
                })
                .collect(),
            brief: Some("Keep the amber task brief".into()),
            ..AgentConversation::default()
        };
        let full = conversation.render(24_000).unwrap();
        assert!(full.contains("tool output 11"));
        let compact = conversation.render_switch_summary(3_200).unwrap();
        assert!(compact.len() <= 3_200);
        for text in [
            "Keep the amber task brief",
            "request 11",
            "answer 11",
            "request 10",
            "answer 10",
            "shortened the handoff",
        ] {
            assert!(compact.contains(text), "{text} missing from {compact}");
        }
        assert!(!compact.contains("tool output 11"));
        assert!(conversation.render_switch_summary(32).is_none());
        conversation.brief = None;
        let compact = conversation.render_switch_summary(3_200).unwrap();
        assert!(compact.contains("Original request: request 0"));
    }

    // MP-08 / MP-10 / MP-11: recovery has room for the original exact record.
    #[test]
    fn recovery_packet_keeps_complete_turn_bodies_when_the_budget_fits() {
        let filename = "ctxval-cx03-local-v3-1791837004990.txt";
        let prompt = format!(
            "{} filename={filename} {}",
            "p".repeat(1_200),
            "q".repeat(800)
        );
        let answer = format!("{} {{\"filename\":\"{filename}\"}}", "a".repeat(900));
        let events = vec![
            user_event(1, "session", "agent", &prompt),
            output_event(2, "session", "agent", "run", &answer),
            user_event(
                3,
                "session",
                "agent",
                "Continue the audit without revising the record.",
            ),
            output_event(4, "session", "agent", "run", "Audited."),
        ];
        let conversation = AgentConversation::from_events(&events);
        let packet = conversation.render(116_280).unwrap();
        assert!(
            packet.contains(&transcript_text(&prompt)),
            "original user record was clipped: {packet}"
        );
        assert!(
            packet.contains(&transcript_text(&answer)),
            "original tool/result record was clipped: {packet}"
        );
        assert!(conversation.fits_without_brief(116_280));
        let small = conversation.render(2_000).unwrap();
        assert!(small.len() <= 2_000);
        assert!(!conversation.fits_without_brief(2_000));
    }

    // MP-08 / MP-10 / MP-11: the restart-after-switch audit fits without a lossy fold.
    #[test]
    fn complete_source_audit_does_not_require_a_summary_in_place_of_exact_records() {
        let proposal =
            "Trace the cancellation path and confirm the handoff is re-offered on the next turn.";
        let answer = format!(
            "{} {{\"proposal\":\"{proposal}\"}}",
            "source findings ".repeat(225)
        );
        let mut events = vec![
            user_event(
                1,
                "session",
                "agent",
                "Audit the source; preserve your proposal verbatim.",
            ),
            tool_event(
                2,
                "session",
                "agent",
                "run",
                "Read the native-session contract.",
            ),
            output_event(3, "session", "agent", "run", &answer),
        ];
        for index in 0..14 {
            events.push(user_event(
                index * 3 + 4,
                "session",
                "agent",
                "Continue the source audit.",
            ));
            events.push(tool_event(
                index * 3 + 5,
                "session",
                "agent",
                "run",
                "Read another source file.",
            ));
            events.push(output_event(
                index * 3 + 6,
                "session",
                "agent",
                "run",
                "The existing policy agrees.",
            ));
        }
        let conversation = AgentConversation::from_events(&events);
        let packet = conversation.render(116_280).unwrap();
        assert!(packet.contains(&transcript_text(&answer)));
        assert!(
            conversation.fits_without_brief(116_280),
            "Full source history fits but a model summary is still required"
        );
        assert!(packet.contains("Read the native-session contract."));
        assert!(packet.len() <= 116_280);
    }

    // MP-08 / MP-10 / MP-11: source-code marker literals must not force a model fold.
    #[test]
    fn quoted_source_markers_are_not_renderer_clipping() {
        let source = "The source spells [truncated] and earlier turns omitted.\n- (3 earlier turns omitted; find them with chariox.history.search and chariox.history.read.)";
        let events = vec![
            user_event(1, "s", "a", source),
            output_event(2, "s", "a", "r", "proposal=keep exact source"),
            tool_event(3, "s", "a", "r", source),
            user_event(4, "s", "a", "continue"),
        ];
        let conversation = AgentConversation::from_events(&events);
        assert!(conversation.fits_without_brief(24_000));
    }

    #[test]
    fn bulk_tools_do_not_displace_a_fitting_original_answer() {
        let answer = format!(
            "{} original_proposal=re-offered on the next turn",
            "a".repeat(3300)
        );
        let mut events = vec![
            user_event(1, "s", "a", "source audit"),
            output_event(2, "s", "a", "r", &answer),
        ];
        for i in 0..40 {
            events.push(tool_event(i + 3, "s", "a", "r", &"t".repeat(1500)));
        }
        for i in 0..4 {
            events.push(user_event(i * 2 + 100, "s", "a", "continue audit"));
            events.push(output_event(i * 2 + 101, "s", "a", "r", "checked"));
        }
        let mut conversation = AgentConversation::from_events(&events);
        conversation.brief = Some("## Goal\nA model paraphrase\n## Next Steps\nContinue".into());
        let packet = conversation.render(24_000).unwrap();
        assert!(packet.contains(&transcript_text(&answer)));
        assert!(conversation.preserves_turn_bodies(&packet));
        assert!(!conversation.fits_without_brief(24_000));
        assert!(packet.len() <= 24_000);
    }

    #[test]
    fn older_tool_output_is_excluded_but_latest_tool_output_is_included() {
        let events = vec![
            user_event(1, "session", "agent", "older prompt"),
            output_event(
                2,
                "session",
                "agent",
                "run-1",
                &format!("older assistant answer {}", "x".repeat(MAX_HANDOFF_BYTES)),
            ),
            tool_event(3, "session", "agent", "run-1", "older secret tool output"),
            user_event(4, "session", "agent", "latest prompt"),
            output_event(5, "session", "agent", "run-1", "latest assistant answer"),
            tool_event(6, "session", "agent", "run-1", "latest tool output"),
        ];

        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES)
            .expect("handoff should be built");

        assert!(handoff.contains("older prompt"));
        assert!(handoff.contains("older assistant answer"));
        assert!(!handoff.contains("older secret tool output"));
        assert!(handoff.contains("latest prompt"));
        assert!(handoff.contains("latest tool output"));
    }

    #[test]
    fn handoff_is_bounded_under_large_history() {
        let mut events = Vec::new();
        for index in 0..80 {
            events.push(user_event(
                index * 2 + 1,
                "session",
                "agent",
                &format!("prior prompt {index} {}", "x".repeat(2_000)),
            ));
            events.push(output_event(
                index * 2 + 2,
                "session",
                "agent",
                "run-1",
                &format!("prior answer {index} {}", "y".repeat(2_000)),
            ));
        }
        events.push(user_event(
            1000,
            "session",
            "agent",
            &format!("important latest prompt {}", "z".repeat(2000)),
        ));

        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES)
            .expect("handoff should be built");

        assert!(
            handoff.len() <= MAX_HANDOFF_BYTES,
            "{} bytes",
            handoff.len()
        );
        assert!(handoff.contains("important latest prompt"));
        assert!(handoff.contains("prior prompt 79"));
        assert!(!handoff.contains("prior prompt 0 "));
        assert!(handoff.contains(
            "earlier turns omitted; find them with chariox.history.search and chariox.history.read"
        ));
    }

    #[test]
    fn assistant_title_and_explanation_keep_their_line_boundary() {
        let events = vec![
            user_event(
                1,
                "session",
                "agent",
                "Propose a three-word audit title on its own line.",
            ),
            output_event(
                2,
                "session",
                "agent",
                "run-1",
                "proposal=Model Queue Continuity\nChecks native-session preservation.",
            ),
            user_event(3, "session", "agent", "Continue the audit."),
            output_event(4, "session", "agent", "run-1", "Reviewed queue admission."),
        ];
        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES).unwrap();
        assert!(
            handoff
                .contains("proposal=Model Queue Continuity\\nChecks native-session preservation."),
            "{handoff}"
        );
        assert!(!handoff.contains("proposal=Model Queue Continuity Checks"));
        assert!(handoff.len() <= MAX_HANDOFF_BYTES);
    }

    #[test]
    fn early_user_facts_survive_a_conversation_of_ordinary_turns() {
        let mut events = vec![
            user_event(
                1,
                "session",
                "agent",
                "Remember: the project codename is amber-kestrel.",
            ),
            output_event(2, "session", "agent", "run-1", "OK"),
        ];
        for index in 0..30u64 {
            events.push(user_event(
                index * 2 + 3,
                "session",
                "agent",
                &format!("Write one paragraph about topic {index}."),
            ));
            events.push(output_event(
                index * 2 + 4,
                "session",
                "agent",
                "run-1",
                &format!("paragraph {index} {}", "w".repeat(900)),
            ));
        }
        events.push(user_event(100, "session", "agent", "What is the codename?"));

        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES)
            .expect("handoff should be built");

        assert!(handoff.contains("amber-kestrel"), "{handoff}");
        assert!(handoff.contains("paragraph 29"));
        assert!(!handoff.contains("earlier turns omitted"));
        assert!(handoff.len() <= MAX_HANDOFF_BYTES);
    }

    #[test]
    fn handoff_truncation_respects_multibyte_text() {
        let events = vec![
            user_event(1, "session", "agent", &"歴史".repeat(2_000)),
            output_event(2, "session", "agent", "run-1", &"記録".repeat(2_000)),
            user_event(3, "session", "agent", "latest"),
        ];

        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES)
            .expect("handoff should be built");

        assert!(handoff.contains("[truncated]"));
        assert!(handoff.len() <= MAX_HANDOFF_BYTES);
    }

    #[test]
    fn the_dispatching_prompt_leaves_the_last_completed_turn_latest() {
        let mut active = user_event(5, "session", "agent", "the request being dispatched");
        active.prompt_id = Some("prompt-active".to_string());
        let events = vec![
            user_event(1, "session", "agent", "older prompt"),
            output_event(2, "session", "agent", "run-1", "older answer"),
            user_event(3, "session", "agent", "run the migration"),
            error_event(
                4,
                "session",
                "agent",
                "run-1",
                "auth failed: quota exhausted",
            ),
            active,
            {
                let mut notice =
                    error_event(6, "session", "agent", "run-1", "advanced queued backlog");
                notice.kind = HistoryEventKind::Notice;
                notice
            },
        ];

        let handoff = AgentConversation::from_events(&events)
            .before_prompt("prompt-active")
            .render(MAX_HANDOFF_BYTES)
            .expect("handoff should be built");

        assert!(
            !handoff.contains("the request being dispatched"),
            "{handoff}"
        );
        let latest = handoff
            .split(LATEST_TURN_HEADER)
            .nth(1)
            .expect("latest turn");
        assert!(latest.starts_with("- User: run the migration"), "{handoff}");
        assert!(
            latest.contains("error: auth failed: quota exhausted"),
            "{handoff}"
        );
        assert!(AgentConversation::from_events(&events[4..])
            .before_prompt("prompt-active")
            .is_empty());
    }

    #[test]
    fn deterministic_handoff_preserves_exact_value_line_boundaries() {
        let events = vec![
            user_event(1, "session", "agent", "Propose a name and explain it."),
            output_event(
                2,
                "session",
                "agent",
                "run-1",
                "proposal=Switch Queue Continuity\nChecks native-session preservation.",
            ),
            user_event(3, "session", "agent", "Continue the audit."),
        ];
        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES).unwrap();
        assert!(
            handoff.contains(
                "Assistant: proposal=Switch Queue Continuity\\nChecks native-session preservation."
            ),
            "{handoff}"
        );
    }

    #[test]
    fn streamed_answer_chunks_render_as_one_answer() {
        let events = vec![
            user_event(1, "session", "agent", "Invent a release name."),
            item_event(2, "msg-1", "silver-l"),
            item_event(3, "msg-1", "antern"),
            user_event(4, "session", "agent", "Multiply."),
            item_event(5, "msg-2", "410"),
            item_event(6, "msg-2", "39518"),
            item_event(7, "msg-2", " is the"),
            item_event(8, "msg-2", " product."),
        ];

        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES).unwrap();

        assert!(handoff.contains("Assistant: silver-lantern"), "{handoff}");
        assert!(
            handoff.contains("- Assistant output: 41039518 is the product."),
            "{handoff}"
        );
    }

    #[test]
    fn whole_answer_blocks_stay_apart() {
        let events = vec![
            user_event(1, "session", "agent", "What is in the file?"),
            item_event(
                2,
                "claude-transcript:run-1:assistant:m1:0",
                "Let me check the file.",
            ),
            item_event(
                3,
                "claude-transcript:run-1:assistant:m2:0",
                "The file contains a parser.",
            ),
            user_event(4, "session", "agent", "And the other one?"),
            item_event(5, "claude:run-1:assistant", "Checking."),
            tool_event(6, "session", "agent", "run-1", "cat other.rs"),
            item_event(7, "claude:run-1:assistant", "It holds the lexer."),
        ];

        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES).unwrap();

        assert!(
            handoff.contains("Assistant: Let me check the file.\\nThe file contains a parser."),
            "{handoff}"
        );
        assert!(
            handoff.contains("- Assistant output: Checking.\nIt holds the lexer."),
            "{handoff}"
        );
    }

    #[test]
    fn claude_text_blocks_separated_by_thinking_stay_apart() {
        let mut thinking = item_event(3, "claude:run-1:reasoning", "thinking");
        thinking.kind = HistoryEventKind::ProviderReasoning;
        let events = vec![
            user_event(1, "session", "agent", "inspect"),
            item_event(2, "claude:run-1:assistant", "Checking."),
            thinking,
            item_event(4, "claude:run-1:assistant", "The parser is half migrated."),
        ];
        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES).unwrap();
        assert!(
            handoff.contains("Checking.\nThe parser is half migrated."),
            "{handoff}"
        );
    }

    #[test]
    fn the_packet_leads_with_the_brief_and_the_kernel_facts() {
        let mut events = vec![
            user_event(
                1,
                "session",
                "agent",
                "Remember the codename amber-kestrel.",
            ),
            output_event(2, "session", "agent", "run-1", "OK"),
            HistoryEvent::transcript(
                3,
                &SessionHistoryEntry::provider_output(
                    "session",
                    "run-1",
                    Some("agent"),
                    TerminalOutputKind::ProviderTool,
                    None,
                    r#"{"id":"exec-1","tool":"bash","status":"completed","input":{"command":"cargo test"},"raw":"exit_code: 0"}"#,
                ),
                HistoryEventTurnContext::default(),
            ),
        ];
        for index in 0..200u64 {
            events.push(user_event(
                index * 2 + 4,
                "session",
                "agent",
                &format!("filler {index} {}", "f".repeat(800)),
            ));
            events.push(output_event(
                index * 2 + 5,
                "session",
                "agent",
                "run-1",
                &"a".repeat(800),
            ));
        }
        let mut conversation = AgentConversation::from_events(&events);
        conversation.brief = Some("## Goal\nShip amber-kestrel.\n## Next Steps\nTest.".to_string());

        let packet = conversation.render(90_000).unwrap();
        let brief = packet.find(BRIEF_HEADER).expect("brief");
        let facts = packet.find(FACTS_HEADER).expect("facts");
        let prior = packet.find(PRIOR_TURNS_HEADER).expect("prior turns");
        assert!(brief < facts && facts < prior, "{packet}");
        assert!(packet.contains("- `cargo test` -> exit 0"));
        assert!(packet.contains("earlier turns omitted"));
        assert!(packet.len() <= 90_000);

        // A small room keeps the brief and the latest request before anything else.
        let small = conversation.render(2_000).unwrap();
        assert!(small.len() <= 2_000, "{}", small.len());
        assert!(small.contains("Ship amber-kestrel."), "{small}");
        assert!(small.contains("filler 199"), "{small}");
    }

    #[test]
    fn a_tight_budget_keeps_the_recent_answers_verbatim_longer() {
        let mut events = Vec::new();
        for index in 0..6u64 {
            events.push(user_event(
                index * 2 + 1,
                "session",
                "agent",
                &format!("question {index}"),
            ));
            events.push(output_event(
                index * 2 + 2,
                "session",
                "agent",
                "run-1",
                &format!("answer {index} {} end-{index}", "w".repeat(2_000)),
            ));
        }
        let packet = build_agent_context_handoff(&events, 10_000).unwrap();
        assert!(
            packet.contains("end-4") && packet.contains("end-2"),
            "{packet}"
        );
        assert!(!packet.contains("end-1"), "{packet}");
        assert!(packet.len() <= 10_000);
    }

    #[test]
    fn the_latest_tool_call_reads_as_one_line_with_its_result() {
        let events = vec![
            user_event(1, "session", "agent", "Multiply."),
            tool_event(
                2,
                "session",
                "agent",
                "run-1",
                r#"{"id":"call-1","tool":"bash","status":"running","input":{"command":"python3 -c 'print(7*6)'"}}"#,
            ),
            tool_event(
                3,
                "session",
                "agent",
                "run-1",
                r#"{"id":"call-1","tool":"bash","status":"completed","input":{"command":"python3 -c 'print(7*6)'"},"output":"42","raw":"exit_code: 0"}"#,
            ),
        ];

        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES).unwrap();

        assert!(
            handoff.contains("tool: bash python3 -c 'print(7*6)' -> exit 0: 42"),
            "{handoff}"
        );
        let latest = handoff.split(LATEST_TURN_HEADER).nth(1).unwrap();
        assert_eq!(latest.matches("print(7*6)").count(), 1, "{handoff}");
    }

    #[test]
    fn a_complete_deterministic_packet_needs_no_brief() {
        let small = vec![
            user_event(1, "s", "a", "remember amber-kestrel"),
            output_event(2, "s", "a", "r", "OK"),
        ];
        assert!(AgentConversation::from_events(&small).fits_without_brief(MAX_HANDOFF_BYTES));
        let mut large = small.clone();
        large.push(user_event(3, "s", "a", &"varied notes ".repeat(500)));
        assert!(!AgentConversation::from_events(&large).fits_without_brief(MAX_HANDOFF_BYTES));
        let mut tool = small;
        tool.push(tool_event(3, "s", "a", "r", "edited parse.rs"));
        tool.push(user_event(4, "s", "a", "next request"));
        assert!(AgentConversation::from_events(&tool).fits_without_brief(MAX_HANDOFF_BYTES));
    }

    fn build_agent_context_handoff(events: &[HistoryEvent], max_bytes: usize) -> Option<String> {
        AgentConversation::from_events(events).render(max_bytes)
    }

    #[test]
    fn handoff_shrinks_to_any_budget_and_keeps_the_latest_request_longest() {
        let mut events = Vec::new();
        for index in 0..40u64 {
            events.push(user_event(
                index * 2 + 1,
                "session",
                "agent",
                &format!("prior prompt {index} {}", "x".repeat(700)),
            ));
            events.push(output_event(
                index * 2 + 2,
                "session",
                "agent",
                "run-1",
                &format!("prior answer {index} {}", "y".repeat(700)),
            ));
        }
        events.push(user_event(1_000, "session", "agent", "latest request"));
        events.push(tool_event(
            1_001,
            "session",
            "agent",
            "run-1",
            &"t".repeat(5_000),
        ));

        for max_bytes in [0, 200, 400, 1_000, 3_000, 8_000, 16_000, MAX_HANDOFF_BYTES] {
            let handoff = build_agent_context_handoff(&events, max_bytes);
            let len = handoff.as_ref().map_or(0, String::len);
            assert!(
                len <= max_bytes,
                "{len} bytes for a {max_bytes}-byte budget"
            );
            if max_bytes >= 400 {
                assert!(handoff.unwrap().contains("latest request"), "{max_bytes}");
            }
        }
        let small = build_agent_context_handoff(&events, 8_000).unwrap();
        assert!(small.contains("prior prompt 39"));
        assert!(!small.contains("prior prompt 0 "));
    }

    #[test]
    fn handoff_budget_is_strict_for_unanswered_turns_and_truncated_text() {
        let mut events = (0..600u64)
            .map(|index| user_event(index + 1, "session", "agent", &format!("question {index}")))
            .collect::<Vec<_>>();
        events.push(user_event(1_000, "session", "agent", &"z".repeat(10_000)));

        let handoff = build_agent_context_handoff(&events, MAX_HANDOFF_BYTES)
            .expect("handoff should be built");

        assert!(
            handoff.len() <= MAX_HANDOFF_BYTES,
            "{} bytes",
            handoff.len()
        );
    }

    fn user_event(sequence: u64, session_id: &str, agent_id: &str, prompt: &str) -> HistoryEvent {
        HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::user_prompt(session_id, "attachment", agent_id, prompt),
            HistoryEventTurnContext::default(),
        )
    }

    fn output_event(
        sequence: u64,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        output: &str,
    ) -> HistoryEvent {
        HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::provider_output(
                session_id,
                provider_run_id,
                Some(agent_id),
                TerminalOutputKind::ProviderOutput,
                None,
                output,
            ),
            HistoryEventTurnContext::default(),
        )
    }

    fn item_event(sequence: u64, merge_key: &str, output: &str) -> HistoryEvent {
        HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::provider_output(
                "session",
                "run-1",
                Some("agent"),
                TerminalOutputKind::ProviderOutput,
                Some(merge_key.to_string()),
                output,
            ),
            HistoryEventTurnContext::default(),
        )
    }

    fn error_event(
        sequence: u64,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        error: &str,
    ) -> HistoryEvent {
        HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::provider_output(
                session_id,
                provider_run_id,
                Some(agent_id),
                TerminalOutputKind::ProviderError,
                None,
                error,
            ),
            HistoryEventTurnContext::default(),
        )
    }

    fn tool_event(
        sequence: u64,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        output: &str,
    ) -> HistoryEvent {
        HistoryEvent::transcript(
            sequence,
            &SessionHistoryEntry::provider_output(
                session_id,
                provider_run_id,
                Some(agent_id),
                TerminalOutputKind::ProviderTool,
                Some("tool:test".to_string()),
                output,
            ),
            HistoryEventTurnContext::default(),
        )
    }
    #[test]
    fn recreated_lease_excludes_unsubmitted_current_prompt() {
        let mut current = user_event(3, "session", "agent", "current request");
        current.prompt_id = Some("current".into());
        let events = vec![
            user_event(1, "session", "agent", "accepted goal"),
            output_event(2, "session", "agent", "old-run", "earlier answer"),
            current,
        ];
        let packet = build_recreated_lease_context(&events, "current", 24_000).unwrap();
        assert!(packet.contains("accepted goal"));
        assert!(packet.contains("earlier answer"));
        assert!(!packet.contains("current request"));
    }

    #[test]
    fn recreated_lease_keeps_interrupted_attempt_details_without_duplicate_request() {
        let mut current = user_event(1, "session", "agent", "retry request");
        current.prompt_id = Some("current".into());
        let events = vec![
            current,
            tool_event(2, "session", "agent", "old-run", "partial work"),
        ];
        let packet = build_recreated_lease_context(&events, "current", 24_000).unwrap();
        assert!(packet.contains("partial work"));
        assert!(!packet.contains("retry request"));
    }

    #[test]
    fn recreated_lease_budget_preserves_utf8_and_frame_with_native_context() {
        let events = vec![user_event(
            1,
            "session",
            "agent",
            &"🦀日本語".repeat(10_000),
        )];
        for room in [0, 100, 250, 500, 24_000] {
            if let Some(packet) = build_recreated_lease_context(&events, "current", room) {
                assert!(packet.len() <= room);
                assert!(packet.ends_with("</chariox_context_handoff>"));
            }
        }
        let hidden = "🦀".repeat(10_000);
        let room = crate::provider::claude_native_hidden_context_room(&hidden);
        let packet = build_recreated_lease_context(&events, "current", room).unwrap();
        crate::provider::ensure_claude_native_hidden_context_fits(
            "recreated-worker-run",
            &format!("{hidden}\n\n{packet}"),
        )
        .unwrap();
    }

    #[test]
    fn recreated_lease_keeps_early_facts_and_streamed_answer_spacing() {
        let mut events = vec![user_event(
            1,
            "session",
            "agent",
            "Keep codename amber-kestrel",
        )];
        for (seq, text) in [(2, "assistant fact: native"), (3, " "), (4, "continuity")] {
            events.push(output_event(seq, "session", "agent", "old-run", text));
        }
        for index in 0..30 {
            events.push(user_event(
                5 + index * 2,
                "session",
                "agent",
                &format!("Ordinary follow-up {index}"),
            ));
            events.push(output_event(
                6 + index * 2,
                "session",
                "agent",
                "old-run",
                "A paragraph about ordinary work.",
            ));
        }
        let packet = build_recreated_lease_context(&events, "current", 24_000).unwrap();
        assert!(packet.contains("amber-kestrel"));
        assert!(packet.contains("assistant fact: native continuity"));
        assert!(packet.len() <= 24_000);
    }

    #[test]
    fn recreated_lease_keeps_every_record_a_provider_switch_keeps() {
        // A worker restart must not shorten what the next provider reads: the
        // records past an early turn's excerpt survive as in a provider switch.
        let seed = format!(
            "{}blocked: Mac executor unavailable",
            "Audit seed line. ".repeat(80)
        );
        let answer = format!("{}proposal: one binding refresh", "Reviewed. ".repeat(90));
        let mut events = vec![
            user_event(1, "session", "agent", &seed),
            output_event(2, "session", "agent", "old-run", &answer),
        ];
        for index in 0..6 {
            events.push(user_event(
                3 + index * 2,
                "session",
                "agent",
                &format!("Step {index}"),
            ));
            events.push(output_event(
                4 + index * 2,
                "session",
                "agent",
                "old-run",
                "Done.",
            ));
        }
        let packet = build_recreated_lease_context(&events, "current", 24_000).unwrap();
        let switch = AgentConversation::from_events(&events)
            .render(24_000)
            .unwrap();
        for record in [
            "blocked: Mac executor unavailable",
            "proposal: one binding refresh",
        ] {
            assert!(switch.contains(record));
            assert!(
                packet.contains(record),
                "{record} lost after lease recreation"
            );
        }
        assert!(packet.starts_with(crate::prompt_assembly::RECREATED_LEASE_CONTEXT_OPEN));
        assert!(packet.ends_with(crate::prompt_assembly::RECREATED_LEASE_CONTEXT_CLOSE));
    }

    #[test]
    fn handoff_skips_backfilled_stale_external_copies_and_deduplicates_external_echo() {
        let mut imported_user = HistoryEvent::transcript(
            1,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                None,
                "agent",
                crate::history::SessionHistoryEntryKind::UserPrompt,
                "Legitimate pre-import external request.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:1".into()),
                Some("antigravity:conv-1:step:1".into()),
                Some(1_798_300_000_000),
            ),
            HistoryEventTurnContext::default(),
        );
        imported_user.timestamp_ms = 1_798_300_000_000;
        let mut imported_answer = HistoryEvent::transcript(
            2,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                None,
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "Legitimate pre-import external answer.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:2".into()),
                Some("antigravity:conv-1:step:1".into()),
                Some(1_798_300_005_000),
            ),
            HistoryEventTurnContext::default(),
        );
        imported_answer.timestamp_ms = 1_798_300_005_000;

        let mut orig_27_user = user_event(3, "session", "agent", "Stale 27 Dec backfilled prompt.");
        orig_27_user.timestamp_ms = 1_798_395_655_000;
        let mut orig_27_answer = output_event(
            4,
            "session",
            "agent",
            "run-90",
            "Stale 27 Dec backfilled answer.",
        );
        orig_27_answer.timestamp_ms = 1_798_395_744_000;

        let mut real_user = user_event(5, "session", "agent", "Real 28 Dec request.");
        real_user.timestamp_ms = 1_798_425_060_000;
        let mut real_answer = output_event(6, "session", "agent", "run-96", "Real 28 Dec answer.");
        real_answer.timestamp_ms = 1_798_425_070_000;

        let mut active_user = user_event(7, "session", "agent", "Current 28 Dec request.");
        active_user.timestamp_ms = 1_798_425_309_000;

        // Already-written stale 27 Dec duplicate copy appended at higher sequence numbers while
        // the 27 Dec Chariox original is also present in history.
        let mut stale_user = HistoryEvent::transcript(
            8,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-108"),
                "agent",
                crate::history::SessionHistoryEntryKind::UserPrompt,
                "Stale 27 Dec backfilled prompt.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:1551".into()),
                Some("antigravity:conv-1:step:1551".into()),
                Some(1_798_395_655_000),
            ),
            HistoryEventTurnContext::default(),
        );
        stale_user.timestamp_ms = 1_798_395_655_000;
        let mut stale_answer = HistoryEvent::transcript(
            9,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-108"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "Stale 27 Dec backfilled answer.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:1567".into()),
                Some("antigravity:conv-1:step:1551".into()),
                Some(1_798_395_744_000),
            ),
            HistoryEventTurnContext::default(),
        );
        stale_answer.timestamp_ms = 1_798_395_744_000;

        let mut live_answer = item_event(10, "antigravity-output:run-108:3", "Fresh answer once.");
        live_answer.timestamp_ms = 1_798_425_547_000;
        let mut external_echo = HistoryEvent::transcript(
            11,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-108"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "Fresh answer once.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:2079".into()),
                Some("antigravity:conv-1:step:2040".into()),
                Some(1_798_425_543_000),
            ),
            HistoryEventTurnContext::default(),
        );
        external_echo.timestamp_ms = 1_798_425_543_000;

        let mut later_outside_user = HistoryEvent::transcript(
            12,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-108"),
                "agent",
                crate::history::SessionHistoryEntryKind::UserPrompt,
                "Real outside-Chariox follow-up.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:2100".into()),
                Some("antigravity:conv-1:step:2100".into()),
                Some(1_798_425_600_000),
            ),
            HistoryEventTurnContext::default(),
        );
        later_outside_user.timestamp_ms = 1_798_425_600_000;
        let mut later_outside_answer = HistoryEvent::transcript(
            13,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-108"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "Real outside-Chariox answer.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:2101".into()),
                Some("antigravity:conv-1:step:2100".into()),
                Some(1_798_425_605_000),
            ),
            HistoryEventTurnContext::default(),
        );
        later_outside_answer.timestamp_ms = 1_798_425_605_000;

        let events = vec![
            imported_user,
            imported_answer,
            orig_27_user,
            orig_27_answer,
            real_user,
            real_answer,
            active_user,
            stale_user,
            stale_answer,
            live_answer,
            external_echo,
            later_outside_user,
            later_outside_answer,
        ];
        let packet = AgentConversation::from_events(&events)
            .render(24_000)
            .unwrap();
        assert!(packet.contains("Legitimate pre-import external request."));
        assert!(packet.contains("Legitimate pre-import external answer."));
        assert!(packet.contains("Real 28 Dec answer."));
        assert!(packet.contains("Real outside-Chariox follow-up."));
        assert!(packet.contains("Real outside-Chariox answer."));
        assert_eq!(
            packet.matches("Stale 27 Dec backfilled prompt.").count(),
            1,
            "duplicate external copy whose Chariox original is present must appear only once: {packet}"
        );
        assert_eq!(
            packet.matches("Stale 27 Dec backfilled answer.").count(),
            1,
            "duplicate external answer whose Chariox original is present must appear only once: {packet}"
        );
        assert_eq!(
            packet.matches("Fresh answer once.").count(),
            1,
            "external echo of the live answer must not be duplicated in handoff context: {packet}"
        );
    }

    #[test]
    fn handoff_preserves_distinct_id_identical_external_outputs_and_orders_late_outside_turn() {
        // 1. Two distinct-ID external "OK" messages separated by a tool call must both survive,
        // while a replay duplicate (same merge_key) and an echo of a Chariox-owned answer drop.
        let mut ext_user = HistoryEvent::transcript(
            1,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::UserPrompt,
                "Check two steps.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:9".into()),
                Some("antigravity:conv-1:step:9".into()),
                Some(1_798_400_000_000),
            ),
            HistoryEventTurnContext::default(),
        );
        ext_user.timestamp_ms = 1_798_400_000_000;
        let mut ext_ok_1 = HistoryEvent::transcript(
            2,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "OK",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:10".into()),
                Some("antigravity:conv-1:step:9".into()),
                Some(1_798_400_001_000),
            ),
            HistoryEventTurnContext::default(),
        );
        ext_ok_1.timestamp_ms = 1_798_400_001_000;
        // Immediate consecutive replay with the SAME merge_key must NOT concatenate into "OKOK".
        let mut ext_ok_immediate_replay = HistoryEvent::transcript(
            3,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "OK",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:10".into()),
                Some("antigravity:conv-1:step:9".into()),
                Some(1_798_400_001_000),
            ),
            HistoryEventTurnContext::default(),
        );
        ext_ok_immediate_replay.timestamp_ms = 1_798_400_001_000;
        let mut ext_tool = HistoryEvent::transcript(
            4,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderTool,
                "{\"id\":\"t1\",\"tool\":\"check\",\"status\":\"done\"}",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:11".into()),
                Some("antigravity:conv-1:step:9".into()),
                Some(1_798_400_002_000),
            ),
            HistoryEventTurnContext::default(),
        );
        ext_tool.timestamp_ms = 1_798_400_002_000;
        let mut ext_ok_2 = HistoryEvent::transcript(
            5,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "OK",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:12".into()),
                Some("antigravity:conv-1:step:9".into()),
                Some(1_798_400_003_000),
            ),
            HistoryEventTurnContext::default(),
        );
        ext_ok_2.timestamp_ms = 1_798_400_003_000;
        let mut ext_ok_replay = HistoryEvent::transcript(
            6,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "OK",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:10".into()),
                Some("antigravity:conv-1:step:9".into()),
                Some(1_798_400_001_000),
            ),
            HistoryEventTurnContext::default(),
        );
        ext_ok_replay.timestamp_ms = 1_798_400_001_000;

        let mut owned_user = user_event(7, "session", "agent", "Owned turn at 10:00.");
        owned_user.timestamp_ms = 1_798_400_100_000;
        // Legitimate streamed multi-piece Chariox output sharing a merge key must still join.
        let mut owned_done_part1 = item_event(8, "antigravity-output:run-1:2", "Part A ");
        owned_done_part1.timestamp_ms = 1_798_400_104_000;
        let mut owned_done_part2 = item_event(9, "antigravity-output:run-1:2", "Done.");
        owned_done_part2.timestamp_ms = 1_798_400_105_000;
        let mut owned_done_echo = HistoryEvent::transcript(
            10,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "Part A Done.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:20".into()),
                Some("antigravity:conv-1:step:19".into()),
                Some(1_798_400_104_000),
            ),
            HistoryEventTurnContext::default(),
        );
        owned_done_echo.timestamp_ms = 1_798_400_104_000;

        // 2. Real outside turns made at 10:02 (>60s earlier) and 10:04:30 (<=60s earlier) that the
        // observer appends after the 10:05 Chariox prompt must both survive and appear in
        // chronological order without stealing the 10:05 Chariox live answer.
        let mut owned_1005_user = HistoryEvent::transcript(
            11,
            &SessionHistoryEntry::user_prompt(
                "session",
                "attachment",
                "agent",
                "Owned turn at 10:05.",
            ),
            HistoryEventTurnContext {
                prompt_id: Some("prompt-1005".into()),
                ..HistoryEventTurnContext::default()
            },
        );
        owned_1005_user.timestamp_ms = 1_798_400_400_000; // 10:05:00
        let mut outside_1002_user = HistoryEvent::transcript(
            12,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::UserPrompt,
                "Outside turn at 10:02.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:30".into()),
                Some("antigravity:conv-1:step:30".into()),
                Some(1_798_400_220_000), // 10:02:00 (180s before 10:05)
            ),
            HistoryEventTurnContext::default(),
        );
        outside_1002_user.timestamp_ms = 1_798_400_220_000;
        let mut outside_1002_answer = HistoryEvent::transcript(
            13,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "Outside answer at 10:02.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:31".into()),
                Some("antigravity:conv-1:step:30".into()),
                Some(1_798_400_225_000),
            ),
            HistoryEventTurnContext::default(),
        );
        outside_1002_answer.timestamp_ms = 1_798_400_225_000;
        let mut owned_1005_answer = HistoryEvent::transcript(
            14,
            &SessionHistoryEntry::provider_output(
                "session",
                "run-1",
                Some("agent"),
                TerminalOutputKind::ProviderOutput,
                Some("antigravity-output:run-1:3".into()),
                "Owned answer at 10:05.",
            ),
            HistoryEventTurnContext {
                prompt_id: Some("prompt-1005".into()),
                ..HistoryEventTurnContext::default()
            },
        );
        owned_1005_answer.timestamp_ms = 1_798_400_410_000;
        let mut outside_1004_user = HistoryEvent::transcript(
            15,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::UserPrompt,
                "Outside turn at 10:04:30.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:32".into()),
                Some("antigravity:conv-1:step:32".into()),
                Some(1_798_400_370_000), // 10:04:30 (30s before 10:05)
            ),
            HistoryEventTurnContext::default(),
        );
        outside_1004_user.timestamp_ms = 1_798_400_370_000;
        let mut outside_1004_answer = HistoryEvent::transcript(
            16,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "Outside answer at 10:04:30.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:33".into()),
                Some("antigravity:conv-1:step:32".into()),
                Some(1_798_400_375_000),
            ),
            HistoryEventTurnContext::default(),
        );
        outside_1004_answer.timestamp_ms = 1_798_400_375_000;

        let events = vec![
            ext_user,
            ext_ok_1,
            ext_ok_immediate_replay,
            ext_tool,
            ext_ok_2,
            ext_ok_replay,
            owned_user,
            owned_done_part1,
            owned_done_part2,
            owned_done_echo,
            owned_1005_user,
            outside_1002_user,
            outside_1002_answer,
            owned_1005_answer,
            outside_1004_user,
            outside_1004_answer,
        ];
        let packet = AgentConversation::from_events(&events)
            .render(24_000)
            .unwrap();
        assert!(
            !packet.contains("OKOK"),
            "immediate consecutive same-merge_key external replay must not concatenate into OKOK: {packet}"
        );
        assert_eq!(
            packet.matches("OK").count(),
            2,
            "two distinct-ID external OK outputs must both survive while replays drop: {packet}"
        );
        assert_eq!(
            packet.matches("Part A Done.").count(),
            1,
            "streamed Chariox output must join and suppress its external echo: {packet}"
        );
        let pos_1000 = packet
            .find("Owned turn at 10:00.")
            .expect("10:00 turn present");
        let pos_1002 = packet
            .find("Outside turn at 10:02.")
            .expect("10:02 (>60s) outside turn must not be dropped");
        let pos_1004 = packet
            .find("Outside turn at 10:04:30.")
            .expect("10:04:30 (<=60s) outside turn present");
        let pos_1005 = packet
            .find("Owned turn at 10:05.")
            .expect("10:05 turn present");
        let pos_1005_ans = packet
            .find("Owned answer at 10:05.")
            .expect("10:05 live answer must stay attached to 10:05 turn");
        assert!(
            pos_1000 < pos_1002
                && pos_1002 < pos_1004
                && pos_1004 < pos_1005
                && pos_1005 < pos_1005_ans,
            "late-observed outside turns must be ordered chronologically before 10:05: {packet}"
        );
    }

    #[test]
    fn handoff_keeps_later_genuine_outside_turn_repeating_chariox_prompt_and_answer() {
        let mut owned_user = user_event(1, "session", "agent", "Continue");
        owned_user.timestamp_ms = 1_798_400_000_000; // 10:00:00
        let mut owned_answer = output_event(2, "session", "agent", "run-1", "Done.");
        owned_answer.timestamp_ms = 1_798_400_002_000;

        // Same-window backfill duplicate (2s apart) must be absorbed 1:1 by the 10:00 original.
        let mut backfill_user = HistoryEvent::transcript(
            3,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::UserPrompt,
                "Continue",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:1".into()),
                Some("antigravity:conv-1:step:1".into()),
                Some(1_798_400_001_000),
            ),
            HistoryEventTurnContext::default(),
        );
        backfill_user.timestamp_ms = 1_798_400_001_000;
        let mut backfill_answer = HistoryEvent::transcript(
            4,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "Done.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:2".into()),
                Some("antigravity:conv-1:step:1".into()),
                Some(1_798_400_003_000),
            ),
            HistoryEventTurnContext::default(),
        );
        backfill_answer.timestamp_ms = 1_798_400_003_000;

        // Genuine later outside-Chariox turn (5 min later, distinct external_turn_id) repeating
        // "Continue" -> "Done." MUST survive.
        let mut later_user = HistoryEvent::transcript(
            5,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::UserPrompt,
                "Continue",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:50".into()),
                Some("antigravity:conv-1:step:50".into()),
                Some(1_798_400_300_000), // 10:05:00
            ),
            HistoryEventTurnContext::default(),
        );
        later_user.timestamp_ms = 1_798_400_300_000;
        let mut later_answer = HistoryEvent::transcript(
            6,
            &SessionHistoryEntry::external_provider_observed_with_merge_key(
                "session",
                Some("run-1"),
                "agent",
                crate::history::SessionHistoryEntryKind::ProviderOutput,
                "Done.",
                "antigravity",
                "conv-1",
                Some("external:antigravity:conv-1:step:51".into()),
                Some("antigravity:conv-1:step:50".into()),
                Some(1_798_400_302_000),
            ),
            HistoryEventTurnContext::default(),
        );
        later_answer.timestamp_ms = 1_798_400_302_000;

        let events = vec![
            owned_user,
            owned_answer,
            backfill_user,
            backfill_answer,
            later_user,
            later_answer,
        ];
        let packet = AgentConversation::from_events(&events)
            .render(24_000)
            .unwrap();
        assert_eq!(
            packet.matches("Continue").count(),
            2,
            "later genuine outside turn repeating Continue must survive while same-window backfill drops: {packet}"
        );
        assert_eq!(
            packet.matches("Done.").count(),
            2,
            "later genuine outside turn repeating Done. must survive while same-window backfill drops: {packet}"
        );
    }

    #[test]
    fn row3039_rebuilt_conversation_keeps_attachment_place_only_without_file_bytes() {
        let mut with_text = user_event(1, "session", "agent", "Inspect this log");
        with_text.metadata.insert(
            "attachments".into(),
            serde_json::to_value(vec![crate::history::SessionHistoryPromptAttachment {
                url: "file:///tmp/chariox-terminal-prompt-attachments/s/a/big.log".into(),
                mime: "text/plain".into(),
                filename: Some("big.log".into()),
                preview_url: None,
                size_bytes: Some(1_048_576),
                contents_base64: None,
            }])
            .unwrap(),
        );
        let mut file_only = user_event(2, "session", "agent", "");
        file_only.metadata.insert(
            "attachments".into(),
            serde_json::to_value(vec![crate::history::SessionHistoryPromptAttachment {
                url: "file:///var/tmp/example-home/.cache/chariox-prompt-attachments/id/only.csv"
                    .into(),
                mime: "text/csv".into(),
                filename: Some("only.csv".into()),
                preview_url: None,
                size_bytes: Some(2048),
                contents_base64: None,
            }])
            .unwrap(),
        );
        let events = vec![with_text, file_only];
        let rendered = AgentConversation::from_events(&events)
            .render(24_000)
            .expect("conversation with attachments should render");
        assert!(rendered.contains("Inspect this log"), "{rendered}");
        assert!(
            rendered.contains("Attachment: big.log (text/plain, 1048576 bytes) at /tmp/chariox-terminal-prompt-attachments/s/a/big.log"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Attachment: only.csv (text/csv, 2048 bytes) at /var/tmp/example-home/.cache/chariox-prompt-attachments/id/only.csv"),
            "{rendered}"
        );
    }

    #[test]
    fn row3039_external_turn_replay_preserves_omitted_text_or_attachments() {
        let make_external_prompt = |seq: u64,
                                    turn_id: &str,
                                    text: &str,
                                    file: Option<(&str, &str)>| {
            let mut event = HistoryEvent::transcript(
                seq,
                &SessionHistoryEntry::external_provider_observed_with_merge_key(
                    "session",
                    None,
                    "agent",
                    crate::history::SessionHistoryEntryKind::UserPrompt,
                    text,
                    "antigravity",
                    "conv-1",
                    Some(format!("external:antigravity:conv-1:step:{seq}")),
                    Some(turn_id.into()),
                    Some(1_798_500_000_000 + seq * 1_000),
                ),
                HistoryEventTurnContext::default(),
            );
            if let Some((name, path)) = file {
                event.metadata.insert(
                    "attachments".into(),
                    serde_json::to_value(vec![crate::history::SessionHistoryPromptAttachment {
                        url: format!("file://{path}"),
                        mime: "text/plain".into(),
                        filename: Some(name.into()),
                        preview_url: None,
                        size_bytes: Some(512),
                        contents_base64: None,
                    }])
                    .unwrap(),
                );
            }
            event
        };

        // Direction 1: first sighting has text + file; second sighting has updated text only ->
        // new text replaces old text while original file stays.
        let t1_first = make_external_prompt(
            1,
            "antigravity:conv-1:turn:1",
            "Draft prompt",
            Some((
                "first.log",
                "/tmp/chariox-terminal-prompt-attachments/s/a/first.log",
            )),
        );
        let t1_second = make_external_prompt(2, "antigravity:conv-1:turn:1", "Final prompt", None);

        // Direction 2: first sighting has text + file; second sighting has new file only ->
        // original text stays while new file replaces old file.
        let t2_first = make_external_prompt(
            3,
            "antigravity:conv-1:turn:2",
            "Keep this text",
            Some((
                "old.csv",
                "/tmp/chariox-terminal-prompt-attachments/s/a/old.csv",
            )),
        );
        let t2_second = make_external_prompt(
            4,
            "antigravity:conv-1:turn:2",
            "",
            Some((
                "new.csv",
                "/tmp/chariox-terminal-prompt-attachments/s/a/new.csv",
            )),
        );

        let rendered = AgentConversation::from_events(&[t1_first, t1_second, t2_first, t2_second])
            .render(24_000)
            .expect("external turns with replayed text/attachments should render");
        assert!(rendered.contains("Final prompt"), "{rendered}");
        assert!(!rendered.contains("Draft prompt"), "{rendered}");
        assert!(
            rendered.contains("Attachment: first.log (text/plain, 512 bytes) at /tmp/chariox-terminal-prompt-attachments/s/a/first.log"),
            "{rendered}"
        );
        assert!(rendered.contains("Keep this text"), "{rendered}");
        assert!(
            rendered.contains("Attachment: new.csv (text/plain, 512 bytes) at /tmp/chariox-terminal-prompt-attachments/s/a/new.csv"),
            "{rendered}"
        );
        assert!(!rendered.contains("old.csv"), "{rendered}");
    }

    #[test]
    fn row_3205_post_compaction_keeps_four_essentials_whole_and_grows_budget_above_6kb_for_long_coding_job(
    ) {
        let mut events = Vec::new();
        let mut seq = 1u64;
        for idx in 0..35 {
            events.push(user_event(
                seq,
                "s",
                "a",
                &format!(
                    "Prior turn {idx}: investigate subsystem {idx} {}",
                    "x".repeat(160)
                ),
            ));
            seq += 1;
            let tool_json = serde_json::json!({
                "id": format!("tool-{idx}"),
                "tool": "Edit",
                "status": "completed",
                "input": {
                    "file_path": format!("apps/kernel/state/src/module_{idx:02}/handler_{idx:02}.rs")
                },
                "output": "updated"
            })
            .to_string();
            let mut tool_event = tool_event(seq, "s", "a", "r", &tool_json);
            tool_event.metadata.insert(
                "worktree_path".into(),
                serde_json::json!("/work/repo-long-coding-job"),
            );
            events.push(tool_event);
            seq += 1;
            events.push(output_event(
                seq,
                "s",
                "a",
                "r",
                &format!("Completed step {idx} cleanly."),
            ));
            seq += 1;
        }
        events.push(user_event(
            seq,
            "s",
            "a",
            "Latest request: verify the final integration check and keep the open migration question visible.",
        ));
        seq += 1;
        events.push(output_event(
            seq,
            "s",
            "a",
            "r",
            "Latest words: integration check started on handler_34.rs.",
        ));

        let mut conversation = AgentConversation::from_events(&events);
        let brief = format!(
            "## Goal\nMigrate all 35 kernel handlers to the new state boundary without losing pending work.\n\
             ## Constraints & Preferences\nNever drop open questions or promises.\n\
             ## Progress\n### Done\nUpdated handler_00.rs through handler_33.rs. {}\n\
             ### In Progress\nRunning final verification on handler_34.rs.\n\
             ### Blocked\nOpen question: should legacy batch_id stay nullable until release 28?\n\
             ## Key Decisions\nKeep stored history untouched.\n\
             ## Next Steps\nPromise: report the benchmark table before merging.\n\
             ## Critical Context\nWorktree: /work/repo-long-coding-job; sentinel=CODING-JOB-9941.",
            "detail ".repeat(350)
        );
        conversation.brief = Some(brief.clone());

        let window_cap = 256_000usize;
        let budget = conversation.post_compaction_budget(window_cap, 120);
        assert!(
            budget > POST_COMPACTION_BASE_BYTES,
            "long coding job essentials must grow post-compaction budget above 6 KB (got {budget})"
        );
        assert!(
            budget < 30_000,
            "post-compaction budget must still stay far below the full 256 KB switch cap (got {budget})"
        );

        let packet = conversation
            .render_post_compaction(budget)
            .expect("post-compaction packet should render");
        // All 4 essentials must appear WHOLE (zero truncation):
        // 1. Running task
        assert!(packet.contains("Migrate all 35 kernel handlers to the new state boundary"));
        // 2. Open questions and promises
        assert!(packet
            .contains("Open question: should legacy batch_id stay nullable until release 28?"));
        assert!(packet.contains("Promise: report the benchmark table before merging."));
        assert!(packet.contains("sentinel=CODING-JOB-9941"));
        // 3. Files and places worked on
        assert!(packet.contains("apps/kernel/state/src/module_00/handler_00.rs"));
        assert!(packet.contains("apps/kernel/state/src/module_34/handler_34.rs"));
        // 4. Sentence that older turns exist and how to find them
        assert!(
            packet.contains(
                "earlier turns omitted; find them with chariox.history.search and chariox.history.read."
            ),
            "omission pointer must name both history.search and history.read: {packet}"
        );
        // Latest words appear after the 4 essentials
        assert!(packet.contains("Latest words: integration check started on handler_34.rs."));
    }
}
