//! Byte-budget shaping for `SessionHistoryOutline` and `SessionViewAttached` replies.
//!
//! Keeps every reply safely below the 1 MiB relay ceiling by packing agents part-by-part
//! via `remaining_agent_ids` (O(N), measuring each agent once) instead of squeezing many
//! agents into one reply. Only when a single agent alone exceeds budget does this module
//! shrink that agent: drop prefetched blobs, strip optional previews first, drop older turns,
//! split one oversized turn along a clean sequence boundary, or byte-truncate an oversized
//! single prompt/summary/entry while attaching a blob link so opening it loads full text.

use std::collections::BTreeSet;
use std::io::{self, Write};

use serde::Serialize;

use crate::error::DaemonError;
use crate::history::SessionHistoryEntryKind;
use crate::local::{
    LocalDaemonResponse, SessionHistoryOutlineAgent, SessionHistoryOutlineBlob,
    SessionHistoryOutlineCursor, SessionHistoryOutlineTurn,
};
use crate::session_history_page::SessionHistoryPageEntry;

/// Target serialized ceiling for `LocalDaemonResponse::SessionHistoryOutline`.
/// Leaves headroom below the 1 MiB relay reply limit for envelope overhead.
pub const OUTLINE_REPLY_BUDGET_BYTES: usize = 768 * 1024;

/// Target serialized ceiling for `LocalDaemonResponse::SessionViewAttached`
/// (which bundles `attachment`, `state`, and `history` in one reply).
pub const ATTACH_VIEW_REPLY_BUDGET_BYTES: usize = 900 * 1024;

/// Maximum UTF-8 byte length retained for a blob summary during single-agent overflow fallback.
const COMPACT_FALLBACK_SUMMARY_BYTES: usize = 256;

/// Envelope overhead for `,"remaining_agent_ids":[]` with small framing safety margin.
pub const REMAINING_AGENT_IDS_FIELD_OVERHEAD_BYTES: usize = 32;

struct ByteCounter(usize);

impl Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn json_byte_len<T: Serialize + ?Sized>(value: &T) -> Result<usize, DaemonError> {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value).map_err(|error| DaemonError::LocalTransport {
        operation: "measure session history outline reply size",
        message: error.to_string(),
    })?;
    Ok(counter.0)
}

#[derive(Serialize)]
struct OutlineResponseWire<'a> {
    #[serde(rename = "SessionHistoryOutline")]
    body: OutlineResponseWireBody<'a>,
}

#[derive(Serialize)]
struct OutlineResponseWireBody<'a> {
    agents: &'a [SessionHistoryOutlineAgent],
    #[serde(skip_serializing_if = "slice_is_empty")]
    notices: &'a [SessionHistoryPageEntry],
    #[serde(skip_serializing_if = "slice_is_empty")]
    remaining_agent_ids: &'a [String],
}

fn slice_is_empty<T>(items: &[T]) -> bool {
    items.is_empty()
}

pub fn outline_response_byte_len(
    agents: &[SessionHistoryOutlineAgent],
    notices: &[SessionHistoryPageEntry],
    remaining_agent_ids: &[String],
) -> Result<usize, DaemonError> {
    json_byte_len(&OutlineResponseWire {
        body: OutlineResponseWireBody {
            agents,
            notices,
            remaining_agent_ids,
        },
    })
}

