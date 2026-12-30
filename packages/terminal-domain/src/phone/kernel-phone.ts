// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Phone calls on the client, as the shell reads them from its first frame: the call types, the `calls` feed's status (open calls, the call
// agent, missed calls) that the status bar, the incoming-call surface and the agent call cards read, and the actions on an agent's call.
// The Phone window's client, contacts, dialing helpers and call log are in `phone-client.ts`, loaded with the window.
// The kernel is the authority: every call action reads the kernel's reply and never fakes call state.
import { mergeValue } from "../data/merge.js"
import { defineResource, noParams } from "../data/resource.js"
import { flag, given, isRecord, listOf, oneOf, optional, whole, words, type Read } from "../data/sanitize.js"
import type { KernelRequest } from "../platform/kernel-link.js"
import {
  CALL_AGENT_PROMPT_ADDITIONS_MAX_CHARS,
  validateCallAgentPromptAdditions,
  type CallDefaultSystemPrompt,
} from "./call-agent-prompt.js"
export {
  CALL_AGENT_PROMPT_ADDITIONS_MAX_CHARS,
  validateCallAgentPromptAdditions,
  type CallDefaultSystemPrompt,
}

export type CallDirection = "inbound" | "outbound"
export type CallState = "ringing_in" | "dialing" | "ringing_out" | "active" | "ended"
export type CallVoiceMode = "duplex" | "cascade" | "message_taker" | "none"

export type CallAudioOwner =
  | { readonly kind: "phone" }
  | { readonly kind: "agent" }
  | { readonly kind: "remote"; readonly stream_id: string }

export interface RemoteCallAudioAttached {
  readonly call_id: string
  readonly stream_id: string
  readonly sample_rate_hz: number
  readonly channels: number
}

export type RemoteCallAudioFeedEvent =
  | {
    readonly kind: "ready"
    readonly call_id: string
    readonly stream_id: string
    readonly sample_rate_hz: number
    readonly channels: number
  }
  | {
    readonly kind: "frame"
    readonly seq: number
    readonly sample_rate_hz: number
    readonly channels: number
    readonly pcm_base64: string
  }
  | {
    readonly kind: "ended"
    readonly reason: string
  }

export type CallHandlerChoice =
  | { readonly kind: "person" }
  | { readonly kind: "agent"; readonly instruction: string }

export type CallHandler = CallHandlerChoice | { readonly kind: "none" } | { readonly kind: "message_taker" }

export interface CallSnapshot {
  readonly audio_owner?: CallAudioOwner
  /** Spoken history supplied alongside an open call on the owner's calls feed. */
  readonly lines?: readonly CallTranscriptLine[]
  readonly call_id: string
  readonly direction: CallDirection
  readonly number: string
  readonly contact_name?: string
  readonly state: CallState
  readonly handler: CallHandler
  readonly voice_mode: CallVoiceMode
  readonly voice_provider?: string
  readonly voice_fallback?: string
  readonly instruction?: string
  readonly muted: boolean
  readonly speaker: boolean
  readonly started_at_ms: number
  readonly answered_at_ms?: number
  readonly ended_at_ms?: number
  readonly end_reason?: string
  /** Protocol 1114 (row 2542): closed list of why an outgoing call ended before answer. */
  readonly end_cause?: CallEndCause
  readonly summary?: string
  readonly system_prompt_version?: string
  readonly missed: boolean
  /** Protocol 1081: the call has a text that is not in this answer: the Vault is closed, or it is another Vault's. */
  readonly text_locked?: CallTextLock
}

export type CallEndCause =
  | "busy"
  | "declined"
  | "busy_or_refused"
  | "no_answer"
  | "credit_or_barred"
  | "network"
  | "call_no_voice_here"

export interface CallEndCauseCopy {
  readonly listLabel: string
  readonly detail: string
  readonly banner: string | null
}

