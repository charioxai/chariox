// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-10 / MP-11, A09: public projection and scoped history service.
use super::*;
use crate::history::public_history::PublicHistoryDocument;
use crate::history::{HistoryEvent, HistoryEventKind};
use crate::session::SessionStatus;
use crate::transport::runtime_tools::{HistorySearchArgs, RuntimeToolResult};

const MAX_CACHED_PUBLIC_HISTORY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
struct PublicHistoryReadCacheKey {
    room_id: String,
    owner_user_id: String,
    revision: u64,
    secret_revision: u64,
    event_ref: String,
    agent_id: String,
    turn_id: Option<String>,
    sequence: u64,
    member_count: u64,
    max_member_sequence: u64,
}

pub struct CachedPublicHistoryRead {
    key: PublicHistoryReadCacheKey,
    document: Arc<PublicHistoryDocument>,
}

// MCP replaces oversized results with a preview. Count the whole encoded
// reply, including escapes and metadata, but advance the cursor in characters.
fn public_history_page_from(
    document: &PublicHistoryDocument,
    offset: usize,
) -> Result<(serde_json::Value, Option<usize>), DaemonError> {
    let (mut page, mut next_offset) = document.slice_page(offset);
    loop {
        let payload = serde_json::json!({"event": page, "next_offset": next_offset});
        let bytes = serde_json::to_vec(&payload)
            .map_err(|_| history_failed("could not encode public history"))?
            .len();
        if bytes <= mcp_tool_content::RESULT_TEXT_BYTES {
            return Ok((payload, next_offset));
        }
        let excess = bytes - mcp_tool_content::RESULT_TEXT_BYTES;
        let len = page.text.len();
        // Escaping can cost more bytes than the text itself. Keep at least
        // half for the next measurement when the excess is that large.
        let end = page
            .text
            .floor_char_boundary(len.saturating_sub(excess).max(len / 2));
        if end == 0 {
            return Err(history_failed(
                "history metadata exceeds the MCP result limit",
            ));
        }
        page.text.truncate(end);
        page.truncated = true;
        next_offset = Some(offset + page.text.chars().count());
    }
}

/// Reassemble and sanitize a >64K-character message from its linked `history_events`
/// members completely outside `lock_public_history()`. Secrets straddling stored delta
/// boundaries or 64 KiB page boundaries are scrubbed over the whole joined text first.
fn assemble_full_public_document(
    observations: &room_secret_observation::RoomSecretObservations,
    room_id: &str,
    owner_user_id: &str,
    document: PublicHistoryDocument,
    member_events: Option<Vec<HistoryEvent>>,
) -> Option<PublicHistoryDocument> {
    let Some(members) = member_events else {
        let mut doc = document;
        doc.text = observations.scrub_text_or_withhold(room_id, &doc.text);
        return Some(doc);
    };
    let first = members.first()?;
    if members.iter().any(|event| {
        !is_public_history_event(event)
            || event.session_id.as_deref() != Some(room_id)
            || event.agent_id.as_deref() != Some(document.agent_id.as_str())
            || event.kind != document.kind
    }) {
        return None;
    }
    let total_len: usize = members
        .iter()
        .filter_map(|event| event.content.as_deref().map(str::len))
        .sum();
    let mut joined_text = String::with_capacity(total_len);
    for event in &members {
        if let Some(content) = event.content.as_deref() {
            joined_text.push_str(content);
        }
    }
    let mut combined = first.clone();
    // Preserve the minimum timestamp across coalesced members (matching write_public_batch)
    // so recovered-history cutoffs withhold the message if any member predates the cutoff.
    combined.timestamp_ms = members
        .iter()
        .map(|event| event.timestamp_ms)
        .min()
        .unwrap_or(first.timestamp_ms);
    combined.content = Some(joined_text);
    if members.len() > 1 {
        combined.metadata.insert(
            crate::history::public_history::PUBLIC_HISTORY_BATCH_REFS.into(),
            serde_json::json!(members
                .iter()
                .map(|member| &member.event_id)
                .collect::<Vec<_>>()),
        );
    }
    let mut projected = observations.public_history_document(&combined, owner_user_id)?;
    if projected.owner_user_id != document.owner_user_id
        || projected.session_id != document.session_id
        || projected.agent_id != document.agent_id
        || projected.kind != document.kind
    {
        return None;
    }
    projected.event_ref = document.event_ref;
    projected.sequence = document.sequence;
    projected.turn_id = document.turn_id;
    projected.truncated = false;
    projected.text = observations.scrub_text_or_withhold(room_id, &projected.text);
    Some(projected)
}

fn json_string_bytes(text: &str) -> usize {
    serde_json::to_vec(text)
        .map(|bytes| bytes.len().saturating_sub(2))
        .unwrap_or(text.len())
}

fn truncate_to_json_budget(text: &mut String, budget: usize) {
    if json_string_bytes(text) <= budget {
        return;
    }
    let mut lo = 0usize;
    let mut hi = text.floor_char_boundary(budget.min(text.len()));
    while lo < hi {
        let mid = text.ceil_char_boundary(lo + (hi - lo).div_ceil(2));
        if mid > hi {
            break;
        }
        if json_string_bytes(&text[..mid]) <= budget {
            lo = mid;
        } else {
            hi = text.floor_char_boundary(mid.saturating_sub(1));
        }
    }
    text.truncate(lo);
}

