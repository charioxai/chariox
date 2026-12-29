// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import {
  formatToolTranscriptUpdate,
  mergeToolTranscriptUpdate,
  parseToolTranscriptUpdate,
  type ToolTranscriptUpdate,
} from "@chariox/tool-display"
import {
  applyExternalProviderObservedTranscriptMetadata,
  externalProviderObservedIdentityFields,
  externalProviderObservedProviderStatusShouldRender,
  historyEntryExternalProviderObservedMetadata,
  promptOriginExternalProviderObservedMetadata,
  sessionHistoryEntryIsExternalProviderObserved,
  transcriptExternalProviderObservedTurnMetadata,
  type ExternalProviderObservedTranscriptFields,
} from "./external-provider-observation.js"
import { previewLineForSessionHistoryEntry } from "./session-history-preview.js"
import {
  cloneSessionHistoryPromptAttachments,
  mergeSessionHistoryPromptAttachments,
} from "./session-history-attachments.js"
import {
  applyTranscriptHistoryDeferral,
  markDeferredTranscriptHistoryEntries,
} from "./session-history-fragments.js"
import {
  mergePrependedTranscriptHistoryFragments,
  stitchPrependedTranscriptHistory,
} from "./transcript-history-stitching.js"
import {
  applyTranscriptDisplayState,
  type TranscriptHistoryTurnLifecycle,
} from "./transcript-display-state.js"
import {
  applyTranscriptPromptMetadata,
  presentTranscriptPromptMetadataFields,
  reindexTranscriptEntries,
  sessionHistoryEntryTranscriptMetadata,
  trimSingleTrailingNewline,
} from "./transcript-entry-state.js"
import { applyTranscriptProviderChunk } from "./transcript-stream-state.js"
import { providerTranscriptRoleForKind } from "./transcript-kind-role.js"
import {
  sessionHistoryEntryKindTranscriptRole,
  sessionHistoryOutlineBlobDisplay,
  sessionHistoryOutlineBlobToolId,
} from "./session-history-outline.js"
import {
  orderedSessionHistoryOutlineItems,
  orderedSessionHistoryOutlineTurns,
  sessionHistoryOutlineTurnCompletedAtMs,
  sessionHistoryOutlineTurnDisplayId,
  sessionHistoryOutlineTurnLifecycle,
  sessionHistoryOutlineTurnPromptMetadata,
  type SessionHistoryOutlineTurnPromptMetadata,
} from "./session-history-outline.js"
import { formatRuntimeNoticeMessage, runtimeNoticeShouldRenderInAgentPane } from "./runtime-notice.js"
import { mergeAdjacentSessionHistoryPageEntries } from "./session-history-page-entries.js"
import { expandSessionHistoryPageSequences } from "./session-history-page-sequences.js"
import type {
  SessionHistoryEntry,
  SessionHistoryExternalObservation,
  SessionHistoryBlobContent,
  SessionHistoryOutlineAgent,
  SessionHistoryOutlineBlob,
  SessionHistoryOutlineTurn,
  SessionHistoryPageEntry,
  SessionHistoryPromptAttachment,
  TranscriptEntry as KernelTranscriptEntry,
} from "./kernel-types.js"

export type SessionHistoryTranscriptEntry = KernelTranscriptEntry & {
  promptId?: string | null
  promptOrigin?: string | null
  sourceAttachmentId?: string | null
  attachments?: SessionHistoryPromptAttachment[]
  providerRunId?: string | null
  externalObservation?: SessionHistoryExternalObservation | null
  historyBlobId?: string
  historyBlobAgentId?: string
  historyBlobSourceId?: string
  historyBlobSourceAgentId?: string
  historyBlobLoaded?: boolean
  historyBlobLoading?: boolean
  historyBlobError?: string
  historyTurnCompletedAtMs?: number | null
  historyTurnLifecycle?: TranscriptHistoryTurnLifecycle
  turnTracking?: "none"
}

