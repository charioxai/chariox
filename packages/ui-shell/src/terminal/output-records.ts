// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { terminalHistorySequenceIdPrefix } from "./terminal-history-identity.js"
import { splitTerminalOutputSequences } from "./terminal-output-sequences.js"
import type {
  TerminalOutputEntry,
  TerminalOutputRole,
} from "./runtime-state.js"
import {
  terminalToolCallKeyPart,
} from "./tool-call-identity.js"
import {
  readNumberField,
  readStringField,
} from "./kernel-response-parsing.js"
import {
  externalProviderObservedHistoryRefreshSignal,
  externalProviderObservedExactIdentityKey,
} from "./external-provider-observation.js"
import {
  terminalOutputEntryText,
} from "./terminal-output-entry-text.js"
import {
  terminalRecordRoleShouldAppend,
  terminalRecordRoleShouldReplace,
  terminalRecordShouldRenderInAgentPane,
  terminalRecordPromptHistoryText,
  terminalRecordTranscriptProjection,
  terminalRecordTranscriptRole,
  transcriptEntryWithTerminalMetadata,
} from "./terminal-record-transcript.js"

const outputDecoder = new TextDecoder()

type TerminalOutputRecordProjectionOptions = {
  fallbackAgentId: string | null
  providerRunFallback?: string
  createdAtMs: number
  createEntryId: () => string
  source?: TerminalOutputRecordSource
}

type TerminalOutputRecordSource = {
  readonly eventId?: number | string | null
  readonly recordIndex?: number | null
  readonly sessionId?: string | null
}

type TerminalOutputRecordHeader = {
  readonly outputKind: string
  readonly providerRunId: string | null
  readonly agentId: string | null
  readonly sessionId: string | null
  readonly sourceEntryId: string | null
}

type TerminalOutputEventProjection = {
  readonly records: readonly Record<string, unknown>[]
  readonly recordCount: number
  readonly traceKinds: readonly string[]
  readonly sources: readonly TerminalOutputRecordSource[]
  readonly externalProviderHistoryRefreshAgentIds: readonly string[]
}

type TerminalOutputRecordProjection =
  | {
    state: "missing_bytes"
    keys: string[]
  }
  | {
    state: "decoded"
    outputKind: string
    role: TerminalOutputRole
    text: string
    byteLength: number
    agentId: string | null
    explicitAgentId: boolean
    promptId: string | null
    sourceAttachmentId: string | null
    providerRunId: string
    mergeKey: string | null
    promptHistoryText: string | null
    shouldRenderInAgentPane: boolean
    append: boolean
    replace: boolean
    sourceEntryId: string | null
    entry: TerminalOutputEntry | null
  }

export function terminalOutputRecordHeader(
  record: Record<string, unknown>,
  source?: TerminalOutputRecordSource,
): TerminalOutputRecordHeader {
  return {
    outputKind: readStringField(record, "kind") ?? "provider_output",
    providerRunId: readStringField(record, "provider_run_id"),
    agentId: readStringField(record, "agent_id"),
    sessionId: readStringField(record, "session_id") ?? source?.sessionId ?? null,
    sourceEntryId: terminalOutputSourceEntryId(record, source),
  }
}

export function terminalOutputEventProjection(
  event: object,
  context?: TerminalOutputRecordSource,
): TerminalOutputEventProjection {
  const payload = event as Record<string, unknown>
  if (!Object.prototype.hasOwnProperty.call(payload, "records")) {
    throw new Error("machine returned malformed terminal output event")
  }
  const records = payload.records
  if (!Array.isArray(records) || records.some((item) => !item || typeof item !== "object" || Array.isArray(item))) {
    throw new Error("machine returned malformed terminal output event")
  }
  const outputRecords = (records as Record<string, unknown>[]).flatMap(splitTerminalOutputSequences)
  const externalProviderHistoryRefreshAgentIds = [...new Set(outputRecords.flatMap((record) => {
    const text = decodeTerminalOutputRecordText(record)
    if (text === null || !externalProviderObservedHistoryRefreshSignal(record, text)) {
      return []
    }
    const agentId = terminalOutputRecordHeader(record, context).agentId
    return agentId ? [agentId] : []
  }))]
  return {
    records: outputRecords,
    recordCount: outputRecords.length,
    traceKinds: outputRecords
      .map((record) => terminalOutputRecordHeader(record, {
        eventId: context?.eventId ?? null,
        sessionId: context?.sessionId ?? null,
      }).outputKind)
      .filter(Boolean)
      .slice(0, 12),
    sources: outputRecords.map((_, index) => ({
      eventId: context?.eventId ?? null,
      recordIndex: index,
      sessionId: context?.sessionId ?? null,
    })),
    externalProviderHistoryRefreshAgentIds,
  }
}

