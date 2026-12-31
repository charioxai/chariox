// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Loaded lazily when a Room opens or hits the relay reply ceiling so the cold
// desktop entry bundle pays near-zero bytes for split-turn merging and relay-ceiling error checks.
import type {
  SessionHistoryOutline,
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

function entrySequenceEndOf(row: unknown): number | null {
  if (!row || typeof row !== "object") return null
  const end = (row as { readonly sequence_end?: unknown }).sequence_end
  if (typeof end === "number" && Number.isFinite(end)) return end
  return entryIndexOf(row)
}

function maxTurnSequence(turn: SessionHistoryOutlineTurn): number {
  let max = entrySequenceEndOf(turn.user_prompt) ?? -1
  const summarySeq = entrySequenceEndOf(turn.summary)
  if (summarySeq !== null && summarySeq > max) max = summarySeq
  for (const row of turn.entries ?? []) {
    const seq = entrySequenceEndOf(row)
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
    summary: newer.summary ?? earlier.summary,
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
 * Resolves the next `cursor` after merging a non-older outline reply into `retained`.
 * Preserves `retained.cursor` when `retained` reaches older turns than `incoming`,
 * and clears or advances a stale intra-turn split cursor when `incoming` delivers
 * the full start of `retained`'s oldest turn (or earlier turns).
 */
export function resolveMergedOutlineCursor(
  retainedTurns: readonly SessionHistoryOutlineTurn[],
  retainedCursor: SessionHistoryOutlineAgent["next_cursor"],
  agent: SessionHistoryOutlineAgent,
): SessionHistoryOutlineAgent["next_cursor"] {
  const incomingTurns = agent.turns ?? []
  const incomingCursor = agent.next_cursor ?? null
  if (retainedTurns.length === 0 || incomingTurns.length === 0) return retainedCursor ?? null
  const oldestRetained = retainedTurns[0]!
  const oldestIncoming = incomingTurns[0]!
  const coversRetainedStart =
    oldestIncoming.turn_id === oldestRetained.turn_id
    || (!retainedTurns.some(turn => turn.turn_id === oldestIncoming.turn_id)
      && oldestIncoming.started_at_ms <= oldestRetained.started_at_ms)
  if (!coversRetainedStart) return retainedCursor ?? null
  if (incomingCursor === null || retainedCursor == null) return null
  return incomingCursor.before_sequence < retainedCursor.before_sequence ? incomingCursor : retainedCursor
}

/** Places the preferred pane first while preserving relative order and deduplicating agent IDs. */
export function prioritizeOutlineAgentIds(
  agentIds: readonly string[],
  preferredAgentId?: string | null,
): string[] {
  const ordered: string[] = []
  const seen = new Set<string>()
  if (preferredAgentId && agentIds.includes(preferredAgentId)) {
    seen.add(preferredAgentId)
    ordered.push(preferredAgentId)
  }
  for (const id of agentIds) {
    if (!seen.has(id)) {
      seen.add(id)
      ordered.push(id)
    }
  }
  return ordered
}

export interface OutlinePartsLoadOptions {
  readonly initialAsked: readonly string[]
  readonly preferredAgentId?: string | null
  readonly includePrefetched: boolean
  readonly partialFailureOnly: boolean
  readonly firstResponse?: Record<string, unknown> | null
  readonly isCurrent: () => boolean
  readonly isActiveAgent: (agentId: string) => boolean
  readonly isFatalError: (error: unknown) => boolean
  readonly formatError: (error: unknown) => string
  readonly sendPart: (agentIds: readonly string[], includePrefetched: boolean, useDelta: boolean) => Promise<Record<string, unknown>>
  readonly parsePart: (response: Record<string, unknown>) => SessionHistoryOutline
  readonly mergePart: (outline: SessionHistoryOutline, asked: readonly string[], pageBlobs: boolean) => void
  readonly onPartError: (failedIds: readonly string[], message: string) => void
}

/**
 * Fetches `SessionHistoryOutline` replies part-by-part, following only the
 * `remaining_agent_ids` named by the previous reply. Always terminates: if a
 * follow-up part fails or makes no forward progress, already-loaded panes stay
 * shown and only the remaining panes receive a retryable error message.
 */
export async function runOutlinePartsLoad(
  options: OutlinePartsLoadOptions,
): Promise<{ readonly loaded: ReadonlySet<string>; readonly partialFailed: boolean }> {
  let nextIds = prioritizeOutlineAgentIds(options.initialAsked, options.preferredAgentId)
  const loaded = new Set<string>()
  let partIndex = 0
  while (nextIds.length > 0) {
    if (!options.isCurrent()) return { loaded, partialFailed: false }
    if (partIndex > 0) {
      nextIds = nextIds.filter(options.isActiveAgent)
      if (nextIds.length === 0) break
    }
    let response: Record<string, unknown>
    let pageBlobs = !options.includePrefetched
    try {
      if (partIndex === 0 && options.firstResponse != null) {
        response = options.firstResponse
      } else {
        try {
          response = await options.sendPart(nextIds, options.includePrefetched, true)
        } catch (error) {
          if (!options.includePrefetched || !options.isCurrent() || options.isFatalError(error)) throw error
          response = await options.sendPart(nextIds, false, false)
          pageBlobs = true
        }
      }
    } catch (error) {
      if (!options.isCurrent()) return { loaded, partialFailed: false }
      if (options.isFatalError(error)) throw error
      if (partIndex > 0 || loaded.size > 0 || options.partialFailureOnly) {
        options.onPartError(nextIds, `Could not load this agent's history: ${options.formatError(error)}`)
        return { loaded, partialFailed: true }
      }
      throw error
    }
    if (!options.isCurrent()) return { loaded, partialFailed: false }
    const outline = options.parsePart(response)
    options.mergePart(outline, nextIds, pageBlobs)
    const askedSet = new Set(nextIds)
    const returnedIds = new Set((outline.agents ?? []).map(agent => agent.agent_id))
    for (const id of returnedIds) {
      if (askedSet.has(id)) loaded.add(id)
    }
    const rawRemaining = outline.remaining_agent_ids ?? []
    const filteredRemaining: string[] = []
    const seenRemaining = new Set<string>()
    for (const id of rawRemaining) {
      if (askedSet.has(id) && !seenRemaining.has(id) && options.isActiveAgent(id)) {
        seenRemaining.add(id)
        filteredRemaining.push(id)
      }
    }
    if (filteredRemaining.length === 0) break
    const madeProgress =
      filteredRemaining.length < nextIds.length
      && [...returnedIds].some(id => askedSet.has(id) && !seenRemaining.has(id))
    if (!madeProgress) {
      options.onPartError(filteredRemaining, "Could not load this agent's history. Try again.")
      return { loaded, partialFailed: true }
    }
    nextIds = filteredRemaining
    partIndex += 1
  }
  return { loaded, partialFailed: false }
}