/** Single source of truth for outgoing pre-answer call end sentences across banner, list, detail, and in-call. */
const CALL_END_CAUSE_COPY: Readonly<Record<CallEndCause, CallEndCauseCopy>> = {
  busy: {
    listLabel: "Line busy",
    detail: "The line is busy.",
    banner: "The line is busy.",
  },
  declined: {
    listLabel: "Declined",
    detail: "The call was declined.",
    banner: "The call was declined.",
  },
  busy_or_refused: {
    listLabel: "Busy or refused",
    detail: "The call did not go through. The line was busy or the call was refused.",
    banner: "The call did not go through. The line was busy or the call was refused.",
  },
  no_answer: {
    listLabel: "No answer",
    detail: "Nobody answered.",
    banner: null,
  },
  credit_or_barred: {
    listLabel: "Ended by operator",
    detail: "The call did not go through. The operator ended it. Check the SIM's credit or try again.",
    banner: "The call did not go through. The operator ended it. Check the SIM's credit or try again.",
  },
  network: {
    listLabel: "Call failed",
    detail: "The call did not go through. Check mobile service or the number and try again.",
    banner: "The call did not go through. Check mobile service or the number and try again.",
  },
  call_no_voice_here: {
    listLabel: "Call failed",
    detail: "This network carries only data here, so ordinary calls can’t be made or received.",
    banner: "This network carries only data here, so ordinary calls can’t be made or received.",
  },
}

export function callEndCauseOf(value: unknown): CallEndCause | undefined {
  return typeof value === "string" && value in CALL_END_CAUSE_COPY
    ? (value as CallEndCause)
    : undefined
}

/** Resolves the single plain-words explanation for an unanswered outbound ended call. */
export function describeCallEndCause(call: CallSnapshot | undefined): CallEndCauseCopy | null {
  if (!call || call.state !== "ended" || call.direction !== "outbound" || call.answered_at_ms !== undefined) {
    return null
  }
  if (call.end_cause) {
    return CALL_END_CAUSE_COPY[call.end_cause]
  }
  if (call.end_reason === "declined") {
    return CALL_END_CAUSE_COPY.declined
  }
  if (call.end_reason === "dropped") {
    return CALL_END_CAUSE_COPY.network
  }
  return null
}

export type CallTextLock = "vault" | "other_vault"

/** A later machine may know another reason; the text is locked all the same. */
export function callTextLockOf(value: unknown): CallTextLock | undefined {
  return value == null ? undefined : value === "other_vault" ? "other_vault" : "vault"
}

export interface CallTranscriptLine {
  readonly seq: number
  readonly speaker: "caller" | "agent" | "person_instruction" | "note"
  readonly text: string
  readonly at_ms: number
  readonly final: boolean
}

export interface CallAgentConfig {
  readonly provider: string
  readonly model: string
  readonly account_id: string | null
  readonly system_prompt_additions?: string | null
}

/** The settings page that helps a call agent that cannot take a call. */
export type CallAgentRemedy = "wifi" | "call_agent" | "accounts"

/** Why the call agent cannot take a call, in the machine's plain words. */
export interface CallAgentUnavailable {
  readonly reason: string
  readonly remedy?: CallAgentRemedy
}

export type CallAgentAvailability =
  | { readonly state: "ready" }
  | { readonly state: "busy" }
  | { readonly state: "unavailable" } & CallAgentUnavailable

export interface CallAgentStatus {
  readonly provider: string
  readonly model: string
  readonly account_id: string | null
  readonly name?: string
  readonly availability: CallAgentAvailability
}

export interface CallPolicy {
  readonly inbound_mode?: string
  readonly allowed_numbers?: readonly string[]
  readonly blocked_numbers?: readonly string[]
  readonly max_call_duration_secs?: number
  readonly quiet_hours?: unknown
  readonly default_country_code?: string | null
  readonly call_agent?: CallAgentConfig | null
  readonly agent_prompt_additions?: Readonly<Record<string, string>>
  readonly [key: string]: unknown
}

export interface PhoneStatus {
  readonly voice_capable: boolean
  readonly modem_name?: string
  readonly open_calls: readonly CallSnapshot[]
  readonly missed_count: number
  /** Protocol 1077: how many deleted calls the phone remembers; a shown call list is read again when it changes. */
  readonly deleted_calls?: number
  /** Protocol 1081: kept texts cannot be read while the Vault is closed; an open call is read again when it changes. */
  readonly texts_locked?: boolean
  readonly policy?: CallPolicy
  readonly call_agent?: CallAgentStatus | null
  readonly default_system_prompt?: CallDefaultSystemPrompt | null
}