/// Packs a `LocalDaemonResponse::SessionHistoryOutline` in place for `AttachSessionView` so
/// its serialized JSON stays within `budget_bytes`. Prioritizes `preferred_agent_id` first,
/// always retains at least the first agent (never dropping `preferred_agent_id`), and moves
/// any agents that do not fit into `remaining_agent_ids` in O(N) without squeezing other agents.
pub fn pack_outline_response_to_budget(
    response: &mut LocalDaemonResponse,
    budget_bytes: usize,
    preferred_agent_id: Option<&str>,
) -> Result<bool, DaemonError> {
    let LocalDaemonResponse::SessionHistoryOutline {
        agents,
        notices,
        remaining_agent_ids,
    } = response
    else {
        return Ok(false);
    };
    if outline_response_byte_len(agents, notices, remaining_agent_ids)? <= budget_bytes {
        return Ok(false);
    }

    if let Some(preferred) = preferred_agent_id {
        if let Some(pos) = agents.iter().position(|agent| agent.agent_id == preferred) {
            if pos > 0 {
                let target = agents.remove(pos);
                agents.insert(0, target);
            }
        }
    }

    if agents.is_empty() {
        if !notices.is_empty()
            && outline_response_byte_len(agents, notices, remaining_agent_ids)? > budget_bytes
        {
            notices.clear();
        }
        return Ok(true);
    }

    let id_costs = agents
        .iter()
        .map(|agent| json_byte_len(&agent.agent_id).map(|len| len.saturating_add(1)))
        .collect::<Result<Vec<_>, _>>()?;
    let existing_remaining_bytes =
        remaining_agent_ids
            .iter()
            .try_fold(0usize, |acc, id| -> Result<usize, DaemonError> {
                Ok(acc.saturating_add(json_byte_len(id)?.saturating_add(1)))
            })?;
    let mut spilled_ids_bytes: usize = id_costs.iter().sum();

    let mut base_envelope = outline_response_byte_len(&[], notices, &[])?;
    let initial_remaining_overhead = if agents.len() > 1 || !remaining_agent_ids.is_empty() {
        REMAINING_AGENT_IDS_FIELD_OVERHEAD_BYTES
            .saturating_add(existing_remaining_bytes)
            .saturating_add(spilled_ids_bytes.saturating_sub(id_costs[0]))
    } else {
        0
    };
    if !notices.is_empty()
        && base_envelope.saturating_add(initial_remaining_overhead) >= budget_bytes
    {
        notices.clear();
        base_envelope = outline_response_byte_len(&[], notices, &[])?;
    }

    let incoming = std::mem::take(agents);
    let mut packed = Vec::with_capacity(incoming.len());
    let mut spilled_ids = Vec::new();
    let mut used_bytes = base_envelope;

    let mut iter = incoming.into_iter().enumerate();
    if let Some((index, mut first)) = iter.next() {
        spilled_ids_bytes = spilled_ids_bytes.saturating_sub(id_costs[index]);
        let has_remaining_after = iter.len() > 0 || !remaining_agent_ids.is_empty();
        let remaining_overhead = if has_remaining_after {
            REMAINING_AGENT_IDS_FIELD_OVERHEAD_BYTES
                .saturating_add(existing_remaining_bytes)
                .saturating_add(spilled_ids_bytes)
        } else {
            0
        };
        let first_budget =
            budget_bytes.saturating_sub(used_bytes.saturating_add(remaining_overhead));
        fit_single_agent_to_budget(&mut first, first_budget, false)?;
        let first_bytes = json_byte_len(&first)?;
        used_bytes = used_bytes.saturating_add(first_bytes);
        packed.push(first);
    }

    while let Some((index, agent)) = iter.next() {
        let agent_bytes = json_byte_len(&agent)?.saturating_add(1);
        let next_spilled_bytes = spilled_ids_bytes.saturating_sub(id_costs[index]);
        let has_remaining_after = iter.len() > 0 || !remaining_agent_ids.is_empty();
        let remaining_overhead = if has_remaining_after {
            REMAINING_AGENT_IDS_FIELD_OVERHEAD_BYTES
                .saturating_add(existing_remaining_bytes)
                .saturating_add(next_spilled_bytes)
        } else {
            0
        };
        if used_bytes
            .saturating_add(agent_bytes)
            .saturating_add(remaining_overhead)
            <= budget_bytes
        {
            spilled_ids_bytes = next_spilled_bytes;
            used_bytes = used_bytes.saturating_add(agent_bytes);
            packed.push(agent);
        } else {
            spilled_ids.push(agent.agent_id);
            for (_, rest) in iter {
                spilled_ids.push(rest.agent_id);
            }
            break;
        }
    }

    *agents = packed;
    if !spilled_ids.is_empty() {
        let mut seen = BTreeSet::new();
        let mut merged_remaining =
            Vec::with_capacity(spilled_ids.len() + remaining_agent_ids.len());
        for id in spilled_ids.into_iter().chain(remaining_agent_ids.drain(..)) {
            if seen.insert(id.clone()) {
                merged_remaining.push(id);
            }
        }
        *remaining_agent_ids = merged_remaining;
    }

    Ok(true)
}

