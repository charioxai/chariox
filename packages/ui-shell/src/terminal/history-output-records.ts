// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { historyPageEntryRecord, type ProviderCatalog } from "@chariox/terminal-domain"
import { expandHistoryPageSequences } from "./history-page-sequences.js"
import { terminalPromptAttachmentKind } from "./prompt-attachment-controller.js"
import {
  terminalRuntimeNoticeEntryKey,
  terminalRuntimeNoticeEntryRole,
  terminalRuntimeNoticeIsPromptDelivery,
  terminalRuntimeNoticeIsSteerDelivery,
  terminalRuntimeNoticeIsTaskStatus,
  terminalRuntimeNoticeShouldRenderInAgentPane,
  terminalRuntimeNoticeText,
} from "../terminal-runtime-notice.js"
import type {
  TerminalOutputEntry,
  TerminalOutputRole,
} from "./runtime-state.js"
import type {
  TerminalPromptAttachmentView,
} from "./prompt-attachment-state.js"
import {
  terminalOutputIdentity,
  terminalOutputRecordHeader,
} from "./output-records.js"
import {
  terminalOutputEntryText,
} from "./terminal-output-entry-text.js"
import {
  terminalToolCallKeyPart,
} from "./tool-call-identity.js"
import {
  isExternalProviderObservedSource,
  externalProviderObservedEntryFields,
  externalProviderObservedEntryIsPassiveTelemetry,
  externalProviderObservedExactIdentityKey,
  externalProviderObservedIdentityFields,
  externalProviderObservedPromptOriginMetadata,
} from "./external-provider-observation.js"
import {
  terminalHistorySourceEntryId,
  terminalHistorySequenceIdPrefix,
} from "./terminal-history-identity.js"
import {
  readNumberField,
  readStringField,
} from "./kernel-response-parsing.js"
import {
  CHARIOX_PROMPT_ORIGIN,
  terminalPromptTextImpliesCharioxPromptOrigin,
  terminalPromptOriginFromRecord,
  terminalSourceAttachmentImpliesCharioxPromptOrigin,
} from "./prompt-origin.js"
import {
  terminalRecordShouldRenderInAgentPane,
  terminalRecordTranscriptProjection,
  type TerminalRecordTranscriptProjection,
} from "./terminal-record-transcript.js"

type TerminalHistoryEntryProjectionOptions = {
  fallbackAgentId: string | null
  mergeScope?: string | null
  catalog?: ProviderCatalog | null | undefined
}

type TerminalHistoryEntryProjection =
  | {
    state: "ignored"
    reason: "invalid" | "missing_text" | "missing_agent" | "filtered"
  }
  | {
    state: "projected"
    key: string
    outputKind: string
    role: TerminalOutputRole
    text: string
    agentId: string | null
    providerRunId: string
    mergeKey: string | null
    entryIndex: number
    fragmentStart: number
    fragmentEnd: number
    append: boolean
    replace: boolean
    entry: TerminalOutputEntry
  }

type ProjectedTerminalHistoryEntryProjection = Extract<TerminalHistoryEntryProjection, { readonly state: "projected" }>

type TerminalHistoryEntryAdmission = {
  readonly entry: TerminalOutputEntry
  readonly append: boolean
  readonly replace: boolean
}

export function terminalHistoryEntryAdmissionFromProjection(
  projection: ProjectedTerminalHistoryEntryProjection,
  options: {
    readonly entry?: Partial<TerminalOutputEntry>
    readonly append?: boolean
    readonly replace?: boolean
  } = {},
): TerminalHistoryEntryAdmission {
  return {
    entry: {
      ...projection.entry,
      ...options.entry,
    },
    append: options.append ?? projection.append,
    replace: options.replace ?? projection.replace,
  }
}

export function canonicalTerminalHistoryEntryAdmission(
  entry: TerminalOutputEntry,
): TerminalHistoryEntryAdmission {
  return {
    entry,
    append: false,
    replace: true,
  }
}

