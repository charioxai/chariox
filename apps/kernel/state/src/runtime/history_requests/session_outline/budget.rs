//! Byte-budget shaping for `SessionHistoryOutline` and `SessionViewAttached` replies.
//!
//! Keeps every reply safely below the 1 MiB relay ceiling without raising the ceiling
//! or changing the wire protocol: drops oldest turns first, then splits an oversized
//! single turn along a clean sequence boundary into an intra-turn `next_cursor`, and
//! (for `AttachSessionView` with a very large `SessionState`) drops non-preferred
//! agent outlines so the client fetches them via separate outline requests.

use std::collections::BTreeSet;
use std::io::{self, Write};

use serde::Serialize;

use crate::error::DaemonError;
use crate::local::{
    LocalDaemonResponse, SessionHistoryOutlineAgent, SessionHistoryOutlineCursor,
    SessionHistoryOutlineTurn,
};
use crate::session_history_page::SessionHistoryPageEntry;

/// Target serialized ceiling for `LocalDaemonResponse::SessionHistoryOutline`.
/// Leaves headroom below the 1 MiB relay reply limit for envelope overhead.
pub const OUTLINE_REPLY_BUDGET_BYTES: usize = 768 * 1024;

/// Target serialized ceiling for `LocalDaemonResponse::SessionViewAttached`
/// (which bundles `attachment`, `state`, and `history` in one reply).
pub const ATTACH_VIEW_REPLY_BUDGET_BYTES: usize = 900 * 1024;

/// Maximum summary length retained when a single blob still exceeds the turn budget
/// after stripping its preview.
const COMPACT_FALLBACK_SUMMARY_CHARS: usize = 256;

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

pub fn json_byte_len<T: Serialize>(value: &T) -> Result<usize, DaemonError> {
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
}

fn slice_is_empty<T>(items: &[T]) -> bool {
    items.is_empty()
}

pub fn outline_response_byte_len(
    agents: &[SessionHistoryOutlineAgent],
    notices: &[SessionHistoryPageEntry],
) -> Result<usize, DaemonError> {
    json_byte_len(&OutlineResponseWire {
        body: OutlineResponseWireBody { agents, notices },
    })
}

/// Shrinks a `LocalDaemonResponse::SessionHistoryOutline` in place so its serialized JSON
/// stays within `budget_bytes`. Returns `true` if any trimming was required.
pub fn fit_outline_response_to_budget(
    response: &mut LocalDaemonResponse,
    budget_bytes: usize,
    preferred_agent_id: Option<&str>,
    allow_drop_agents: bool,
) -> Result<bool, DaemonError> {
    let LocalDaemonResponse::SessionHistoryOutline { agents, notices } = response else {
        return Ok(false);
    };
    fit_outline_to_budget(
        agents,
        notices,
        budget_bytes,
        preferred_agent_id,
        allow_drop_agents,
        false,
    )
}