/// Shrinks a single `SessionHistoryOutlineAgent` in place so its serialized JSON fits within
/// `budget_bytes`. Never invoked on small Rooms that already fit.
pub fn fit_single_agent_to_budget(
    agent: &mut SessionHistoryOutlineAgent,
    budget_bytes: usize,
    preserve_joining_turn: bool,
) -> Result<bool, DaemonError> {
    if json_byte_len(agent)? <= budget_bytes {
        return Ok(false);
    }

    // Pass 0: prefetched blob contents are always optional.
    if agent.prefetched_blobs.is_some() {
        agent.prefetched_blobs = None;
        if json_byte_len(agent)? <= budget_bytes {
            return Ok(true);
        }
    }

    // Pass 1: strip optional blob previews BEFORE dropping any entries or turns.
    let mut stripped_preview = false;
    for turn in &mut agent.turns {
        for blob in &mut turn.blobs {
            if blob.preview.take().is_some() {
                stripped_preview = true;
            }
        }
    }
    if stripped_preview {
        agent.delta_cursor = None;
        agent.turn_deltas = None;
        if json_byte_len(agent)? <= budget_bytes {
            return Ok(true);
        }
    }

    // Cap overly long blob summaries by UTF-8 bytes (not chars) before shedding turns.
    let mut shortened_summary = false;
    for turn in &mut agent.turns {
        for blob in &mut turn.blobs {
            if blob.summary.len() > COMPACT_FALLBACK_SUMMARY_BYTES {
                blob.summary = truncate_utf8_bytes_with_ellipsis(
                    &blob.summary,
                    COMPACT_FALLBACK_SUMMARY_BYTES,
                );
                shortened_summary = true;
            }
        }
    }
    if shortened_summary {
        agent.delta_cursor = None;
        agent.turn_deltas = None;
        if json_byte_len(agent)? <= budget_bytes {
            return Ok(true);
        }
    }

    // Pass 2: drop oldest turns down to `min_turns` (`2` on live refreshes to keep the join anchor).
    let min_turns = if preserve_joining_turn { 2 } else { 1 };
    while agent.turns.len() > min_turns && json_byte_len(agent)? > budget_bytes {
        drop_oldest_turn(agent);
    }
    if json_byte_len(agent)? <= budget_bytes {
        return Ok(true);
    }

    // Pass 3: on a 2-turn live refresh, trim the joining turn (`turns[0]`) first so the newest
    // turn stays whole; before dropping the joining turn, strip oversized inline attachment
    // previews/payloads (older turn first, then newest) so a large picture never resets the page.
    if preserve_joining_turn && agent.turns.len() == 2 {
        split_oldest_turn_to_budget(agent, budget_bytes)?;
        if json_byte_len(agent)? <= budget_bytes {
            return Ok(true);
        }
        if strip_turn_attachments(&mut agent.turns[0]) {
            agent.delta_cursor = None;
            agent.turn_deltas = None;
            if json_byte_len(agent)? <= budget_bytes {
                return Ok(true);
            }
        }
        if strip_turn_attachments(&mut agent.turns[1]) {
            agent.delta_cursor = None;
            agent.turn_deltas = None;
            if json_byte_len(agent)? <= budget_bytes {
                return Ok(true);
            }
        }
        drop_oldest_turn(agent);
        if json_byte_len(agent)? <= budget_bytes {
            return Ok(true);
        }
    }

    // Pass 4: single remaining turn — split along a clean sequence boundary.
    if agent.turns.len() == 1 && json_byte_len(agent)? > budget_bytes {
        split_oldest_turn_to_budget(agent, budget_bytes)?;
        if json_byte_len(agent)? <= budget_bytes {
            return Ok(true);
        }
    }

    // Pass 5: a single remaining prompt, summary, entry, attachment, or notice alone still exceeds
    // budget. Shrink oversized text by JSON/UTF-8 bytes with a truncation mark and blob link so
    // opening it loads the full text through `GetSessionHistoryBlobContent`.
    shrink_oversized_single_agent_fields(agent, budget_bytes)?;
    Ok(true)
}

