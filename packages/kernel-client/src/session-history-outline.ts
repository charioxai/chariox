import type {
  SessionHistoryEntry,
  SessionHistoryOutline,
  SessionHistoryOutlineBlob,
  SessionHistoryOutlineCursor,
  SessionHistoryOutlineTurn,
  SessionHistoryPageEntry,
  TranscriptEntry,
} from "./kernel-types.js"
import {
  kernelRecordTranscriptMetadata,
  presentTranscriptPromptMetadataFields,
} from "./transcript-entry-state.js"
import { providerTranscriptRoleForKind } from "./transcript-kind-role.js"
import { formatToolDisplay, type ToolDisplayIcon } from "@chariox/tool-display"

export type SessionHistoryCursorSelection = {
  readonly agentId: string
  readonly cursor: SessionHistoryOutlineCursor
} | null

export type SessionHistoryTranscriptRole = Exclude<TranscriptEntry["role"], "turn_toggle">

export type SessionHistoryOutlineTurnItem<
  TEntry extends SessionHistoryPageEntry = SessionHistoryPageEntry,
  TBlob extends SessionHistoryOutlineBlob = SessionHistoryOutlineBlob,
> =
  | {
    readonly kind: "entry"
    readonly sequence: number
    readonly entry: TEntry
  }
  | {
    readonly kind: "blob"
    readonly sequence: number
    readonly blob: TBlob
  }

export type SessionHistoryOutlineTurnLike = {
  readonly turn_id?: string | null | undefined
  readonly started_at_ms?: number | null | undefined
  readonly user_prompt: SessionHistoryPageEntry
}

export type SessionHistoryOutlineTurnItemsLike<
  TEntry extends SessionHistoryPageEntry = SessionHistoryPageEntry,
  TBlob extends SessionHistoryOutlineBlob = SessionHistoryOutlineBlob,
> = {
  readonly entries: readonly TEntry[]
  readonly summary?: TEntry | null | undefined
  readonly blobs: readonly TBlob[]
}

export type SessionHistoryOutlineTurnCompletionLike = {
  readonly completed_at_ms?: number | null | undefined
}

export type SessionHistoryOutlineTurnLifecycle = "open" | "completed" | "cancelled" | "failed"

export type SessionHistoryOutlineTurnLifecycleLike = {
  readonly lifecycle: SessionHistoryOutlineTurnLifecycle | string
}

export type SessionHistoryOutlineTurnKeyLike = {
  readonly prompt_id?: string | null | undefined
  readonly turn_id: string
  readonly user_prompt: Pick<SessionHistoryPageEntry, "entry_index">
}

export type SessionHistoryOutlineTurnPromptMetadata = {
  readonly promptOrigin?: string | null
  readonly sourceAttachmentId?: string | null
}

export function orderedSessionHistoryOutlineTurns<TTurn extends SessionHistoryOutlineTurnLike>(
  turns: readonly TTurn[],
): TTurn[] {
  return [...turns].sort((left, right) =>
    compareSessionHistoryOutlineTurns(left, right))
}

export function orderedSessionHistoryOutlineItems<
  TEntry extends SessionHistoryPageEntry,
  TBlob extends SessionHistoryOutlineBlob,
>(
  turn: SessionHistoryOutlineTurnItemsLike<TEntry, TBlob>,
): SessionHistoryOutlineTurnItem<TEntry, TBlob>[] {
  return [
    ...turn.entries.map((entry): SessionHistoryOutlineTurnItem<TEntry, TBlob> => ({
      kind: "entry",
      sequence: sessionHistoryPageEntryIndex(entry),
      entry,
    })),
    ...turn.blobs.map((blob): SessionHistoryOutlineTurnItem<TEntry, TBlob> => ({
      kind: "blob",
      sequence: sessionHistoryOutlineBlobSequenceStart(blob),
      blob,
    })),
    ...(turn.summary ? [{
      kind: "entry" as const,
      sequence: sessionHistoryPageEntryIndex(turn.summary),
      entry: turn.summary,
    }] : []),
  ].sort(compareSessionHistoryOutlineTurnItems)
}

export function sessionHistoryPageEntryIndex(pageEntry: Pick<SessionHistoryPageEntry, "entry_index">): number {
  return Number.isFinite(pageEntry.entry_index) ? pageEntry.entry_index : Number.MAX_SAFE_INTEGER
}

export function sessionHistoryOutlineBlobSequenceStart(blob: Pick<SessionHistoryOutlineBlob, "sequence_start">): number {
  return Number.isFinite(blob.sequence_start) ? blob.sequence_start : Number.MAX_SAFE_INTEGER
}

function compareSessionHistoryOutlineTurns<TTurn extends SessionHistoryOutlineTurnLike>(
  left: TTurn,
  right: TTurn,
): number {
  const sequenceDelta = sessionHistoryPageEntryIndex(left.user_prompt) - sessionHistoryPageEntryIndex(right.user_prompt)
  if (sequenceDelta !== 0) return sequenceDelta
  const startedDelta = finiteSortNumber(left.started_at_ms) - finiteSortNumber(right.started_at_ms)
  if (startedDelta !== 0) return startedDelta
  return stringSortKey(left.turn_id).localeCompare(stringSortKey(right.turn_id))
}