export interface PhoneContactNumber {
  readonly number: string
  readonly label?: "mobile" | "home" | "work" | "other"
}

export interface PhoneContact {
  readonly id: string
  readonly name: string
  readonly phones: readonly PhoneContactNumber[]
}

export interface PhoneCallDetail {
  readonly call: CallSnapshot
  readonly lines: readonly CallTranscriptLine[]
  readonly next_seq: number
}

export type PhoneActionOutcome =
  | { readonly kind: "call"; readonly detail: PhoneCallDetail }

/** Live phone events pushed over the kernel event stream (`call_transcript`, or reconnect resync); call changes come on the `calls` feed. */
export type PhoneEvent =
  | { readonly kind: "call_transcript"; readonly call_id: string; readonly line: CallTranscriptLine }
  | { readonly kind: "resync" }

const callDirection = oneOf<CallDirection>("inbound", "outbound")
/** The kernel names the directions `incoming` and `outgoing`; the client's `CallDirection` is `inbound` and `outbound`. */
const directionOf = (value: unknown): CallDirection | undefined =>
  value === "incoming" ? "inbound" : value === "outgoing" ? "outbound" : callDirection(value) ? value : undefined
const callState = oneOf<CallState>("ringing_in", "dialing", "ringing_out", "active", "ended")
const callVoiceMode = oneOf<CallVoiceMode>("duplex", "cascade", "message_taker", "none")
const transcriptSpeaker = oneOf<CallTranscriptLine["speaker"]>("caller", "agent", "person_instruction", "note")

export const callAudioOwnerOf: Read<CallAudioOwner> = value => {
  if (typeof value === "string") {
    if (value === "phone" || value === "agent") return { kind: value }
    return undefined
  }
  if (!isRecord(value) || !words(value.kind)) return undefined
  if (value.kind === "phone" || value.kind === "agent") return { kind: value.kind }
  if (value.kind === "remote" && words(value.stream_id)) {
    return { kind: "remote", stream_id: value.stream_id }
  }
  return undefined
}

export const callHandlerOf: Read<CallHandler> = value => {
  if (typeof value === "string") {
    if (value === "none" || value === "person" || value === "message_taker") return { kind: value }
    if (value === "auto_answer") return { kind: "message_taker" }
    return undefined
  }
  if (!isRecord(value) || !words(value.kind)) return undefined
  if (value.kind === "none" || value.kind === "person" || value.kind === "message_taker") return { kind: value.kind }
  if (value.kind === "auto_answer") return { kind: "message_taker" }
  if (value.kind === "agent" && words(value.instruction)) {
    return { kind: "agent", instruction: value.instruction }
  }
  return undefined
}

function readCallStateField(value: unknown): { readonly state: CallState; readonly reason?: string } | undefined {
  if (callState(value)) return { state: value }
  if (isRecord(value) && callState(value.phase) && optional(value.reason, words)) {
    return { state: value.phase, ...given("reason", value.reason) }
  }
  return undefined
}