#[derive(Clone, Copy)]
enum TurnItemKind {
    Entry(usize),
    Blob(usize),
}

struct TurnItem {
    kind: TurnItemKind,
    seq_start: u64,
    seq_end: u64,
    byte_len: usize,
}

fn drop_oldest_turn(agent: &mut SessionHistoryOutlineAgent) {
    agent.turns.remove(0);
    let oldest_prompt_seq = agent.turns[0].user_prompt.entry_index as u64;
    agent.next_cursor = Some(SessionHistoryOutlineCursor {
        before_sequence: oldest_prompt_seq,
    });
    agent.notices.clear();
    agent.delta_cursor = None;
    agent.turn_deltas = None;
}

fn split_oldest_turn_to_budget(
    agent: &mut SessionHistoryOutlineAgent,
    target_bytes: usize,
) -> Result<bool, DaemonError> {
    let before_bytes = json_byte_len(agent)?;
    if before_bytes <= target_bytes || agent.turns.is_empty() {
        return Ok(false);
    }

    agent.notices.clear();
    agent.delta_cursor = None;
    agent.turn_deltas = None;

    let prompt_seq = agent.turns[0].user_prompt.entry_index as u64;
    let items = collect_turn_items(&agent.turns[0])?;

    if items.len() > 1 {
        let base_bytes = measure_turn_shell_bytes(agent)?;
        let item_budget = target_bytes.saturating_sub(base_bytes);

        let mut suffix_bytes = 0usize;
        let mut min_idx = items.len();
        for index in (0..items.len()).rev() {
            let next_bytes = suffix_bytes.saturating_add(items[index].byte_len + 1);
            if next_bytes > item_budget && min_idx < items.len() {
                break;
            }
            suffix_bytes = next_bytes;
            min_idx = index;
        }

        let mut prefix_max_end = Vec::with_capacity(items.len());
        let mut running_max = 0u64;
        for item in &items {
            prefix_max_end.push(running_max);
            running_max = running_max.max(item.seq_end);
        }

        let start_search = min_idx.max(1);
        let clean_cut = (start_search..items.len())
            .find(|&k| prefix_max_end[k] < items[k].seq_start && items[k].seq_start > prompt_seq);
        let cut_index = clean_cut
            .or_else(|| (start_search..items.len()).find(|&k| items[k].seq_start > prompt_seq));

        if let Some(k) = cut_index {
            let cut_seq = items[k].seq_start;
            let is_clean = clean_cut.is_some();
            let turn = &mut agent.turns[0];
            turn.entries
                .retain(|entry| (entry.entry_index as u64) >= cut_seq);
            turn.blobs.retain(|blob| {
                blob.sequence_start >= cut_seq
                    || (!is_clean && blob.sequence_start < cut_seq && blob.sequence_end >= cut_seq)
            });
            agent.next_cursor = Some(SessionHistoryOutlineCursor {
                before_sequence: cut_seq,
            });
        }
    }

    while json_byte_len(agent)? > target_bytes {
        let remaining = collect_turn_items(&agent.turns[0])?;
        if remaining.len() <= 1 {
            break;
        }
        let next_cut = remaining[1].seq_start;
        if next_cut <= prompt_seq {
            break;
        }
        let turn = &mut agent.turns[0];
        match remaining[0].kind {
            TurnItemKind::Entry(entry_idx) => {
                turn.entries.remove(entry_idx);
            }
            TurnItemKind::Blob(blob_idx) => {
                turn.blobs.remove(blob_idx);
            }
        }
        agent.next_cursor = Some(SessionHistoryOutlineCursor {
            before_sequence: next_cut,
        });
    }

    if agent.turns.len() > 1 && json_byte_len(agent)? > target_bytes {
        agent.turns[0].summary = None;
    }

    Ok(json_byte_len(agent)? < before_bytes)
}

