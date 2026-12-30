// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Loaded lazily when a Room opens or hits the relay reply ceiling so the cold
// desktop entry bundle pays near-zero bytes for split-turn merging and older-kernel fallback.
import type {
  SessionHistoryOutlineAgent,
  SessionHistoryOutlineBlob,
  SessionHistoryOutlineTurn,
} from "@chariox/kernel-transport/session-history-requests"

/** True when the kernel or relay refused a reply for exceeding the 1 MiB relay ceiling. */
export function isReplyTooLargeError(error: unknown): boolean {
  if (!error || typeof error !== "object") return false
  const code = (error as { readonly code?: unknown }).code
  if (code === "reply_too_large") return true
  const message = error instanceof Error ? error.message : String((error as { readonly message?: unknown }).message ?? "")
  return /reply_too_large|larger than one relay reply/i.test(message)
}

function entryIndexOf(row: unknown): number | null {
  if (!row || typeof row !== "object") return null
  const index = (row as { readonly entry_index?: unknown }).entry_index
  return typeof index === "number" && Number.isFinite(index) ? index : null
}

function maxTurnSequence(turn: SessionHistoryOutlineTurn): number {
  let max = entryIndexOf(turn.user_prompt) ?? -1
  const summarySeq = entryIndexOf(turn.summary)
  if (summarySeq !== null && summarySeq > max) max = summarySeq
  for (const row of turn.entries ?? []) {
    const seq = entryIndexOf(row)
    if (seq !== null && seq > max) max = seq
  }
  for (const blob of turn.blobs ?? []) {
    if (blob.sequence_end > max) max = blob.sequence_end
  }
  return max
}

/**
 * When a live refresh (`older = false`) returns a split tail starting at `splitCutoff`,
 * `previousTurns` is only contiguous with it if our held copy of that oldest turn already
 * reaches `splitCutoff - 1`. Otherwise there is an unloaded gap in the middle of the turn,
 * so the caller must rebase to `agent.next_cursor` instead of stitching across the gap.
 */
export function isSplitTailContiguous(
  existingTurns: readonly SessionHistoryOutlineTurn[],
  agent: SessionHistoryOutlineAgent,
): boolean {
  const oldest = agent.turns?.[0]
  if (!oldest || agent.next_cursor == null) return true
  const promptSeq = entryIndexOf(oldest.user_prompt)
  const splitCutoff = agent.next_cursor.before_sequence
  if (promptSeq === null || splitCutoff <= promptSeq) return true
  const existing = existingTurns.find(turn => turn.turn_id === oldest.turn_id)
  if (!existing) return false
  return maxTurnSequence(existing) >= splitCutoff - 1
}

/**
 * Merges two pieces of the same `turn_id` produced when a single oversized turn
 * was split across outline pages along a clean sequence boundary.
 *
 * - `older = true`: `existing` is the newer tail already held; `incoming` is an older slice.
 * - `older = false`: `incoming` is the authoritative newer tail from `splitCutoff` onward,
 *   while `existing` retains any older items strictly before `splitCutoff`.
 */
export function mergeSplitTurn(
  existing: SessionHistoryOutlineTurn,
  incoming: SessionHistoryOutlineTurn,
  older: boolean,
  splitCutoff: number | null,
): SessionHistoryOutlineTurn {
  if (!older && splitCutoff === null) return incoming
  const newer = older ? existing : incoming
  const earlier = older ? incoming : existing

  const entryByIndex = new Map<number, unknown>()
  const addEntries = (rows: readonly unknown[] | undefined, maxExclusive: number | null) => {
    for (const row of rows ?? []) {
      const idx = entryIndexOf(row)
      if (idx === null) continue
      if (maxExclusive !== null && idx >= maxExclusive) continue
      entryByIndex.set(idx, row)
    }
  }
  addEntries(earlier.entries, older ? null : splitCutoff)
  addEntries(newer.entries, null)
  const mergedEntries = [...entryByIndex.entries()]
    .sort((a, b) => a[0] - b[0])
    .map(([, row]) => row)

  const blobById = new Map<string, SessionHistoryOutlineBlob>()
  const addBlobs = (blobs: readonly SessionHistoryOutlineBlob[] | undefined, maxExclusive: number | null) => {
    for (const blob of blobs ?? []) {
      if (maxExclusive !== null && blob.sequence_end >= maxExclusive) continue
      blobById.set(blob.blob_id, blob)
    }
  }
  addBlobs(earlier.blobs, older ? null : splitCutoff)
  addBlobs(newer.blobs, null)

  // Drop narrower/earlier snapshots of a straddling blob whose span starts at the same sequence
  // and was superseded by a wider completed span of the same kind (e.g. [11, 11] vs [11, 95]).
  const candidateBlobs = [...blobById.values()]
  const mergedBlobs = candidateBlobs
    .filter(blob => !candidateBlobs.some(other =>
      other !== blob
      && other.kind === blob.kind
      && other.sequence_start === blob.sequence_start
      && other.sequence_end > blob.sequence_end,
    ))
    .sort((a, b) =>
      a.sequence_start - b.sequence_start
      || a.sequence_end - b.sequence_end
      || a.blob_id.localeCompare(b.blob_id),
    )

  return {
    ...earlier,
    ...newer,
    user_prompt: newer.user_prompt ?? earlier.user_prompt,
    summary: newer.summary !== undefined ? newer.summary : earlier.summary,
    entries: mergedEntries,
    blobs: mergedBlobs,
  }
}

/**
 * Merges incoming outline turns into `turns` (keyed by `turn_id`), preserving earlier pieces
 * of any turn that was split across pages while letting unsplit live refreshes replace cleanly.
 */
export function mergeOutlineTurns(
  existingTurns: readonly SessionHistoryOutlineTurn[],
  agent: SessionHistoryOutlineAgent,
  older: boolean,
): readonly SessionHistoryOutlineTurn[] {
  const turns = new Map(existingTurns.map(turn => [turn.turn_id, turn]))
  const incomingTurns = agent.turns ?? []
  const nextCutoff = !older && agent.next_cursor != null ? agent.next_cursor.before_sequence : null
  for (let i = 0; i < incomingTurns.length; i++) {
    const turn = incomingTurns[i]!
    const existing = turns.get(turn.turn_id)
    if (!existing) {
      turns.set(turn.turn_id, turn)
      continue
    }
    const promptSeq = entryIndexOf(turn.user_prompt) ?? entryIndexOf(existing.user_prompt)
    const splitCutoff = older
      ? null
      : (i === 0 && nextCutoff !== null && (promptSeq === null || nextCutoff > promptSeq) ? nextCutoff : null)
    turns.set(turn.turn_id, mergeSplitTurn(existing, turn, older, splitCutoff))
  }
  return [...turns.values()].sort((a, b) => a.started_at_ms - b.started_at_ms || a.turn_id.localeCompare(b.turn_id))
}

/**
 * Executes a single outline or attach request and, if an older kernel refuses with
 * `reply_too_large`, retries once with the smaller request (never looping).
 */
export async function sendWithSingleSmallerFallback<T>(
  primary: () => Promise<T>,
  smaller: () => Promise<T>,
): Promise<T> {
  try {
    return await primary()
  } catch (error) {
    if (!isReplyTooLargeError(error)) throw error
    return await smaller()
  }
}
