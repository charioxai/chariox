//! Hierarchical transcript history outline loading.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::DaemonError;
use crate::history::{HistoryEvent, HistoryEventKind, OperationalHistoryStore};
use crate::local::{
    GetSessionHistoryBlobContentRequest, GetSessionHistoryBlobContentsRequest,
    GetSessionHistoryOutlineRequest, LocalDaemonResponse, SessionHistoryBlobContentPage,
    SessionHistoryOutlineAgent, SessionHistoryOutlineCursor, SessionHistoryOutlineTurn,
    SessionHistoryOutlineTurnLifecycle,
};
use crate::provider::ExternalProviderImportMetadata;
use crate::provider::{
    normalized_observed_prompt_text, normalized_observed_prompt_text_after_mentions,
};
use crate::session::PromptOrigin;

pub mod budget;
pub mod delta;
pub mod peek;
pub mod prefetch;
pub mod projection;

pub use peek::{execute_agent_transcript_entry_read, execute_agent_transcript_peek};

#[cfg(any(test, feature = "test-support"))]
#[allow(unused_imports)]
use crate::history::{SessionHistoryEntry, SessionHistoryEntryKind};
use projection::MAX_OUTLINE_INLINE_CHARS;
#[cfg(test)]
use projection::{blob_id, MAX_OUTLINE_EVENTS_PER_BLOB};
use projection::{
    event_is_hidden_from_outline, event_needs_outline_blob, event_projects_as_outline_entry,
    has_content, outline_blob_content_events, outline_blobs_from_events,
    outline_page_entry_from_event, outline_page_entry_from_event_group, page_entry_from_event,
    parse_blob_id, MAX_OUTLINE_INLINE_ENTRIES_PER_TURN,
};

const DEFAULT_LATEST_PROMPT_COUNT: usize = 4;
const MAX_LATEST_PROMPT_COUNT: usize = 20;
// Keep initial attach views within `kernel.attach_view_bytes` even when an idle
// agent accumulates many queued-message notices before its first turn.
const MAX_OUTLINE_TURNLESS_NOTICES: usize = 16;
const EXTERNAL_OPEN_OBSERVATION_GRACE_MS: u64 = 5 * 60 * 1_000;
const MAX_BLOB_CONTENTS_PER_REQUEST: usize = 64;

#[doc(hidden)]
pub async fn execute_session_history_outline_request(
    operational_history: OperationalHistoryStore,
    request: GetSessionHistoryOutlineRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    execute_scoped_session_history_outline_request(operational_history, request, BTreeMap::new())
        .await
}

