// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2397: Keep Room-listing responses from `chariox_kernel_request` (`ListSessions`,
//! `ListArchivedSessions`, `ListRoomListSessions`, `GetRoomListSnapshot`) compact and paged
//! well below the 64 KiB MCP text limit, without altering wire protocol shapes.
use std::cmp::Reverse;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde_json::{json, Map, Value};

use crate::error::DaemonError;
use crate::local::LocalDaemonRequest;

/// Leave 16 KiB headroom below `mcp_tool_content`'s 64 KiB text cap.
const MCP_PAGE_BYTES: usize = 48 * 1024;
const ENVELOPE_RESERVE_BYTES: usize = 512;
const MIN_FANOUT_ENTRY_BUDGET: usize = 1024;

#[derive(Debug, Clone, Default)]
pub(super) struct KernelRequestPaging {
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

fn bad_paging(message: impl Into<String>) -> DaemonError {
    crate::runtime::kernel_access::error(message.into())
}

pub(super) fn parse_kernel_paging(arguments: &Value) -> Result<KernelRequestPaging, DaemonError> {
    let cursor = match arguments.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        Some(_) => {
            return Err(bad_paging(
                "invalid cursor: pass the next_cursor string returned by a previous page",
            ));
        }
    };
    let limit = match arguments.get("limit") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => {
            let Some(value) = number.as_u64() else {
                return Err(bad_paging("invalid limit: must be an integer >= 1"));
            };
            if value == 0 {
                return Err(bad_paging("invalid limit: must be at least 1"));
            }
            usize::try_from(value)
                .map(Some)
                .map_err(|_| bad_paging("invalid limit: exceeds maximum supported page size"))?
        }
        Some(_) => {
            return Err(bad_paging("invalid limit: must be an integer >= 1"));
        }
    };
    Ok(KernelRequestPaging { cursor, limit })
}

pub(super) fn validate_and_apply_request_paging(
    request: &mut LocalDaemonRequest,
    paging: &KernelRequestPaging,
) -> Result<(), DaemonError> {
    match request {
        LocalDaemonRequest::ListSessions(_) => {
            if let Some(cursor) = paging.cursor.as_deref() {
                decode_session_cursor(cursor)?;
            }
            Ok(())
        }
        LocalDaemonRequest::ListArchivedSessions(_) => {
            if let Some(cursor) = paging.cursor.as_deref() {
                decode_archived_cursor(cursor)?;
            }
            Ok(())
        }
        LocalDaemonRequest::ListRoomListSessions(ref mut room_list) => {
            if let Some(cursor) = paging.cursor.as_deref() {
                if room_list.cursor.is_some() {
                    return Err(bad_paging(
                        "pass cursor either at top level or inside ListRoomListSessions, not both",
                    ));
                }
                room_list.cursor = Some(cursor.to_owned());
            }
            if let Some(limit) = paging.limit {
                if room_list.limit.is_some() {
                    return Err(bad_paging(
                        "pass limit either at top level or inside ListRoomListSessions, not both",
                    ));
                }
                room_list.limit = Some(limit.min(u32::MAX as usize) as u32);
            }
            Ok(())
        }
        _ => {
            if paging.cursor.is_some() || paging.limit.is_some() {
                return Err(bad_paging(
                    "cursor and limit are only supported for ListSessions, ListArchivedSessions, and ListRoomListSessions",
                ));
            }
            Ok(())
        }
    }
}

pub(super) fn shape_kernel_request_response(
    request: &LocalDaemonRequest,
    response: Value,
    paging: &KernelRequestPaging,
) -> Result<Value, DaemonError> {
    if !is_room_list_request(request) {
        return Ok(response);
    }
    if response.get("GatewayFanOut").is_some() {
        return shape_fanout_response(request, response, paging);
    }
    shape_single_response(request, response, paging, MCP_PAGE_BYTES)
}

fn is_room_list_request(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::ListSessions(_)
            | LocalDaemonRequest::ListArchivedSessions(_)
            | LocalDaemonRequest::ListRoomListSessions(_)
            | LocalDaemonRequest::GetRoomListSnapshot(_)
    )
}