function compareSessionHistoryOutlineTurnItems<
  TEntry extends SessionHistoryPageEntry,
  TBlob extends SessionHistoryOutlineBlob,
>(
  left: SessionHistoryOutlineTurnItem<TEntry, TBlob>,
  right: SessionHistoryOutlineTurnItem<TEntry, TBlob>,
): number {
  const sequenceDelta = left.sequence - right.sequence
  if (sequenceDelta !== 0) return sequenceDelta
  const endDelta = sessionHistoryOutlineTurnItemEndSequence(left) - sessionHistoryOutlineTurnItemEndSequence(right)
  if (endDelta !== 0) return endDelta
  const kindDelta = sessionHistoryOutlineTurnItemKindRank(left) - sessionHistoryOutlineTurnItemKindRank(right)
  if (kindDelta !== 0) return kindDelta
  return sessionHistoryOutlineTurnItemStableKey(left)
    .localeCompare(sessionHistoryOutlineTurnItemStableKey(right))
}

function sessionHistoryOutlineTurnItemEndSequence(
  item: SessionHistoryOutlineTurnItem,
): number {
  if (item.kind === "blob") {
    return Number.isFinite(item.blob.sequence_end) ? item.blob.sequence_end : Number.MAX_SAFE_INTEGER
  }
  return sessionHistoryPageEntryIndex(item.entry)
}

function sessionHistoryOutlineTurnItemKindRank(item: SessionHistoryOutlineTurnItem): number {
  return item.kind === "entry" ? 0 : 1
}

function sessionHistoryOutlineTurnItemStableKey(item: SessionHistoryOutlineTurnItem): string {
  if (item.kind === "blob") {
    return item.blob.blob_id
  }
  const timestamp = finiteSortNumber(item.entry.entry.timestamp_ms)
  return `${timestamp}:${item.entry.entry.kind}:${item.entry.entry.text}`
}

function finiteSortNumber(value: number | null | undefined): number {
  return typeof value === "number" && Number.isFinite(value) ? value : Number.MAX_SAFE_INTEGER
}

function stringSortKey(value: string | null | undefined): string {
  return value ?? ""
}

export function sessionHistoryOutlineTurnDisplayId(
  turn: Pick<SessionHistoryOutlineTurn, "user_prompt">,
  turnIndex: number,
): number {
  const promptIndex = sessionHistoryPageEntryIndex(turn.user_prompt)
  if (Number.isFinite(promptIndex) && promptIndex < Number.MAX_SAFE_INTEGER) {
    return promptIndex + 1
  }
  const safeTurnIndex = Number.isFinite(turnIndex) ? Math.max(0, Math.trunc(turnIndex)) : 0
  return safeTurnIndex + 1
}

export function sessionHistoryOutlineTurnKey(
  agentId: string,
  turn: SessionHistoryOutlineTurnKeyLike,
): string {
  return `${agentId}:${turn.prompt_id ?? turn.turn_id}:${sessionHistoryPageEntryIndex(turn.user_prompt)}`
}

export function sessionHistoryOutlineTurnCompletedAtMs(
  turn: SessionHistoryOutlineTurnCompletionLike,
): number | null | undefined {
  if (!Object.prototype.hasOwnProperty.call(turn, "completed_at_ms")) {
    return undefined
  }
  return typeof turn.completed_at_ms === "number" && Number.isFinite(turn.completed_at_ms)
    ? turn.completed_at_ms
    : null
}

export function sessionHistoryOutlineTurnLifecycle(
  turn: SessionHistoryOutlineTurnLifecycleLike,
): SessionHistoryOutlineTurnLifecycle {
  if (turn.lifecycle === "completed" || turn.lifecycle === "cancelled" || turn.lifecycle === "failed") {
    return turn.lifecycle
  }
  return "open"
}

export function sessionHistoryOutlineTurnSourceAttachmentId(
  turn: Pick<SessionHistoryOutlineTurn, "user_prompt">,
): string | null | undefined {
  const entry = turn.user_prompt.entry
  if (!Object.prototype.hasOwnProperty.call(entry, "source_attachment_id")) {
    return undefined
  }
  return entry.source_attachment_id === undefined ? undefined : entry.source_attachment_id
}