export type SessionHistoryTranscriptHydrateOptions = {
  promptId?: string | null
}

export type SessionHistoryBlobLoadTarget = {
  readonly agentId: string
  readonly blobId: string
}

export function applyHistoryTranscriptDeferral<TEntry extends SessionHistoryTranscriptEntry>(entry: TEntry): TEntry {
  return applyTranscriptHistoryDeferral(entry)
}

export function markDeferredHistoryTranscriptEntries<TEntry extends SessionHistoryTranscriptEntry>(
  items: TEntry[],
): TEntry[] {
  return markDeferredTranscriptHistoryEntries(items)
}

export function mergePrependedHistoryTranscriptFragments<TEntry extends SessionHistoryTranscriptEntry>(
  older: TEntry,
  newer: TEntry,
): TEntry {
  return mergePrependedTranscriptHistoryFragments(older, newer) as TEntry
}

export function stitchPrependedHistoryTranscript<TEntry extends SessionHistoryTranscriptEntry>(
  olderEntries: TEntry[],
  currentEntries: TEntry[],
): TEntry[] {
  return stitchPrependedTranscriptHistory(olderEntries, currentEntries) as TEntry[]
}

export function hydrateSessionHistoryTranscriptEntries(
  historyEntries: SessionHistoryPageEntry[],
  hydrateOptions: SessionHistoryTranscriptHydrateOptions = {},
): SessionHistoryTranscriptEntry[] {
  const mergedHistoryEntries = mergeAdjacentSessionHistoryPageEntries(historyEntries.flatMap(expandSessionHistoryPageSequences))
  let entries: SessionHistoryTranscriptEntry[] = []
  const tools = new Map<string, ToolTranscriptUpdate>()
  let nextId = 0
  let currentTurnId = 0

  const appendTranscriptEntry = (
    role: SessionHistoryTranscriptEntry["role"],
    chunk: string,
    options: SessionHistoryTranscriptMetadataOptions & {
      mergeKey?: string
      sourceText?: string
      emphasis?: SessionHistoryTranscriptEntry["emphasis"]
      turnId?: number
    } = {},
  ) => {
    const result = applyTranscriptProviderChunk(entries, {
      role,
      chunk,
      mergeKey: options.mergeKey,
      historyEntryIndex: options.historyEntryIndex,
      sourceText: options.sourceText,
      nextEntryId: nextId + 1,
      currentTurnId: options.turnId ?? null,
      providerRunId: options.providerRunId,
      mergeAdjacentUnkeyedRoles: ["reasoning"],
      metadata: {
        historySequence: options.historySequence,
        source: options.source,
        externalProvider: options.externalProvider,
        externalProviderSessionId: options.externalProviderSessionId,
        externalProviderTurnId: options.externalProviderTurnId,
        observedAtMs: options.observedAtMs,
        externalObservation: options.externalObservation,
        promptId: options.promptId,
        promptOrigin: options.promptOrigin,
        sourceAttachmentId: options.sourceAttachmentId,
      },
    })
    if (result.kind === "noop") {
      return
    }

    entries = result.entries as SessionHistoryTranscriptEntry[]
    if (result.updatedEntryId !== undefined) {
      nextId = Math.max(nextId, result.updatedEntryId)
    }
    const updatedEntry = result.updatedEntryId === undefined
      ? entries.at(-1)
      : entries.find((entry) => entry.id === result.updatedEntryId)
    if (!updatedEntry) {
      return
    }
    if (options.emphasis !== undefined) updatedEntry.emphasis = options.emphasis
    applySessionHistoryTranscriptMetadata(updatedEntry, options, {
      preserveExisting: result.kind === "merged",
    })
  }

  for (const pageEntry of mergedHistoryEntries) {
    const entryOptions: SessionHistoryTranscriptMetadataOptions & { turnId?: number } = {
      historyEntryIndex: pageEntry.entry_index,
      historyFragmentStart: pageEntry.fragment_start,
      historyFragmentEnd: pageEntry.fragment_end,
      historyTotalChars: pageEntry.total_chars,
      ...(!sessionHistoryEntryIsExternalProviderObserved(pageEntry.entry)
        && pageEntry.fragment_start === 0 && pageEntry.fragment_end === pageEntry.total_chars
        ? { historySequence: pageEntry.entry_index } : {}),
    }
    if (pageEntry.entry.provider_run_id !== undefined) entryOptions.providerRunId = pageEntry.entry.provider_run_id
    if (currentTurnId > 0) entryOptions.turnId = currentTurnId
    const observedOptions = historyEntryExternalProviderObservedMetadata(pageEntry.entry) ?? {}
    const identityOptions = historyEntryTranscriptIdentityOptions(pageEntry.entry, hydrateOptions.promptId)
    const role = sessionHistoryEntryKindTranscriptRole(pageEntry.entry.kind)
    switch (role) {
      case "user":
        currentTurnId = Math.max(currentTurnId + 1, (pageEntry.entry_index ?? 0) + 1)
        appendTranscriptEntry("user", trimSingleTrailingNewline(pageEntry.entry.text), {
          ...entryOptions,
          ...identityOptions,
          ...observedOptions,
          ...(pageEntry.entry.merge_key ? { mergeKey: pageEntry.entry.merge_key } : {}),
          turnId: currentTurnId,
        })
        break
      case "reasoning":
        appendTranscriptEntry("reasoning", pageEntry.entry.text, {
          ...entryOptions,
          ...identityOptions,
          ...observedOptions,
          ...(pageEntry.entry.merge_key ? { mergeKey: pageEntry.entry.merge_key } : {}),
        })
        break
      case "tool": {
        const parsed = parseToolTranscriptUpdate(pageEntry.entry.text)
        if (!parsed) {
          appendTranscriptEntry("tool", pageEntry.entry.text, {
            ...entryOptions,
            sourceText: pageEntry.entry.text,
            ...identityOptions,
            ...observedOptions,
          })
          break
        }
        const merged = mergeToolTranscriptUpdate(tools.get(parsed.id) ?? null, parsed)
        tools.set(parsed.id, merged)
        appendTranscriptEntry("tool", formatToolTranscriptUpdate(merged), {
          ...entryOptions,
          mergeKey: parsed.id,
          sourceText: pageEntry.entry.text,
          ...identityOptions,
          ...observedOptions,
        })
        break
      }
      case "error":
        appendTranscriptEntry("error", pageEntry.entry.text, {
          ...entryOptions,
          ...identityOptions,
          ...observedOptions,
          emphasis: "error",
        })
        break
      case "status":
        if (externalProviderObservedProviderStatusShouldRender(pageEntry.entry)) {
          appendTranscriptEntry("status", pageEntry.entry.text, {
            ...entryOptions,
            ...identityOptions,
            ...observedOptions,
          })
        }
        break
      case "compaction":
        // The running row and the finished row of one compaction share a merge key: the later state replaces.
        appendTranscriptEntry("compaction", pageEntry.entry.text, {
          ...entryOptions,
          ...identityOptions,
          ...observedOptions,
          ...(pageEntry.entry.merge_key ? { mergeKey: pageEntry.entry.merge_key } : {}),
        })
        break
      case "notice":
        if (!runtimeNoticeShouldRenderInAgentPane(pageEntry.entry.text, pageEntry.entry.notice_kind)) break
        appendTranscriptEntry("notice", formatRuntimeNoticeMessage(pageEntry.entry.text, { timestampMs: pageEntry.entry.timestamp_ms }), {
          ...entryOptions,
          ...identityOptions,
          ...observedOptions,
        })
        break
      case "assistant":
        appendTranscriptEntry("assistant", pageEntry.entry.text, {
          ...entryOptions,
          ...identityOptions,
          ...observedOptions,
          ...(pageEntry.entry.merge_key ? { mergeKey: pageEntry.entry.merge_key } : {}),
        })
        break
    }
  }

  return markDeferredHistoryTranscriptEntries(entries)
}