/// Shrinks outline `agents` and room `notices` in place so the serialized
/// `LocalDaemonResponse::SessionHistoryOutline` fits within `budget_bytes`.
/// Normal rooms that already fit take a single zero-allocation counting pass.
///
/// When `preserve_joining_turn` is true (a live refresh requesting `>= 2` turns), Pass 1 keeps
/// at least two turns per multi-turn agent and Pass 2a trims the older joining turn (`turns[0]`)
/// down to its newest tail instead of dropping it, so clients stay contiguous with earlier turns
/// already on screen. Only if the latest turn alone still exceeds the budget does Pass 2b drop
/// the joining turn and split the newest turn.
pub fn fit_outline_to_budget(
    agents: &mut Vec<SessionHistoryOutlineAgent>,
    notices: &mut Vec<SessionHistoryPageEntry>,
    budget_bytes: usize,
    preferred_agent_id: Option<&str>,
    allow_drop_agents: bool,
    preserve_joining_turn: bool,
) -> Result<bool, DaemonError> {
    if outline_response_byte_len(agents, notices)? <= budget_bytes {
        return Ok(false);
    }

    // Pass 0: prefetched blob content is always optional; drop it before dropping turns.
    for agent in agents.iter_mut() {
        if agent.prefetched_blobs.is_some() {
            agent.prefetched_blobs = None;
        }
    }
    if outline_response_byte_len(agents, notices)? <= budget_bytes {
        return Ok(true);
    }

    // Pass 1: drop oldest turns from the largest multi-turn agent until within budget
    // or every remaining agent holds at most `min_turns` turns (`2` for live refreshes so
    // the joining turn stays attached to what is already on screen).
    let min_turns = if preserve_joining_turn { 2 } else { 1 };
    drop_oldest_turns_down_to(agents, notices, budget_bytes, preferred_agent_id, min_turns)?;
    if outline_response_byte_len(agents, notices)? <= budget_bytes {
        return Ok(true);
    }

    // Pass 2a: on live refreshes, trim each oversized agent's joining turn (`turns[0]`) down to
    // its newest tail while keeping the live newest turn (`turns[1]`) intact.
    if preserve_joining_turn {
        split_oversized_turns(agents, notices, budget_bytes, SplitMode::JoiningTurnOnly)?;
        if outline_response_byte_len(agents, notices)? <= budget_bytes {
            return Ok(true);
        }
    }

    // Pass 2b / Pass 2: shrink one largest splittable agent at a time. When a 2-turn live-refresh
    // agent is still the largest over-budget agent, trim its joining turn first if possible, else
    // drop ONLY that agent's joining turn and immediately split its newest turn before touching
    // any smaller agent.
    split_oversized_turns(
        agents,
        notices,
        budget_bytes,
        SplitMode::AllowDropJoiningAndSplit,
    )?;

    // Pass 3: extreme tight-budget fallback (e.g. `AttachSessionView` when `SessionState`
    // alone consumes almost the entire ceiling). Clear room notices first, then omit
    // non-preferred agents so the client loads them via separate outline requests.
    if outline_response_byte_len(agents, notices)? > budget_bytes && !notices.is_empty() {
        notices.clear();
    }
    if allow_drop_agents {
        while outline_response_byte_len(agents, notices)? > budget_bytes && !agents.is_empty() {
            let mut drop_index: Option<(usize, bool, usize)> = None;
            for (index, agent) in agents.iter().enumerate() {
                let is_preferred = preferred_agent_id == Some(agent.agent_id.as_str());
                let bytes = json_byte_len(agent)?;
                let better = match drop_index {
                    None => true,
                    Some((_, best_preferred, best_bytes)) => {
                        (best_preferred && !is_preferred)
                            || (is_preferred == best_preferred && bytes > best_bytes)
                    }
                };
                if better {
                    drop_index = Some((index, is_preferred, bytes));
                }
            }
            let Some((index, _, _)) = drop_index else {
                break;
            };
            agents.remove(index);
        }
    }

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

fn drop_oldest_turns_down_to(
    agents: &mut [SessionHistoryOutlineAgent],
    notices: &[SessionHistoryPageEntry],
    budget_bytes: usize,
    preferred_agent_id: Option<&str>,
    min_turns: usize,
) -> Result<(), DaemonError> {
    loop {
        if outline_response_byte_len(agents, notices)? <= budget_bytes {
            return Ok(());
        }
        let mut best: Option<(usize, bool, usize)> = None;
        for (index, agent) in agents.iter().enumerate() {
            if agent.turns.len() <= min_turns {
                continue;
            }
            let bytes = json_byte_len(agent)?;
            let is_preferred = preferred_agent_id == Some(agent.agent_id.as_str());
            let better = match best {
                None => true,
                Some((_, best_preferred, best_bytes)) => {
                    (best_preferred && !is_preferred && bytes.saturating_mul(2) >= best_bytes)
                        || (is_preferred == best_preferred && bytes > best_bytes)
                        || (!is_preferred && bytes > best_bytes)
                }
            };
            if better {
                best = Some((index, is_preferred, bytes));
            }
        }
        let Some((index, _, _)) = best else {
            return Ok(());
        };
        drop_oldest_turn(&mut agents[index]);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplitMode {
    JoiningTurnOnly,
    AllowDropJoiningAndSplit,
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

fn water_filled_fair_share(
    budget_bytes: usize,
    envelope_bytes: usize,
    agent_sizes: &[usize],
    fixed_indices: &BTreeSet<usize>,
) -> usize {
    let mut fixed_bytes = envelope_bytes;
    let mut active: Vec<usize> = Vec::with_capacity(agent_sizes.len());
    for (index, &size) in agent_sizes.iter().enumerate() {
        if fixed_indices.contains(&index) {
            fixed_bytes = fixed_bytes.saturating_add(size);
        } else {
            active.push(size);
        }
    }
    loop {
        if active.is_empty() {
            return 0;
        }
        let share = budget_bytes.saturating_sub(fixed_bytes) / active.len();
        let mut next_active = Vec::with_capacity(active.len());
        let mut absorbed = false;
        for size in active {
            if size <= share {
                fixed_bytes = fixed_bytes.saturating_add(size);
                absorbed = true;
            } else {
                next_active.push(size);
            }
        }
        active = next_active;
        if !absorbed {
            return share;
        }
    }
}

fn split_oversized_turns(
    agents: &mut [SessionHistoryOutlineAgent],
    notices: &[SessionHistoryPageEntry],
    budget_bytes: usize,
    mode: SplitMode,
) -> Result<(), DaemonError> {
    let mut unsplittable = BTreeSet::new();
    let empty_fixed = BTreeSet::new();
    loop {
        let total_bytes = outline_response_byte_len(agents, notices)?;
        if total_bytes <= budget_bytes {
            return Ok(());
        }
        let mut agent_sizes = Vec::with_capacity(agents.len());
        let mut sum_agent_bytes = 0usize;
        let mut best: Option<(usize, usize)> = None;
        for (index, agent) in agents.iter().enumerate() {
            let bytes = json_byte_len(agent)?;
            agent_sizes.push(bytes);
            sum_agent_bytes = sum_agent_bytes.saturating_add(bytes);
            let eligible = match mode {
                SplitMode::JoiningTurnOnly => agent.turns.len() == 2,
                SplitMode::AllowDropJoiningAndSplit => {
                    agent.turns.len() == 1 || agent.turns.len() == 2
                }
            };
            if !eligible || unsplittable.contains(&index) {
                continue;
            }
            if best.is_none_or(|(_, best_bytes)| bytes > best_bytes) {
                best = Some((index, bytes));
            }
        }
        let Some((index, agent_bytes)) = best else {
            return Ok(());
        };
        let envelope_bytes = total_bytes.saturating_sub(sum_agent_bytes);
        let other_bytes = total_bytes.saturating_sub(agent_bytes);
        // In JoiningTurnOnly, agents skipped because their newest turn alone is oversized will
        // still be split in AllowDropJoiningAndSplit, so do not treat them as fixed costs here.
        let fair_share = match mode {
            SplitMode::JoiningTurnOnly => {
                water_filled_fair_share(budget_bytes, envelope_bytes, &agent_sizes, &empty_fixed)
            }
            SplitMode::AllowDropJoiningAndSplit => {
                let mut fixed = unsplittable.clone();
                for (i, agent) in agents.iter().enumerate() {
                    if agent.turns.is_empty() || agent.turns.len() > 2 {
                        fixed.insert(i);
                    }
                }
                water_filled_fair_share(budget_bytes, envelope_bytes, &agent_sizes, &fixed)
            }
        };
        let target_bytes = if other_bytes >= budget_bytes {
            fair_share
        } else {
            budget_bytes.saturating_sub(other_bytes)
        };
        let agent = &mut agents[index];
        let shrunk = match mode {
            SplitMode::JoiningTurnOnly => split_oldest_turn_to_budget(agent, target_bytes)?,
            SplitMode::AllowDropJoiningAndSplit => {
                let before = json_byte_len(agent)?;
                let mut changed = split_oldest_turn_to_budget(agent, target_bytes)?;
                if agent.turns.len() == 2 && json_byte_len(agent)? > target_bytes {
                    drop_oldest_turn(agent);
                    split_oldest_turn_to_budget(agent, target_bytes)?;
                    changed = true;
                }
                changed && json_byte_len(agent)? < before
            }
        };
        if !shrunk {
            unsplittable.insert(index);
        }
    }
}

fn split_oldest_turn_to_budget(
    agent: &mut SessionHistoryOutlineAgent,
    target_bytes: usize,
) -> Result<bool, DaemonError> {
    let before_bytes = json_byte_len(agent)?;
    if before_bytes <= target_bytes || agent.turns.is_empty() {
        return Ok(false);
    }

    // Always drop turnless notices and stale deltas when trimming a turn.
    agent.notices.clear();
    agent.delta_cursor = None;
    agent.turn_deltas = None;

    let prompt_seq = agent.turns[0].user_prompt.entry_index as u64;
    let items = collect_turn_items(&agent.turns[0])?;

    if items.len() > 1 {
        let base_bytes = measure_turn_shell_bytes(agent)?;
        let item_budget = target_bytes.saturating_sub(base_bytes);

        // Walk newest-to-oldest to find the earliest suffix that fits `item_budget`,
        // always keeping at least the newest item so `before_sequence` advances.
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

        // Precompute `prefix_max_end[k] = max(items[0..k].seq_end)` so we can detect
        // clean cuts where no earlier blob straddles `cut_seq`.
        let mut prefix_max_end = Vec::with_capacity(items.len());
        let mut running_max = 0u64;
        for item in &items {
            prefix_max_end.push(running_max);
            running_max = running_max.max(item.seq_end);
        }

        // Prefer a clean cut `k >= min_idx.max(1)` with `cut_seq > prompt_seq`.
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

    // If the remaining piece still exceeds `target_bytes` (for instance, a single tool
    // call with a huge preview JSON object or a straddling blob), strip previews first.
    if json_byte_len(agent)? > target_bytes {
        let turn = &mut agent.turns[0];
        for blob in &mut turn.blobs {
            blob.preview = None;
        }
    }
    if json_byte_len(agent)? > target_bytes {
        let turn = &mut agent.turns[0];
        for blob in &mut turn.blobs {
            if blob.summary.chars().count() > COMPACT_FALLBACK_SUMMARY_CHARS {
                blob.summary = format!(
                    "{}…",
                    blob.summary
                        .chars()
                        .take(COMPACT_FALLBACK_SUMMARY_CHARS)
                        .collect::<String>()
                );
            }
        }
    }

    // If multiple items still remain (e.g. straddling blobs pushed us back over budget),
    // shed the oldest remaining item until only the newest survives.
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

    // For a joining turn (when a newer turn follows it), the client already holds its summary;
    // dropping an oversized summary preserves the join anchor while staying inside budget.
    if agent.turns.len() > 1 && json_byte_len(agent)? > target_bytes {
        agent.turns[0].summary = None;
    }

    let after_bytes = json_byte_len(agent)?;
    Ok(after_bytes < before_bytes)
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