export function projectTerminalHistoryEntry(
  pageEntry: unknown,
  options: TerminalHistoryEntryProjectionOptions,
): TerminalHistoryEntryProjection {
  if (!pageEntry || typeof pageEntry !== "object") {
    return { state: "ignored", reason: "invalid" }
  }
  const wrapper = pageEntry as Record<string, unknown>
  const record = historyPageEntryRecord(pageEntry)
  if (!record) {
    return { state: "ignored", reason: "invalid" }
  }
  const text = readStringField(record, "text") ?? ""
  if (!text) {
    return { state: "ignored", reason: "missing_text" }
  }
  const header = terminalOutputRecordHeader(record)
  const outputKind = header.outputKind
  const source = readStringField(record, "source")
  const deadlineRefusal = outputKind === "notice"
    && readStringField(record, "notice_reason") === "agent_deadline_reached"
  const noticeReason = deadlineRefusal ? "agent_deadline_reached" as const
    : outputKind === "notice" && terminalRuntimeNoticeIsSteerDelivery(text) ? "steer_unconfirmed" as const
    : outputKind === "notice" && terminalRuntimeNoticeIsPromptDelivery(text) ? "prompt_unconfirmed" as const : undefined
  const transcriptProjection = outputKind === "notice"
    ? null
    : terminalRecordTranscriptProjection(record, text)
  const shouldRender = transcriptProjection
    ? transcriptProjection.renderInAgentPane
    : shouldRenderTerminalHistoryRecordInAgentPane(outputKind, text, source, {
        passiveTelemetry: externalProviderObservedEntryIsPassiveTelemetry(record),
      })
  if (!shouldRender && !deadlineRefusal) {
    return { state: "ignored", reason: "filtered" }
  }

  const role = deadlineRefusal ? "status" : transcriptProjection?.role ?? historyOutputRole(outputKind, text)
  const entryText = terminalOutputEntryText(role, transcriptProjection?.text ?? text)
  const agentId = header.agentId ?? options.fallbackAgentId
  if (!agentId) {
    return { state: "ignored", reason: "missing_agent" }
  }
  const providerRunId = header.providerRunId ?? "history"
  const mergeKey = readStringField(record, "merge_key")
  const entryIndex = readNumberField(wrapper, "entry_index") ?? Number.MAX_SAFE_INTEGER
  const fragmentStart = readNumberField(wrapper, "fragment_start") ?? 0
  const fragmentEnd = readNumberField(wrapper, "fragment_end") ?? text.length
  const createdAtMs = readNumberField(record, "timestamp_ms") ?? stableHistoryEntryTimestampMs(entryIndex)
  const sourceAttachmentId = historyNullableStringField(record, "source_attachment_id")
  const promptOrigin = terminalHistoryEntryPromptOrigin(record, transcriptProjection, sourceAttachmentId, text)
  const promptAuthor = role === "user" ? readStringField(record, "prompt_author") : undefined
  const attachments = role === "user" ? historyPromptAttachments(record, entryIndex) : []
  const sourceEntryId = terminalHistorySourceEntryId(providerRunId, entryIndex, fragmentStart, fragmentEnd)
  const append = transcriptProjection?.append ?? false
  const replace = transcriptProjection?.replace ?? false
  const externalProviderMetadata = historyExternalProviderMetadata(record, promptOrigin)
  const outputIdentity = header.providerRunId || externalProviderObservedExactIdentityKey(externalProviderMetadata) ? terminalOutputIdentity({
    providerRunId,
    mergeKey,
    agentId,
    role,
    ...externalProviderMetadata,
  }) : undefined
  const key = outputKind === "notice" && terminalRuntimeNoticeIsTaskStatus(entryText)
    ? terminalRuntimeNoticeEntryKey(agentId, header.providerRunId, entryText)
    : terminalHistoryEntryKey({
    providerRunId,
    mergeKey,
    mergeScope: options.mergeScope ?? null,
    agentId,
    role,
    text: entryText,
    ...externalProviderMetadata,
    entryIndex,
    append,
    replace,
  })
  const shownText = outputKind === "notice" ? terminalRuntimeNoticeText(entryText, options.catalog) : entryText
  return {
    state: "projected",
    key,
    outputKind,
    role,
    text: shownText,
    agentId,
    providerRunId,
    mergeKey,
    entryIndex,
    fragmentStart,
    fragmentEnd,
    append,
    replace,
    entry: {
      key,
      role,
      ...(noticeReason ? { noticeReason } : {}),
      agentId,
      // The "history" fallback scopes cache keys, never a kernel run identity.
      ...(header.providerRunId ? { providerRunId: header.providerRunId } : {}),
      text: shownText,
      ...(promptAuthor ? { promptAuthor } : {}),
      ...(transcriptProjection?.steeringPrompt ? { promptRole: "steering" as const } : {}),
      sourceText: role === "tool" ? text : undefined,
      ...(sourceAttachmentId !== undefined ? { sourceAttachmentId } : {}),
      ...(promptOrigin !== null || hasOwn(record, "prompt_origin") ? { promptOrigin } : {}),
      ...externalProviderMetadata,
      sourceEntryIds: new Set([
        sourceEntryId,
        ...(fragmentStart === 0 && fragmentEnd === readNumberField(wrapper, "total_chars")
          ? expandHistoryPageSequences(pageEntry).map(row => `${terminalHistorySequenceIdPrefix}${readNumberField(row as Record<string, unknown>, "entry_index") ?? entryIndex}`) : []),
      ]),
      ...(outputIdentity ? { outputIdentity } : {}),
      ...(attachments.length ? { attachments } : {}),
      ...(createdAtMs !== undefined ? { createdAtMs } : {}),
    },
  }
}