export function projectTerminalOutputRecord(
  record: Record<string, unknown>,
  options: TerminalOutputRecordProjectionOptions,
): TerminalOutputRecordProjection {
  const bytes = Array.isArray(record.bytes) ? record.bytes : null
  if (!bytes) {
    return {
      state: "missing_bytes",
      keys: Object.keys(record),
    }
  }

  const text = outputDecoder.decode(new Uint8Array(bytes as number[]))
  const header = terminalOutputRecordHeader(record, options.source)
  const outputKind = header.outputKind
  const transcriptProjection = terminalRecordTranscriptProjection(record, text)
  const role = transcriptProjection.role
  const mergeKey = readStringField(record, "merge_key")
  const recordAgentId = header.agentId
  const promptId = transcriptProjection.metadata.promptId ?? null
  const sourceAttachmentId = transcriptProjection.metadata.sourceAttachmentId ?? null
  const agentId = recordAgentId ?? options.fallbackAgentId
  const providerRunId = header.providerRunId ?? options.providerRunFallback ?? "run"
  const entryProviderRunId = header.providerRunId ?? options.providerRunFallback ?? null
  const shouldRenderInAgentPane = transcriptProjection.renderInAgentPane
  const append = transcriptProjection.append
  const replace = transcriptProjection.replace
  const sourceEntryId = header.sourceEntryId
  const entryText = terminalOutputEntryText(role, transcriptProjection.text)
  const promptHistoryText = terminalRecordPromptHistoryText(record, entryText)
  const createdAtMs = readNumberField(record, "timestamp_ms") ?? options.createdAtMs
  // Protocol ≥508: the kernel history sequence of this output's row, the one
  // ordering key shared by live and hydrated entries.
  const historySequence = terminalOutputRecordHistorySequence(record)
  const outputIdentity = terminalOutputIdentity({
    providerRunId,
    mergeKey,
    agentId,
    role,
    externalProvider: transcriptProjection.metadata.externalProvider,
    externalProviderSessionId: transcriptProjection.metadata.externalProviderSessionId,
    externalProviderTurnId: transcriptProjection.metadata.externalProviderTurnId,
  })
  return {
    state: "decoded",
    outputKind,
    role,
    text: entryText,
    byteLength: bytes.length,
    agentId,
    explicitAgentId: Boolean(recordAgentId),
    promptId,
    sourceAttachmentId,
    providerRunId,
    mergeKey,
    promptHistoryText,
    shouldRenderInAgentPane,
    append,
    replace,
    sourceEntryId,
    entry: shouldRenderInAgentPane
      ? transcriptEntryWithTerminalMetadata({
          key: terminalOutputEntryKey({
            providerRunId,
            mergeKey,
            agentId,
            role,
            text: entryText,
            externalProvider: transcriptProjection.metadata.externalProvider,
            externalProviderSessionId: transcriptProjection.metadata.externalProviderSessionId,
            externalProviderTurnId: transcriptProjection.metadata.externalProviderTurnId,
            createEntryId: options.createEntryId,
          }),
          role,
          agentId,
          text: entryText,
          sourceText: role === "tool" ? text : undefined,
          ...(transcriptProjection.steeringPrompt ? { promptRole: "steering" as const } : {}),
          ...(entryProviderRunId ? { providerRunId: entryProviderRunId } : {}),
          ...(sourceEntryId || historySequence !== null
            ? { sourceEntryIds: new Set([sourceEntryId, historySequenceSourceId(historySequence)].filter((id): id is string => Boolean(id))) }
            : {}),
          ...(outputIdentity ? { outputIdentity } : {}),
          createdAtMs,
        }, transcriptProjection.metadata)
      : null,
  }
}

export function terminalOutputIdentity(input: {
  providerRunId: string
  mergeKey: string | null
  agentId: string | null
  role: TerminalOutputRole
  externalProvider?: string | null
  externalProviderSessionId?: string | null
  externalProviderTurnId?: string | null
}): string | undefined {
  const externalIdentity = terminalExternalOutputIdentity(input)
  if (externalIdentity) {
    return externalIdentity
  }
  if (input.mergeKey) {
    return `${input.providerRunId}:${input.mergeKey}`
  }
  if (input.role === "assistant" || input.role === "reasoning") {
    return `${input.providerRunId}:${input.agentId ?? "focused"}:${input.role}`
  }
  return undefined
}

export function terminalOutputRole(kind: string): TerminalOutputRole {
  return terminalRecordTranscriptRole(kind)
}