export const callSnapshotOf: Read<CallSnapshot> = value => {
  if (!isRecord(value)) return undefined
  const parsedState = readCallStateField(value.state)
  const rawNumber = value.number ?? ""
  const contactName = value.contact_name ?? undefined
  const answeredAt = value.answered_at_ms ?? undefined
  const endedAt = value.ended_at_ms ?? undefined
  // Wire snapshots put voice and guidance under audit. In memory these are decoded fields.
  const audit = value.audit === undefined ? value : value.audit
  const rawVoiceFallback = isRecord(audit) ? (audit.voice_fallback ?? value.voice_fallback ?? undefined) : undefined
  if (
    !isRecord(audit) ||
    !words(value.call_id) ||
    directionOf(value.direction) === undefined ||
    !words(rawNumber) ||
    !optional(contactName, words) ||
    !parsedState ||
    !optional(value.voice_provider, words) ||
    !optional(rawVoiceFallback, words) ||
    !optional(audit.instruction, words) ||
    !whole(value.started_at_ms) ||
    !optional(answeredAt, whole) ||
    !optional(endedAt, whole) ||
    !optional(value.end_reason, words) ||
    !optional(audit.summary, words) ||
    !optional(audit.system_prompt_version, words)
  ) return undefined
  const handler = callHandlerOf(value.handler)
  const voiceMode = audit.voice_mode === undefined ? "none" : callVoiceMode(audit.voice_mode) ? audit.voice_mode : undefined
  if (!handler || !voiceMode) return undefined
  const audio = isRecord(value.audio) ? value.audio : null
  const rawMuted = audio ? audio.muted : value.muted
  const rawSpeaker = audio ? audio.speaker : value.speaker
  const muted = rawMuted === undefined ? false : flag(rawMuted) ? rawMuted : undefined
  const speaker = rawSpeaker === undefined ? false : flag(rawSpeaker) ? rawSpeaker : undefined
  const endReason = value.end_reason ?? parsedState.reason
  const endCause = callEndCauseOf(value.end_cause)
  const audioOwner = value.audio_owner == null ? undefined : callAudioOwnerOf(value.audio_owner)
  if (value.audio_owner != null && !audioOwner) return undefined
  const missed = value.missed === undefined
    ? directionOf(value.direction) === "inbound" && parsedState.state === "ended" && answeredAt === undefined && (endReason === undefined || endReason === "missed")
    : flag(value.missed) ? value.missed : undefined
  if (muted === undefined || speaker === undefined || missed === undefined) return undefined
  return {
    call_id: value.call_id,
    direction: directionOf(value.direction)!,
    ...given("audio_owner", audioOwner),
    number: rawNumber,
    ...given("contact_name", contactName),
    state: parsedState.state,
    handler,
    voice_mode: voiceMode,
    ...given("voice_provider", value.voice_provider),
    ...given("voice_fallback", rawVoiceFallback?.trim() || undefined),
    ...given("instruction", audit.instruction),
    muted,
    speaker,
    started_at_ms: value.started_at_ms,
    ...given("answered_at_ms", answeredAt),
    ...given("ended_at_ms", endedAt),
    ...given("end_reason", endReason),
    ...given("end_cause", endCause),
    ...given("summary", audit.summary),
    ...given("system_prompt_version", audit.system_prompt_version),
    missed,
    ...given("text_locked", callTextLockOf(value.text_locked)),
  }
}

// OpenCall on the calls feed and Call.read share the same {call, lines} payload.
export const callDetailOf: Read<Pick<PhoneCallDetail, "call" | "lines">> = value => {
  if (!isRecord(value)) return undefined
  const call = callSnapshotOf(value.call)
  const lines = listOf(value.lines, callTranscriptLineOf)
  return call && lines ? { call, lines } : undefined
}

const openCallOf: Read<CallSnapshot> = value => {
  if (!isRecord(value)) return undefined
  // The memory store validates previously decoded snapshots again.
  if (!("call" in value) && !("lines" in value)) return callSnapshotOf(value)
  const detail = callDetailOf("call" in value ? value : { call: value, lines: value.lines })
  return detail && { ...detail.call, lines: detail.lines }
}

export const callTranscriptLineOf: Read<CallTranscriptLine> = value => {
  if (!isRecord(value) || !whole(value.seq) || !transcriptSpeaker(value.speaker) || !words(value.text)) return undefined
  const atMs = whole(value.at_ms) ? value.at_ms : whole(value.timestamp_ms) ? value.timestamp_ms : undefined
  const isFinal = value.final === undefined ? true : flag(value.final) ? value.final : undefined
  if (atMs === undefined || isFinal === undefined) return undefined
  return { seq: value.seq, speaker: value.speaker, text: value.text, at_ms: atMs, final: isFinal }
}

/** An unknown remedy leaves the reason without a page to open. */
export const callAgentUnavailableOf: Read<CallAgentUnavailable> = value => {
  if (!isRecord(value) || !words(value.reason) || !value.reason.trim()) return undefined
  const { remedy } = value
  return remedy === "wifi" || remedy === "call_agent" || remedy === "accounts"
    ? { reason: value.reason, remedy }
    : { reason: value.reason }
}