function historyExternalProviderMetadata(
  record: Record<string, unknown>,
  promptOrigin: string | null,
): ReturnType<typeof externalProviderObservedEntryFields> {
  const observedFields = externalProviderObservedEntryFields(record)
  if (observedFields.source !== undefined) {
    return observedFields
  }
  if (promptOrigin === "external") {
    const metadata = externalProviderObservedPromptOriginMetadata(record)
    if (metadata) {
      return {
        source: metadata.source,
        externalProvider: metadata.externalProvider,
        externalProviderSessionId: metadata.externalProviderSessionId,
        externalProviderTurnId: metadata.externalProviderTurnId,
      }
    }
  }
  return externalProviderObservedIdentityFields(record)
}

function terminalHistoryEntryPromptOrigin(
  record: Record<string, unknown>,
  transcriptProjection: TerminalRecordTranscriptProjection | null,
  sourceAttachmentId: string | null | undefined,
  text: string,
): string | null {
  // An outside request may quote any of the words below.
  if (record.prompt_origin === "http") return "http"
  if (terminalSourceAttachmentImpliesCharioxPromptOrigin(sourceAttachmentId)) {
    return CHARIOX_PROMPT_ORIGIN
  }
  if (terminalPromptTextImpliesCharioxPromptOrigin(text)) {
    return CHARIOX_PROMPT_ORIGIN
  }
  if (
    transcriptProjection
    && hasOwn(transcriptProjection.metadata, "promptOrigin")
    && (hasOwn(record, "prompt_origin") || isExternalProviderObservedSource(readStringField(record, "source")))
  ) {
    return transcriptProjection.metadata.promptOrigin ?? null
  }
  return terminalPromptOriginFromRecord({
    prompt_origin: hasOwn(record, "prompt_origin") ? readStringField(record, "prompt_origin") : undefined,
  })
}

function stableHistoryEntryTimestampMs(entryIndex: number): number | undefined {
  return Number.isFinite(entryIndex) && entryIndex < Number.MAX_SAFE_INTEGER
    ? entryIndex
    : undefined
}

function historyNullableStringField(
  record: Record<string, unknown>,
  field: string,
): string | null | undefined {
  if (!hasOwn(record, field)) {
    return undefined
  }
  return typeof record[field] === "string" ? record[field] : null
}

function hasOwn<T extends object, K extends PropertyKey>(
  value: T | null | undefined,
  key: K,
): value is T & Record<K, unknown> {
  return Boolean(value && Object.prototype.hasOwnProperty.call(value, key))
}