fn shrink_oversized_single_agent_fields(
    agent: &mut SessionHistoryOutlineAgent,
    budget_bytes: usize,
) -> Result<(), DaemonError> {
    agent.delta_cursor = None;
    agent.turn_deltas = None;

    if agent.turns.is_empty() {
        while agent.notices.len() > 1 && json_byte_len(agent)? > budget_bytes {
            agent.notices.remove(0);
        }
        let current = json_byte_len(agent)?;
        if current > budget_bytes {
            if let Some(notice) = agent.notices.first_mut() {
                let text_bytes = json_byte_len(&notice.entry.text)?;
                let target = text_bytes.saturating_sub(current.saturating_sub(budget_bytes));
                truncate_page_entry_text(notice, target)?;
            }
        }
        return Ok(());
    }

    agent.notices.clear();

    // Strip oversized inline attachment previews/payloads if still over budget.
    if json_byte_len(agent)? > budget_bytes {
        if let Some(turn) = agent.turns.first_mut() {
            strip_turn_attachments(turn);
        }
    }

    // Iteratively shorten the largest text field (entry, summary, or user_prompt) by JSON/UTF-8
    // bytes while ensuring a backing blob exists so opening the truncated text loads it in full.
    for _ in 0..8 {
        let current = json_byte_len(agent)?;
        if current <= budget_bytes {
            break;
        }
        let Some(turn) = agent.turns.first_mut() else {
            break;
        };
        let excess = current.saturating_sub(budget_bytes);

        enum TextSlot {
            Prompt,
            Summary,
            Entry(usize),
        }

        let mut largest: Option<(TextSlot, usize)> = None;
        let mut consider = |slot: TextSlot, text: &str| -> Result<(), DaemonError> {
            if text.is_empty() {
                return Ok(());
            }
            let len = json_byte_len(text)?;
            if largest.as_ref().is_none_or(|(_, best)| len > *best) {
                largest = Some((slot, len));
            }
            Ok(())
        };
        consider(TextSlot::Prompt, &turn.user_prompt.entry.text)?;
        if let Some(summary) = &turn.summary {
            consider(TextSlot::Summary, &summary.entry.text)?;
        }
        for (idx, entry) in turn.entries.iter().enumerate() {
            consider(TextSlot::Entry(idx), &entry.entry.text)?;
        }

        let Some((slot, text_json_bytes)) = largest else {
            break;
        };

        let needs_blob = match slot {
            TextSlot::Prompt => !has_covering_blob(&turn.blobs, &turn.user_prompt),
            TextSlot::Summary => turn
                .summary
                .as_ref()
                .is_some_and(|summary| !has_covering_blob(&turn.blobs, summary)),
            TextSlot::Entry(idx) => !has_covering_blob(&turn.blobs, &turn.entries[idx]),
        };
        let blob_reserve = if needs_blob { 384 } else { 0 };
        let target_text_bytes = text_json_bytes.saturating_sub(excess.saturating_add(blob_reserve));

        match slot {
            TextSlot::Prompt => {
                truncate_page_entry_text(&mut turn.user_prompt, target_text_bytes)?;
                ensure_truncated_row_blob(&mut turn.blobs, &turn.user_prompt);
            }
            TextSlot::Summary => {
                if let Some(summary) = turn.summary.as_mut() {
                    truncate_page_entry_text(summary, target_text_bytes)?;
                    ensure_truncated_row_blob(&mut turn.blobs, summary);
                }
            }
            TextSlot::Entry(idx) => {
                let entry = &mut turn.entries[idx];
                truncate_page_entry_text(entry, target_text_bytes)?;
                ensure_truncated_row_blob(&mut turn.blobs, entry);
            }
        }
    }

    Ok(())
}