export function sessionHistoryOutlineTurnPromptMetadata(
  turn: Pick<
    SessionHistoryOutlineTurn,
    | "prompt_id"
    | "prompt_origin"
    | "external_provider"
    | "external_provider_session_id"
    | "external_provider_turn_id"
    | "user_prompt"
  >,
): SessionHistoryOutlineTurnPromptMetadata {
  const sourceAttachmentId = sessionHistoryOutlineTurnSourceAttachmentId(turn)
  const metadata = presentTranscriptPromptMetadataFields(kernelRecordTranscriptMetadata({
    ...(Object.prototype.hasOwnProperty.call(turn, "prompt_origin")
      ? { prompt_origin: turn.prompt_origin }
      : {}),
    ...(sourceAttachmentId !== undefined ? { source_attachment_id: sourceAttachmentId } : {}),
  }))
  return {
    ...(metadata.promptOrigin !== undefined ? { promptOrigin: metadata.promptOrigin } : {}),
    ...(metadata.sourceAttachmentId !== undefined ? { sourceAttachmentId: metadata.sourceAttachmentId } : {}),
  }
}

export function sessionHistoryCursorForVisibleAgent(
  outline: SessionHistoryOutline,
  visibleAgentId: string | null,
): SessionHistoryCursorSelection {
  if (!visibleAgentId || !Array.isArray(outline?.agents)) {
    return null
  }
  const cursor = outline.agents.find((agent) => agent.agent_id === visibleAgentId)?.next_cursor
  return cursor ? { agentId: visibleAgentId, cursor } : null
}

export function sessionHistoryEntryKindTranscriptRole(
  kind: SessionHistoryEntry["kind"],
): SessionHistoryTranscriptRole {
  if (kind === "user_prompt") {
    return "user"
  }
  if (kind === "notice") {
    return "notice"
  }
  return providerTranscriptRoleForKind(kind)
}

// Title and summary of an unloaded outline blob. Protocol ≥508 kernels send a
// preview (a tool call's snapshot without output, or a thought's first line)
// so the row reads like the loaded one: "Ran ls -la · $ ls -la", "Thought".
export function sessionHistoryOutlineBlobDisplay(
  blob: Pick<SessionHistoryOutlineBlob, "kind" | "title" | "summary" | "preview">,
): { readonly title: string; readonly summary: string; readonly icon?: ToolDisplayIcon } {
  const preview = blob.preview?.trim()
  if (preview && blob.kind === "provider_reasoning") {
    return { title: "Thought", summary: preview.replace(/\*\*/g, "") }
  }
  if (preview && blob.kind === "provider_tool") {
    try {
      const snapshot = JSON.parse(preview) as Record<string, unknown>
      if (snapshot && typeof snapshot === "object" && !Array.isArray(snapshot)) {
        const toolId = typeof snapshot.id === "string"
          ? snapshot.id
          : typeof snapshot.call_id === "string"
            ? snapshot.call_id
            : ""
        const display = formatToolDisplay({ ...snapshot, id: toolId })
        return { title: display.title, summary: display.summary || blob.summary, icon: display.icon }
      }
    } catch {
      // fall back to the kernel's generic labels
    }
  }
  return { title: blob.title, summary: blob.summary }
}

// The provider tool call id an outline tool blob previews (protocol ≥508).
export function sessionHistoryOutlineBlobToolId(
  blob: Pick<SessionHistoryOutlineBlob, "kind" | "preview">,
): string | null {
  if (blob.kind !== "provider_tool" || !blob.preview) {
    return null
  }
  try {
    const parsed = JSON.parse(blob.preview) as unknown
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return null
    }
    const id = (parsed as { id?: unknown }).id
    return typeof id === "string" && id ? id : null
  } catch {
    return null
  }
}

export const SESSION_HISTORY_PREFETCH_BLOB_LIMIT = 64

// The blobs a client loads together with an outline, in one batch per agent
// (protocol ≥508): the latest turn's rows, so tool calls and thoughts open
// without another round trip, and every assistant-output blob, so answers read
// as text instead of placeholders.
export function sessionHistoryOutlinePrefetchBlobIds(
  agent: { readonly turns: readonly (SessionHistoryOutlineTurnLike & { readonly blobs: readonly Pick<SessionHistoryOutlineBlob, "blob_id" | "kind" | "steering">[] })[] },
): string[] {
  if (!Array.isArray(agent?.turns)) {
    return []
  }
  const turns = orderedSessionHistoryOutlineTurns(agent.turns).reverse()
  const latestBlobs: readonly Pick<SessionHistoryOutlineBlob, "blob_id" | "kind" | "steering">[] =
    Array.isArray(turns[0]?.blobs) ? turns[0].blobs : []
  const ids = new Set<string>(
    latestBlobs
      .filter((blob) => (blob.kind !== "user_prompt" || blob.steering) && typeof blob.blob_id === "string" && blob.blob_id.length > 0)
      .map((blob) => blob.blob_id),
  )
  for (const turn of turns) {
    if (!Array.isArray(turn.blobs)) continue
    for (const blob of turn.blobs) {
      if ((blob.kind === "provider_output" || blob.steering) && typeof blob.blob_id === "string" && blob.blob_id.length > 0) {
        ids.add(blob.blob_id)
      }
    }
  }
  return [...ids].slice(0, SESSION_HISTORY_PREFETCH_BLOB_LIMIT)
}