/** Why the person cannot hand this machine's call to the call agent now; null when they can, undefined while not known. */
export function callHandOverUnavailable(status: PhoneStatus | null | undefined): CallAgentUnavailable | null | undefined {
  if (!status || (status.policy === undefined && status.call_agent === undefined)) return undefined
  if (!status.policy?.call_agent && !status.call_agent) {
    return { reason: "Choose a call agent in Phone settings.", remedy: "call_agent" }
  }
  const availability = status.call_agent?.availability
  if (availability?.state === "busy") return { reason: "Your agent is working on something else." }
  return availability?.state === "unavailable"
    ? { reason: availability.reason, ...given("remedy", availability.remedy) }
    : null
}

function readCallAgentAvailability(value: unknown): CallAgentAvailability | undefined {
  if (value === "ready") return { state: "ready" }
  if (value === "busy") return { state: "busy" }
  if (isRecord(value)) {
    if (value.state === "ready") return { state: "ready" }
    if (value.state === "busy") return { state: "busy" }
    const unavailable = callAgentUnavailableOf(value.state === "unavailable" ? value : value.unavailable)
    if (unavailable) return { state: "unavailable", ...unavailable }
  }
  return undefined
}

export const callAgentConfigOf: Read<CallAgentConfig> = value => {
  if (!isRecord(value) || !words(value.provider) || !value.provider.trim() || !words(value.model) || !value.model.trim()) return undefined
  const rawAccount = value.account_id === undefined ? null : value.account_id
  if (rawAccount !== null && !words(rawAccount)) return undefined
  const rawAdditions = value.system_prompt_additions
  if (rawAdditions !== undefined && rawAdditions !== null && !words(rawAdditions)) return undefined
  return {
    provider: value.provider, model: value.model, account_id: rawAccount,
    ...(rawAdditions !== undefined && rawAdditions !== null ? { system_prompt_additions: rawAdditions } : {}),
  }
}

export const callDefaultSystemPromptOf: Read<CallDefaultSystemPrompt> = value =>
  isRecord(value) && words(value.version) && value.version.trim().length > 0 && words(value.prompt) && value.prompt.trim().length > 0
    ? { version: value.version, prompt: value.prompt }
    : undefined

function readAgentPromptAdditions(value: unknown): Readonly<Record<string, string>> | undefined {
  if (!isRecord(value)) return undefined
  const out: Record<string, string> = {}
  for (const [key, entry] of Object.entries(value)) {
    if (!key.trim() || !words(entry)) return undefined
    out[key] = entry
  }
  return out
}

export const callAgentStatusOf: Read<CallAgentStatus> = value => {
  const config = callAgentConfigOf(value)
  if (!config || !isRecord(value) || !optional(value.name, words)) return undefined
  const availability = readCallAgentAvailability(value.state ?? value.availability)
  return availability ? { ...config, ...given("name", value.name), availability } : undefined
}

export const phoneStatusOf: Read<PhoneStatus> = value => {
  if (!isRecord(value)) return undefined
  const inner = isRecord(value.result) && isRecord(value.result.status)
    ? value.result.status
    : isRecord(value.status)
      ? value.status
      : value
  const modem = isRecord(inner.modem) ? inner.modem : null
  const voiceCapable = flag(inner.voice_capable)
    ? inner.voice_capable
    : modem && words(modem.state)
      ? modem.state !== "no_modem" && modem.state !== "unavailable"
      : undefined
  if (voiceCapable === undefined || !optional(inner.modem_name, words)) return undefined
  const openCalls = listOf(inner.open_calls ?? [], openCallOf)
  const missedCount = inner.missed_count === undefined ? 0 : whole(inner.missed_count) ? inner.missed_count : undefined
  if (!openCalls || missedCount === undefined || !optional(inner.deleted_calls, whole)) return undefined
  const rawPolicy = isRecord(inner.policy) ? inner.policy : undefined
  const policyCallAgent = rawPolicy
    ? (rawPolicy.call_agent === null ? null : callAgentConfigOf(rawPolicy.call_agent))
    : undefined
  if (rawPolicy?.call_agent !== undefined && policyCallAgent === undefined) return undefined
  const policyAgentPromptAdditions = rawPolicy?.agent_prompt_additions !== undefined
    ? readAgentPromptAdditions(rawPolicy.agent_prompt_additions)
    : undefined
  if (rawPolicy?.agent_prompt_additions !== undefined && policyAgentPromptAdditions === undefined) return undefined
  const policy: CallPolicy | undefined = rawPolicy
    ? {
      ...rawPolicy,
      ...(policyCallAgent !== undefined ? { call_agent: policyCallAgent } : {}),
      ...(policyAgentPromptAdditions !== undefined ? { agent_prompt_additions: policyAgentPromptAdditions } : {}),
    }
    : undefined
  const callAgent = inner.call_agent === null
    ? null
    : inner.call_agent !== undefined
      ? callAgentStatusOf(inner.call_agent)
      : undefined
  if (inner.call_agent !== undefined && callAgent === undefined) return undefined
  const defaultSystemPrompt = inner.default_system_prompt === null
    ? null
    : inner.default_system_prompt !== undefined
      ? callDefaultSystemPromptOf(inner.default_system_prompt)
      : undefined
  if (inner.default_system_prompt !== undefined && defaultSystemPrompt === undefined) return undefined
  return {
    voice_capable: voiceCapable,
    ...given("modem_name", inner.modem_name),
    open_calls: openCalls,
    missed_count: missedCount,
    ...given("deleted_calls", inner.deleted_calls),
    ...given("texts_locked", inner.texts_locked === true ? true : undefined),
    ...given("policy", policy),
    ...(callAgent !== undefined ? { call_agent: callAgent } : {}),
    ...(defaultSystemPrompt !== undefined ? { default_system_prompt: defaultSystemPrompt } : {}),
  }
}