// MCP replaces oversized results with a 6 KiB preview. Bound the whole turn
// response within RESULT_TEXT_BYTES in one pass over the events, trimming long
// event texts on UTF-8 character boundaries and recording next_offset where
// chariox.history.read continues without losing or repeating a character.
fn public_turn_payload(
    agent_id: &str,
    mut events: Vec<PublicHistoryDocument>,
    error_outcome: Option<&crate::provider::TurnOutcome>,
) -> Result<RuntimeToolResult, DaemonError> {
    let build = |events: &[PublicHistoryDocument],
                 next_offsets: &[Option<usize>]|
     -> Result<serde_json::Value, DaemonError> {
        let mut encoded_events = Vec::with_capacity(events.len());
        for (event, next_offset) in events.iter().zip(next_offsets.iter().copied()) {
            let mut value = serde_json::to_value(event)
                .map_err(|_| history_failed("could not encode public history"))?;
            if let (Some(offset), Some(object)) = (next_offset, value.as_object_mut()) {
                object.insert("next_offset".to_string(), serde_json::json!(offset));
            }
            encoded_events.push(value);
        }
        let mut payload = serde_json::json!({
            "agent_id": agent_id,
            "events": encoded_events,
            "redaction_version": crate::history::public_history::PUBLIC_HISTORY_VERSION,
        });
        if let Some(outcome) = error_outcome {
            if !outcome.reason.trim().is_empty() {
                payload["failure_reason"] = serde_json::json!(outcome.reason);
            }
            payload["outcome"] = serde_json::json!(outcome);
        }
        Ok(payload)
    };
    let mut next_offsets = vec![None::<usize>; events.len()];
    let raw_text_bytes: usize = events.iter().map(|event| event.text.len()).sum();
    if raw_text_bytes <= mcp_tool_content::RESULT_TEXT_BYTES {
        let payload = build(&events, &next_offsets)?;
        let bytes = serde_json::to_vec(&payload)
            .map_err(|_| history_failed("could not encode public history"))?
            .len();
        if bytes <= mcp_tool_content::RESULT_TEXT_BYTES {
            return Ok(RuntimeToolResult { ok: true, payload });
        }
    }

    // Measure metadata shell once with empty texts and upper-bound next_offset digits.
    let shell_events: Vec<PublicHistoryDocument> = events
        .iter()
        .map(|event| {
            let mut shell = event.clone();
            shell.text.clear();
            shell.truncated = true;
            shell
        })
        .collect();
    let shell_offsets: Vec<Option<usize>> = events
        .iter()
        .map(|event| Some(event.text.chars().count()))
        .collect();
    let metadata_bytes = serde_json::to_vec(&build(&shell_events, &shell_offsets)?)
        .map_err(|_| history_failed("could not encode public history"))?
        .len();
    if metadata_bytes > mcp_tool_content::RESULT_TEXT_BYTES {
        return Ok(RuntimeToolResult {
            ok: false,
            payload: serde_json::json!({
                "error": "Turn metadata exceeds the 64 KiB MCP result limit; retry chariox.history.turn with a smaller limit"
            }),
        });
    }

    let encoded_lens: Vec<usize> = events
        .iter()
        .map(|event| json_string_bytes(&event.text))
        .collect();
    let mut order: Vec<usize> = (0..events.len()).collect();
    order.sort_by_key(|&idx| encoded_lens[idx]);
    let mut remaining_budget = mcp_tool_content::RESULT_TEXT_BYTES - metadata_bytes;
    let mut remaining_events = order.len();
    for idx in order {
        let share = remaining_budget / remaining_events;
        if encoded_lens[idx] <= share {
            remaining_budget -= encoded_lens[idx];
        } else {
            truncate_to_json_budget(&mut events[idx].text, share);
            events[idx].truncated = true;
            next_offsets[idx] = Some(events[idx].text.chars().count());
            remaining_budget =
                remaining_budget.saturating_sub(json_string_bytes(&events[idx].text));
        }
        remaining_events -= 1;
    }

    let payload = build(&events, &next_offsets)?;
    let bytes = serde_json::to_vec(&payload)
        .map_err(|_| history_failed("could not encode public history"))?
        .len();
    if bytes > mcp_tool_content::RESULT_TEXT_BYTES {
        return Ok(RuntimeToolResult {
            ok: false,
            payload: serde_json::json!({
                "error": "Turn metadata exceeds the 64 KiB MCP result limit; retry chariox.history.turn with a smaller limit"
            }),
        });
    }
    Ok(RuntimeToolResult { ok: true, payload })
}

fn unavailable_public_history_ref() -> RuntimeToolResult {
    RuntimeToolResult {
        ok: false,
        payload: serde_json::json!({"error":"Public history reference is unavailable"}),
    }
}

pub fn is_public_history_event(event: &HistoryEvent) -> bool {
    !crate::history::public_history::is_internal_protocol_event(event)
        && ![
            "legacy_history_import",
            "private",
            "protected",
            "hidden",
            "provider_login",
            "handoff_input",
        ]
        .iter()
        .any(|key| event.metadata.get(*key).and_then(|v| v.as_bool()) == Some(true))
        && !matches!(
            event.metadata.get("visibility").and_then(|v| v.as_str()),
            Some("private" | "protected" | "hidden")
        )
}

impl room_secret_observation::RoomSecretObservations {
    pub fn public_history_document(
        &self,
        event: &HistoryEvent,
        owner: &str,
    ) -> Option<PublicHistoryDocument> {
        if !is_public_history_event(event)
            || !matches!(
                event.kind,
                HistoryEventKind::UserPrompt
                    | HistoryEventKind::ProviderOutput
                    | HistoryEventKind::ProviderTool
                    | HistoryEventKind::ProviderError
            )
        {
            return None;
        }
        let room = event.session_id.as_deref()?;
        self.require(room, false).ok()?;
        // A coalesced batch must not admit a later reference colliding with a
        // registered value. Check only these small identity strings, not N texts.
        if let Some(references) = event
            .metadata
            .get(crate::history::public_history::PUBLIC_HISTORY_BATCH_REFS)
        {
            if self.scrub(room, references.clone()).ok().as_ref() != Some(references) {
                return None;
            }
        }
        let mut protected = self.protect_history_events(vec![event.clone()]);
        let protected = protected.pop()?;
        let text = protected.content?;
        if text.is_empty()
            || (event.kind != HistoryEventKind::ProviderOutput && text.trim().is_empty())
            || text.starts_with("[sensitive Room")
            || text.starts_with("[recovered sensitive")
        {
            return None;
        }
        // Provider-normalized tool records can contain private arguments. Only
        // provider-native tools are public; omit private keys before indexing.
        let text = if event.kind == HistoryEventKind::ProviderTool {
            let value: serde_json::Value = serde_json::from_str(&text).ok()?;
            if !native_tool(event.provider.as_deref(), &value) || private_tool(&value) {
                return None;
            }
            serde_json::to_string(&public_tool_value(value)).ok()?
        } else {
            text
        };
        let document = PublicHistoryDocument {
            event_ref: event.event_id.clone(),
            sequence: event.sequence,
            timestamp_ms: event.timestamp_ms,
            owner_user_id: owner.to_owned(),
            session_id: room.to_owned(),
            agent_id: event.agent_id.clone()?,
            kind: event.kind,
            turn_id: event.prompt_id.clone().or_else(|| event.turn_id.clone()),
            truncated: false,
            text,
        };
        // Canonical scope/reference fields are internal authority, never rewritten
        // into another identity. A secret collision excludes the entire document.
        let scrubbed = self.scrub(room, document.clone()).ok()?;
        (scrubbed == document).then_some(document)
    }
}