function outlineTurnStartSequence(turn: SessionHistoryOutlineTurn): number | null {
  const candidates = [
    ...(turn.user_prompt ? [turn.user_prompt.entry_index] : []),
    ...(turn.entries ?? []).map((entry) => entry.entry_index),
    ...(turn.blobs ?? []).map((blob) => blob.sequence_start),
  ]
  if (candidates.length === 0) {
    return null
  }
  const earliest = Math.min(...candidates)
  return Number.isFinite(earliest) ? earliest : null
}

function earliestOutlineTurnSequence(agent: SessionHistoryOutlineAgent): number | null {
  if (agent.next_cursor == null) {
    return null
  }
  const orderedTurns = orderedSessionHistoryOutlineTurns(agent.turns)
  if (orderedTurns.length === 0) {
    return null
  }
  const earliest = Math.min(
    ...orderedTurns
      .map((turn) => outlineTurnStartSequence(turn))
      .filter((sequence): sequence is number => sequence !== null),
  )
  return Number.isFinite(earliest) ? earliest : null
}

/** Room-wide notices older than the earliest loaded turn on a paginated page; held until the oldest page loads. */
export function deferredSessionHistoryRoomNotices(
  agent: SessionHistoryOutlineAgent,
  roomNotices?: readonly SessionHistoryPageEntry[],
): SessionHistoryPageEntry[] {
  if (!roomNotices?.length) {
    return []
  }
  const earliestTurnSeq = earliestOutlineTurnSequence(agent)
  if (earliestTurnSeq === null) {
    return []
  }
  return roomNotices.filter((entry) => entry.entry_index < earliestTurnSeq)
}