function decodeTerminalOutputRecordText(record: Record<string, unknown>): string | null {
  const bytes = Array.isArray(record.bytes) ? record.bytes : null
  return bytes ? outputDecoder.decode(new Uint8Array(bytes as number[])) : null
}

export function shouldRenderTerminalOutputKindInAgentPane(
  kind: string,
  options: { readonly externalObserved?: boolean; readonly passiveTelemetry?: boolean; readonly text?: string | null } = {},
): boolean {
  return terminalRecordShouldRenderInAgentPane(kind, options.text ?? null, {
    externalObserved: options.externalObserved,
    passiveExternalTelemetry: options.passiveTelemetry,
  })
}

export function terminalOutputRoleShouldAppend(role: TerminalOutputRole): boolean {
  return terminalRecordRoleShouldAppend(role)
}

export function terminalOutputRoleShouldReplace(role: TerminalOutputRole): boolean {
  return terminalRecordRoleShouldReplace(role)
}

function terminalOutputEntryKey(input: {
  providerRunId: string
  mergeKey: string | null
  agentId: string | null
  role: TerminalOutputRole
  text: string
  externalProvider?: string | null
  externalProviderSessionId?: string | null
  externalProviderTurnId?: string | null
  createEntryId: () => string
}): string {
  const externalIdentity = terminalExternalOutputIdentity(input)
  if (externalIdentity) {
    return externalIdentity
  }
  if (input.mergeKey) {
    return `${input.providerRunId}:${input.mergeKey}`
  }
  if (input.role === "tool") {
    const toolCallKeyPart = terminalToolCallKeyPart(input.text)
    if (toolCallKeyPart) {
      return `${input.providerRunId}:${input.agentId ?? "focused"}:tool:${toolCallKeyPart}`
    }
  }
  if (input.role === "assistant" || input.role === "reasoning") {
    return `${input.providerRunId}:${input.agentId ?? "focused"}:${input.role}`
  }
  return `${input.providerRunId}:${input.agentId ?? "focused"}:${input.role}:${input.createEntryId()}`
}

function terminalExternalOutputIdentity(input: {
  mergeKey: string | null
  role: TerminalOutputRole
  externalProvider?: string | null
  externalProviderSessionId?: string | null
  externalProviderTurnId?: string | null
}): string | null {
  const externalIdentity = externalProviderObservedExactIdentityKey({
    externalProvider: input.externalProvider,
    externalProviderSessionId: input.externalProviderSessionId,
    externalProviderTurnId: input.externalProviderTurnId,
  })
  if (!externalIdentity) {
    return null
  }
  const base = [
    "external",
    externalIdentity.provider,
    externalIdentity.providerSessionId,
    externalIdentity.providerTurnId,
    input.role,
  ].join(":")
  return input.mergeKey && terminalRecordRoleShouldReplace(input.role)
    ? `${base}:merge:${encodeURIComponent(input.mergeKey)}`
    : base
}

function terminalOutputSourceEntryId(record: Record<string, unknown>, source: TerminalOutputRecordSource | undefined): string | null {
  const recordId = terminalOutputRecordId(record)
  if (recordId !== null) {
    const sessionId = readStringField(record, "session_id") ?? source?.sessionId ?? "unknown"
    const sequence = terminalOutputRecordHistorySequence(record)
    return `live-record:${sessionId}:${recordId}${record.sequence_fragment === true && sequence !== null ? `:${sequence}` : ""}`
  }
  return liveSourceEntryId(source)
}

function terminalOutputRecordHistorySequence(record: Record<string, unknown>): number | null {
  const sequence = record.sequence
  return typeof sequence === "number" && Number.isSafeInteger(sequence) && sequence >= 0 ? sequence : null
}

function historySequenceSourceId(sequence: number | null): string | null {
  return sequence === null ? null : `${terminalHistorySequenceIdPrefix}${sequence}`
}

function terminalOutputRecordId(record: Record<string, unknown>): number | string | null {
  const recordId = record.record_id
  if (typeof recordId === "number" && Number.isSafeInteger(recordId) && recordId >= 0) {
    return recordId
  }
  if (typeof recordId === "string" && /^\d+$/.test(recordId)) {
    return recordId
  }
  return null
}

function liveSourceEntryId(source: TerminalOutputRecordSource | undefined): string | null {
  if (source?.eventId === null || source?.eventId === undefined) {
    return null
  }
  const recordIndex = source.recordIndex
  const index = typeof recordIndex === "number" && Number.isInteger(recordIndex) && recordIndex >= 0
    ? recordIndex
    : 0
  return `live:${String(source.eventId)}:${index}`
}