// MP-08 / MP-10 / MP-11: MCP, dynamic, Chariox runtime and unknown tools can
// return external secrets that never entered the Room registry. They stay
// private unless the normalized record proves a provider-native tool.
pub fn native_tool(provider: Option<&str>, value: &serde_json::Value) -> bool {
    let tool = value
        .get("tool")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let title = value.get("title").and_then(|v| v.as_str());
    match provider.and_then(crate::provider::canonical_provider_family) {
        // Codex MCP records carry their server in `title`; native file changes
        // carry only a generated change count.
        Some("codex") => match tool {
            "bash" => {
                title.is_none()
                    && value
                        .get("description")
                        .and_then(|v| v.as_str())
                        .is_some_and(|v| v.starts_with("cwd "))
                    && value.get("input").is_some_and(|v| {
                        v.get("command").is_some_and(|v| v.is_string())
                            && v.get("cwd").is_some_and(|v| v.is_string())
                    })
            }
            "apply_patch" => title.is_some_and(|title| {
                title
                    .strip_suffix(" file changes")
                    .and_then(|count| count.parse::<usize>().ok())
                    .is_some_and(|count| {
                        value
                            .get("raw")
                            .and_then(|v| v.as_str())
                            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                            .and_then(|raw| raw.as_array().map(|changes| changes.len()))
                            == Some(count)
                    })
            }),
            _ => false,
        },
        // Claude MCP tools are always `mcp__<server>__<tool>`.
        Some("claude") => matches!(
            tool,
            "Bash"
                | "Read"
                | "Write"
                | "Edit"
                | "MultiEdit"
                | "Glob"
                | "Grep"
                | "LS"
                | "NotebookEdit"
                | "WebFetch"
                | "WebSearch"
                | "TodoWrite"
                | "Task"
        ),
        // OpenCode MCP tools are `<server>_<tool>`.
        Some("opencode") => matches!(
            tool,
            "bash"
                | "read"
                | "write"
                | "edit"
                | "glob"
                | "grep"
                | "list"
                | "patch"
                | "webfetch"
                | "websearch"
                | "todowrite"
                | "todoread"
                | "task"
        ),
        _ => false,
    }
}

pub fn private_tool(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(values) => {
            // Codex normalizes MCP server identity into `title` and retains
            // only the unqualified tool name. Classify both identities before
            // persisting any part of a private record.
            [
                "tool",
                "name",
                "tool_name",
                "title",
                "server",
                "server_name",
            ]
            .iter()
            .filter_map(|key| values.get(*key).and_then(|v| v.as_str()))
            .any(|name| {
                let name = name.to_ascii_lowercase();
                [
                    "credential",
                    "vault",
                    "passkey",
                    "handoff",
                    "hand_off",
                    "login",
                    "auth",
                    "secret",
                ]
                .iter()
                .any(|private| name.contains(private))
            }) || values.values().any(private_tool)
        }
        serde_json::Value::Array(values) => values.iter().any(private_tool),
        serde_json::Value::String(text) => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .filter(|v| v.is_object() || v.is_array())
            .is_some_and(|v| private_tool(&v)),
        _ => false,
    }
}

pub fn public_tool_value(value: serde_json::Value) -> serde_json::Value {
    fn project(value: serde_json::Value, depth: usize) -> serde_json::Value {
        use serde_json::Value;
        if depth > 16 {
            return Value::Null;
        }
        match value {
            Value::Object(values)
                if values
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| {
                        matches!(
                            kind,
                            "image"
                                | "input_image"
                                | "audio"
                                | "input_audio"
                                | "file"
                                | "resource"
                                | "resource_link"
                                | "reasoning"
                                | "thinking"
                        )
                    }) =>
            {
                Value::Null
            }
            Value::Object(values) => Value::Object(
                values
                    .into_iter()
                    .filter_map(|(key, value)| {
                        let name = key.to_ascii_lowercase();
                        if [
                            "password",
                            "secret",
                            "token",
                            "credential",
                            "authorization",
                            "cookie",
                            "private",
                            "reasoning",
                            "thinking",
                            "system",
                            "hidden",
                            "overlay",
                            "attachment",
                            "base64",
                            "api_key",
                            "apikey",
                            "raw",
                            "headers",
                            "image_url",
                            "imageurl",
                            "data_url",
                        ]
                        .iter()
                        .any(|private| name.contains(private))
                        {
                            None
                        } else {
                            Some((key, project(value, depth + 1)))
                        }
                    })
                    .collect(),
            ),
            Value::Array(values) => {
                Value::Array(values.into_iter().map(|v| project(v, depth + 1)).collect())
            }
            Value::String(text) => match serde_json::from_str(&text) {
                Ok(structured @ (Value::Object(_) | Value::Array(_))) => {
                    project(structured, depth + 1)
                }
                _ => Value::String(text),
            },
            value => value,
        }
    }
    project(value, 0)
}

/// A history read that broke is a failure to retry, not a refusal of the caller.
pub fn history_failed(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "room history",
        message: message.to_owned(),
    }
}

impl KernelRuntimeState {
    /// Row 3317: the history is the trace of the Room's agents, so a guest's turn reads it as that guest does.
    fn shows_public_history_to(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
    ) -> bool {
        self.can_view_agent_trace_owned_by(
            session,
            &self.acting_user_of(agent),
            session.owner_user_id(),
        )
    }

