// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  TerminalOutputRole,
} from "./runtime-state.js"
import {
  applyExternalProviderObservedTranscriptMetadata,
  externalProviderObservedEntryFields,
  externalProviderObservedEntryIsPassiveTelemetry,
  externalProviderObservedIdentityFields,
  externalProviderObservedHistoryRefreshSignal,
  externalProviderObservedProviderStatusShouldRender,
  type ExternalProviderObservedMutableTranscriptFields,
  type ExternalProviderObservedTranscriptFields,
  isExternalProviderObservedRecord,
  terminalExternalProviderObservedSource,
} from "./external-provider-observation.js"
import {
  readStringField,
} from "./kernel-response-parsing.js"
import {
  isProviderIdleStatus,
  shouldRenderProviderStatus,
} from "../vendor/tool-display.js"
import {
  providerTranscriptRoleForKind,
} from "./transcript-kind-role.js"
import {
  normalizeTerminalPromptOrigin,
  terminalPromptOriginFromRecord,
} from "./prompt-origin.js"

const STEERING_PROMPT_MERGE_KEY_PREFIX = "steering-prompt:"
export const PROVIDER_TERMINAL_OUTPUT_KIND = "provider_terminal"
// Cross-repository runtime contract. Companion chariox PR #26 emits this key
// from the Codex, Claude, and OpenCode adapters and pins the shared value.
export const PROVIDER_CONNECTION_RETRY_MERGE_KEY = "__provider_connection_retry__"

export type TerminalRecordTranscriptProjection = {
  readonly metadata: TerminalRecordTranscriptMetadata
  readonly role: TerminalOutputRole
  readonly text: string
  readonly historyRefreshSignal: boolean
  readonly passiveExternalTelemetry: boolean
  readonly startsStreaming: boolean
  readonly marksAgentBusy: boolean
  readonly providerStatusIdle: boolean
  readonly updatesProviderActivity: boolean
  readonly appendsLiveTranscript: boolean
  readonly renderProviderStatus: boolean
  readonly transcriptRole: TerminalOutputRole
  readonly transcriptText: string
  readonly mergeKey: string | null
  readonly statusMergeKey: string | null
  readonly renderInAgentPane: boolean
  readonly append: boolean
  readonly replace: boolean
  readonly steeringPrompt: boolean
}

type TerminalRecordTranscriptMetadata = ExternalProviderObservedTranscriptFields & {
  readonly promptId?: string | null
  readonly promptOrigin?: string | null
  readonly sourceAttachmentId?: string | null
}

export function terminalRecordTranscriptMetadata(
  record: Record<string, unknown>,
): TerminalRecordTranscriptMetadata {
  const promptId = nullableStringField(record, "prompt_id")
  const promptOrigin = terminalRecordPromptOrigin(record)
  const sourceAttachmentId = nullableStringField(record, "source_attachment_id")
  return {
    ...(promptId !== undefined ? { promptId } : {}),
    ...(promptOrigin !== null || hasOwn(record, "prompt_origin") ? { promptOrigin } : {}),
    ...(sourceAttachmentId !== undefined ? { sourceAttachmentId } : {}),
    ...externalProviderObservedIdentityFields(record),
    ...externalProviderObservedEntryFields(record),
  }
}

function terminalRecordPromptOrigin(
  record: Record<string, unknown>,
): string | null {
  const explicitPromptOrigin = hasOwn(record, "prompt_origin")
  const promptOrigin = terminalPromptOriginFromRecord({
    prompt_origin: explicitPromptOrigin
      ? normalizeTerminalPromptOrigin(nullableStringField(record, "prompt_origin"))
      : undefined,
  })
  if (promptOrigin !== null || explicitPromptOrigin) {
    return promptOrigin
  }
  return null
}

export function transcriptEntryWithTerminalMetadata<TEntry extends object>(
  entry: TEntry,
  metadata: TerminalRecordTranscriptMetadata,
): TEntry & TerminalTranscriptMetadataTarget {
  const next: TEntry & TerminalTranscriptMetadataTarget = { ...entry }
  if (metadata.promptId !== undefined) {
    next.promptId = metadata.promptId
  }
  if (metadata.promptOrigin !== undefined) {
    next.promptOrigin = metadata.promptOrigin
  }
  if (metadata.sourceAttachmentId !== undefined) {
    next.sourceAttachmentId = metadata.sourceAttachmentId
  }
  applyExternalProviderObservedTranscriptMetadata(next, metadata)
  return next
}