function historyPromptAttachments(
  record: Record<string, unknown>,
  entryIndex: number,
): TerminalPromptAttachmentView[] {
  const attachments = record.attachments
  if (!Array.isArray(attachments)) {
    return []
  }
  return attachments.flatMap((attachment, index) => {
    if (!attachment || typeof attachment !== "object") {
      return []
    }
    const attachmentRecord = attachment as Record<string, unknown>
    const url = readStringField(attachmentRecord, "url")
    const mime = readStringField(attachmentRecord, "mime") ?? "application/octet-stream"
    const previewUrl = readStringField(attachmentRecord, "preview_url") ?? url
    const filename = readStringField(attachmentRecord, "filename") ?? filenameFromAttachmentUrl(url) ?? "attachment"
    const kind = terminalPromptAttachmentKind({ name: filename, type: mime })
    return [{
      id: url ?? `history-attachment-${entryIndex}-${index}`,
      filename,
      mime,
      size: typeof attachmentRecord.size_bytes === "number" && Number.isSafeInteger(attachmentRecord.size_bytes) && attachmentRecord.size_bytes >= 0
        ? attachmentRecord.size_bytes
        : 0,
      kind,
      previewUrl: kind === "image" ? previewUrl : null,
    }]
  })
}

function filenameFromAttachmentUrl(url: string | null): string | null {
  if (!url) {
    return null
  }
  const lastSegment = url.split("/").filter(Boolean).at(-1)
  if (!lastSegment) {
    return null
  }
  try {
    return decodeURIComponent(lastSegment)
  } catch {
    return lastSegment
  }
}

function terminalHistoryEntryKey(input: {
  providerRunId: string
  mergeKey: string | null
  mergeScope: string | null
  agentId: string | null
  role: TerminalOutputRole
  text: string
  externalProvider?: string | null
  externalProviderSessionId?: string | null
  externalProviderTurnId?: string | null
  entryIndex: number
  append: boolean
  replace: boolean
}): string {
  const scope = input.mergeScope ? `${input.mergeScope}:` : ""
  const externalIdentity = externalProviderObservedExactIdentityKey({
    externalProvider: input.externalProvider,
    externalProviderSessionId: input.externalProviderSessionId,
    externalProviderTurnId: input.externalProviderTurnId,
  })
  if (input.mergeKey && externalIdentity) {
    const baseKey = [
      "history",
      `${scope}external`,
      externalIdentity.provider,
      externalIdentity.providerSessionId,
      externalIdentity.providerTurnId,
      input.role,
    ].join(":")
    const suffix = terminalHistoryExternalEntryKeySuffix(input)
    return suffix ? `${baseKey}:${suffix}` : baseKey
  }
  if (input.mergeKey) {
    return `history:${scope}${input.providerRunId}:${input.mergeKey}`
  }
  if (input.role === "tool") {
    const toolCallKeyPart = terminalToolCallKeyPart(input.text)
    if (toolCallKeyPart) {
      return `history:${scope}${input.providerRunId}:${input.agentId ?? "focused"}:tool:${toolCallKeyPart}`
    }
  }
  if (input.role === "reasoning") {
    return `history:${scope}${input.providerRunId}:${input.agentId ?? "focused"}:${input.role}`
  }
  return `history:${scope}${input.providerRunId}:${input.agentId ?? "focused"}:${input.role}:${input.entryIndex}`
}

function terminalHistoryExternalEntryKeySuffix(input: {
  mergeKey: string | null
  role: TerminalOutputRole
  text: string
  entryIndex: number
  append: boolean
  replace: boolean
}): string | null {
  if (input.append && !input.replace) {
    return null
  }
  if (input.mergeKey) {
    return `merge:${encodeURIComponent(input.mergeKey)}`
  }
  if (input.role === "tool") {
    const toolCallKeyPart = terminalToolCallKeyPart(input.text)
    if (toolCallKeyPart) {
      return `tool:${toolCallKeyPart}`
    }
  }
  return `entry:${input.entryIndex}`
}

export function shouldRenderTerminalHistoryRecordInAgentPane(
  kind: string,
  text: string,
  source?: string | null,
  options: { readonly passiveTelemetry?: boolean } = {},
): boolean {
  if (kind === "notice") {
    return terminalRuntimeNoticeShouldRenderInAgentPane(text)
  }
  return terminalRecordShouldRenderInAgentPane(kind, text, {
    externalObserved: isExternalProviderObservedSource(source),
    passiveExternalTelemetry: options.passiveTelemetry,
  })
}

function historyOutputRole(kind: string, text: string): TerminalOutputRole {
  if (kind === "notice") {
    return terminalRuntimeNoticeEntryRole(text)
  }
  return terminalRecordTranscriptProjection({ kind }, text).role
}