export function hydrateSessionHistoryOutlineAgentEntries(
  agent: SessionHistoryOutlineAgent & {
    /** Blob contents loaded with the outline: their rows replace the placeholders. */
    readonly loadedBlobs?: readonly SessionHistoryBlobContent[]
  },
  options: {
    /** Room-wide turn-less notices from SessionHistoryOutline.notices. */
    readonly roomNotices?: readonly SessionHistoryPageEntry[]
  } = {},
): SessionHistoryTranscriptEntry[] {
  const loadedBlobs = new Map((agent.loadedBlobs ?? []).map((content) => [content.blob_id, content.entries]))
  const entries: SessionHistoryTranscriptEntry[] = []
  let nextId = 0
  let activeTurnId: number | null = null

  const orderedTurns = orderedSessionHistoryOutlineTurns(agent.turns)
  const earliestTurnSeq = earliestOutlineTurnSequence(agent)
  const scopedRoomNotices = earliestTurnSeq !== null
    ? (options.roomNotices ?? []).filter((entry) => entry.entry_index >= earliestTurnSeq)
    : (options.roomNotices ?? [])

  const allNotices = deduplicateSortedNoticeEntries([
    ...(agent.notices ?? []),
    ...scopedRoomNotices,
  ])
  let nextNoticeIndex = 0
  const appendNoticesBefore = (limitSequence: number | null) => {
    const batch: SessionHistoryPageEntry[] = []
    while (
      nextNoticeIndex < allNotices.length
      && (limitSequence === null || allNotices[nextNoticeIndex]!.entry_index < limitSequence)
    ) {
      batch.push(allNotices[nextNoticeIndex]!)
      nextNoticeIndex += 1
    }
    if (batch.length > 0) {
      for (const entry of hydrateSessionHistoryTranscriptEntries(batch)) {
        entries.push({ ...entry, id: ++nextId, turnTracking: "none" })
      }
    }
  }

  orderedTurns.forEach((turn, turnIndex) => {
    const turnStartSeq = outlineTurnStartSequence(turn)
    if (turnStartSeq !== null) {
      appendNoticesBefore(turnStartSeq)
    }
    const turnId = sessionHistoryOutlineTurnDisplayId(turn, turnIndex)
    const completedAtMs = sessionHistoryOutlineTurnCompletedAtMs(turn)
    const lifecycle = sessionHistoryOutlineTurnLifecycle(turn)
    if (lifecycle === "open") {
      activeTurnId = turnId
    }
    const externalMetadata = outlineTurnExternalMetadata(turn)
    const promptMetadata = sessionHistoryOutlineTurnPromptMetadata(turn)
    const appendPageEntries = (pageEntries: SessionHistoryPageEntry[]) => {
      const hydratedEntries = hydrateSessionHistoryPageEntriesForTurn(
        pageEntries,
        turnId,
        turn.prompt_id ?? null,
      )
      for (const entry of hydratedEntries) {
        entries.push(applyOutlineTurnMetadata(
          applyOutlineTurnLifecycleMetadata({ ...entry, id: ++nextId }, completedAtMs, lifecycle),
          externalMetadata,
          promptMetadata,
        ))
      }
    }

    appendPageEntries([turn.user_prompt])
    let adjacentPageEntries: SessionHistoryPageEntry[] = []
    for (const item of orderedSessionHistoryOutlineItems(turn)) {
      const loaded = item.kind === "blob" ? loadedBlobs.get(item.blob.blob_id) : undefined
      if (loaded) {
        adjacentPageEntries.push(...loaded)
        continue
      }
      if (item.kind === "blob") {
        appendPageEntries(adjacentPageEntries)
        adjacentPageEntries = []
        entries.push(applyOutlineTurnMetadata(
          applyOutlineTurnLifecycleMetadata(
            outlineBlobTranscriptEntry(item.blob, agent.agent_id, turnId, turn.prompt_id ?? null, ++nextId),
            completedAtMs,
            lifecycle,
          ),
          externalMetadata,
          promptMetadata,
        ))
        continue
      }
      adjacentPageEntries.push(item.entry)
    }
    appendPageEntries(adjacentPageEntries)
  })

  appendNoticesBefore(null)

  return applyTranscriptDisplayState(entries, [], activeTurnId) as SessionHistoryTranscriptEntry[]
}