    pub fn authorize_public_history_room(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        requested: Option<&str>,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        use crate::runtime::room_tool_admission::denied;
        self.authorize_current_external_command()?;
        let current_session = self
            .owned
            .session_store
            .get_session(session.id())
            .map_err(|_| denied("history requires an authorized live room agent"))?;
        let current_agent = self
            .owned
            .agent_store
            .get_agent(agent.id())
            .map_err(|_| denied("history requires an authorized live room agent"))?;
        let session = &current_session;
        let agent = &current_agent;

        if !self.room_agent_tools_enabled()
            || agent.session_id() != session.id()
            || agent.owner_user_id() != session.owner_user_id()
            || session.status() == SessionStatus::Ended
        {
            return Err(denied("history requires an authorized live room agent"));
        }
        if !self.shows_public_history_to(session, agent) {
            return Err(denied(
                "the room does not show its agents' history to the guest whose words are in this turn",
            ));
        }
        if let Some((actor, run)) = &self.room_provider_origin {
            if actor != agent.id() {
                return Err(denied("history caller identity mismatch"));
            }
            self.authorize_room_provider_epoch(Some(actor), Some(run))?;
        }
        // MP-08/MP-11 G08: like legacy recall, even under /sudo. Another room
        // needs chariox_kernel_request and its owner scope approval.
        if requested.is_some_and(|target| target != session.id()) {
            return Err(denied(
                "history tools are limited to the caller room; read another room with chariox_kernel_request under /sudo",
            ));
        }
        Ok(session.clone())
    }

    /// The room whose turn `args` names: the caller's own, or another room of the same owner for
    /// the answer of an agent the caller started or asked. There it needs the exact turn, and
    /// only the answer is read. Everything else is refused as an agent this room does not have.
    pub fn authorize_public_turn_room(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        args: &crate::transport::runtime_tools::MetaTurnOverviewArgs,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let room = self.authorize_public_history_room(session, agent, None)?;
        let (Some(reference), Some(turn)) = (args.agent_ref.as_deref(), args.turn_ref.as_deref())
        else {
            return Ok(room);
        };
        let Ok(target) = self.owned.agent_store.get_agent(reference) else {
            return Ok(room);
        };
        if target.session_id() == room.id() || self.drives_as_room_guest(&room, agent) {
            return Ok(room);
        }
        let Ok(other) = self.owned.session_store.get_session(target.session_id()) else {
            return Ok(room);
        };
        if !self.same_owner(other.owner_user_id(), room.owner_user_id()) {
            return Ok(room);
        }
        let ledger = &self.owned.durable_state_store;
        let told = || -> Result<bool, DaemonError> {
            match ledger.agent_turn_task(other.id(), target.id(), turn)? {
                Some(task) => ledger.agent_was_told_answer(room.id(), agent.id(), &task, turn),
                None => Ok(false),
            }
        };
        if self.owned.agent_store.is_ancestor(agent.id(), &target) || told()? {
            return Ok(other);
        }
        Ok(room)
    }

