// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Landing 10 peek: an agent's transcript as titled rows, then one row's content by pages, from the kernel's
// one projection (the same rows the pane draws). Kernels before this protocol do not have it.
export const agentPeekMinimumProtocolVersion = 1009

export type AgentTranscriptEntryKind = "prompt" | "assistant" | "thinking" | "tool_call" | "wait" | "error" | "notice"
export type AgentTranscriptEntryStatus = "running" | "completed" | "failed" | "cancelled" | "timed_out"

export type AgentTranscriptTitle = {
  readonly entry_id: string
  readonly kind: AgentTranscriptEntryKind
  readonly title: string
  readonly status: AgentTranscriptEntryStatus
  readonly at_ms: number
  readonly duration_ms?: number
  readonly chars: number
}

export type AgentTranscriptPeek = {
  readonly agent_id: string
  readonly entries: readonly AgentTranscriptTitle[]
  readonly before?: string
}

export type AgentTranscriptEntryPage = {
  readonly entry_id: string
  readonly kind: AgentTranscriptEntryKind
  readonly title: string
  readonly offset: number
  readonly text: string
  readonly total_chars: number
  readonly next_offset?: number
}

export function peekAgentTranscriptRequest(sessionId: string, agentId: string, limit?: number, before?: string) {
  return {
    PeekAgentTranscript: {
      session_id: sessionId,
      agent_id: agentId,
      ...(limit === undefined ? {} : { limit }),
      ...(before === undefined ? {} : { before }),
    },
  }
}

export function readAgentTranscriptEntryRequest(sessionId: string, agentId: string, entryId: string, offset = 0, limit?: number) {
  return {
    ReadAgentTranscriptEntry: {
      session_id: sessionId,
      agent_id: agentId,
      entry_id: entryId,
      offset,
      ...(limit === undefined ? {} : { limit }),
    },
  }
}

const KINDS = new Set<string>(["prompt", "assistant", "thinking", "tool_call", "wait", "error", "notice"])
const STATUSES = new Set<string>(["running", "completed", "failed", "cancelled", "timed_out"])
const record = (value: unknown): Record<string, unknown> | null => value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null
const count = (value: unknown) => typeof value === "number" && Number.isInteger(value) && value >= 0

function validTitle(value: unknown): value is AgentTranscriptTitle {
  const row = record(value)
  return !!row && typeof row.entry_id === "string" && KINDS.has(row.kind as string) && typeof row.title === "string"
    && STATUSES.has(row.status as string) && count(row.at_ms) && count(row.chars) && (row.duration_ms === undefined || count(row.duration_ms))
}

export function parseAgentTranscriptPeekResponse(response: Record<string, unknown>): AgentTranscriptPeek {
  const peek = record(record(response.AgentTranscriptPeek)?.peek)
  if (!peek || typeof peek.agent_id !== "string" || !Array.isArray(peek.entries) || !peek.entries.every(validTitle)
    || (peek.before !== undefined && typeof peek.before !== "string")) {
    throw new Error("machine did not return an agent transcript peek")
  }
  return peek as unknown as AgentTranscriptPeek
}

export function parseAgentTranscriptEntryPageResponse(response: Record<string, unknown>, expectedEntryId: string): AgentTranscriptEntryPage {
  const page = record(record(response.AgentTranscriptEntryPage)?.page)
  if (!page || page.entry_id !== expectedEntryId || !KINDS.has(page.kind as string) || typeof page.title !== "string"
    || typeof page.text !== "string" || !count(page.offset) || !count(page.total_chars)
    || (page.next_offset !== undefined && !count(page.next_offset))) {
    throw new Error("machine did not return the agent transcript entry")
  }
  return page as unknown as AgentTranscriptEntryPage
}