export function terminalRecordTranscriptProjection(
  record: Record<string, unknown>,
  text: string,
): TerminalRecordTranscriptProjection {
  const kind = terminalRecordKind(record)
  const providerTerminal = terminalRecordIsProviderTerminal(record)
  const metadata = terminalRecordTranscriptMetadata(record)
  const role = terminalRecordTranscriptRole(kind)
  const mergeKey = readStringField(record, "merge_key")
  // Protocol 1015: the finished text of a reply streamed live replaces its row.
  const replacesRow = record.replaces === true
  const historyRefreshSignal = externalProviderObservedHistoryRefreshSignal(record, text)
  const passiveExternalTelemetry = terminalRecordIsPassiveExternalProviderTelemetry({ ...record, text })
  const providerStatusIdle = kind === "provider_status" && isProviderIdleStatus(text)
  const renderProviderStatus = kind === "provider_status"
    && !historyRefreshSignal
    && !providerStatusIdle
    ? terminalRecordProviderStatusShouldRender(record, text, shouldRenderProviderStatus)
    : false
  const renderInAgentPane = !providerTerminal
    && !historyRefreshSignal
    && !passiveExternalTelemetry
    && !providerStatusIdle
    && terminalRecordShouldRenderInAgentPane(kind, text, {
      externalObserved: isExternalProviderObservedRecord(record),
      mergeKey,
    })
  const updatesProviderActivity = !providerTerminal
    && kind === "provider_status"
    && !historyRefreshSignal
    && !passiveExternalTelemetry
    && !providerStatusIdle
  const startsOrMarksLiveTurn = !terminalRecordKindIsUserPrompt(kind)
    && (renderInAgentPane || updatesProviderActivity)
  const transcriptText = providerTerminal ? "" : terminalRecordTranscriptText(role, text)
  return {
    metadata,
    role,
    text: transcriptText,
    historyRefreshSignal,
    passiveExternalTelemetry,
    startsStreaming: startsOrMarksLiveTurn,
    marksAgentBusy: startsOrMarksLiveTurn,
    providerStatusIdle,
    updatesProviderActivity,
    appendsLiveTranscript: renderInAgentPane,
    renderProviderStatus,
    transcriptRole: role,
    transcriptText,
    mergeKey,
    statusMergeKey: kind === "provider_status" && !isExternalProviderObservedRecord(record)
      ? mergeKey === PROVIDER_CONNECTION_RETRY_MERGE_KEY
        ? PROVIDER_CONNECTION_RETRY_MERGE_KEY
        : "__provider_status__"
      : null,
    renderInAgentPane,
    append: renderInAgentPane && terminalRecordRoleShouldAppend(role) && !replacesRow,
    replace: renderInAgentPane && (terminalRecordRoleShouldReplace(role) || replacesRow),
    steeringPrompt: terminalRecordKindIsUserPrompt(kind)
      && mergeKey?.startsWith(STEERING_PROMPT_MERGE_KEY_PREFIX) === true,
  }
}

function terminalRecordIsProviderTerminal(
  record: Record<string, unknown>,
): boolean {
  return terminalRecordKind(record) === PROVIDER_TERMINAL_OUTPUT_KIND
}

export function terminalRecordTranscriptRole(kind: string): TerminalOutputRole {
  if (terminalRecordKindIsUserPrompt(kind)) {
    return "user"
  }
  return providerTranscriptRoleForKind(kind) ?? "assistant"
}

export function terminalRecordShouldRenderInAgentPane(
  kind: string,
  text: string | null = null,
  options: {
    readonly externalObserved?: boolean
    readonly passiveExternalTelemetry?: boolean
    readonly mergeKey?: string | null
  } = {},
): boolean {
  if (kind === "provider_status") {
    if (options.mergeKey === PROVIDER_CONNECTION_RETRY_MERGE_KEY) {
      return true
    }
    return terminalRecordProviderStatusShouldRender({
      kind,
      source: options.externalObserved === true ? terminalExternalProviderObservedSource : null,
      externalObservation: options.passiveExternalTelemetry === true
        ? { settles_active_prompt: false, passive_telemetry: true }
        : null,
    }, text, () => false)
  }
  return kind !== "notice"
}

export function terminalRecordProviderStatusShouldRender(
  record: Record<string, unknown>,
  text: string | null,
  fallbackShouldRender: (text: string) => boolean,
): boolean {
  if (terminalRecordKind(record) !== "provider_status") {
    return false
  }
  if (isExternalProviderObservedRecord(record)) {
    return externalProviderObservedProviderStatusShouldRender({ ...record, text })
  }
  return text === null ? false : fallbackShouldRender(text)
}

export function terminalRecordPromptHistoryText(
  record: Record<string, unknown>,
  text: string,
): string | null {
  if (terminalRecordTranscriptRole(terminalRecordKind(record)) !== "user") {
    return null
  }
  if (externalProviderObservedHistoryRefreshSignal(record, text)) {
    return null
  }
  if (terminalRecordIsPassiveExternalProviderTelemetry(record)) {
    return null
  }
  return text
}

export function terminalRecordIsPassiveExternalProviderTelemetry(
  record: Record<string, unknown>,
): boolean {
  return isExternalProviderObservedRecord(record)
    && externalProviderObservedEntryIsPassiveTelemetry(record)
}

export function terminalRecordRoleShouldAppend(role: TerminalOutputRole): boolean {
  return role === "assistant" || role === "reasoning"
}

export function terminalRecordRoleShouldReplace(role: TerminalOutputRole): boolean {
  return role === "tool" || role === "status" || role === "compaction"
}

function terminalRecordKind(record: Record<string, unknown>): string {
  const kind = record.kind
  return typeof kind === "string" && kind ? kind : "provider_output"
}

function terminalRecordKindIsUserPrompt(kind: string): boolean {
  return kind === "prompt_echo" || kind === "user_prompt"
}

function terminalRecordTranscriptText(role: TerminalOutputRole, text: string): string {
  return role === "error" ? text.replace(/\r\n/g, "\n").replace(/\r/g, "\n").trim() : text
}

function hasOwn<T extends object, K extends PropertyKey>(
  value: T | null | undefined,
  key: K,
): value is T & Record<K, unknown> {
  return Boolean(value && Object.prototype.hasOwnProperty.call(value, key))
}

type TerminalTranscriptMetadataTarget = ExternalProviderObservedMutableTranscriptFields & {
  promptId?: string | null
  promptOrigin?: string | null
  sourceAttachmentId?: string | null
}

function nullableStringField(
  record: Record<string, unknown>,
  field: string,
): string | null | undefined {
  if (!Object.prototype.hasOwnProperty.call(record, field)) {
    return undefined
  }
  return typeof record[field] === "string" ? record[field] : null
}