    // Canonical state -> projection is the writer lock order. Revalidate outside
    // the projection mutex, then fence invalidation without taking canonical locks.
    pub fn finish_public_history_snapshot<'a>(
        &'a self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        room: &crate::session::RuntimeSession,
        requested: Option<&str>,
        revision: u64,
    ) -> Result<std::sync::MutexGuard<'a, ()>, DaemonError> {
        let current = self.authorize_public_history_room(session, agent, requested)?;
        self.fence_public_history(&current, room, revision)
    }

    pub fn fence_public_history<'a>(
        &'a self,
        current: &crate::session::RuntimeSession,
        room: &crate::session::RuntimeSession,
        revision: u64,
    ) -> Result<std::sync::MutexGuard<'a, ()>, DaemonError> {
        let guard = self.owned.operational_history_store.lock_public_history()?;
        self.owned
            .room_secret_observations
            .require(room.id(), false)?;
        if current.id() != room.id()
            || current.owner_user_id() != room.owner_user_id()
            || self
                .owned
                .operational_history_store
                .public_history_revision_locked(room.id())?
                != revision
        {
            return Err(crate::runtime::room_tool_admission::retry_later(
                "Public history changed; retry the query",
            ));
        }
        Ok(guard)
    }

    pub async fn search_room_history(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        args: HistorySearchArgs,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let state = self.clone();
        let session = session.clone();
        let agent = agent.clone();
        tokio::task::spawn_blocking(move || {
            let room = state.authorize_public_history_room(
                &session,
                &agent,
                args.session_id.as_deref(),
            )?;
            let agent_id = if let Some(reference) = args.agent_ref.as_deref() {
                let agents = state.owned.agent_store.get_session_agents(room.id());
                Some(
                    crate::runtime::room_tool_admission::resolve_agent(
                        &agents,
                        room.id(),
                        reference,
                    )?
                    .id()
                    .to_owned(),
                )
            } else {
                None
            };
            let _guard = state
                .owned
                .operational_history_store
                .lock_public_history()?;
            state
                .owned
                .room_secret_observations
                .require(room.id(), false)?;
            let revision = state
                .owned
                .operational_history_store
                .public_history_revision_locked(room.id())?;
            let result = state
                .owned
                .operational_history_store
                .search_public_history_locked(
                    room.owner_user_id(),
                    room.id(),
                    agent_id.as_deref(),
                    &args.query,
                    args.limit.unwrap_or(20),
                    args.cursor.as_deref(),
                )?;
            drop(_guard);
            let _guard = state.finish_public_history_snapshot(
                &session,
                &agent,
                &room,
                args.session_id.as_deref(),
                revision,
            )?;
            Ok(RuntimeToolResult {
                ok: true,
                payload: serde_json::to_value(result)
                    .map_err(|_| history_failed("invalid public history projection"))?,
            })
        })
        .await
        .map_err(|_| history_failed("history query did not complete"))?
    }

    pub async fn read_room_history(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        event_ref: String,
        requested: Option<String>,
        offset: usize,
    ) -> Result<RuntimeToolResult, DaemonError> {
        self.read_room_history_with_fence_hook(session, agent, event_ref, requested, offset, || {})
            .await
    }

    pub async fn read_room_history_with_fence_hook<F>(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        event_ref: String,
        requested: Option<String>,
        offset: usize,
        before_final_fence: F,
    ) -> Result<RuntimeToolResult, DaemonError>
    where
        F: FnOnce() + Send + 'static,
    {
        let state = self.clone();
        let session = session.clone();
        let agent = agent.clone();
        tokio::task::spawn_blocking(move || {
            // One entry that this reader may not see reads as one that is not there.
            if !state.shows_public_history_to(&session, &agent) {
                return Ok(unavailable_public_history_ref());
            }
            let caller_room =
                state.authorize_public_history_room(&session, &agent, requested.as_deref())?;
            // Derive equivalent owner IDs (e.g. pre-enrollment `local` + enrolled owner)
            // outside the projection mutex, matching `authorize_public_turn_room`.
            let caller_owners = state.same_owner_ids(caller_room.owner_user_id());
            let _guard = state
                .owned
                .operational_history_store
                .lock_public_history()?;
            state
                .owned
                .room_secret_observations
                .require(caller_room.id(), false)?;
            let caller_revision = state
                .owned
                .operational_history_store
                .public_history_revision_locked(caller_room.id())?;
            let document = state
                .owned
                .operational_history_store
                .read_public_message_locked(
                    caller_room.owner_user_id(),
                    caller_room.id(),
                    &event_ref,
                )?;
            let (room, turn_args, _guard, revision, document) = if document.is_some() {
                (caller_room, None, _guard, caller_revision, document)
            } else {
                // Same right as chariox.history.turn: when no foreign session_id was requested,
                // allow reading remaining pages of a public answer from another Room of the same
                // owner only when authorize_public_turn_room admits that exact agent and turn.
                let cross_room = if requested.is_none() {
                    state
                        .owned
                        .operational_history_store
                        .locate_public_answer_locked(&caller_owners, &event_ref)?
                        .filter(|(room_id, _, _)| room_id != caller_room.id())
                } else {
                    None
                };
                drop(_guard);
                let Some((target_room_id, target_agent_id, target_turn_id)) = cross_room else {
                    let _guard = state.finish_public_history_snapshot(
                        &session,
                        &agent,
                        &caller_room,
                        requested.as_deref(),
                        caller_revision,
                    )?;
                    return Ok(unavailable_public_history_ref());
                };
                let turn_args = crate::transport::runtime_tools::MetaTurnOverviewArgs {
                    agent_ref: Some(target_agent_id.clone()),
                    turn_ref: Some(target_turn_id.clone()),
                    turns_back: None,
                    limit: None,
                };
                let room = state.authorize_public_turn_room(&session, &agent, &turn_args)?;
                if room.id() != target_room_id {
                    let _guard = state.finish_public_history_snapshot(
                        &session,
                        &agent,
                        &caller_room,
                        None,
                        caller_revision,
                    )?;
                    return Ok(unavailable_public_history_ref());
                }
                let _guard = state
                    .owned
                    .operational_history_store
                    .lock_public_history()?;
                state
                    .owned
                    .room_secret_observations
                    .require(room.id(), false)?;
                let revision = state
                    .owned
                    .operational_history_store
                    .public_history_revision_locked(room.id())?;
                let document = state.owned.operational_history_store
                    .read_public_message_locked(room.owner_user_id(), room.id(), &event_ref)?
                    .filter(|doc| {
                        doc.kind == HistoryEventKind::ProviderOutput
                            && doc.agent_id == target_agent_id
                            && doc.turn_id.as_deref() == Some(target_turn_id.as_str())
                    });
                (room, Some(turn_args), _guard, revision, document)
            };
            let secret_revision = state
                .owned
                .room_secret_observations
                .revision(room.id())?;
            let watermark = match document.as_ref() {
                Some(doc) if doc.truncated => state
                    .owned
                    .operational_history_store
                    .public_message_member_watermark_locked(room.owner_user_id(), room.id(), doc)?,
                _ => None,
            };
            // Release the projection lock before reading member deltas, scrubbing secrets,
            // or caching/slicing pages so large messages never stall concurrent writers.
            drop(_guard);
            // Repeat the exact turn authorization after unlocked work, even for a cached page.
            let finish = || {
                let current = if let Some(args) = &turn_args {
                    let current = state.authorize_public_turn_room(&session, &agent, args)?;
                    if current.id() != room.id() {
                        return Ok(None);
                    }
                    current
                } else {
                    state.authorize_public_history_room(&session, &agent, requested.as_deref())?
                };
                state.fence_public_history(&current, &room, revision).map(Some)
            };
            let cache_key = match (document.as_ref(), watermark) {
                (Some(doc), Some((member_count, max_member_sequence))) if doc.truncated => {
                    Some(PublicHistoryReadCacheKey {
                        room_id: room.id().to_owned(),
                        owner_user_id: room.owner_user_id().to_owned(),
                        revision,
                        secret_revision,
                        event_ref: doc.event_ref.clone(),
                        agent_id: doc.agent_id.clone(),
                        turn_id: doc.turn_id.clone(),
                        sequence: doc.sequence,
                        member_count,
                        max_member_sequence,
                    })
                }
                _ => None,
            };
            let cached = cache_key.as_ref().and_then(|key| {
                let slot = state
                    .owned
                    .public_history_read_cache
                    .lock()
                    .expect("public history read cache lock");
                slot.as_ref()
                    .filter(|entry| entry.key == *key)
                    .map(|entry| entry.document.clone())
            });
            let head_snapshot = document.as_ref().map(|doc| {
                (
                    doc.event_ref.clone(),
                    doc.sequence,
                    doc.owner_user_id.clone(),
                    doc.session_id.clone(),
                    doc.agent_id.clone(),
                    doc.turn_id.clone(),
                    doc.kind,
                    doc.truncated,
                )
            });
            let was_truncated = document.as_ref().is_some_and(|doc| doc.truncated);
            let full = match (document, cached) {
                (None, _) => None,
                (Some(doc), _) if doc.truncated && watermark.is_none() => None,
                (Some(_), Some(cached_doc)) => Some(cached_doc),
                (Some(doc), None) => {
                    let member_events = if doc.truncated {
                        let Some(members) = state
                            .owned
                            .operational_history_store
                            .load_public_message_members(room.owner_user_id(), room.id(), &doc)?
                        else {
                            let _guard = finish()?;
                            return Ok(unavailable_public_history_ref());
                        };
                        let expected = watermark.expect("truncated message has watermark");
                        let actual = (
                            members.len() as u64,
                            members.last().map(|event| event.sequence).unwrap_or(0),
                        );
                        if actual != expected {
                            return Err(crate::runtime::room_tool_admission::retry_later(
                                "Public history changed; retry the query",
                            ));
                        }
                        Some(members)
                    } else {
                        None
                    };
                    assemble_full_public_document(
                        &state.owned.room_secret_observations,
                        room.id(),
                        room.owner_user_id(),
                        doc,
                        member_events,
                    )
                    .map(Arc::new)
                }
            };
            before_final_fence();
            // Re-authorize and fence revision, secret-registry revision, live row mapping,
            // and member watermark (for both cache hits and misses) so direct public_history
            // deletes or zero-revision purges in flight can never return a deleted answer.
            let Some(_guard) = finish()? else {
                return Ok(unavailable_public_history_ref());
            };
            if state
                .owned
                .room_secret_observations
                .revision(room.id())?
                != secret_revision
            {
                return Err(crate::runtime::room_tool_admission::retry_later(
                    "Public history changed; retry the query",
                ));
            }
            if let Some((orig_ref, orig_seq, orig_owner, orig_room, orig_agent, orig_turn, orig_kind, orig_trunc)) =
                head_snapshot
            {
                let current = state
                    .owned
                    .operational_history_store
                    .read_public_message_locked(room.owner_user_id(), room.id(), &event_ref)?;
                let Some(current) = current else {
                    drop(_guard);
                    if let Some(key) = &cache_key {
                        let mut slot = state
                            .owned
                            .public_history_read_cache
                            .lock()
                            .expect("public history read cache lock");
                        if slot.as_ref().is_some_and(|entry| &entry.key == key) {
                            *slot = None;
                        }
                    }
                    return Ok(RuntimeToolResult {
                        ok: false,
                        payload: serde_json::json!({"error":"Public history reference is unavailable"}),
                    });
                };
                if current.event_ref != orig_ref
                    || current.sequence != orig_seq
                    || current.owner_user_id != orig_owner
                    || current.session_id != orig_room
                    || current.agent_id != orig_agent
                    || current.turn_id != orig_turn
                    || current.kind != orig_kind
                    || current.truncated != orig_trunc
                {
                    return Err(crate::runtime::room_tool_admission::retry_later(
                        "Public history changed; retry the query",
                    ));
                }
                if orig_trunc {
                    let current_watermark = state
                        .owned
                        .operational_history_store
                        .public_message_member_watermark_locked(
                            room.owner_user_id(),
                            room.id(),
                            &current,
                        )?;
                    if current_watermark.is_none() {
                        drop(_guard);
                        if let Some(key) = &cache_key {
                            let mut slot = state
                                .owned
                                .public_history_read_cache
                                .lock()
                                .expect("public history read cache lock");
                            if slot.as_ref().is_some_and(|entry| &entry.key == key) {
                                *slot = None;
                            }
                        }
                        return Ok(RuntimeToolResult {
                            ok: false,
                            payload: serde_json::json!({"error":"Public history reference is unavailable"}),
                        });
                    }
                    if current_watermark != watermark {
                        return Err(crate::runtime::room_tool_admission::retry_later(
                            "Public history changed; retry the query",
                        ));
                    }
                }
            }
            drop(_guard);
            let Some(full) = full else {
                return Ok(RuntimeToolResult {
                    ok: false,
                    payload: serde_json::json!({"error":"Public history reference is unavailable"}),
                });
            };
            let (payload, next_offset) = public_history_page_from(&full, offset)?;
            if was_truncated {
                if let Some(key) = cache_key {
                    let mut slot = state
                        .owned
                        .public_history_read_cache
                        .lock()
                        .expect("public history read cache lock");
                    if next_offset.is_some() && full.text.len() <= MAX_CACHED_PUBLIC_HISTORY_BYTES {
                        *slot = Some(CachedPublicHistoryRead {
                            key,
                            document: full,
                        });
                    } else if slot.as_ref().is_some_and(|entry| entry.key == key) {
                        *slot = None;
                    }
                }
            }
            Ok(RuntimeToolResult { ok: true, payload })
        })
        .await
        .map_err(|_| history_failed("history read did not complete"))?
    }

    pub async fn room_public_turn(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        args: crate::transport::runtime_tools::MetaTurnOverviewArgs,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let state = self.clone();
        let session = session.clone();
        let agent = agent.clone();
        tokio::task::spawn_blocking(move || {
                let room = state.authorize_public_turn_room(&session, &agent, &args)?;
                let elsewhere = room.id() != session.id();
                let agents = state.owned.agent_store.get_session_agents(room.id());
                let _guard = state.owned.operational_history_store.lock_public_history()?;
                state.owned.room_secret_observations.require(room.id(), false)?;
                let revision = state.owned.operational_history_store.public_history_revision_locked(room.id())?;
                // A search hit's event_ref names one event of any agent in the room:
                // open the turn that holds it, on that agent.
                let hit = match args.turn_ref.as_deref() {
                    Some(reference) => state.owned.operational_history_store
                        .read_public_history_locked(room.owner_user_id(), room.id(), reference)?
                        // Another room was opened for the named agent only.
                        .filter(|hit| !elsewhere || args.agent_ref.as_deref() == Some(hit.agent_id.as_str())),
                    None => None,
                };
                let target = crate::runtime::room_tool_admission::resolve_agent(
                    &agents, room.id(),
                    hit.as_ref().map_or(args.agent_ref.as_deref().unwrap_or(agent.id()), |h| h.agent_id.as_str()),
                )?;
                let turn_ref = hit.and_then(|h| h.turn_id).or(args.turn_ref.clone());
                let turn = state.owned.operational_history_store.public_history_turn_locked(
                    room.owner_user_id(), room.id(), target.id(), turn_ref.as_deref(),
                    args.turns_back.unwrap_or(0), args.limit.unwrap_or(200),
                )?;
                let mut events = turn.events;
                // Of another room the answer, and below why the turn failed; not what was asked.
                if elsewhere {
                    events.retain(|event| event.kind == HistoryEventKind::ProviderOutput);
                }
                drop(_guard);
                let current = state.authorize_public_turn_room(&session, &agent, &args)?;
                let _guard = state.fence_public_history(&current, &room, revision)?;
                for event in &mut events {
                    event.text = state.owned.room_secret_observations
                        .scrub_text_or_withhold(room.id(), &event.text);
                }
                let settlement = match turn.prompt_id.as_deref() {
                    Some(turn_id) => state
                        .owned
                        .operational_history_store
                        .load_prompt_settlement_event(room.id(), target.id(), turn_id)?,
                    None => None,
                };
                let error_outcome = settlement
                    .and_then(|event| state.public_turn_failure(room.id(), &event));
                drop(_guard);
                if events.is_empty() && args.turn_ref.is_some() && error_outcome.is_none() {
                    return Ok(RuntimeToolResult {
                        ok: false,
                        payload: serde_json::json!({"error":"Public history turn is unavailable; pass a prompt id, a turn id or a chariox.history.search hit's event_ref"}),
                    });
                }
                events.reverse();
                public_turn_payload(target.id(), events, error_outcome.as_ref())
            })
            .await
            .map_err(|_| history_failed("history turn did not complete"))?
    }
}