function deduplicateSortedNoticeEntries(
  entries: readonly SessionHistoryPageEntry[],
): SessionHistoryPageEntry[] {
  const bySequence = new Map<number, SessionHistoryPageEntry>()
  for (const entry of entries) {
    if (!bySequence.has(entry.entry_index)) {
      bySequence.set(entry.entry_index, entry)
    }
  }
  return [...bySequence.values()].sort((left, right) => left.entry_index - right.entry_index)
}

// Placeholders are keyed by blob id: entry ids are renumbered whenever an
// earlier blob in the transcript expands.
export function replaceSessionHistoryBlobPlaceholder(
  entries: SessionHistoryTranscriptEntry[],
  blobId: string,
  content: SessionHistoryBlobContent,
  collapsedTurnIds: readonly number[],
): SessionHistoryTranscriptEntry[] {
  const placeholder = entries.find((entry) => entry.historyBlobId === blobId)
  if (!placeholder) {
    return entries
  }
  const hydrated = hydrateHistoryPlaceholder(placeholder, content)
  const activeTurnId = transcriptHistoryTurnIsOpen(placeholder) ? placeholder.turnId ?? null : null
  const replaced = entries.flatMap((entry) => entry === placeholder ? hydrated : [entry])
  return applyTranscriptDisplayState(
    reindexTranscriptEntries(replaced, 0),
    collapsedTurnIds,
    activeTurnId,
  ) as SessionHistoryTranscriptEntry[]
}