fn shape_fanout_response(
    request: &LocalDaemonRequest,
    mut response: Value,
    paging: &KernelRequestPaging,
) -> Result<Value, DaemonError> {
    let Some(results) = response
        .get_mut("GatewayFanOut")
        .and_then(|fan| fan.get_mut("results"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(response);
    };
    let answered_count = results
        .iter()
        .filter(|entry| entry.get("outcome").and_then(Value::as_str) == Some("answered"))
        .count()
        .max(1);
    let overhead = answered_count
        .saturating_mul(256)
        .saturating_add(ENVELOPE_RESERVE_BYTES);
    let usable = MCP_PAGE_BYTES.saturating_sub(overhead);
    let per_kernel_budget = (usable / answered_count).max(MIN_FANOUT_ENTRY_BUDGET);
    for entry in results.iter_mut() {
        if entry.get("outcome").and_then(Value::as_str) != Some("answered") {
            continue;
        }
        let Some(inner) = entry.get_mut("response").map(Value::take) else {
            continue;
        };
        let shaped = shape_single_response(request, inner, paging, per_kernel_budget)?;
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("response".into(), shaped);
        }
    }
    Ok(response)
}

fn shape_single_response(
    request: &LocalDaemonRequest,
    response: Value,
    paging: &KernelRequestPaging,
    budget: usize,
) -> Result<Value, DaemonError> {
    match request {
        LocalDaemonRequest::ListSessions(_) => shape_sessions_listed(response, paging, budget),
        LocalDaemonRequest::ListArchivedSessions(_) => {
            shape_archived_sessions_listed(response, paging, budget)
        }
        LocalDaemonRequest::ListRoomListSessions(_) => {
            shape_room_list_sessions_listed(response, budget)
        }
        LocalDaemonRequest::GetRoomListSnapshot(_) => shape_room_list_snapshot(response, budget),
        _ => Ok(response),
    }
}

fn decode_session_cursor(cursor: &str) -> Result<(u64, u64, String), DaemonError> {
    URL_SAFE_NO_PAD
        .decode(cursor)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| {
            bad_paging("invalid cursor: pass the next_cursor returned by a previous page")
        })
}

fn encode_session_cursor(activity: u64, created: u64, id: &str) -> String {
    let encoded = serde_json::to_vec(&(activity, created, id)).unwrap_or_default();
    URL_SAFE_NO_PAD.encode(encoded)
}

fn decode_archived_cursor(cursor: &str) -> Result<(u64, String), DaemonError> {
    URL_SAFE_NO_PAD
        .decode(cursor)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| {
            bad_paging("invalid cursor: pass the next_cursor returned by a previous page")
        })
}

fn encode_archived_cursor(archived_at_ms: u64, id: &str) -> String {
    let encoded = serde_json::to_vec(&(archived_at_ms, id)).unwrap_or_default();
    URL_SAFE_NO_PAD.encode(encoded)
}