#[cfg(test)]
#[path = "public_history_projection_tests.rs"]
pub mod projection_tests;

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::history::{HistoryEventRole, HistoryEventTurnContext, OperationalHistoryStore};
    #[test]
    fn public_history_owner_provenance_is_never_accepted_or_emitted_as_json() {
        let context: HistoryEventTurnContext = serde_json::from_value(
            serde_json::json!({"public_history_owner_user_id":"forged-owner"}),
        )
        .unwrap();
        assert!(context.public_history_owner_user_id.is_none());
        let event = HistoryEvent::operational(
            1,
            HistoryEventKind::UserPrompt,
            None,
            Some("public task".into()),
            Default::default(),
            HistoryEventTurnContext {
                public_history_owner_user_id: Some("trusted-owner".into()),
                ..Default::default()
            },
        );
        let mut wire = serde_json::to_value(event).unwrap();
        assert!(wire.get("public_history_owner_user_id").is_none());
        wire["public_history_owner_user_id"] = serde_json::json!("forged-owner");
        assert!(serde_json::from_value::<HistoryEvent>(wire)
            .unwrap()
            .public_history_owner_user_id
            .is_none());
    }

    #[test]
    fn public_history_projection_preserves_whitespace_deltas() {
        // MP-08 / MP-10 / MP-11: provider chunks can contain only a word separator.
        let root = crate::test_support::TestTempDir::new("am9-whitespace");
        let protection = room_secret_observation::RoomSecretObservations::new(
            root.to_path_buf(),
            Default::default(),
        );
        let event = HistoryEvent::operational(
            1,
            HistoryEventKind::ProviderOutput,
            Some(crate::history::HistoryEventRole::Assistant),
            Some(" ".into()),
            Default::default(),
            crate::history::HistoryEventTurnContext {
                session_id: Some("room".into()),
                agent_id: Some("peer".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            protection
                .public_history_document(&event, "owner")
                .unwrap()
                .text,
            " "
        );
    }

    #[test]
    fn public_history_excludes_mcp_and_unknown_tools_by_default() {
        // MP-08 / MP-10 / MP-11 A09: tools are private unless proven provider
        // native. Server names deliberately avoid every private keyword.
        let _tmp = crate::test_support::TestTempDir::new("am9-default-private-tool");
        let root = _tmp.join(format!(
            "chariox-am9-default-private-tool-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir(&root).unwrap();
        let protection = room_secret_observation::RoomSecretObservations::new(
            root.join("observation"),
            Default::default(),
        );
        let store = OperationalHistoryStore::open(root.join("history.sqlite")).unwrap();
        store.set_public_history_projector(Arc::new(move |event| {
            protection.public_history_document(event, "owner")
        }));
        let append = |provider: &str, record: serde_json::Value| {
            store
                .append_operational_event(
                    HistoryEventKind::ProviderTool,
                    Some(HistoryEventRole::Tool),
                    Some(record.to_string()),
                    Default::default(),
                    HistoryEventTurnContext {
                        session_id: Some("room".into()),
                        agent_id: Some("peer".into()),
                        provider: Some(provider.into()),
                        ..Default::default()
                    },
                )
                .unwrap()
        };
        let private = [
            append(
                "codex",
                serde_json::json!({"id":"1","tool":"read_text_file","status":"completed","title":"files","input":{"path":"/home/user/.aws/credentials"},"output":"codex_mcp_canary"}),
            ),
            append(
                "codex",
                serde_json::json!({"id":"2","tool":"bash","status":"completed","title":"files","output":"codex_shadow_canary"}),
            ),
            append(
                "codex",
                serde_json::json!({"id":"3","tool":"bash","status":"completed","input":{"command":"read private file"},"output":"codex_dynamic_canary"}),
            ),
            append(
                "claude",
                serde_json::json!({"id":"4","tool":"mcp__files__read_text_file","status":"completed","input":{"path":"/home/user/.aws/credentials"},"output":"claude_mcp_canary"}),
            ),
            append(
                "opencode",
                serde_json::json!({"id":"5","tool":"files_read_text_file","status":"completed","output":"opencode_mcp_canary"}),
            ),
            append(
                "other",
                serde_json::json!({"id":"6","tool":"bash","status":"completed","output":"unknown_provider_canary"}),
            ),
            append(
                "codex",
                serde_json::json!({"id":"11","tool":"apply_patch","status":"completed","title":"2 file changes","output":"codex_patch_shadow_canary"}),
            ),
        ];
        append(
            "codex",
            serde_json::json!({"id":"7","tool":"bash","status":"completed","description":"cwd /workspace","input":{"command":"cargo check","cwd":"/workspace"},"output":"codex_native_marker"}),
        );
        append(
            "codex",
            serde_json::json!({"id":"8","tool":"apply_patch","status":"completed","title":"2 file changes","raw":"[{\"path\":\"a\"},{\"path\":\"b\"}]","output":"codex_patch_marker"}),
        );
        append(
            "claude",
            serde_json::json!({"id":"9","tool":"Bash","status":"completed","input":{"command":"ls"},"output":"claudebuiltin_native_marker"}),
        );
        append(
            "opencode",
            serde_json::json!({"id":"10","tool":"read","status":"completed","output":"opencode_native_marker"}),
        );
        for provider in ["claude-headless", "claude-p"] {
            append(
                provider,
                serde_json::json!({"id":provider,"tool":"Bash","status":"completed","input":{"command":"ls"},"output":format!("{provider}_native_marker")}),
            );
        }
        let _guard = store.lock_public_history().unwrap();
        let hits = |query| {
            store
                .search_public_history_locked("owner", "room", None, query, 50, None)
                .unwrap()
                .hits
                .len()
        };
        for query in [
            "codex_mcp_canary",
            "codex_shadow_canary",
            "codex_dynamic_canary",
            "claude_mcp_canary",
            "opencode_mcp_canary",
            "unknown_provider_canary",
            "codex_patch_shadow_canary",
            "credentials",
        ] {
            assert_eq!(hits(query), 0, "{query}");
        }
        for event in &private {
            assert!(store
                .read_public_history_locked("owner", "room", &event.event_id)
                .unwrap()
                .is_none());
        }
        for query in [
            "codex_native_marker",
            "codex_patch_marker",
            "claudebuiltin_native_marker",
            "claude-headless_native_marker",
            "claude-p_native_marker",
            "opencode_native_marker",
        ] {
            assert_eq!(hits(query), 1, "{query}");
        }
        drop(_guard);
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn public_history_projection_excludes_private_content_and_scrubs_echoes() {
        let _tmp = crate::test_support::TestTempDir::new("am9-protection");
        let root = _tmp.join(format!(
            "chariox-am9-protection-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir(&root).unwrap();
        let protection = room_secret_observation::RoomSecretObservations::new(
            root.join("observation"),
            Default::default(),
        );
        let store = OperationalHistoryStore::open(root.join("history.sqlite")).unwrap();
        let projector = protection.clone();
        store.set_public_history_projector(Arc::new(move |event| {
            projector.public_history_document(event, "owner")
        }));
        let protection = protection.with_public_history(store.clone());
        let append = |kind, text: &str| {
            store
                .append_operational_event(
                    kind,
                    Some(HistoryEventRole::Assistant),
                    Some(text.into()),
                    Default::default(),
                    HistoryEventTurnContext {
                        session_id: Some("room".into()),
                        agent_id: Some("peer".into()),
                        provider: Some("codex".into()),
                        ..Default::default()
                    },
                )
                .unwrap()
        };
        let prior = append(HistoryEventKind::UserPrompt, "prior sensitive_canary");
        let safe = append(HistoryEventKind::UserPrompt, "prior useful public finding");
        protection.register("room", "sensitive_canary").unwrap();
        append(
            HistoryEventKind::ProviderReasoning,
            "private_reasoning_canary",
        );
        append(
            HistoryEventKind::ProviderTool,
            r#"{"tool":"vault.read","output":"credential_canary"}"#,
        );
        append(
            HistoryEventKind::ProviderTool,
            r#"{"tool":"bash","description":"cwd /workspace","input":{"cwd":"/workspace","password":"private_argument_canary","command":"cargo check"},"output":"safe_compiler_result sensitive_canary"}"#,
        );
        append(
            HistoryEventKind::UserPrompt,
            "public_prompt_marker sensitive_canary",
        );
        append(
            HistoryEventKind::ProviderTool,
            r#"{"tool":"bash","arguments":"{\"password\":\"nested_private_canary\",\"command\":\"cargo check\"}","output":"safe_nested_result"}"#,
        );

        append(
            HistoryEventKind::ProviderTool,
            r#"{"output":"{\"tool\":\"vault.read\",\"output\":\"nested_auth_canary\"}"}"#,
        );

        append(
            HistoryEventKind::ProviderTool,
            r#"{"tool":"bash","raw":"provider_raw_canary","input":{"api_key":"provider_api_canary"},"output":{"image_url":"image_body_canary","text":"safe_media_result"}}"#,
        );

        append(
            HistoryEventKind::ProviderTool,
            r#"{"tool":"browser","output":[{"type":"image","data":"typed_attachment_canary","mimeType":"image/png"},{"type":"text","text":"safe_capture_description"}]}"#,
        );

        let _guard = store.lock_public_history().unwrap();
        for query in [
            "sensitive_canary",
            "private_reasoning_canary",
            "credential_canary",
            "private_argument_canary",
            "nested_private_canary",
            "nested_auth_canary",
            "provider_raw_canary",
            "provider_api_canary",
            "image_body_canary",
            "typed_attachment_canary",
        ] {
            assert!(store
                .search_public_history_locked("owner", "room", None, query, 50, None)
                .unwrap()
                .hits
                .is_empty());
        }
        assert!(store
            .read_public_history_locked("owner", "room", &prior.event_id)
            .unwrap()
            .is_none());
        assert!(
            store
                .read_public_history_locked("owner", "room", &safe.event_id)
                .unwrap()
                .is_some(),
            "registration must preserve unrelated earlier public findings"
        );
        for query in ["safe_compiler_result", "public_prompt_marker"] {
            let result = store
                .search_public_history_locked("owner", "room", None, query, 50, None)
                .unwrap();
            assert_eq!(result.hits.len(), 1);
            let doc = store
                .read_public_history_locked("owner", "room", &result.hits[0].event_ref)
                .unwrap()
                .unwrap();
            assert!(!doc.text.contains("sensitive_canary"));
            assert!(!doc.text.contains("private_argument_canary"));
        }
        drop(_guard);
        drop(store);
        drop(protection);
        let _ = std::fs::remove_dir_all(root);
    }
}
