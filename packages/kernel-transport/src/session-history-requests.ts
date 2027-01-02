// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { TurnOutcome } from "./turn-outcome.js"

export type SessionHistoryOutlineCursor = {
  readonly before_sequence: number
}

export type SessionHistoryOutlineDeltaCursor = {
  readonly after_sequence: number
  readonly revision: string
}

export type SessionHistoryOutline = {
  readonly agents?: readonly SessionHistoryOutlineAgent[]
  readonly notices?: readonly SessionHistoryPageEntry[]
  readonly remaining_agent_ids?: readonly string[]
}

export type SessionHistoryOutlineAgent = {
  readonly agent_id: string
  readonly turns?: readonly SessionHistoryOutlineTurn[]
  readonly notices?: readonly SessionHistoryPageEntry[]
  readonly delta_cursor?: SessionHistoryOutlineDeltaCursor
  readonly turn_deltas?: readonly SessionHistoryOutlineTurnDelta[]
  readonly next_cursor?: SessionHistoryOutlineCursor | null
  readonly prefetched_blobs?: readonly SessionHistoryBlobContent[]
}

export type SessionHistoryOutlineTurnDelta = {
  readonly header: SessionHistoryOutlineTurn | number
  readonly summary: SessionHistoryPageEntry | number | { readonly append_to: number; readonly suffix: SessionHistoryPageEntry } | null
  readonly entries: readonly unknown[]
  readonly blobs: readonly (SessionHistoryOutlineBlob | number)[]
}

export type SessionHistoryOutlineTurn = {
  readonly turn_id: string
  readonly prompt_id?: string | null
  readonly prompt_origin?: "chariox" | "external" | string | null
  /** The kernel started this turn itself (a wake or a trigger): its prompt is a system prompt. */
  readonly system_prompt?: boolean
  readonly external_provider?: string | null
  readonly external_provider_session_id?: string | null
  readonly external_provider_turn_id?: string | null
  readonly started_at_ms: number
  readonly lifecycle?: "open" | "completed" | "cancelled" | "failed"
  readonly outcome?: TurnOutcome
  readonly completed_at_ms?: number | null
  readonly user_prompt: unknown
  readonly entries?: readonly unknown[]
  readonly summary?: unknown | null
  readonly blobs?: readonly SessionHistoryOutlineBlob[]
}

export type SessionHistoryOutlineBlob = {
  readonly blob_id: string
  readonly revision?: string
  readonly kind: string
  readonly title: string
  readonly summary: string
  readonly sequence_start: number
  readonly sequence_end: number
  readonly entry_count: number
  readonly total_chars: number
  readonly timestamp_ms: number
  /** Protocol ≥508: a tool call's snapshot without output, or a thought's first line. */
  readonly preview?: string | null
  readonly steering?: boolean
}

export type SessionHistoryBlobContent = {
  readonly blob_id?: string
  readonly entries?: readonly unknown[]
}

export type SessionHistoryPageEntry = {
  readonly entry_index: number
  readonly sequence_end?: number
  readonly sequence_byte_lengths?: readonly number[]
  readonly sequence_indices?: readonly number[]
  readonly fragment_start: number
  readonly fragment_end: number
  readonly total_chars: number
  readonly entry: Record<string, unknown> & { readonly text: string }
}

export function getSessionHistoryOutlineRequest(
  sessionId: string,
  agentIds: readonly string[],
  latestPromptCount = 4,
  cursor: SessionHistoryOutlineCursor | null = null,
  includePrefetchedContent = false,
  afterSequence?: Readonly<Record<string, SessionHistoryOutlineDeltaCursor>>,
) {
  return {
    GetSessionHistoryOutline: {
      session_id: sessionId,
      agent_ids: agentIds,
      latest_prompt_count: latestPromptCount,
      cursor,
      ...(afterSequence ? { after_sequence: afterSequence } : {}),
      ...(includePrefetchedContent ? { include_prefetched_content: true } : {}),
    },
  }
}

export function getSessionHistoryBlobContentRequest(
  sessionId: string,
  agentId: string,
  blobId: string,
) {
  return {
    GetSessionHistoryBlobContent: {
      session_id: sessionId,
      agent_id: agentId,
      blob_id: blobId,
    },
  }
}

// The lane's protocol allocation that carries AttachSessionView, the bundled history options and the conditional catalog requests.
// Older kernels, whatever their number, keep the ordinary requests.
export const sessionHistoryBlobBatchMinimumProtocolVersion = 534

export function getSessionHistoryBlobContentsRequest(
  sessionId: string,
  agentId: string,
  blobIds: readonly string[],
) {
  return {
    GetSessionHistoryBlobContents: {
      session_id: sessionId,
      agent_id: agentId,
      blob_ids: [...blobIds],
    },
  }
}