// MP-08 / MP-10: materialize a batch in one pass, with one final reindex and
// display projection. Stable blob identities survive replacement of siblings.
export function replaceSessionHistoryBlobPlaceholders(
  entries: SessionHistoryTranscriptEntry[],
  contents: readonly { agentId: string; content: SessionHistoryBlobContent }[],
  collapsedTurnIds: readonly number[],
): SessionHistoryTranscriptEntry[] {
  const byBlob = new Map(contents.map(({ agentId, content }) => [agentId + ":" + content.blob_id, content]))
  const replaced = entries.flatMap((entry) => {
    const content = byBlob.get(entry.historyBlobAgentId + ":" + entry.historyBlobId)
    return content ? hydrateHistoryPlaceholder(entry, content) : [entry]
  })
  return applyTranscriptDisplayState(reindexTranscriptEntries(replaced, 0), collapsedTurnIds) as SessionHistoryTranscriptEntry[]
}

function hydrateHistoryPlaceholder(placeholder: SessionHistoryTranscriptEntry, content: SessionHistoryBlobContent): SessionHistoryTranscriptEntry[] {
  const turnId = placeholder.turnId
  const externalMetadata = transcriptEntryExternalMetadata(placeholder) ?? {}
  const promptMetadata: SessionHistoryOutlineTurnPromptMetadata = {
    ...(placeholder.promptOrigin !== undefined ? { promptOrigin: placeholder.promptOrigin } : {}),
    ...(placeholder.sourceAttachmentId !== undefined ? { sourceAttachmentId: placeholder.sourceAttachmentId } : {}),
  }
  const hydrated = hydrateSessionHistoryPageEntriesForTurn(content.entries, turnId, placeholder.promptId ?? null).map((entry) => {
    const next: SessionHistoryTranscriptEntry = {
      ...entry,
      blobCollapsed: false,
      historyBlobLoaded: true,
    }
    if (placeholder.historyBlobId) {
      next.historyBlobSourceId = placeholder.historyBlobId
    }
    if (placeholder.historyBlobAgentId) {
      next.historyBlobSourceAgentId = placeholder.historyBlobAgentId
    }
    return applyOutlineTurnMetadata(
      applyOutlineTurnLifecycleMetadata(next, placeholder.historyTurnCompletedAtMs, placeholder.historyTurnLifecycle),
      externalMetadata,
      promptMetadata,
    )
  })
  return hydrated
}

export function markSessionHistoryBlobLoading(
  entries: SessionHistoryTranscriptEntry[],
  blobId: string,
  loading: boolean,
  error?: string | null,
): SessionHistoryTranscriptEntry[] {
  return entries.map((entry) => {
    if (entry.historyBlobId !== blobId) {
      return entry
    }
    const next: SessionHistoryTranscriptEntry = {
      ...entry,
      historyBlobLoading: loading,
    }
    if (loading) {
      next.blobSummary = "loading..."
      delete next.historyBlobError
      return next
    }
    if (error) {
      next.historyBlobError = error
      next.blobSummary = `failed: ${error}`
      return next
    }
    delete next.historyBlobError
    return next
  })
}

export function resolveSessionHistoryBlobLoadTarget(
  entry: SessionHistoryTranscriptEntry | null | undefined,
  collapsed: boolean,
): SessionHistoryBlobLoadTarget | null {
  if (
    collapsed
    || !entry?.historyBlobId
    || entry.historyBlobLoaded === true
    || entry.historyBlobLoading === true
    || !entry.historyBlobAgentId
  ) {
    return null
  }
  return {
    agentId: entry.historyBlobAgentId,
    blobId: entry.historyBlobId,
  }
}

export function previewLineForHistoryTranscriptEntry(entry: SessionHistoryEntry): string | null {
  return previewLineForSessionHistoryEntry(entry)
}