// The typed `Call` requests (ROW_1029_DESIGN.md). The shell's agent call cards hang up, take over and instruct; the Phone window's
// requests are in `phone-client.ts`.
export const callRequest = (command: Record<string, unknown>): KernelRequest => ({ Call: { command } })

export const callHangupRequest = (callId: string): KernelRequest => callRequest({ op: "hangup", call_id: callId })
export const callTakeOverRequest = (callId: string): KernelRequest => callRequest({ op: "take_over", call_id: callId })
export const callHandToAgentRequest = (callId: string, instruction?: string): KernelRequest => {
  const trimmed = instruction?.trim()
  return callRequest(trimmed ? { op: "hand_to_agent", call_id: callId, instruction: trimmed } : { op: "hand_to_agent", call_id: callId })
}
export const callInstructRequest = (callId: string, text: string): KernelRequest =>
  callRequest({ op: "instruct", call_id: callId, text: text.trim() })
export const callSetAudioRouteRequest = (callId: string, muted: boolean, speaker: boolean): KernelRequest =>
  callRequest({ op: "set_audio_route", call_id: callId, muted, speaker })

export class PhoneServiceError extends Error {
  /** The kernel call service's own refusal code (`call_busy`, `call_not_found`, ...), when it refused. Never shown. */
  readonly code: string | null
  constructor(message: string, code: string | null = null) {
    super(message)
    this.name = "PhoneServiceError"
    this.code = code
  }
}

/** Narrow a `LocalDaemonResponse::Call { result }` envelope and read its `event` variant. */
export function readCallEnvelope(response: unknown): Record<string, unknown> {
  if (!isRecord(response) || !isRecord(response.Call) || !isRecord(response.Call.result)) {
    throw new PhoneServiceError("The machine returned an unexpected reply to a call request.")
  }
  return response.Call.result
}

export function readPhoneActionResponse(response: unknown): PhoneActionOutcome {
  const body = readCallEnvelope(response)
  const detail = callDetailOf(body)
  if (body.event === "call" && detail && whole(body.next_seq)) {
    return { kind: "call", detail: { ...detail, next_seq: body.next_seq } }
  }
  throw new PhoneServiceError("The machine returned a call update this client could not read.")
}

/** Memory-only phone modem status and open calls for one kernel; updated live via the `calls` kernel resource feed. */
export const phoneStatusResource = defineResource<PhoneStatus, undefined>({
  name: "phone.status",
  scope: "kernel",
  params: noParams,
  cache: "memory",
  maxBytes: 64 * 1024,
  schema: 1,
  revision: "kernel-feed",
  feed: "calls",
  owners: ["phone"],
  sanitize: phoneStatusOf,
  merge: mergeValue,
})