fn strip_turn_attachments(turn: &mut SessionHistoryOutlineTurn) -> bool {
    let mut stripped = strip_oversized_attachments(&mut turn.user_prompt, &mut turn.blobs);
    for entry in &mut turn.entries {
        if strip_oversized_attachments(entry, &mut turn.blobs) {
            stripped = true;
        }
    }
    if let Some(summary) = turn.summary.as_mut() {
        if strip_oversized_attachments(summary, &mut turn.blobs) {
            stripped = true;
        }
    }
    stripped
}

fn strip_oversized_attachments(
    row: &mut SessionHistoryPageEntry,
    blobs: &mut Vec<SessionHistoryOutlineBlob>,
) -> bool {
    let mut stripped = false;
    for attachment in &mut row.entry.attachments {
        if attachment.preview_url.take().is_some() {
            stripped = true;
        }
        if attachment.contents_base64.take().is_some() {
            stripped = true;
        }
    }
    if stripped {
        ensure_truncated_row_blob(blobs, row);
    }
    stripped
}

fn truncate_page_entry_text(
    row: &mut SessionHistoryPageEntry,
    max_json_bytes: usize,
) -> Result<(), DaemonError> {
    let original_chars = row.total_chars.max(row.entry.text.chars().count());
    let truncated = truncate_text_to_json_bytes(&row.entry.text, max_json_bytes)?;
    let truncated_chars = truncated.chars().count();
    row.entry.text = truncated;
    row.fragment_start = 0;
    row.fragment_end = truncated_chars;
    row.total_chars = original_chars;
    if truncated_chars < original_chars {
        row.sequence_byte_lengths.clear();
        row.sequence_indices.clear();
    }
    Ok(())
}

fn has_covering_blob(blobs: &[SessionHistoryOutlineBlob], row: &SessionHistoryPageEntry) -> bool {
    let seq = row.entry_index as u64;
    blobs.iter().any(|blob| {
        blob.kind == row.entry.kind && blob.sequence_start <= seq && seq <= blob.sequence_end
    })
}

fn ensure_truncated_row_blob(
    blobs: &mut Vec<SessionHistoryOutlineBlob>,
    row: &SessionHistoryPageEntry,
) {
    if has_covering_blob(blobs, row) {
        return;
    }
    let seq_start = row.entry_index as u64;
    let seq_end = row.sequence_end.unwrap_or(row.entry_index) as u64;
    blobs.push(SessionHistoryOutlineBlob {
        blob_id: super::projection::blob_id(seq_start, seq_end),
        revision: format!("truncated:{seq_start}:{seq_end}:{}", row.total_chars),
        steering: false,
        kind: row.entry.kind,
        title: truncated_blob_title(row.entry.kind),
        summary: truncate_utf8_bytes_with_ellipsis(&row.entry.text, 96),
        sequence_start: seq_start,
        sequence_end: seq_end,
        entry_count: 1,
        total_chars: row.total_chars,
        timestamp_ms: row.entry.timestamp_ms,
        preview: None,
    });
    blobs.sort_by(|left, right| {
        (left.sequence_start, left.sequence_end, &left.blob_id).cmp(&(
            right.sequence_start,
            right.sequence_end,
            &right.blob_id,
        ))
    });
}