function applySessionHistoryTranscriptMetadata(
  entry: SessionHistoryTranscriptEntry,
  options: SessionHistoryTranscriptMetadataOptions,
  applyOptions: { readonly preserveExisting?: boolean } = {},
) {
  if (options.providerRunId !== undefined) entry.providerRunId = options.providerRunId
  applyExternalProviderObservedTranscriptMetadata(entry, options)
  applyTranscriptPromptMetadata(entry, options, applyOptions)
  if (options.attachments !== undefined) {
    entry.attachments = mergeSessionHistoryPromptAttachments(entry.attachments, options.attachments)
  }
  if (options.historyEntryIndex !== undefined) entry.historyEntryIndex = options.historyEntryIndex
  if (options.historyFragmentStart !== undefined) entry.historyFragmentStart = options.historyFragmentStart
  if (options.historyFragmentEnd !== undefined) entry.historyFragmentEnd = options.historyFragmentEnd
  if (options.historyTotalChars !== undefined) entry.historyTotalChars = options.historyTotalChars
}

type SessionHistoryTranscriptMetadataOptions = {
  historySequence?: number
  providerRunId?: string | null | undefined
  source?: SessionHistoryTranscriptEntry["source"] | undefined
  externalProvider?: string | null | undefined
  externalProviderSessionId?: string | null | undefined
  externalProviderTurnId?: string | null | undefined
  observedAtMs?: number | null | undefined
  externalObservation?: SessionHistoryTranscriptEntry["externalObservation"] | undefined
  promptId?: string | null | undefined
  promptOrigin?: string | null | undefined
  sourceAttachmentId?: string | null | undefined
  attachments?: SessionHistoryTranscriptEntry["attachments"] | undefined
  historyEntryIndex?: number | undefined
  historyFragmentStart?: number | undefined
  historyFragmentEnd?: number | undefined
  historyTotalChars?: number | undefined
}

function historyEntryTranscriptIdentityOptions(
  entry: SessionHistoryEntry,
  turnPromptId?: string | null,
): Partial<SessionHistoryTranscriptEntry> {
  const metadata = sessionHistoryEntryTranscriptMetadata(entry, { promptId: turnPromptId })
  return {
    ...presentTranscriptPromptMetadataFields(metadata),
    ...(entry.attachments !== undefined ? { attachments: cloneSessionHistoryPromptAttachments(entry.attachments) } : {}),
  }
}

type OutlineTurnExternalMetadata = ExternalProviderObservedTranscriptFields
function outlineTurnExternalMetadata(
  turn: SessionHistoryOutlineTurn,
): OutlineTurnExternalMetadata {
  return promptOriginExternalProviderObservedMetadata(turn)
    ?? externalProviderObservedIdentityFields(turn)
}

function applyOutlineTurnPromptMetadata(
  entry: SessionHistoryTranscriptEntry,
  metadata: SessionHistoryOutlineTurnPromptMetadata,
): SessionHistoryTranscriptEntry {
  return applyTranscriptPromptMetadata({ ...entry }, metadata, { preserveExisting: true })
}

function applyOutlineTurnMetadata(
  entry: SessionHistoryTranscriptEntry,
  externalMetadata: OutlineTurnExternalMetadata,
  promptMetadata: SessionHistoryOutlineTurnPromptMetadata,
): SessionHistoryTranscriptEntry {
  return applyOutlineTurnPromptMetadata(
    applyOutlineTurnExternalMetadata(entry, externalMetadata),
    promptMetadata,
  )
}

function applyOutlineTurnExternalMetadata(
  entry: SessionHistoryTranscriptEntry,
  metadata: OutlineTurnExternalMetadata,
): SessionHistoryTranscriptEntry {
  return applyExternalProviderObservedTranscriptMetadata({ ...entry }, metadata)
}

function transcriptEntryExternalMetadata(
  entry: SessionHistoryTranscriptEntry,
): OutlineTurnExternalMetadata | null {
  return transcriptExternalProviderObservedTurnMetadata(entry)
}