fn json_len(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

fn compact_session_overview(session: &Value) -> (u64, u64, String, Value) {
    let id = session
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let created_at_ms = session
        .get("created_at_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let last_activity_at_ms = session
        .get("last_activity_at_ms")
        .and_then(Value::as_u64)
        .unwrap_or(created_at_ms);

    let prompt_states = session.get("prompt_states").and_then(Value::as_object);
    let raw_agents = session
        .get("agents")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut active_prompt_count = 0usize;
    let mut queued_prompt_count = 0usize;
    let mut compact_agents = Vec::with_capacity(raw_agents.len());
    for agent in raw_agents {
        let agent_id = agent.get("id").and_then(Value::as_str).unwrap_or_default();
        let prompt_state = prompt_states.and_then(|map| map.get(agent_id));
        let has_active_prompt = prompt_state
            .and_then(|state| state.get("active_prompt"))
            .is_some_and(|v| !v.is_null());
        let agent_queued = prompt_state
            .and_then(|state| state.get("queued_prompts"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if has_active_prompt {
            active_prompt_count += 1;
        }
        queued_prompt_count += agent_queued;

        let mut row = Map::new();
        row.insert("id".into(), Value::String(agent_id.to_owned()));
        if let Some(alias) = agent.get("alias").filter(|v| !v.is_null()) {
            row.insert("alias".into(), alias.clone());
        }
        if let Some(provider) = agent.get("provider").filter(|v| !v.is_null()) {
            row.insert("provider".into(), provider.clone());
        }
        if let Some(model) = agent.get("model").filter(|v| !v.is_null()) {
            row.insert("model".into(), model.clone());
        }
        if let Some(state) = agent.get("state").filter(|v| !v.is_null()) {
            row.insert("state".into(), state.clone());
        }
        if let Some(parent) = agent.get("parent_agent_id").filter(|v| !v.is_null()) {
            row.insert("parent_agent_id".into(), parent.clone());
        }
        if agent.get("hidden").and_then(Value::as_bool) == Some(true) {
            row.insert("hidden".into(), Value::Bool(true));
        }
        if agent.get("archived").and_then(Value::as_bool) == Some(true) {
            row.insert("archived".into(), Value::Bool(true));
        }
        if has_active_prompt {
            row.insert("has_active_prompt".into(), Value::Bool(true));
        }
        if agent_queued > 0 {
            row.insert("queued_prompt_count".into(), json!(agent_queued));
        }
        if let Some(worker_kernel_id) = agent
            .get("remote_execution")
            .and_then(|re| re.get("worker_kernel_id"))
            .filter(|v| !v.is_null())
        {
            row.insert("worker_kernel_id".into(), worker_kernel_id.clone());
        }
        compact_agents.push(Value::Object(row));
    }
    if prompt_states.is_none() {
        if session.get("active_prompt").is_some_and(|v| !v.is_null()) {
            active_prompt_count = 1;
        }
        queued_prompt_count = session
            .get("queued_prompts")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
    }

    let mut out = Map::new();
    out.insert("id".into(), Value::String(id.clone()));
    if let Some(alias) = session.get("alias").filter(|v| !v.is_null()) {
        out.insert("alias".into(), alias.clone());
    }
    if let Some(project_id) = session.get("project_id") {
        out.insert("project_id".into(), project_id.clone());
    }
    if let Some(status) = session.get("status") {
        out.insert("status".into(), status.clone());
    }
    if session.get("pinned").and_then(Value::as_bool) == Some(true) {
        out.insert("pinned".into(), Value::Bool(true));
    }
    if let Some(workspace_id) = session.get("workspace_id") {
        out.insert("workspace_id".into(), workspace_id.clone());
    }
    if let Some(worktree_id) = session.get("worktree_id") {
        out.insert("worktree_id".into(), worktree_id.clone());
    }
    out.insert("created_at_ms".into(), json!(created_at_ms));
    out.insert("last_activity_at_ms".into(), json!(last_activity_at_ms));
    if let Some(last_used) = session.get("last_used_at_ms").filter(|v| !v.is_null()) {
        out.insert("last_used_at_ms".into(), last_used.clone());
    }
    out.insert("agent_count".into(), json!(raw_agents.len()));
    if active_prompt_count > 0 {
        out.insert("active_prompt_count".into(), json!(active_prompt_count));
    }
    if queued_prompt_count > 0 {
        out.insert("queued_prompt_count".into(), json!(queued_prompt_count));
    }
    let pending_interactions = session
        .get("active_interactions")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if pending_interactions > 0 {
        out.insert(
            "pending_interaction_count".into(),
            json!(pending_interactions),
        );
    }
    out.insert("agents".into(), Value::Array(compact_agents));

    (last_activity_at_ms, created_at_ms, id, Value::Object(out))
}

/// If a single Room has so many agents or workflows that it alone exceeds `budget`, trim its
/// inline `agents` (and `workflows`, if still over budget) so the page fits below the 64 KiB cap.
fn fit_single_session_to_budget(mut entry: Value, budget: usize) -> Value {
    if json_len(&entry) <= budget {
        return entry;
    }
    let Some(obj) = entry.as_object_mut() else {
        return entry;
    };
    trim_array_field_to_budget(obj, "agents", "agents_truncated", budget);
    if json_len(&Value::Object(obj.clone())) > budget && obj.contains_key("workflows") {
        trim_array_field_to_budget(obj, "workflows", "workflows_truncated", budget);
    }
    entry
}

fn trim_array_field_to_budget(
    obj: &mut Map<String, Value>,
    field: &str,
    flag: &str,
    budget: usize,
) {
    let items = obj
        .get(field)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        return;
    }
    obj.insert(field.into(), Value::Array(Vec::new()));
    obj.insert(flag.into(), Value::Bool(true));
    let base_bytes = json_len(&Value::Object(obj.clone()));
    let mut kept = Vec::new();
    let mut used = base_bytes;
    for item in items {
        let size = json_len(&item).saturating_add(1);
        if used.saturating_add(size) > budget {
            break;
        }
        used = used.saturating_add(size);
        kept.push(item);
    }
    obj.insert(field.into(), Value::Array(kept));
}

fn shape_sessions_listed(
    response: Value,
    paging: &KernelRequestPaging,
    budget: usize,
) -> Result<Value, DaemonError> {
    let Some(raw_sessions) = response
        .get("SessionsListed")
        .and_then(|listed| listed.get("sessions"))
        .and_then(Value::as_array)
    else {
        return Ok(response);
    };
    let after = paging
        .cursor
        .as_deref()
        .map(decode_session_cursor)
        .transpose()?;

    let mut rows: Vec<(u64, u64, String, Value)> =
        raw_sessions.iter().map(compact_session_overview).collect();
    rows.sort_by(|a, b| {
        (Reverse(a.0), Reverse(a.1), &a.2).cmp(&(Reverse(b.0), Reverse(b.1), &b.2))
    });
    let total = rows.len();
    let item_budget = budget.saturating_sub(ENVELOPE_RESERVE_BYTES);
    let max_items = paging.limit.unwrap_or(usize::MAX);

    let mut selected = Vec::new();
    let mut last_key: Option<(u64, u64, String)> = None;
    let mut bytes = 0usize;
    let mut has_more = false;

    for (activity, created, id, overview) in rows {
        if let Some((c_act, c_created, ref c_id)) = after {
            if (Reverse(activity), Reverse(created), &id)
                <= (Reverse(c_act), Reverse(c_created), c_id)
            {
                continue;
            }
        }
        if selected.len() >= max_items {
            has_more = true;
            break;
        }
        let overview = if selected.is_empty() {
            fit_single_session_to_budget(overview, item_budget)
        } else {
            overview
        };
        let size = json_len(&overview).saturating_add(1);
        if !selected.is_empty() && bytes.saturating_add(size) > item_budget {
            has_more = true;
            break;
        }
        bytes = bytes.saturating_add(size);
        last_key = Some((activity, created, id));
        selected.push(overview);
    }

    let next_cursor = if has_more {
        last_key.map(|(act, created, id)| encode_session_cursor(act, created, &id))
    } else {
        None
    };

    Ok(json!({
        "SessionsListed": {
            "sessions": selected,
            "total": total,
            "has_more": has_more,
            "next_cursor": next_cursor,
        }
    }))
}

fn shape_archived_sessions_listed(
    response: Value,
    paging: &KernelRequestPaging,
    budget: usize,
) -> Result<Value, DaemonError> {
    let Some(raw_sessions) = response
        .get("ArchivedSessionsListed")
        .and_then(|listed| listed.get("sessions"))
        .and_then(Value::as_array)
    else {
        return Ok(response);
    };
    let after = paging
        .cursor
        .as_deref()
        .map(decode_archived_cursor)
        .transpose()?;

    let mut rows: Vec<(u64, String, Value)> = raw_sessions
        .iter()
        .map(|entry| {
            let archived_at = entry
                .get("archived_at_ms")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let id = entry
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            (archived_at, id, entry.clone())
        })
        .collect();
    rows.sort_by(|a, b| (Reverse(a.0), &a.1).cmp(&(Reverse(b.0), &b.1)));

    let total = rows.len();
    let item_budget = budget.saturating_sub(ENVELOPE_RESERVE_BYTES);
    let max_items = paging.limit.unwrap_or(usize::MAX);

    let mut selected = Vec::new();
    let mut last_key: Option<(u64, String)> = None;
    let mut bytes = 0usize;
    let mut has_more = false;

    for (archived_at, id, entry) in rows {
        if let Some((c_time, ref c_id)) = after {
            if (Reverse(archived_at), &id) <= (Reverse(c_time), c_id) {
                continue;
            }
        }
        if selected.len() >= max_items {
            has_more = true;
            break;
        }
        let size = json_len(&entry).saturating_add(1);
        if !selected.is_empty() && bytes.saturating_add(size) > item_budget {
            has_more = true;
            break;
        }
        bytes = bytes.saturating_add(size);
        last_key = Some((archived_at, id));
        selected.push(entry);
    }

    let next_cursor = if has_more {
        last_key.map(|(archived_at, id)| encode_archived_cursor(archived_at, &id))
    } else {
        None
    };

    Ok(json!({
        "ArchivedSessionsListed": {
            "sessions": selected,
            "total": total,
            "has_more": has_more,
            "next_cursor": next_cursor,
        }
    }))
}

fn room_list_cursor_for(session: &Value) -> String {
    let activity = session
        .get("last_activity_at_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let created = session
        .get("created_at_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let id = session
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // Matches `room_list_sessions.rs` cursor encoding `(last_activity_at_ms, created_at_ms, id)`.
    encode_session_cursor(activity, created, id)
}

fn shape_room_list_sessions_listed(
    mut response: Value,
    budget: usize,
) -> Result<Value, DaemonError> {
    if json_len(&response) <= budget {
        return Ok(response);
    }
    let Some(page) = response
        .get_mut("RoomListSessionsListed")
        .and_then(|listed| listed.get_mut("page"))
        .and_then(Value::as_object_mut)
    else {
        return Ok(response);
    };
    let sessions = page
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .unwrap_or_default();
    let item_budget = budget.saturating_sub(ENVELOPE_RESERVE_BYTES);
    let mut kept = Vec::new();
    let mut bytes = 0usize;
    let mut trimmed = false;
    for session in sessions {
        let session = if kept.is_empty() {
            fit_single_session_to_budget(session, item_budget)
        } else {
            session
        };
        let size = json_len(&session).saturating_add(1);
        if !kept.is_empty() && bytes.saturating_add(size) > item_budget {
            trimmed = true;
            break;
        }
        bytes = bytes.saturating_add(size);
        kept.push(session);
    }
    if trimmed {
        if let Some(last) = kept.last() {
            page.insert(
                "next_cursor".into(),
                Value::String(room_list_cursor_for(last)),
            );
        }
    }
    page.insert("sessions".into(), Value::Array(kept));
    Ok(response)
}

fn shape_room_list_snapshot(mut response: Value, budget: usize) -> Result<Value, DaemonError> {
    if json_len(&response) <= budget {
        return Ok(response);
    }
    let Some(snapshot) = response
        .get_mut("RoomListSnapshot")
        .and_then(|wrapped| wrapped.get_mut("snapshot"))
        .and_then(Value::as_object_mut)
    else {
        return Ok(response);
    };
    let sessions = snapshot
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .unwrap_or_default();
    if sessions.is_empty() {
        return Ok(response);
    }
    snapshot.insert("sessions".into(), Value::Array(Vec::new()));
    let base_bytes =
        json_len(&Value::Object(snapshot.clone())).saturating_add(ENVELOPE_RESERVE_BYTES);
    let item_budget = budget.saturating_sub(base_bytes);
    let mut kept = Vec::new();
    let mut bytes = 0usize;
    let mut trimmed = false;
    for session in sessions {
        let session = if kept.is_empty() {
            fit_single_session_to_budget(session, item_budget)
        } else {
            session
        };
        let size = json_len(&session).saturating_add(1);
        if !kept.is_empty() && bytes.saturating_add(size) > item_budget {
            trimmed = true;
            break;
        }
        bytes = bytes.saturating_add(size);
        kept.push(session);
    }
    if trimmed {
        if let Some(last) = kept.last() {
            snapshot.insert(
                "sessions_next_cursor".into(),
                Value::String(room_list_cursor_for(last)),
            );
        }
    }
    snapshot.insert("sessions".into(), Value::Array(kept));
    Ok(response)
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{GetDaemonHealthRequest, GetRoomListSnapshotRequest, ListSessionsRequest};

    #[test]
    fn single_room_with_hundreds_of_agents_still_fits_below_mcp_limit() {
        let agents: Vec<Value> = (0..500)
            .map(|i| {
                json!({
                    "id": format!("agent-{i:04}"),
                    "alias": format!("worker-agent-long-alias-{i:04}"),
                    "provider": "opencode",
                    "model": "opencode/big-pickle",
                    "state": "Working",
                    "parent_agent_id": "agent-0000",
                })
            })
            .collect();
        let raw = json!({
            "SessionsListed": {
                "sessions": [{
                    "id": "giant-room",
                    "alias": "giant",
                    "project_id": "proj-1",
                    "status": "Active",
                    "workspace_id": "/work",
                    "worktree_id": "/work",
                    "created_at_ms": 100,
                    "last_activity_at_ms": 200,
                    "agents": agents,
                }]
            }
        });
        let shaped = shape_kernel_request_response(
            &LocalDaemonRequest::ListSessions(ListSessionsRequest),
            raw,
            &KernelRequestPaging::default(),
        )
        .unwrap();
        assert!(json_len(&shaped) < 64 * 1024);
        let session = &shaped["SessionsListed"]["sessions"][0];
        assert_eq!(session["id"], "giant-room");
        assert_eq!(session["agent_count"], 500);
        assert_eq!(session["agents_truncated"], true);
        assert!(session["agents"].as_array().unwrap().len() < 500);
    }

    #[test]
    fn fanout_list_sessions_compacts_every_answered_kernel_entry() {
        let make_sessions = |prefix: &str| -> Vec<Value> {
            (0..80)
                .map(|i| {
                    json!({
                        "id": format!("{prefix}-room-{i:03}"),
                        "alias": format!("{prefix}-{i:03}"),
                        "project_id": "proj-1",
                        "status": "Active",
                        "workspace_id": "/work",
                        "worktree_id": "/work",
                        "created_at_ms": 100 + i as u64,
                        "last_activity_at_ms": 200 + i as u64,
                        "agents": [{"id": format!("{prefix}-a-{i}"), "provider": "codex", "state": "Idle"}],
                        "workflows": [{"id": "wf", "padding": "x".repeat(512)}],
                    })
                })
                .collect()
        };
        let raw = json!({
            "GatewayFanOut": {
                "results": [
                    { "kernel_id": "k1", "outcome": "answered", "response": { "SessionsListed": { "sessions": make_sessions("k1") } } },
                    { "kernel_id": "k2", "outcome": "answered", "response": { "SessionsListed": { "sessions": make_sessions("k2") } } },
                    { "kernel_id": "k3", "outcome": "failed", "code": "kernel_offline", "message": "offline" },
                ]
            }
        });
        let shaped = shape_kernel_request_response(
            &LocalDaemonRequest::ListSessions(ListSessionsRequest),
            raw,
            &KernelRequestPaging::default(),
        )
        .unwrap();
        assert!(json_len(&shaped) < 64 * 1024);
        let results = shaped["GatewayFanOut"]["results"].as_array().unwrap();
        assert_eq!(results[0]["response"]["SessionsListed"]["total"], 80);
        assert_eq!(results[1]["response"]["SessionsListed"]["total"], 80);
        assert_eq!(results[2]["outcome"], "failed");
    }

    #[test]
    fn room_list_snapshot_trims_oversized_sessions_with_valid_cursor() {
        let sessions: Vec<Value> = (0..100)
            .map(|i| {
                json!({
                    "id": format!("snap-room-{i:03}"),
                    "project_id": "proj-1",
                    "created_at_ms": 100 + i as u64,
                    "last_activity_at_ms": 1000 - i as u64,
                    "padding": "z".repeat(800),
                })
            })
            .collect();
        let raw = json!({
            "RoomListSnapshot": {
                "snapshot": {
                    "schema_version": 1,
                    "sessions": sessions,
                    "sessions_total": 100,
                    "sessions_next_cursor": null,
                }
            }
        });
        let shaped = shape_kernel_request_response(
            &LocalDaemonRequest::GetRoomListSnapshot(GetRoomListSnapshotRequest),
            raw,
            &KernelRequestPaging::default(),
        )
        .unwrap();
        assert!(json_len(&shaped) < 64 * 1024);
        let snap = &shaped["RoomListSnapshot"]["snapshot"];
        assert!(snap["sessions"].as_array().unwrap().len() < 100);
        let cursor = snap["sessions_next_cursor"].as_str().expect("cursor set");
        let (act, created, id) = decode_session_cursor(cursor).expect("valid room_list cursor");
        let last = snap["sessions"].as_array().unwrap().last().unwrap();
        assert_eq!(act, last["last_activity_at_ms"].as_u64().unwrap());
        assert_eq!(created, last["created_at_ms"].as_u64().unwrap());
        assert_eq!(id, last["id"].as_str().unwrap());
    }

    #[test]
    fn room_list_snapshot_preserves_oversized_first_session_and_derives_continuation() {
        let make_giant_session = |id: &str, activity: u64, created: u64| {
            let agents: Vec<Value> = (0..350)
                .map(|i| {
                    json!({
                        "id": format!("{id}-agent-{i:04}"),
                        "alias": format!("agent-alias-padding-{i:04}"),
                        "provider": "opencode",
                        "model": "opencode/big-pickle",
                        "state": "Working",
                    })
                })
                .collect();
            json!({
                "id": id,
                "project_id": "proj-1",
                "created_at_ms": created,
                "last_activity_at_ms": activity,
                "agents": agents,
            })
        };

        // Case 1: one-Room inventory whose inline agents exceed the 48 KiB budget must still
        // return that Room fitted to budget (never sessions: [] with no cursor).
        let one_room = json!({
            "RoomListSnapshot": {
                "snapshot": {
                    "schema_version": 1,
                    "sessions": [make_giant_session("giant-only-room", 500, 100)],
                    "sessions_total": 1,
                    "sessions_next_cursor": null,
                }
            }
        });
        assert!(json_len(&one_room) > MCP_PAGE_BYTES);
        let shaped_one = shape_kernel_request_response(
            &LocalDaemonRequest::GetRoomListSnapshot(GetRoomListSnapshotRequest),
            one_room,
            &KernelRequestPaging::default(),
        )
        .unwrap();
        assert!(json_len(&shaped_one) < 64 * 1024);
        let snap_one = &shaped_one["RoomListSnapshot"]["snapshot"];
        let sessions_one = snap_one["sessions"].as_array().unwrap();
        assert_eq!(
            sessions_one.len(),
            1,
            "one-Room snapshot must not drop its only Room"
        );
        assert_eq!(sessions_one[0]["id"], "giant-only-room");
        assert_eq!(sessions_one[0]["agents_truncated"], true);
        assert!(snap_one["sessions_next_cursor"].is_null());

        // Case 2: multi-Room inventory starting with an oversized Room must keep that first Room
        // fitted and set sessions_next_cursor to point right after it (not skipping later Rooms).
        let second_agents: Vec<Value> = (0..25)
            .map(|i| {
                json!({
                    "id": format!("second-room-agent-{i:03}"),
                    "alias": format!("second-agent-alias-{i:03}"),
                    "provider": "opencode",
                    "model": "opencode/big-pickle",
                    "state": "Idle",
                })
            })
            .collect();
        let multi_room = json!({
            "RoomListSnapshot": {
                "snapshot": {
                    "schema_version": 1,
                    "sessions": [
                        make_giant_session("giant-first-room", 900, 100),
                        {
                            "id": "second-room",
                            "project_id": "proj-1",
                            "created_at_ms": 101,
                            "last_activity_at_ms": 800,
                            "agents": second_agents,
                        },
                    ],
                    "sessions_total": 2,
                    "sessions_next_cursor": "stale-cursor-past-second-room",
                }
            }
        });
        let shaped_multi = shape_kernel_request_response(
            &LocalDaemonRequest::GetRoomListSnapshot(GetRoomListSnapshotRequest),
            multi_room,
            &KernelRequestPaging::default(),
        )
        .unwrap();
        assert!(json_len(&shaped_multi) < 64 * 1024);
        let snap_multi = &shaped_multi["RoomListSnapshot"]["snapshot"];
        let sessions_multi = snap_multi["sessions"].as_array().unwrap();
        assert_eq!(sessions_multi.len(), 1);
        assert_eq!(sessions_multi[0]["id"], "giant-first-room");
        assert_eq!(sessions_multi[0]["agents_truncated"], true);
        let cursor = snap_multi["sessions_next_cursor"]
            .as_str()
            .expect("continuation cursor derived from kept Room");
        assert_eq!(
            decode_session_cursor(cursor).unwrap(),
            (900, 100, "giant-first-room".to_string())
        );
    }

    #[test]
    fn paging_arguments_are_refused_for_non_paged_requests() {
        let mut req = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
        let err = validate_and_apply_request_paging(
            &mut req,
            &KernelRequestPaging {
                cursor: None,
                limit: Some(10),
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("only supported"), "{err}");
    }
}
