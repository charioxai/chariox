// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { readTurnOutcome } from "./turn-outcome.js"
import type { SessionHistoryOutline, SessionHistoryOutlineAgent, SessionHistoryOutlineTurn, SessionHistoryOutlineBlob, SessionHistoryOutlineCursor, SessionHistoryBlobContent } from "@chariox/kernel-transport/session-history-requests"
import { restoreHistoryOutlineTurns } from "./history-outline-delta.js"
import { expandHistoryPageSequences } from "./history-page-sequences.js"

export function parseSessionHistoryOutlineResponse(
  response: Record<string, unknown>,
  bases?: ReadonlyMap<string, SessionHistoryOutlineAgent>,
): SessionHistoryOutline {
  const payload = response.SessionHistoryOutline
  if (!payload || typeof payload !== "object") {
    throw new Error("machine did not return session history")
  }
  const agents = (payload as { readonly agents?: unknown }).agents
  const notices = (payload as { readonly notices?: unknown }).notices
  const remaining = (payload as { readonly remaining_agent_ids?: unknown }).remaining_agent_ids
  if (
    !Array.isArray(agents)
    || agents.some((agent) => !validHistoryAgent(agent))
    || (notices !== undefined && (!Array.isArray(notices) || notices.some((notice) => !validHistoryNotice(notice))))
    || (remaining !== undefined && (!Array.isArray(remaining) || remaining.some((id) => typeof id !== "string")))
  ) {
    throw new Error("session history payload is malformed")
  }
  return {
    ...(payload as SessionHistoryOutline),
    agents: (agents as SessionHistoryOutlineAgent[]).map(({ turn_deltas, ...agent }) => {
      const turns = turn_deltas === undefined
        ? agent.turns
        : restoreHistoryOutlineTurns(turn_deltas, bases?.get(agent.agent_id)?.turns)
      if (turn_deltas !== undefined && turns && !turns.every(validHistoryTurn)) throw new Error("session history turns are malformed")
      const normalizedTurns = turns ? normalizeHistoryTurns(turns) : undefined
      return {
        ...agent,
        ...(normalizedTurns ? { turns: normalizedTurns } : {}),
        ...(agent.prefetched_blobs ? { prefetched_blobs: agent.prefetched_blobs.map(normalizeHistoryBlob) } : {}),
      }
    }),
  }
}

function normalizeHistoryTurns(turns: readonly SessionHistoryOutlineTurn[]): readonly SessionHistoryOutlineTurn[] {
  let changed = false
  const next = turns.map(turn => {
    const outcome = readTurnOutcome(turn.outcome)
    if (!outcome) return turn
    const prev = turn.outcome as unknown as Record<string, unknown> | undefined
    if (
      prev &&
      typeof prev === "object" &&
      Object.keys(prev).length === 3 &&
      prev.kind === outcome.kind &&
      prev.retryable === outcome.retryable &&
      prev.reason === outcome.reason
    ) {
      return turn
    }
    changed = true
    return { ...turn, outcome }
  })
  return changed ? next : turns
}

export function parseSessionHistoryBlobContentResponse(
  response: Record<string, unknown>,
  expectedBlobId: string,
): SessionHistoryBlobContent {
  const payload = response.SessionHistoryBlobContent
  if (!payload || typeof payload !== "object") {
    throw new Error("machine did not return session history blob")
  }
  const record = payload as { readonly blob_id?: unknown; readonly entries?: unknown }
  if (record.blob_id !== expectedBlobId || !Array.isArray(record.entries)) {
    throw new Error("session history blob payload is malformed")
  }
  return normalizeHistoryBlob(payload as SessionHistoryBlobContent)
}

export function normalizeHistoryBlob(blob: SessionHistoryBlobContent): SessionHistoryBlobContent {
  if (!Array.isArray(blob.entries)) throw new Error("session history blob payload is malformed")
  return { ...blob, entries: blob.entries.flatMap(expandHistoryPageSequences) }
}

export function historyPageEntryRecord(pageEntry: unknown): Record<string, unknown> | null {
  if (!pageEntry || typeof pageEntry !== "object") {
    return null
  }
  const entry = (pageEntry as Record<string, unknown>).entry
  return entry && typeof entry === "object" ? entry as Record<string, unknown> : null
}

function validHistoryNotice(notice: unknown): boolean {
  if (!notice || typeof notice !== "object") return false
  const entryIndex = (notice as { readonly entry_index?: unknown }).entry_index
  return typeof entryIndex === "number" && Number.isFinite(entryIndex) && historyPageEntryRecord(notice) !== null
}

function validHistoryAgent(agent: unknown): agent is SessionHistoryOutlineAgent {
  if (!agent || typeof agent !== "object") {
    return false
  }
  const record = agent as { readonly agent_id?: unknown; readonly turns?: unknown; readonly notices?: unknown; readonly next_cursor?: unknown; readonly delta_cursor?: unknown }
  return typeof record.agent_id === "string"
    && (record.turns === undefined || (Array.isArray(record.turns) && record.turns.every(validHistoryTurn)))
    && (record.notices === undefined || (Array.isArray(record.notices) && record.notices.every(validHistoryNotice)))
    && validHistoryCursor(record.next_cursor)
    && validDeltaCursor(record.delta_cursor)
}

function validHistoryTurn(turn: unknown): turn is SessionHistoryOutlineTurn {
  if (!turn || typeof turn !== "object") {
    return false
  }
  const record = turn as {
    readonly turn_id?: unknown
    readonly started_at_ms?: unknown
    readonly entries?: unknown
    readonly blobs?: unknown
  }
  return typeof record.turn_id === "string"
    && finiteNumber(record.started_at_ms)
    && validHistoryTurnLifecycle((turn as { readonly lifecycle?: unknown }).lifecycle)
    && (record.entries === undefined || Array.isArray(record.entries))
    && (record.blobs === undefined || (Array.isArray(record.blobs) && record.blobs.every(validHistoryBlob)))
}

function validHistoryBlob(blob: unknown): blob is SessionHistoryOutlineBlob {
  if (!blob || typeof blob !== "object") {
    return false
  }
  const record = blob as Record<string, unknown>
  return typeof record.blob_id === "string"
    && typeof record.kind === "string"
    && typeof record.title === "string"
    && typeof record.summary === "string"
    && finiteNumber(record.sequence_start)
    && finiteNumber(record.sequence_end)
    && finiteNumber(record.entry_count)
    && finiteNumber(record.total_chars)
    && finiteNumber(record.timestamp_ms)
    && (record.revision === undefined || typeof record.revision === "string")
    && (record.preview === undefined || record.preview === null || typeof record.preview === "string")
}

function validDeltaCursor(cursor: unknown): boolean {
  if (cursor === undefined) return true
  if (!cursor || typeof cursor !== "object") return false
  const { after_sequence, revision } = cursor as Record<string, unknown>
  return typeof after_sequence === "number" && Number.isSafeInteger(after_sequence)
    && after_sequence >= 0 && typeof revision === "string"
}

function validHistoryCursor(cursor: unknown): cursor is SessionHistoryOutlineCursor | null | undefined {
  if (cursor === undefined || cursor === null) {
    return true
  }
  return typeof cursor === "object"
    && finiteNumber((cursor as { readonly before_sequence?: unknown }).before_sequence)
}

function validHistoryTurnLifecycle(lifecycle: unknown): boolean {
  return lifecycle === undefined
    || lifecycle === "open"
    || lifecycle === "completed"
    || lifecycle === "cancelled"
    || lifecycle === "failed"
}

function finiteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value)
}