fn truncated_blob_title(kind: SessionHistoryEntryKind) -> String {
    match kind {
        SessionHistoryEntryKind::UserPrompt => "prompt".to_string(),
        SessionHistoryEntryKind::ProviderOutput => "assistant output".to_string(),
        SessionHistoryEntryKind::ProviderReasoning => "thinking".to_string(),
        SessionHistoryEntryKind::ProviderTool => "1 tool called".to_string(),
        SessionHistoryEntryKind::ProviderError => "error".to_string(),
        SessionHistoryEntryKind::ProviderStatus => "status".to_string(),
        SessionHistoryEntryKind::ContextCompacted => "context compacted".to_string(),
        SessionHistoryEntryKind::Notice => "note".to_string(),
    }
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn truncate_utf8_bytes_with_ellipsis(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let cut = floor_char_boundary(text, max_bytes);
    format!("{}…", &text[..cut])
}

fn truncate_text_to_json_bytes(text: &str, max_json_bytes: usize) -> Result<String, DaemonError> {
    if json_byte_len(text)? <= max_json_bytes {
        return Ok(text.to_string());
    }
    let mut lo = 0usize;
    let mut hi = text.len();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let boundary = floor_char_boundary(text, mid);
        if boundary == lo {
            let next = text[lo..]
                .chars()
                .next()
                .map_or(lo, |ch| lo + ch.len_utf8());
            if next <= hi && json_byte_len(&text[..next])? <= max_json_bytes {
                lo = next;
            }
            break;
        }
        if json_byte_len(&text[..boundary])? <= max_json_bytes {
            lo = boundary;
        } else {
            hi = boundary.saturating_sub(1);
        }
    }
    Ok(text[..lo].to_string())
}

fn collect_turn_items(turn: &SessionHistoryOutlineTurn) -> Result<Vec<TurnItem>, DaemonError> {
    let mut items = Vec::with_capacity(turn.entries.len() + turn.blobs.len());
    for (index, entry) in turn.entries.iter().enumerate() {
        let seq_start = entry.entry_index as u64;
        let seq_end = entry.sequence_end.unwrap_or(entry.entry_index) as u64;
        items.push(TurnItem {
            kind: TurnItemKind::Entry(index),
            seq_start,
            seq_end,
            byte_len: json_byte_len(entry)?,
        });
    }
    for (index, blob) in turn.blobs.iter().enumerate() {
        items.push(TurnItem {
            kind: TurnItemKind::Blob(index),
            seq_start: blob.sequence_start,
            seq_end: blob.sequence_end,
            byte_len: json_byte_len(blob)?,
        });
    }
    items.sort_by_key(|item| {
        (
            item.seq_start,
            matches!(item.kind, TurnItemKind::Blob(_)),
            item.seq_end,
        )
    });
    Ok(items)
}

fn measure_turn_shell_bytes(agent: &SessionHistoryOutlineAgent) -> Result<usize, DaemonError> {
    let turn = &agent.turns[0];
    let shell_turn = SessionHistoryOutlineTurn {
        turn_id: turn.turn_id.clone(),
        prompt_id: turn.prompt_id.clone(),
        prompt_origin: turn.prompt_origin,
        system_prompt: turn.system_prompt,
        external_provider: turn.external_provider.clone(),
        external_provider_session_id: turn.external_provider_session_id.clone(),
        external_provider_turn_id: turn.external_provider_turn_id.clone(),
        started_at_ms: turn.started_at_ms,
        lifecycle: turn.lifecycle,
        outcome: turn.outcome.clone(),
        completed_at_ms: turn.completed_at_ms,
        user_prompt: turn.user_prompt.clone(),
        entries: Vec::new(),
        summary: turn.summary.clone(),
        blobs: Vec::new(),
    };
    let mut turns = Vec::with_capacity(agent.turns.len());
    turns.push(shell_turn);
    turns.extend(agent.turns[1..].iter().cloned());
    let shell_agent = SessionHistoryOutlineAgent {
        agent_id: agent.agent_id.clone(),
        turns,
        notices: Vec::new(),
        delta_cursor: None,
        turn_deltas: None,
        next_cursor: Some(SessionHistoryOutlineCursor {
            before_sequence: u64::MAX,
        }),
        prefetched_blobs: None,
    };
    json_byte_len(&shell_agent)
}