function applyOutlineTurnLifecycleMetadata(
  entry: SessionHistoryTranscriptEntry,
  completedAtMs: number | null | undefined,
  lifecycle: TranscriptHistoryTurnLifecycle | undefined,
): SessionHistoryTranscriptEntry {
  if (completedAtMs === undefined && lifecycle === undefined) {
    return entry
  }
  return {
    ...entry,
    ...(completedAtMs !== undefined ? { historyTurnCompletedAtMs: completedAtMs } : {}),
    ...(lifecycle !== undefined ? { historyTurnLifecycle: lifecycle } : {}),
  }
}

function transcriptHistoryTurnIsOpen(entry: SessionHistoryTranscriptEntry): boolean {
  return entry.historyTurnLifecycle === "open"
}

function hydrateSessionHistoryPageEntriesForTurn(
  pageEntries: SessionHistoryPageEntry[],
  turnId?: number,
  promptId?: string | null,
): SessionHistoryTranscriptEntry[] {
  const hydrateOptions = promptId === undefined ? {} : { promptId }
  return hydrateSessionHistoryTranscriptEntries(pageEntries, hydrateOptions).map((entry) => ({
    ...entry,
    ...(turnId !== undefined ? { turnId } : {}),
  }))
}

function outlineBlobTranscriptEntry(
  blob: SessionHistoryOutlineBlob,
  agentId: string,
  turnId: number,
  promptId: string | null,
  id: number,
): SessionHistoryTranscriptEntry {
  const display = sessionHistoryOutlineBlobDisplay(blob)
  const toolId = sessionHistoryOutlineBlobToolId(blob)
  return {
    id,
    ...(toolId ? { mergeKey: toolId } : {}),
    role: sessionHistoryOutlineBlobTranscriptRole(blob.kind),
    text: "",
    sourceText: "",
    turnId,
    promptId,
    blobCollapsible: true,
    blobCollapsed: true,
    blobTitle: display.title,
    blobSummary: display.summary,
    ...(display.icon ? { blobIcon: display.icon } : {}),
    historyBlobId: blob.blob_id,
    historyBlobAgentId: agentId,
    historyBlobLoaded: false,
    historyEntryIndex: blob.sequence_start,
    historyFragmentStart: 0,
    historyFragmentEnd: blob.total_chars,
    historyTotalChars: blob.total_chars,
  }
}

function sessionHistoryOutlineBlobTranscriptRole(
  kind: SessionHistoryOutlineBlob["kind"],
): SessionHistoryTranscriptEntry["role"] {
  if (kind === "notice") {
    return "status"
  }
  const role = providerTranscriptRoleForKind(kind)
  return role === "reasoning" || role === "error" || role === "status"
    ? role
    : "tool"
}

// MP-08 / MP-10 (panes R11): when a pane is rebuilt from history at turn end,
// a tool call the client already has in full keeps its loaded row instead of
// turning back into an unloaded placeholder.
export function adoptLoadedLiveToolRows<TEntry extends SessionHistoryTranscriptEntry>(
  historyEntries: readonly TEntry[],
  liveEntries: readonly SessionHistoryTranscriptEntry[],
): TEntry[] {
  const loaded = new Map<string, SessionHistoryTranscriptEntry>()
  for (const entry of liveEntries) {
    if (entry.role === "tool" && entry.mergeKey && !entry.historyBlobId && entry.sourceText) {
      loaded.set(entry.mergeKey, entry)
    }
  }
  return historyEntries.map((entry) => {
    const live = entry.role === "tool" && entry.historyBlobId && entry.mergeKey
      ? loaded.get(entry.mergeKey)
      : undefined
    if (!live) {
      return entry
    }
    const { historyBlobId: _blobId, historyBlobAgentId: _blobAgentId, blobTitle: _title, blobSummary: _summary, blobIcon: _icon, ...rest } = entry
    return {
      ...rest,
      text: live.text,
      sourceText: live.sourceText,
      historyBlobLoaded: true,
      blobCollapsed: live.blobCollapsed ?? true,
    } as TEntry
  })
}