pub async fn execute_scoped_session_history_outline_request(
    operational_history: OperationalHistoryStore,
    request: GetSessionHistoryOutlineRequest,
    agent_imports: BTreeMap<String, ExternalProviderImportMetadata>,
) -> Result<LocalDaemonResponse, DaemonError> {
    tokio::task::spawn_blocking(move || {
        let agent_ids = outline_agent_ids(&operational_history, &request)?;
        let latest_prompt_count = request
            .latest_prompt_count
            .unwrap_or(DEFAULT_LATEST_PROMPT_COUNT)
            .clamp(1, MAX_LATEST_PROMPT_COUNT);
        let mut notices = if request.cursor.is_none() {
            load_turnless_room_notices(&operational_history, &request.session_id)?
        } else {
            Vec::new()
        };
        let id_costs = agent_ids
            .iter()
            .map(|id| budget::json_byte_len(id).map(|len| len.saturating_add(1)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut remaining_ids_bytes: usize = id_costs.iter().sum();
        let mut used_bytes = budget::outline_response_byte_len(&[], &notices, &[])?;
        let apply_delta = request.cursor.is_none() && request.after_sequence.is_some();
        let preserve_joining_turn = request.cursor.is_none() && latest_prompt_count >= 2;
        let prefetch_agent_reserve = if request.include_prefetched_content {
            prefetch::PREFETCH_AGENT_FRAMING_BYTES
        } else {
            0
        };

        let mut agents = Vec::with_capacity(agent_ids.len());
        let mut remaining_agent_ids = Vec::new();
        let mut any_trimmed = false;

        for (index, agent_id) in agent_ids.iter().enumerate() {
            let next_remaining_ids_bytes = remaining_ids_bytes.saturating_sub(id_costs[index]);
            let has_more_after = index + 1 < agent_ids.len();
            let remaining_overhead = if has_more_after {
                budget::REMAINING_AGENT_IDS_FIELD_OVERHEAD_BYTES
                    .saturating_add(next_remaining_ids_bytes)
            } else {
                0
            };

            let mut agent = load_scoped_agent_outline(
                &operational_history,
                &request.session_id,
                agent_id,
                latest_prompt_count,
                request.cursor.as_ref().map(|cursor| cursor.before_sequence),
                agent_imports.get(agent_id),
            )?;
            let delta_cursor = if apply_delta && !request.include_prefetched_content {
                request
                    .after_sequence
                    .as_ref()
                    .and_then(|cursors| cursors.get(agent_id))
            } else {
                None
            };
            let raw_backup = (agents.is_empty() && delta_cursor.is_some()).then(|| agent.clone());
            if apply_delta {
                delta::apply(&request.session_id, &mut agent, delta_cursor)?;
            }

            let separator_bytes = if agents.is_empty() { 0 } else { 1 };
            let agent_bytes = budget::json_byte_len(&agent)?
                .saturating_add(separator_bytes)
                .saturating_add(prefetch_agent_reserve);

            if agents.is_empty() {
                if !notices.is_empty()
                    && used_bytes.saturating_add(remaining_overhead)
                        >= budget::OUTLINE_REPLY_BUDGET_BYTES
                {
                    notices.clear();
                    used_bytes = budget::outline_response_byte_len(&[], &notices, &[])?;
                }
                let single_budget = budget::OUTLINE_REPLY_BUDGET_BYTES
                    .saturating_sub(used_bytes.saturating_add(remaining_overhead))
                    .saturating_sub(prefetch_agent_reserve);
                let measured_agent_bytes = agent_bytes.saturating_sub(prefetch_agent_reserve);
                if measured_agent_bytes > single_budget {
                    // When a previous reply stripped optional blob previews before recording
                    // `delta_cursor`, retry delta encoding on the preview-stripped turn so
                    // unchanged blobs still compress to retained indices.
                    let mut fitted_via_stripped_delta = false;
                    if let (Some(raw), Some(cursor)) = (raw_backup.as_ref(), delta_cursor) {
                        let mut stripped = raw.clone();
                        for turn in &mut stripped.turns {
                            for blob in &mut turn.blobs {
                                blob.preview = None;
                            }
                        }
                        delta::apply(&request.session_id, &mut stripped, Some(cursor))?;
                        if budget::json_byte_len(&stripped)? <= single_budget {
                            agent = stripped;
                            any_trimmed = true;
                            fitted_via_stripped_delta = true;
                        }
                    }
                    if !fitted_via_stripped_delta {
                        if let Some(raw) = raw_backup {
                            agent = raw;
                        }
                        budget::fit_single_agent_to_budget(
                            &mut agent,
                            single_budget,
                            preserve_joining_turn,
                        )?;
                        any_trimmed = true;
                        if apply_delta {
                            delta::apply(&request.session_id, &mut agent, None)?;
                            if budget::json_byte_len(&agent)? > single_budget {
                                let cursor_bytes = agent
                                    .delta_cursor
                                    .as_ref()
                                    .map(budget::json_byte_len)
                                    .transpose()?
                                    .unwrap_or(0)
                                    .saturating_add(64);
                                agent.delta_cursor = None;
                                if single_budget > cursor_bytes {
                                    budget::fit_single_agent_to_budget(
                                        &mut agent,
                                        single_budget.saturating_sub(cursor_bytes),
                                        preserve_joining_turn,
                                    )?;
                                    delta::apply(&request.session_id, &mut agent, None)?;
                                    if budget::json_byte_len(&agent)? > single_budget {
                                        agent.delta_cursor = None;
                                    }
                                }
                            }
                        }
                    }
                    used_bytes = used_bytes
                        .saturating_add(budget::json_byte_len(&agent)?)
                        .saturating_add(prefetch_agent_reserve);
                } else {
                    used_bytes = used_bytes.saturating_add(agent_bytes);
                }
                remaining_ids_bytes = next_remaining_ids_bytes;
                agents.push(agent);
            } else if used_bytes
                .saturating_add(agent_bytes)
                .saturating_add(remaining_overhead)
                <= budget::OUTLINE_REPLY_BUDGET_BYTES
            {
                remaining_ids_bytes = next_remaining_ids_bytes;
                used_bytes = used_bytes.saturating_add(agent_bytes);
                agents.push(agent);
            } else {
                remaining_agent_ids.extend_from_slice(&agent_ids[index..]);
                break;
            }
        }

        // Preserve exact `main` sorted agent order on small Rooms that fit without spilling.
        if remaining_agent_ids.is_empty() && !any_trimmed {
            agents.sort_by(|left, right| left.agent_id.cmp(&right.agent_id));
        }

        if request.include_prefetched_content {
            let actual_used =
                budget::outline_response_byte_len(&agents, &notices, &remaining_agent_ids)?;
            let prefetch_budget = budget::OUTLINE_REPLY_BUDGET_BYTES.saturating_sub(actual_used);
            prefetch::prefetch_outline_blobs(
                &operational_history,
                &request.session_id,
                &mut agents,
                &agent_imports,
                prefetch_budget,
            )?;
        }
        Ok(LocalDaemonResponse::SessionHistoryOutline {
            agents,
            notices,
            remaining_agent_ids,
        })
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "load session history outline",
        message: error.to_string(),
    })?
}

#[doc(hidden)]
pub async fn execute_session_history_blob_content_request(
    operational_history: OperationalHistoryStore,
    request: GetSessionHistoryBlobContentRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    execute_scoped_session_history_blob_content_request(operational_history, request, None).await
}

pub async fn execute_scoped_session_history_blob_content_request(
    operational_history: OperationalHistoryStore,
    request: GetSessionHistoryBlobContentRequest,
    agent_import: Option<ExternalProviderImportMetadata>,
) -> Result<LocalDaemonResponse, DaemonError> {
    tokio::task::spawn_blocking(move || {
        let page = load_blob_content_page(
            &operational_history,
            &request.session_id,
            &request.agent_id,
            request.blob_id,
            agent_import.as_ref(),
        )?;
        Ok(LocalDaemonResponse::SessionHistoryBlobContent {
            blob_id: page.blob_id,
            entries: page.entries,
        })
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "load session history blob content",
        message: error.to_string(),
    })?
}

pub async fn execute_scoped_session_history_blob_contents_request(
    operational_history: OperationalHistoryStore,
    request: GetSessionHistoryBlobContentsRequest,
    agent_import: Option<ExternalProviderImportMetadata>,
) -> Result<LocalDaemonResponse, DaemonError> {
    if request.blob_ids.len() > MAX_BLOB_CONTENTS_PER_REQUEST {
        return Err(DaemonError::LocalTransport {
            operation: "load session history blob contents",
            message: format!(
                "at most {MAX_BLOB_CONTENTS_PER_REQUEST} blobs can be loaded per request"
            ),
        });
    }
    tokio::task::spawn_blocking(move || {
        let blobs = request
            .blob_ids
            .into_iter()
            .map(|blob_id| {
                load_blob_content_page(
                    &operational_history,
                    &request.session_id,
                    &request.agent_id,
                    blob_id,
                    agent_import.as_ref(),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(LocalDaemonResponse::SessionHistoryBlobContents { blobs })
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "load session history blob contents",
        message: error.to_string(),
    })?
}

fn load_blob_content_page(
    operational_history: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    blob_id: String,
    agent_import: Option<&ExternalProviderImportMetadata>,
) -> Result<SessionHistoryBlobContentPage, DaemonError> {
    let (sequence_start, sequence_end) = parse_blob_id(&blob_id)?;
    let entries = load_blob_content_entries(
        operational_history,
        session_id,
        agent_id,
        sequence_start,
        sequence_end,
        agent_import,
    )?;
    Ok(SessionHistoryBlobContentPage { blob_id, entries })
}

/// Internal prompts whose text stays visible to the person in the outline, peek, and read_entry
/// (currently only agent-inbox wakes; usage-resume turns keep their turn anchor and reply without
/// showing a synthetic `"Usage is back, work goes on"` prompt row — rows 2979 / 3056).
fn is_visible_internal_prompt_echo(event: &HistoryEvent) -> bool {
    event.kind == HistoryEventKind::UserPrompt
        && event
            .prompt_id
            .as_deref()
            .is_some_and(crate::session::is_agent_inbox_prompt_id)
}

/// Internal prompts that still anchor a visible turn in the outline (including usage-resume turns,
/// whose synthetic prompt text is cleared in `build_outline_turn` while the agent's reply stays).
fn is_outline_turn_anchor_internal_prompt(event: &HistoryEvent) -> bool {
    is_visible_internal_prompt_echo(event)
        || (event.kind == HistoryEventKind::UserPrompt
            && event
                .prompt_id
                .as_deref()
                .is_some_and(crate::session::is_usage_resume_prompt_id))
}

/// What a row covering these sequences holds, as the pane shows it opened.
fn load_blob_content_entries(
    operational_history: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    sequence_start: u64,
    sequence_end: u64,
    agent_import: Option<&ExternalProviderImportMetadata>,
) -> Result<Vec<crate::session_history_page::SessionHistoryPageEntry>, DaemonError> {
    let events = operational_history.load_session_events_for_agent_sequence_range(
        session_id,
        agent_id,
        sequence_start,
        sequence_end,
    )?;
    let events = events
        .into_iter()
        .filter(|event| {
            !event.is_completion_check_turn()
                && (!event.is_internal_prompt_echo() || is_visible_internal_prompt_echo(event))
                && !event.is_internal_dispatch_diagnostic()
        })
        .collect();
    Ok(outline_blob_content_events(events)
        .into_iter()
        .filter(|event| event_belongs_to_external_import(agent_import, event))
        .filter_map(|event| page_entry_from_event(&event))
        .collect())
}

fn outline_agent_ids(
    operational_history: &OperationalHistoryStore,
    request: &GetSessionHistoryOutlineRequest,
) -> Result<Vec<String>, DaemonError> {
    if let Some(agent_ids) = request.agent_ids.as_ref() {
        let mut seen = BTreeSet::new();
        let mut ordered = Vec::with_capacity(agent_ids.len());
        for agent_id in agent_ids {
            let trimmed = agent_id.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                ordered.push(trimmed.to_string());
            }
        }
        return Ok(ordered);
    }
    operational_history.list_session_history_agent_ids(&request.session_id)
}

#[cfg(test)]
fn load_agent_outline(
    operational_history: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    latest_prompt_count: usize,
    before_sequence: Option<u64>,
) -> Result<SessionHistoryOutlineAgent, DaemonError> {
    load_scoped_agent_outline(
        operational_history,
        session_id,
        agent_id,
        latest_prompt_count,
        before_sequence,
        None,
    )
}

fn load_scoped_agent_outline(
    operational_history: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    latest_prompt_count: usize,
    before_sequence: Option<u64>,
    agent_import: Option<&ExternalProviderImportMetadata>,
) -> Result<SessionHistoryOutlineAgent, DaemonError> {
    let mut prompts = load_visible_outline_prompt_events(
        operational_history,
        session_id,
        agent_id,
        latest_prompt_count,
        before_sequence,
        agent_import,
    )?;
    let has_more = prompts.len() > latest_prompt_count;
    if has_more {
        let remove_count = prompts.len().saturating_sub(latest_prompt_count);
        prompts.drain(0..remove_count);
    }
    if prompts.is_empty() {
        let notices = load_turnless_agent_notices(
            operational_history,
            session_id,
            agent_id,
            before_sequence,
            agent_import,
        )?;
        return Ok(SessionHistoryOutlineAgent {
            agent_id: agent_id.to_string(),
            prefetched_blobs: None,
            delta_cursor: None,
            turn_deltas: None,
            turns: Vec::new(),
            notices,
            next_cursor: None,
        });
    }
    let is_split_continuation = match before_sequence {
        Some(before) => operational_history
            .load_first_agent_event_from(session_id, agent_id, before)?
            .is_some_and(|event| {
                event_belongs_to_external_import(agent_import, &event)
                    && !event_starts_visible_outline_turn(&event)
            }),
        None => false,
    };
    let mut turns = Vec::new();
    let mut seen_turn_ids = BTreeSet::new();
    for (index, prompt) in prompts.iter().enumerate() {
        let is_newest_prompt = index + 1 == prompts.len();
        let turn_is_split_continuation = is_newest_prompt && is_split_continuation;
        let has_newer_prompt =
            !is_newest_prompt || (before_sequence.is_some() && !is_split_continuation);
        let sequence_end = prompts
            .get(index + 1)
            .map(|event| event.sequence.saturating_sub(1))
            .or_else(|| before_sequence.map(|sequence| sequence.saturating_sub(1)))
            .unwrap_or(i64::MAX as u64);
        let mut events = operational_history
            .load_session_events_for_agent_sequence_range_incrementally(
                session_id,
                agent_id,
                prompt.sequence,
                sequence_end,
            )?;
        if let Some(prompt_id) = prompt.prompt_id.as_deref().or(prompt.turn_id.as_deref()) {
            // A held task may settle after a newer prompt starts. Its latest outcome belongs
            // to its own turn, regardless of which sequence range contains that settlement.
            events.retain(|event| {
                persisted_prompt_settlement_at_ms(event).is_none()
                    || event
                        .prompt_id
                        .as_deref()
                        .or(event.turn_id.as_deref())
                        .is_none_or(|owner| owner == prompt_id)
            });
            if let Some(settlement) =
                operational_history.load_prompt_settlement_event(session_id, agent_id, prompt_id)?
            {
                // A turn that was stopped or failed can go on: a paused goal is resumed. The kernel
                // continues it in turns of its own, shown under this prompt, so it ended as the
                // last of them did.
                let follow_up = if settled_as(&settlement, "completed") {
                    None
                } else {
                    operational_history.load_follow_up_settlement_event(
                        session_id,
                        agent_id,
                        prompt_id,
                        settlement.sequence,
                    )?
                };
                let settlement = match follow_up {
                    Some(follow_up) => {
                        events.retain(|event| persisted_prompt_settlement_at_ms(event).is_none());
                        follow_up
                    }
                    None => settlement,
                };
                if !events
                    .iter()
                    .any(|event| event.event_id == settlement.event_id)
                {
                    events.push(settlement);
                    events.sort_by_key(|event| event.sequence);
                }
            }
        }
        // The row of an earlier start of a prompt its worker put back lies in the turn before it.
        let mut started_again = BTreeSet::new();
        for event in &events {
            if event.sequence != prompt.sequence
                && operational_history.prompt_started_again_later(session_id, agent_id, event)?
            {
                started_again.insert(event.sequence);
            }
        }
        events.retain(|event| !started_again.contains(&event.sequence));
        // A hidden check turn's reply sits between two visible prompts.
        events.retain(|event| {
            !event.is_completion_check_turn()
                && !event.is_internal_prompt_echo()
                && !event.is_internal_dispatch_diagnostic()
        });
        let lifecycle_events = scoped_history_events(events, agent_import);
        let suppress_external_observed = outline_turn_prompt_origin(prompt).is_chariox_prompt();
        if let Some(mut turn) = outline_turn_from_events_with_lifecycle(
            prompt,
            &lifecycle_events,
            suppress_external_observed,
            has_newer_prompt,
            turn_is_split_continuation,
        ) {
            ensure_unique_outline_turn_id(&mut turn, &mut seen_turn_ids);
            turns.push(turn);
        }
    }
    let next_cursor =
        has_more
            .then(|| prompts.first())
            .flatten()
            .map(|event| SessionHistoryOutlineCursor {
                before_sequence: event.sequence,
            });
    let notices = if has_more {
        Vec::new()
    } else {
        load_turnless_agent_notices(
            operational_history,
            session_id,
            agent_id,
            prompts.first().map(|event| event.sequence),
            agent_import,
        )?
    };
    Ok(SessionHistoryOutlineAgent {
        agent_id: agent_id.to_string(),
        prefetched_blobs: None,
        delta_cursor: None,
        turn_deltas: None,
        turns,
        notices,
        next_cursor,
    })
}

fn load_turnless_agent_notices(
    operational_history: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    before_sequence: Option<u64>,
    agent_import: Option<&ExternalProviderImportMetadata>,
) -> Result<Vec<crate::session_history_page::SessionHistoryPageEntry>, DaemonError> {
    let events = operational_history.load_agent_notice_events_before(
        session_id,
        agent_id,
        before_sequence,
        MAX_OUTLINE_TURNLESS_NOTICES,
    )?;
    Ok(events
        .into_iter()
        .filter(|event| {
            !event.is_completion_check_turn()
                && !event.is_internal_prompt_echo()
                && !event.is_internal_dispatch_diagnostic()
                && event_belongs_to_external_import(agent_import, event)
        })
        .filter_map(|event| page_entry_from_event(&event))
        .collect())
}

fn load_turnless_room_notices(
    operational_history: &OperationalHistoryStore,
    session_id: &str,
) -> Result<Vec<crate::session_history_page::SessionHistoryPageEntry>, DaemonError> {
    let events =
        operational_history.load_room_notice_events(session_id, MAX_OUTLINE_TURNLESS_NOTICES)?;
    Ok(events
        .into_iter()
        .filter(|event| {
            !event.is_completion_check_turn()
                && !event.is_internal_prompt_echo()
                && !event.is_internal_dispatch_diagnostic()
        })
        .filter_map(|event| page_entry_from_event(&event))
        .collect())
}

fn load_visible_outline_prompt_events(
    operational_history: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    latest_prompt_count: usize,
    before_sequence: Option<u64>,
    agent_import: Option<&ExternalProviderImportMetadata>,
) -> Result<Vec<HistoryEvent>, DaemonError> {
    let limit = outline_prompt_candidate_limit(latest_prompt_count, agent_import);
    let mut next_before_sequence = before_sequence;
    let mut prompts = Vec::new();
    loop {
        let mut candidates = load_latest_scoped_user_prompt_events(
            operational_history,
            session_id,
            agent_id,
            next_before_sequence,
            limit,
            agent_import,
        )?;
        let exhausted = candidates.len() < limit;
        let oldest_sequence = candidates.first().map(|event| event.sequence);
        candidates.retain(|prompt| {
            !prompt.is_completion_check_turn()
                && (!prompt.is_internal_prompt_echo()
                    || is_outline_turn_anchor_internal_prompt(prompt))
                && !external_observed_tool_call_prompt(prompt)
                && !external_recovery_envelope_prompt(prompt)
        });
        suppress_chariox_owned_external_prompt_echoes(
            &mut candidates,
            operational_history,
            session_id,
            agent_id,
        )?;
        // Hidden prompts consume SQL candidates, never the visible page or
        // its lookahead. Keep scanning until an older visible anchor exists.
        candidates.append(&mut prompts);
        prompts = candidates;
        if prompts.len() > latest_prompt_count || exhausted {
            return Ok(prompts);
        }
        next_before_sequence = oldest_sequence;
    }
}

fn outline_prompt_candidate_limit(
    latest_prompt_count: usize,
    _agent_import: Option<&ExternalProviderImportMetadata>,
) -> usize {
    let minimum = latest_prompt_count.saturating_add(1);
    minimum.saturating_mul(8).clamp(32, 128)
}

fn suppress_chariox_owned_external_prompt_echoes(
    prompts: &mut Vec<HistoryEvent>,
    operational_history: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
) -> Result<(), DaemonError> {
    let chariox_owned = operational_history.load_chariox_owned_prompts(session_id, agent_id)?;
    let chariox_owned_prompts = chariox_owned
        .iter()
        .map(|prompt| prompt.text.clone())
        .collect::<Vec<_>>();
    let chariox_owned_prompt_texts = chariox_owned_prompts
        .iter()
        .filter_map(|text| normalized_observed_prompt_text(text))
        .collect::<BTreeSet<_>>();
    // Claude echoes a prompt behind the `@path` mention of each file the kernel attached to it.
    let chariox_owned_attachment_prompts = chariox_owned
        .iter()
        .filter(|prompt| !prompt.attachment_paths.is_empty())
        .filter_map(|prompt| {
            Some((
                normalized_observed_prompt_text(&prompt.text)?,
                prompt.attachment_paths.clone(),
            ))
        })
        .collect::<Vec<_>>();
    let chariox_owned_workflow_delivery_tokens = chariox_owned_prompts
        .iter()
        .filter_map(|text| workflow_delivery_token(text))
        .collect::<BTreeSet<_>>();
    let chariox_owned_workflow_handoff_payloads = chariox_owned_prompts
        .iter()
        .filter_map(|text| workflow_handoff_payload(text))
        .collect::<Vec<_>>();
    let chariox_owned_workflow_endpoint_prompts = chariox_owned_prompts
        .iter()
        .filter_map(|text| workflow_endpoint_prompt(text))
        .collect::<BTreeSet<_>>();
    if chariox_owned_prompt_texts.is_empty() {
        return Ok(());
    }
    prompts.retain(|prompt| {
        !external_prompt_matches_chariox_owned_text(
            prompt,
            &chariox_owned_prompt_texts,
            &chariox_owned_attachment_prompts,
            &chariox_owned_workflow_delivery_tokens,
            &chariox_owned_workflow_handoff_payloads,
            &chariox_owned_workflow_endpoint_prompts,
        )
    });
    Ok(())
}

fn external_prompt_matches_chariox_owned_text(
    prompt: &HistoryEvent,
    chariox_owned_prompt_texts: &BTreeSet<String>,
    chariox_owned_attachment_prompts: &[(String, Vec<String>)],
    chariox_owned_workflow_delivery_tokens: &BTreeSet<String>,
    chariox_owned_workflow_handoff_payloads: &[serde_json::Value],
    chariox_owned_workflow_endpoint_prompts: &BTreeSet<String>,
) -> bool {
    if prompt.kind != HistoryEventKind::UserPrompt {
        return false;
    }
    let Some(entry) = prompt.to_session_history_entry() else {
        return false;
    };
    if !entry.is_external_provider_observed() {
        return false;
    }
    let Some(text) = normalized_observed_prompt_text(&entry.text) else {
        return false;
    };
    chariox_owned_prompt_texts.contains(&text)
        || chariox_owned_attachment_prompts
            .iter()
            .any(|(owned, paths)| {
                normalized_observed_prompt_text_after_mentions(&entry.text, paths).as_ref()
                    == Some(owned)
            })
        || workflow_delivery_token(&entry.text)
            .is_some_and(|token| chariox_owned_workflow_delivery_tokens.contains(&token))
        || workflow_handoff_payload(&entry.text)
            .is_some_and(|payload| chariox_owned_workflow_handoff_payloads.contains(&payload))
        || workflow_endpoint_prompt(&entry.text)
            .is_some_and(|endpoint| chariox_owned_workflow_endpoint_prompts.contains(&endpoint))
}

fn workflow_endpoint_prompt(text: &str) -> Option<String> {
    const OPEN: &str = "<endpoint-prompt>";
    const CLOSE: &str = "</endpoint-prompt>";
    let start = text.find(OPEN)?.saturating_add(OPEN.len());
    let end = text[start..].find(CLOSE)?.saturating_add(start);
    normalized_observed_prompt_text(&text[start..end])
}

fn workflow_handoff_payload(text: &str) -> Option<serde_json::Value> {
    const OPEN: &str = "<workflow-handoff-payloads>";
    const CLOSE: &str = "</workflow-handoff-payloads>";
    let start = text.find(OPEN)?.saturating_add(OPEN.len());
    let end = text[start..].find(CLOSE)?.saturating_add(start);
    serde_json::from_str(text[start..end].trim()).ok()
}

fn workflow_delivery_token(text: &str) -> Option<String> {
    const PREFIX: &str = "workflow-ack:";
    let start = text.find(PREFIX)?;
    let token = text[start..]
        .chars()
        .take_while(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | ':')
        })
        .collect::<String>();
    (token.len() > PREFIX.len()).then_some(token)
}

fn external_observed_tool_call_prompt(prompt: &HistoryEvent) -> bool {
    if prompt.kind != HistoryEventKind::UserPrompt {
        return false;
    }
    let Some(entry) = prompt.to_session_history_entry() else {
        return false;
    };
    if !entry.is_external_provider_observed() {
        return false;
    }
    let text = entry.text.trim_start();
    text.starts_with("Called the ") && text.contains(" tool with the following input:")
}

fn external_recovery_envelope_prompt(prompt: &HistoryEvent) -> bool {
    prompt.kind == HistoryEventKind::UserPrompt
        && prompt
            .to_session_history_entry()
            .is_some_and(|entry| entry.is_external_recovery_envelope())
}

fn load_latest_scoped_user_prompt_events(
    operational_history: &OperationalHistoryStore,
    session_id: &str,
    agent_id: &str,
    before_sequence: Option<u64>,
    limit: usize,
    agent_import: Option<&ExternalProviderImportMetadata>,
) -> Result<Vec<HistoryEvent>, DaemonError> {
    if agent_import.is_none() {
        return operational_history.load_latest_user_prompt_events(
            session_id,
            agent_id,
            before_sequence,
            limit,
        );
    }
    let mut selected_newest_first = Vec::new();
    let batch_size = limit.max(1).saturating_mul(4).max(32);
    let mut next_before_sequence = before_sequence;
    loop {
        let candidates = operational_history.load_latest_user_prompt_events(
            session_id,
            agent_id,
            next_before_sequence,
            batch_size,
        )?;
        if candidates.is_empty() {
            break;
        }
        let oldest_sequence = candidates.first().map(|event| event.sequence);
        for event in candidates.iter().rev() {
            if event_belongs_to_external_import(agent_import, event) {
                selected_newest_first.push(event.clone());
                if selected_newest_first.len() >= limit {
                    break;
                }
            }
        }
        if selected_newest_first.len() >= limit || candidates.len() < batch_size {
            break;
        }
        next_before_sequence = oldest_sequence;
    }
    selected_newest_first.reverse();
    Ok(selected_newest_first)
}

fn scoped_history_events(
    events: Vec<HistoryEvent>,
    agent_import: Option<&ExternalProviderImportMetadata>,
) -> Vec<HistoryEvent> {
    events
        .into_iter()
        .filter(|event| event_belongs_to_external_import(agent_import, event))
        .collect()
}

fn event_belongs_to_external_import(
    agent_import: Option<&ExternalProviderImportMetadata>,
    event: &HistoryEvent,
) -> bool {
    if !event.is_external_provider_observed() {
        return true;
    }
    let Some(entry) = event.to_session_history_entry() else {
        return true;
    };
    let entry_provider = normalize_external_provider(entry.external_provider.as_deref());
    let entry_session_id = non_blank_trimmed(entry.external_provider_session_id.as_deref());
    let Some(agent_import) = agent_import else {
        return true;
    };
    let import_provider = normalize_external_provider(Some(&agent_import.external_provider));
    if entry_provider.is_some()
        && import_provider.is_some()
        && entry_provider.as_deref() != import_provider.as_deref()
    {
        return false;
    }
    let Some(entry_session_id) = entry_session_id else {
        return false;
    };
    let import_session_id = non_blank_trimmed(Some(&agent_import.external_provider_session_id));
    let import_provider_session_id =
        non_blank_trimmed(Some(&agent_import.external_provider_session_provider_id));
    Some(entry_session_id.as_str()) == import_session_id.as_deref()
        || Some(entry_session_id.as_str()) == import_provider_session_id.as_deref()
}

fn normalize_external_provider(value: Option<&str>) -> Option<String> {
    non_blank_trimmed(value).map(|value| value.to_ascii_lowercase())
}

fn non_blank_trimmed(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn ensure_unique_outline_turn_id(
    turn: &mut SessionHistoryOutlineTurn,
    seen_turn_ids: &mut BTreeSet<String>,
) {
    if seen_turn_ids.insert(turn.turn_id.clone()) {
        return;
    }
    let base = turn.turn_id.clone();
    let sequence = turn.user_prompt.entry_index;
    let candidate = format!("{base}:seq-{sequence}");
    if seen_turn_ids.insert(candidate.clone()) {
        turn.turn_id = candidate;
        return;
    }
    let mut suffix = 2;
    loop {
        let candidate = format!("{base}:seq-{sequence}-{suffix}");
        if seen_turn_ids.insert(candidate.clone()) {
            turn.turn_id = candidate;
            return;
        }
        suffix += 1;
    }
}

/// Consecutive fragments of one streamed provider message (same run and merge
/// key, whitespace-only ones included) project as one inline entry, so a
/// token-streamed answer neither floods the inline budget nor loses a lone
/// space between words. A message too long to inline stays per fragment.
fn outline_inline_entry_groups<'a>(
    events: &[&'a HistoryEvent],
    prompt_sequence: u64,
    summary_sequences: &BTreeSet<u64>,
) -> Vec<Vec<&'a HistoryEvent>> {
    let continues_message = |last: &HistoryEvent, event: &HistoryEvent| {
        last.kind == HistoryEventKind::ProviderOutput
            && event.kind == HistoryEventKind::ProviderOutput
            && last.provider_run_id == event.provider_run_id
            && history_event_merge_key(event).is_some()
            && history_event_merge_key(last) == history_event_merge_key(event)
    };
    let mut groups = Vec::<Vec<&HistoryEvent>>::new();
    let mut open = false;
    for &event in events {
        if event.sequence == prompt_sequence
            || summary_sequences.contains(&event.sequence)
            || event_is_hidden_from_outline(event)
        {
            continue;
        }
        if !event_projects_as_outline_entry(event) || event_needs_outline_blob(event) {
            open = false;
            continue;
        }
        let continues = open
            && groups
                .last()
                .and_then(|group| group.last())
                .is_some_and(|last| continues_message(last, event));
        if continues
            && event
                .content
                .as_deref()
                .is_some_and(|content| !content.is_empty())
        {
            if let Some(group) = groups.last_mut() {
                group.push(event);
            }
        } else if has_content(event) {
            groups.push(vec![event]);
            open = true;
        }
    }
    groups
        .into_iter()
        .flat_map(|group| {
            let chars = group
                .iter()
                .map(|event| {
                    event
                        .content
                        .as_deref()
                        .map_or(0, |content| content.chars().count())
                })
                .sum::<usize>();
            if chars > MAX_OUTLINE_INLINE_CHARS {
                group
                    .into_iter()
                    .map(|event| vec![event])
                    .collect::<Vec<_>>()
            } else {
                vec![group]
            }
        })
        .collect()
}

fn event_starts_visible_outline_turn(event: &HistoryEvent) -> bool {
    event.kind == HistoryEventKind::UserPrompt
        && !projection::is_steering_prompt_event(event)
        && !event.is_completion_check_turn()
        && (!event.is_internal_prompt_echo()
            || event
                .prompt_id
                .as_deref()
                .is_some_and(crate::session::is_agent_inbox_prompt_id)
            || event
                .prompt_id
                .as_deref()
                .is_some_and(crate::session::is_usage_resume_prompt_id))
        && !external_observed_tool_call_prompt(event)
        && !external_recovery_envelope_prompt(event)
}

#[cfg(test)]
fn outline_turn_from_events(
    prompt: &HistoryEvent,
    events: Vec<HistoryEvent>,
    has_newer_prompt: bool,
) -> Option<SessionHistoryOutlineTurn> {
    outline_turn_from_events_with_lifecycle(prompt, &events, false, has_newer_prompt, false)
}

/// `lifecycle_events` settle the turn; a Chariox prompt's turn shows them without what an
/// external observer recorded of the same reply (`suppress_external_observed`).
/// When `is_split_continuation` is true, newer rows of the same turn were already returned
/// in an earlier page, so no intermediate `ProviderOutput` in this piece is promoted to `summary`.
fn outline_turn_from_events_with_lifecycle(
    prompt: &HistoryEvent,
    lifecycle_events: &[HistoryEvent],
    suppress_external_observed: bool,
    has_newer_prompt: bool,
    is_split_continuation: bool,
) -> Option<SessionHistoryOutlineTurn> {
    let events = lifecycle_events
        .iter()
        .filter(|event| !(suppress_external_observed && event.is_external_provider_observed()))
        .collect::<Vec<_>>();
    let external_identity = outline_turn_external_identity(&events);
    let prompt_origin = outline_turn_prompt_origin(prompt);
    let mut user_prompt = outline_page_entry_from_event(prompt)?;
    // The kernel started this turn itself: a wake of a waiting agent, or a trigger that fired.
    // Its prompt is shown as what it is, a system prompt, instead of being hidden or taken for the person's.
    let inbox_wake = prompt
        .prompt_id
        .as_deref()
        .is_some_and(crate::session::is_agent_inbox_prompt_id);
    let usage_resume = prompt
        .prompt_id
        .as_deref()
        .is_some_and(crate::session::is_usage_resume_prompt_id);
    let system_prompt = inbox_wake
        || usage_resume
        || matches!(
            prompt_origin,
            crate::session::PromptOrigin::Schedule
                | crate::session::PromptOrigin::Http
                | crate::session::PromptOrigin::Notification
        );
    if !inbox_wake
        && prompt
            .prompt_id
            .as_deref()
            .is_some_and(crate::session::is_internal_prompt_echo_id)
    {
        // Retain the turn and reply attribution without presenting kernel
        // instructions (including usage-resume retries) as user input.
        user_prompt.entry.text.clear();
        user_prompt.fragment_start = 0;
        user_prompt.fragment_end = 0;
        user_prompt.total_chars = 0;
    }
    project_workflow_user_prompt(&mut user_prompt, prompt_origin);
    if !inbox_wake && prompt.is_internal_prompt_echo() {
        // Preserve the agent's reply and turn identity without a user instruction row.
        user_prompt.entry.text.clear();
        user_prompt.fragment_start = 0;
        user_prompt.fragment_end = 0;
        user_prompt.total_chars = 0;
    }
    let completed_at_ms =
        outline_turn_completed_at_ms(prompt, lifecycle_events, prompt_origin, has_newer_prompt);
    let lifecycle = outline_turn_lifecycle(completed_at_ms, lifecycle_events);
    let outcome = outline_turn_outcome(lifecycle, lifecycle_events);
    let summary_events = if is_split_continuation {
        Vec::new()
    } else {
        events
            .iter()
            .rposition(|event| event.kind == HistoryEventKind::ProviderOutput && has_content(event))
            .map(|index| trailing_provider_output_group(&events, index))
            .unwrap_or_default()
    };
    let summary_sequences = summary_events
        .iter()
        .map(|event| event.sequence)
        .collect::<BTreeSet<_>>();
    let summary = outline_page_entry_from_event_group(&summary_events);
    let inline_entry_groups =
        outline_inline_entry_groups(&events, prompt.sequence, &summary_sequences);
    let overflow_entry_count = inline_entry_groups
        .len()
        .saturating_sub(MAX_OUTLINE_INLINE_ENTRIES_PER_TURN);
    let mut forced_blob_sequences = inline_entry_groups
        .iter()
        .take(overflow_entry_count)
        .flatten()
        .map(|event| event.sequence)
        .collect::<BTreeSet<_>>();
    if summary
        .as_ref()
        .is_some_and(|entry| entry.fragment_end < entry.total_chars)
    {
        forced_blob_sequences.extend(summary_sequences.iter().copied());
    }
    let entries = inline_entry_groups
        .iter()
        .skip(overflow_entry_count)
        .filter_map(|group| outline_page_entry_from_event_group(group))
        .collect::<Vec<_>>();
    let blobs = outline_blobs_from_events(
        &events,
        prompt.sequence,
        &summary_sequences,
        &forced_blob_sequences,
    );
    Some(SessionHistoryOutlineTurn {
        turn_id: prompt
            .turn_id
            .clone()
            .or_else(|| prompt.prompt_id.clone())
            .unwrap_or_else(|| format!("turn-{}", prompt.sequence)),
        prompt_id: prompt.prompt_id.clone(),
        prompt_origin,
        system_prompt,
        external_provider: external_identity
            .as_ref()
            .map(|identity| identity.provider.clone()),
        external_provider_session_id: external_identity
            .as_ref()
            .map(|identity| identity.provider_session_id.clone()),
        external_provider_turn_id: external_identity.map(|identity| identity.provider_turn_id),
        started_at_ms: prompt.timestamp_ms,
        lifecycle,
        outcome,
        completed_at_ms,
        user_prompt,
        entries,
        summary,
        blobs,
    })
}

fn project_workflow_user_prompt(
    user_prompt: &mut crate::session_history_page::SessionHistoryPageEntry,
    prompt_origin: PromptOrigin,
) {
    if !prompt_origin.is_chariox_prompt() {
        return;
    }
    let Some(endpoint_prompt) = workflow_endpoint_prompt(&user_prompt.entry.text) else {
        return;
    };
    user_prompt.entry.text = endpoint_prompt;
    user_prompt.fragment_start = 0;
    user_prompt.total_chars = user_prompt.entry.text.chars().count();
    user_prompt.fragment_end = user_prompt.total_chars;
}

fn trailing_provider_output_group<'a>(
    events: &[&'a HistoryEvent],
    summary_index: usize,
) -> Vec<&'a HistoryEvent> {
    let summary_event = events[summary_index];
    let summary_merge_key = history_event_merge_key(summary_event);
    let mut group = vec![summary_event];
    for &candidate in events[..summary_index].iter().rev() {
        if event_is_hidden_from_outline(candidate) {
            continue;
        }
        if candidate.kind != HistoryEventKind::ProviderOutput
            || candidate.provider_run_id != summary_event.provider_run_id
            || history_event_merge_key(candidate) != summary_merge_key
        {
            break;
        }
        group.push(candidate);
    }
    group.reverse();
    group
}

fn history_event_merge_key(event: &HistoryEvent) -> Option<&str> {
    event
        .metadata
        .get("merge_key")
        .and_then(|value| value.as_str())
}

/// Whether `event` is a prompt's settlement with this `status`.
fn settled_as(event: &HistoryEvent, status: &str) -> bool {
    event
        .metadata
        .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
        .and_then(serde_json::Value::as_str)
        == Some(status)
}

fn outline_turn_lifecycle(
    completed_at_ms: Option<u64>,
    events: &[HistoryEvent],
) -> SessionHistoryOutlineTurnLifecycle {
    if completed_at_ms.is_none() {
        return SessionHistoryOutlineTurnLifecycle::Open;
    }
    if events.iter().any(|event| settled_as(event, "failed")) {
        return SessionHistoryOutlineTurnLifecycle::Failed;
    }
    if events.iter().any(|event| settled_as(event, "cancelled")) {
        return SessionHistoryOutlineTurnLifecycle::Cancelled;
    }
    SessionHistoryOutlineTurnLifecycle::Completed
}

/// How a closed turn ended. History saved before the turn outcome has none, and a failed turn
/// saved before the typed failure has no failure either, so the lifecycle says it.
fn outline_turn_outcome(
    lifecycle: SessionHistoryOutlineTurnLifecycle,
    events: &[HistoryEvent],
) -> Option<crate::provider::TurnOutcome> {
    use crate::git_observer::CompletedTurnSettlementStatus;
    use SessionHistoryOutlineTurnLifecycle as Lifecycle;
    if lifecycle == Lifecycle::Open {
        return None;
    }
    let saved = events.iter().rev().find_map(|event| {
        if let Some(outcome) = event
            .metadata
            .get(crate::history::TURN_OUTCOME_METADATA_KEY)
        {
            return serde_json::from_value(outcome.clone()).ok();
        }
        #[derive(serde::Deserialize)]
        struct PreOutcomeFailure {
            cause: crate::provider::TurnOutcomeKind,
            retryable: bool,
            message: String,
        }
        let failure: PreOutcomeFailure = serde_json::from_value(
            event
                .metadata
                .get(crate::history::PRE_OUTCOME_FAILURE_METADATA_KEY)?
                .clone(),
        )
        .ok()?;
        Some(crate::provider::TurnOutcome::new(
            failure.cause,
            failure.retryable,
            &failure.message,
        ))
    });
    saved.or_else(|| {
        let status = match lifecycle {
            Lifecycle::Open => return None,
            Lifecycle::Completed => CompletedTurnSettlementStatus::Completed,
            Lifecycle::Cancelled => CompletedTurnSettlementStatus::Cancelled,
            Lifecycle::Failed => CompletedTurnSettlementStatus::Failed,
        };
        Some(crate::provider::TurnOutcome::settled(status, None))
    })
}

fn outline_turn_completed_at_ms(
    prompt: &HistoryEvent,
    events: &[HistoryEvent],
    prompt_origin: PromptOrigin,
    has_newer_prompt: bool,
) -> Option<u64> {
    if let Some(settled_at_ms) = outline_turn_settlement_observed_at_ms(prompt, events) {
        let latest_content_at_ms = events
            .iter()
            .filter(|event| outline_turn_completion_content_is_visible(event))
            .map(|event| event.timestamp_ms)
            .max()
            .unwrap_or(prompt.timestamp_ms);
        return Some(settled_at_ms.max(latest_content_at_ms));
    }
    if prompt_origin.is_chariox_prompt() && !has_newer_prompt {
        return None;
    }
    if prompt_origin == PromptOrigin::External
        && !has_newer_prompt
        && !external_turn_observation_is_stale(prompt, events)
    {
        return None;
    }
    Some(
        events
            .iter()
            .filter(|event| outline_turn_completion_content_is_visible(event))
            .map(|event| event.timestamp_ms)
            .max()
            .unwrap_or(prompt.timestamp_ms),
    )
}

fn outline_turn_completion_content_is_visible(event: &HistoryEvent) -> bool {
    if !matches!(
        event.kind,
        HistoryEventKind::ProviderOutput
            | HistoryEventKind::ProviderReasoning
            | HistoryEventKind::ProviderTool
            | HistoryEventKind::ProviderError
            | HistoryEventKind::ProviderStatus
    ) || !has_content(event)
    {
        return false;
    }
    if event.session_history_entry_kind().is_none()
        || event.is_external_provider_observed_state_signal()
        || event
            .session_history_external_observation()
            .is_some_and(|observation| observation.passive_telemetry)
    {
        return false;
    }
    event.kind != HistoryEventKind::ProviderStatus || event_projects_as_outline_entry(event)
}

fn external_turn_observation_is_stale(prompt: &HistoryEvent, events: &[HistoryEvent]) -> bool {
    let latest_observed_at_ms = events
        .iter()
        .filter_map(external_observed_at_ms)
        .max()
        .or_else(|| external_observed_at_ms(prompt));
    latest_observed_at_ms.is_some_and(|observed_at_ms| {
        crate::session::unix_epoch_ms().saturating_sub(observed_at_ms)
            >= EXTERNAL_OPEN_OBSERVATION_GRACE_MS
    })
}

fn external_observed_at_ms(event: &HistoryEvent) -> Option<u64> {
    event.is_external_provider_observed().then(|| {
        event
            .session_history_observed_at_ms()
            .unwrap_or(event.timestamp_ms)
    })
}

fn outline_turn_settlement_observed_at_ms(
    prompt: &HistoryEvent,
    events: &[HistoryEvent],
) -> Option<u64> {
    // An observer can import provider history from before this prompt (for
    // example after a kernel restart). A settlement observed before the turn
    // began belongs to an earlier provider turn and cannot settle this one.
    let turn_started_at_ms = external_observed_at_ms(prompt).unwrap_or(prompt.timestamp_ms);
    events
        .iter()
        .filter_map(|event| {
            if let Some(settled_at_ms) = persisted_prompt_settlement_at_ms(event) {
                return Some(settled_at_ms);
            }
            let observation = event.session_history_external_observation()?;
            let observed_at_ms = event
                .session_history_observed_at_ms()
                .unwrap_or(event.timestamp_ms);
            (observation.settles_active_prompt && observed_at_ms >= turn_started_at_ms)
                .then_some(observed_at_ms)
        })
        .max()
}

fn persisted_prompt_settlement_at_ms(event: &HistoryEvent) -> Option<u64> {
    event
        .metadata
        .get(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)
        .and_then(serde_json::Value::as_u64)
}

fn outline_turn_prompt_origin(prompt: &HistoryEvent) -> PromptOrigin {
    if let Some(entry) = prompt.to_session_history_entry() {
        if let Some(prompt_origin) = entry.prompt_origin {
            return prompt_origin;
        }
        if entry.is_external_provider_observed() {
            return PromptOrigin::External;
        }
    }
    PromptOrigin::Chariox
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OutlineExternalIdentity {
    provider: String,
    provider_session_id: String,
    provider_turn_id: String,
}

fn outline_turn_external_identity(events: &[&HistoryEvent]) -> Option<OutlineExternalIdentity> {
    events
        .iter()
        .filter(|event| event.is_external_provider_observed())
        .filter_map(|event| event.to_session_history_entry())
        .find_map(|entry| {
            if !entry.is_external_provider_observed() {
                return None;
            }
            Some(OutlineExternalIdentity {
                provider: entry.external_provider?.trim().to_string(),
                provider_session_id: entry.external_provider_session_id?.trim().to_string(),
                provider_turn_id: entry.external_provider_turn_id?.trim().to_string(),
            })
            .filter(|identity| {
                !identity.provider.is_empty()
                    && !identity.provider_session_id.is_empty()
                    && !identity.provider_turn_id.is_empty()
            })
        })
}

#[cfg(test)]
mod tests;
