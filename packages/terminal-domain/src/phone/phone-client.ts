// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Phone window's side of phone calls and contacts (loaded with the windows that show calls): the window's typed requests and strict
// reply reading, the pure helpers for dialing, the in-call audio controls (mute, speaker, DTMF keypad), the call log with its missed-call
// count, and memory-only contacts lookup via the kernel's Device Contacts service. What the shell reads from its first frame (the call
// types and the `calls` feed's status) is in `kernel-phone.ts`.
import { given, isRecord, listOf, oneOf, optional, whole, words, type Read } from "../data/sanitize.js"
import { plainFailureText } from "../failure/plain-kernel-failure.js"
import type { OutlineKernel } from "../navigator/outline.js"
import { announcesMissedEvents, type KernelEventRecord, type KernelId, type KernelLink, type KernelRequest } from "../platform/kernel-link.js"
import {
  callAgentConfigOf, callHandToAgentRequest, callHangupRequest, callRequest, callSetAudioRouteRequest, callSnapshotOf, callTakeOverRequest, callTranscriptLineOf, PhoneServiceError, phoneStatusOf,
  readCallEnvelope, readPhoneActionResponse,
  type CallHandlerChoice, type CallPolicy, type CallSnapshot, type PhoneActionOutcome, type PhoneContact, type PhoneContactNumber, type PhoneEvent,
  type PhoneStatus, type RemoteCallAudioAttached, type RemoteCallAudioFeedEvent,
} from "./kernel-phone.js"

const phoneLabel = oneOf<NonNullable<PhoneContactNumber["label"]>>("mobile", "home", "work", "other")

/** Minimum protocol version where `Device` (Contacts, row 1014) is supported. */
export const contactsMinimumProtocolVersion = 1040

export const remoteCallAudioMinimumProtocolVersion = 1040

/** Minimum protocol version where mid-call `CallCommand::HandToAgent` (row 1425) is supported. */
export const handToAgentMinimumProtocolVersion = 1042

/**
 * The machine gives the agent's voice 5 seconds, and checks the internet and switches the sound around it; its answer is
 * the true one. Only a machine that does not answer at all must not keep the person waiting.
 */
export const handToAgentLimitMs = 12_000
export const handToAgentNotStartedMessage = "Your agent could not start. You are still on the call."
export const handToAgentUpdateNeededMessage = "Update this phone to let your agent take over a call."

/** Minimum protocol version where the person deletes an ended call (`CallCommand::Delete`, row 1802). */
export const deleteCallMinimumProtocolVersion = 1077

export const deleteCallUpdateNeededMessage = "Update this phone to delete a call."

export const remoteCallAudioFeedEventOf: Read<RemoteCallAudioFeedEvent> = value => {
  if (!isRecord(value) || !words(value.kind)) return undefined
  if (
    value.kind === "ready" &&
    words(value.call_id) &&
    words(value.stream_id) &&
    whole(value.sample_rate_hz) &&
    whole(value.channels)
  ) {
    return {
      kind: "ready",
      call_id: value.call_id,
      stream_id: value.stream_id,
      sample_rate_hz: value.sample_rate_hz,
      channels: value.channels,
    }
  }
  if (
    value.kind === "frame" &&
    whole(value.seq) &&
    whole(value.sample_rate_hz) &&
    whole(value.channels) &&
    words(value.pcm_base64)
  ) {
    return {
      kind: "frame",
      seq: value.seq,
      sample_rate_hz: value.sample_rate_hz,
      channels: value.channels,
      pcm_base64: value.pcm_base64,
    }
  }
  if (value.kind === "ended" && words(value.reason)) {
    return { kind: "ended", reason: value.reason }
  }
  return undefined
}

const contactPhoneOf: Read<PhoneContactNumber> = value =>
  isRecord(value) && words(value.number) && optional(value.label, phoneLabel)
    ? { number: value.number, ...given("label", value.label) }
    : undefined

export const phoneContactOf: Read<PhoneContact> = value => {
  if (!isRecord(value) || !words(value.id) || !words(value.name)) return undefined
  const phones = listOf(value.phones, contactPhoneOf)
  return phones ? { id: value.id, name: value.name, phones } : undefined
}

export const phoneContactListOf: Read<readonly PhoneContact[]> = value => {
  if (!isRecord(value)) return undefined
  return listOf(value.contacts, phoneContactOf)
}

/** Normalize user dial input: keep digits, `*`, `#`, and a single leading `+`. */
export function normalizeDialNumber(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return ""
  let out = ""
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i]!
    if (ch === "+" && out.length === 0) out += "+"
    else if ((ch >= "0" && ch <= "9") || ch === "*" || ch === "#") out += ch
  }
  return out
}

const TWO_DIGIT_COUNTRY_CODES = new Set([
  "20", "27", "30", "31", "32", "33", "34", "36", "39", "40", "41", "43", "44", "45", "46", "47", "48", "49",
  "51", "52", "53", "54", "55", "56", "57", "58", "60", "61", "62", "63", "64", "65", "66", "81", "82", "84", "86",
  "90", "91", "92", "93", "94", "95", "98",
])

/** Format a phone number progressively as the person types it (e.g. `+49 170 5550101`, `+1 415 555 0101`). */
export function formatDialNumber(raw: string): string {
  const clean = normalizeDialNumber(raw)
  if (!clean || clean.includes("*") || clean.includes("#")) return clean
  if (clean.startsWith("+")) {
    const digits = clean.slice(1)
    if (digits.length === 0) return "+"
    if (digits.startsWith("1")) {
      const rest = digits.slice(1)
      if (!rest) return "+1"
      if (rest.length <= 3) return `+1 ${rest}`
      if (rest.length <= 7) return `+1 ${rest.slice(0, 3)} ${rest.slice(3)}`
      return `+1 ${rest.slice(0, 3)} ${rest.slice(3, 6)} ${rest.slice(6)}`
    }
    const ccLen = digits.length >= 2 && TWO_DIGIT_COUNTRY_CODES.has(digits.slice(0, 2)) ? 2 : digits.length >= 3 ? 3 : digits.length
    const cc = digits.slice(0, ccLen)
    const rest = digits.slice(ccLen)
    if (!rest) return `+${cc}`
    if (rest.length <= 3) return `+${cc} ${rest}`
    return `+${cc} ${rest.slice(0, 3)} ${rest.slice(3)}`
  }
  if (clean.length <= 4) return clean
  if (clean.startsWith("0")) return `${clean.slice(0, 4)} ${clean.slice(4)}`
  if (clean.length >= 7) return `${clean.slice(0, 3)} ${clean.slice(3)}`
  return clean
}

/** Validate a single DTMF tone character or short tone sequence (`0-9`, `*`, `#`, `A-D`). */
export function isValidDtmfTones(tones: string): boolean {
  return tones.length > 0 && /^[0-9*#A-Da-d]+$/.test(tones)
}

/** Strip non-digit characters for contact matching (keeps leading `+` distinction optional). */
export function digitsOnly(number: string): string {
  return number.replace(/\D+/g, "")
}

/** Match a phone number against an in-memory contacts list (exact normalized or suffix match for national numbers). */
export function matchContactForNumber(number: string, contacts: readonly PhoneContact[]): PhoneContact | null {
  const target = normalizeDialNumber(number)
  const targetDigits = digitsOnly(target)
  if (!targetDigits) return null
  for (const contact of contacts) {
    for (const phone of contact.phones) {
      const candidate = normalizeDialNumber(phone.number)
      if (candidate === target) return contact
    }
  }
  if (targetDigits.length < 7) return null
  for (const contact of contacts) {
    for (const phone of contact.phones) {
      const candidateDigits = digitsOnly(phone.number)
      if (candidateDigits.length >= 7 && (candidateDigits.endsWith(targetDigits) || targetDigits.endsWith(candidateDigits))) {
        return contact
      }
    }
  }
  return null
}

/** Format an elapsed call duration as `m:ss` or `h:mm:ss`. */
export function formatCallDuration(startedAtMs: number, nowMs: number): string {
  const totalSeconds = Math.max(0, Math.floor((nowMs - startedAtMs) / 1000))
  const hours = Math.floor(totalSeconds / 3600)
  const minutes = Math.floor((totalSeconds % 3600) / 60)
  const seconds = totalSeconds % 60
  const pad = (n: number) => String(n).padStart(2, "0")
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${minutes}:${pad(seconds)}`
}

/** Count unseen missed calls in the call log. */
export function missedCallsCount(history: readonly CallSnapshot[], seenAfterMs = 0): number {
  return history.filter(call => call.missed && (call.ended_at_ms ?? call.started_at_ms) > seenAfterMs).length
}

/** True when a connected kernel reports a voice-capable modem (hardware-gated Phone visibility). */
export function isVoiceCapableKernel(status: PhoneStatus | null): boolean {
  return status !== null && status.voice_capable
}

export function kernelSupportsContacts(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= contactsMinimumProtocolVersion
}

export function kernelSupportsRemoteCallAudio(kernel: Partial<Pick<OutlineKernel, "connectivity">> | null | undefined): boolean {
  return kernel?.connectivity?.state === "connected" && (kernel.connectivity.protocol ?? 0) >= remoteCallAudioMinimumProtocolVersion
}

export function kernelSupportsHandToAgent(kernel: Partial<Pick<OutlineKernel, "connectivity">> | null | undefined): boolean {
  return kernel?.connectivity?.state === "connected" && (kernel.connectivity.protocol ?? 0) >= handToAgentMinimumProtocolVersion
}

// The Phone window's typed `Call` requests (ROW_1029_DESIGN.md) and `Device.Contacts` requests (o#2105).
export const callStatusRequest = (): KernelRequest => callRequest({ op: "status" })
// The phone chooses its own agent. Construct the wire value explicitly so a richer
// caller object cannot forward any other fields to a strict CallHandlerChoice.
const handlerChoice = (handler: CallHandlerChoice): CallHandlerChoice =>
  handler.kind === "agent" ? { kind: "agent", instruction: handler.instruction } : { kind: "person" }

export const callPlaceRequest = (number: string, handler: CallHandlerChoice = { kind: "person" }): KernelRequest =>
  callRequest({ op: "place", number: normalizeDialNumber(number), handler: handlerChoice(handler) })
export const callAnswerRequest = (callId: string, handler: CallHandlerChoice = { kind: "person" }): KernelRequest =>
  callRequest({ op: "answer", call_id: callId, handler: handlerChoice(handler) })
export const callDeclineRequest = (callId: string): KernelRequest => callRequest({ op: "decline", call_id: callId })

export function callSetPolicyRequest(policy: CallPolicy): KernelRequest {
  if (!policy.call_agent) return callRequest({ op: "set_policy", policy })
  const choice = callAgentConfigOf(policy.call_agent)
  if (!choice) throw new PhoneServiceError("Choose a provider and a model for the call agent.")
  return callRequest({ op: "set_policy", policy: { ...policy, call_agent: choice } })
}
export const callSendDtmfRequest = (callId: string, tones: string): KernelRequest => callRequest({ op: "send_dtmf", call_id: callId, tones })
export { callSetAudioRouteRequest }
export const callAttachAudioRequest = (callId: string): KernelRequest =>
  callRequest({ op: "attach_audio", call_id: callId })
export const callPushAudioRequest = (
  callId: string,
  streamId: string,
  seq: number,
  sampleRateHz: number,
  pcmBase64: string,
): KernelRequest =>
  callRequest({ op: "push_audio", call_id: callId, stream_id: streamId, seq, sample_rate_hz: sampleRateHz, pcm_base64: pcmBase64 })
export const callDetachAudioRequest = (callId: string, streamId: string, handToPhone = true): KernelRequest =>
  callRequest({ op: "detach_audio", call_id: callId, stream_id: streamId, hand_to_phone: handToPhone })
export const callReadRequest = (callId: string, afterSeq = 0): KernelRequest => callRequest({ op: "read", call_id: callId, after_seq: afterSeq })
export const callHistoryRequest = (limit = 50, beforeMs?: number): KernelRequest =>
  callRequest({ op: "history", limit, ...(beforeMs === undefined ? {} : { before_ms: beforeMs }) })
export const callMarkMissedSeenRequest = (): KernelRequest =>
  callRequest({ op: "mark_missed_seen" })
export const callDeleteRequest = (callId: string): KernelRequest => callRequest({ op: "delete", call_id: callId })

export const contactsListRequest = (limit = 200): KernelRequest => ({
  Device: { command: { op: "contacts", action: "list", limit } },
})
export const contactsSearchRequest = (query: string, limit = 50): KernelRequest => ({
  Device: { command: { op: "contacts", action: "list", query, limit } },
})

interface CallRefusal {
  readonly code: string
  readonly message: string
}

// The kernel's call refusals reach the client as "relay transport `calls` failed with code `<code>` (retryable=…): <sentence>",
// sent as a `local_transport_error`; the browser link appends its own "(code=… retryable=…)".
const relayedCallRefusal = /relay transport `calls` failed with code `([a-z_]+)` \(retryable=(?:true|false)\):\s*(.*?)(?:\s*\(code=[^)]*\))*\s*$/s

/** The call service's refusal inside a failed request, when the kernel refused it. */
function callRefusalOf(error: unknown): CallRefusal | null {
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  const relayed = relayedCallRefusal.exec(message)
  if (relayed) return { code: relayed[1]!, message: relayed[2]!.trim() }
  const own = error instanceof Error ? (error as { readonly code?: unknown }).code : undefined
  const code = typeof own === "string" && own.startsWith("call_") ? own : /\(code=(call_[a-z_]+)\b/.exec(message)?.[1]
  return code ? { code, message } : null
}

// The call already moved on (answered elsewhere, ended, no longer active): the client's picture is stale, not failed.
const movedOnCodes: ReadonlySet<string> = new Set(["call_not_ringing", "call_not_found", "call_not_active"])

/** Whether a call action failed only because the call is no longer in the state the client showed: resync instead of showing it. */
export function isCallMovedOn(error: unknown): boolean {
  return error instanceof PhoneServiceError && error.code !== null && movedOnCodes.has(error.code)
}

export function readPhoneStatusResponse(response: unknown): PhoneStatus {
  const body = readCallEnvelope(response)
  if (body.event !== "status") throw new PhoneServiceError("The machine did not return phone status.")
  const status = phoneStatusOf(body.status)
  if (!status) throw new PhoneServiceError("The machine returned a phone status this client could not read.")
  return status
}

export function readPhoneHistoryResponse(response: unknown): readonly CallSnapshot[] {
  const body = readCallEnvelope(response)
  if (body.event !== "history") throw new PhoneServiceError("The machine did not return call history.")
  const calls = listOf(body.calls, callSnapshotOf)
  if (!calls) throw new PhoneServiceError("The machine returned a call log this client could not read.")
  return calls
}

export function readCallDeletedResponse(response: unknown): void {
  if (readCallEnvelope(response).event !== "deleted") throw new PhoneServiceError("The machine did not delete the call.")
}

export function readCallAudioAttachedResponse(response: unknown): RemoteCallAudioAttached {
  const body = readCallEnvelope(response)
  if (
    body.event === "audio_attached" &&
    words(body.call_id) &&
    words(body.stream_id) &&
    whole(body.sample_rate_hz) &&
    whole(body.channels)
  ) {
    return {
      call_id: body.call_id,
      stream_id: body.stream_id,
      sample_rate_hz: body.sample_rate_hz,
      channels: body.channels,
    }
  }
  throw new PhoneServiceError("The machine did not attach call audio for this device.")
}

export function readCallAudioAcceptedResponse(response: unknown): boolean {
  const body = readCallEnvelope(response)
  if (body.event === "audio_accepted") return true
  throw new PhoneServiceError("The machine did not accept the call audio frame.")
}

export function readContactsResponse(response: unknown): readonly PhoneContact[] {
  if (!isRecord(response) || !isRecord(response.Device) || !isRecord(response.Device.result)) {
    throw new PhoneServiceError("The machine returned an unexpected reply to a contacts request.")
  }
  const result = response.Device.result
  if (result.op !== "contacts" || !isRecord(result.contacts) || result.contacts.kind !== "list") {
    throw new PhoneServiceError("The machine did not return contacts.")
  }
  const list = phoneContactListOf(result.contacts)
  if (!list) throw new PhoneServiceError("The machine returned a contacts list this client could not read.")
  return list
}

/**
 * Parse a kernel stream event relevant to the Phone window (`call_transcript`, or missed-event resync). Call changes are not
 * events: the kernel announces them on the `calls` resource feed (`phoneStatusResource`).
 */
export function readPhoneEvent(event: KernelEventRecord): PhoneEvent | null {
  const record = event as unknown as Record<string, unknown>
  if (event.event === "call_transcript") {
    const callId = words(record.call_id) ? record.call_id : undefined
    const line = callTranscriptLineOf(record.line)
    return callId && line ? { kind: "call_transcript", call_id: callId, line } : null
  }
  if (announcesMissedEvents(event)) return { kind: "resync" }
  return null
}

/** High-level kernel client for the Phone program. Keeps zero persistent local copies of contacts or call logs. */
export interface KernelPhoneClient {
  readonly kernelId: KernelId
  status(): Promise<PhoneStatus>
  history(limit?: number, beforeMs?: number): Promise<readonly CallSnapshot[]>
  contacts(query?: string): Promise<readonly PhoneContact[]>
  place(number: string, handler?: CallHandlerChoice): Promise<PhoneActionOutcome>
  answer(callId: string, handler?: CallHandlerChoice): Promise<PhoneActionOutcome>
  decline(callId: string): Promise<PhoneActionOutcome>
  hangup(callId: string): Promise<PhoneActionOutcome>
  takeOver(callId: string): Promise<PhoneActionOutcome>
  handToAgent(callId: string, instruction?: string): Promise<PhoneActionOutcome>
  sendDtmf(callId: string, tones: string): Promise<PhoneActionOutcome>
  setAudioRoute(callId: string, muted: boolean, speaker: boolean): Promise<PhoneActionOutcome>
  readCall(callId: string, afterSeq?: number): Promise<PhoneActionOutcome>
  markMissedSeen?(): Promise<PhoneStatus>
  /** Deletes one ended call with its text from the phone. */
  deleteCall(callId: string): Promise<void>
  onEvent(listener: (event: PhoneEvent) => void): () => void
}

export interface KernelPhoneClientOptions {
  readonly schedule?: (run: () => void, delayMs: number) => () => void
  readonly retryDelaysMs?: readonly number[]
  /** Waits before asking again while the kernel still runs another action on the call (`call_busy`, such as the card's answer). */
  readonly busyRetryDelaysMs?: readonly number[]
}

const defaultWatchRetryDelaysMs = [1_000, 2_000, 5_000, 10_000] as const
// The kernel holds a call for one action at a time; answering can take ~10 s while the call audio switches over.
const defaultBusyRetryDelaysMs = [400, 800, 1_500, 2_000, 2_500, 3_000, 3_000, 3_000] as const
const defaultWatchSchedule = (run: () => void, delayMs: number) => {
  const timer = setTimeout(run, delayMs)
  return () => clearTimeout(timer)
}

export function createKernelPhoneClient(
  kernelId: KernelId,
  link: Pick<KernelLink, "send"> & Partial<Pick<KernelLink, "onEvent" | "onStatus" | "status" | "watchRoomList">>,
  options: KernelPhoneClientOptions = {},
): KernelPhoneClient {
  const schedule = options.schedule ?? defaultWatchSchedule
  const retryDelays = options.retryDelaysMs ?? defaultWatchRetryDelaysMs
  const busyRetryDelays = options.busyRetryDelaysMs ?? defaultBusyRetryDelaysMs
  const listeners = new Set<(event: PhoneEvent) => void>()
  let stopEvents: (() => void) | null = null
  let stopStatus: (() => void) | null = null
  let cancelRetry: (() => void) | null = null
  let watching = false
  let watchPending = false
  let watchFailures = 0

  const emit = (event: PhoneEvent) => {
    for (const listener of [...listeners]) listener(event)
  }

  const canWatch = () => {
    if (listeners.size === 0 || !link.watchRoomList) return false
    const current = link.status?.()
    return current === undefined || current.state === "ready"
  }

  const ensureSubscribed = () => {
    if (watching || watchPending || !canWatch()) return
    watchPending = true
    cancelRetry?.()
    cancelRetry = null
    void link.watchRoomList!().then(
      () => {
        watchPending = false
        if (listeners.size === 0) return
        const recovered = watchFailures > 0
        watching = true
        watchFailures = 0
        if (recovered) emit({ kind: "resync" })
      },
      () => {
        watchPending = false
        watching = false
        if (listeners.size === 0) return
        const delay = retryDelays[Math.min(watchFailures++, retryDelays.length - 1)] ?? 10_000
        cancelRetry = schedule(() => {
          cancelRetry = null
          ensureSubscribed()
        }, delay)
      },
    )
  }

  const startStream = () => {
    stopEvents = link.onEvent?.(record => {
      const parsed = readPhoneEvent(record)
      if (parsed) emit(parsed)
    }) ?? null
    stopStatus = link.onStatus?.(status => {
      if (status.state === "ready") {
        watching = false
        cancelRetry?.()
        cancelRetry = null
        ensureSubscribed()
        emit({ kind: "resync" })
      } else {
        watching = false
      }
    }) ?? null
    ensureSubscribed()
  }

  const stopStream = () => {
    stopEvents?.(); stopEvents = null
    stopStatus?.(); stopStatus = null
    cancelRetry?.(); cancelRetry = null
    watching = false
    watchPending = false
    watchFailures = 0
  }

  const wait = (delayMs: number) => new Promise<void>(resolve => { schedule(resolve, delayMs) })

  // `act` marks the person's actions on one call: a busy call (another action, such as the card's answer, still runs) is waited out.
  const run = async <T>(
    request: KernelRequest,
    parse: (reply: unknown) => T,
    act = false,
    onError?: (error: unknown) => PhoneServiceError | null,
  ): Promise<T> => {
    for (let attempt = 0; ; attempt++) {
      try {
        const reply = await link.send(request)
        return parse(reply)
      } catch (error) {
        if (error instanceof PhoneServiceError) throw error
        const mapped = onError?.(error)
        if (mapped) throw mapped
        const refusal = callRefusalOf(error)
        const delay = act && refusal?.code === "call_busy" ? busyRetryDelays[attempt] : undefined
        if (delay !== undefined) {
          await wait(delay)
          continue
        }
        throw new PhoneServiceError(plainFailureText(refusal ? refusal.message : error, "The phone could not do that. Try again."), refusal?.code ?? null)
      }
    }
  }
  const requireProtocol = (minimum: number, message: string) => {
    const status = link.status?.()
    if (status?.state === "ready" && typeof status.protocol === "number" && status.protocol < minimum) {
      throw new PhoneServiceError(message, "protocol_update_required")
    }
  }
  return {
    kernelId,
    status: () => run(callStatusRequest(), readPhoneStatusResponse),
    history: (limit, beforeMs) => run(callHistoryRequest(limit, beforeMs), readPhoneHistoryResponse),
    contacts: query => run(query && query.trim() ? contactsSearchRequest(query.trim()) : contactsListRequest(), readContactsResponse),
    place: (number, handler) => run(callPlaceRequest(number, handler), readPhoneActionResponse),
    answer: (callId, handler) => run(callAnswerRequest(callId, handler), readPhoneActionResponse, true),
    decline: callId => run(callDeclineRequest(callId), readPhoneActionResponse, true),
    hangup: callId => run(callHangupRequest(callId), readPhoneActionResponse, true),
    takeOver: callId => run(callTakeOverRequest(callId), readPhoneActionResponse, true),
    handToAgent: async (callId, instruction) => {
      requireProtocol(handToAgentMinimumProtocolVersion, handToAgentUpdateNeededMessage)
      let limit: ReturnType<typeof setTimeout> | undefined
      const late = new Promise<never>((_, reject) => {
        limit = setTimeout(() => reject(new PhoneServiceError(handToAgentNotStartedMessage, "call_agent_not_started")), handToAgentLimitMs)
      })
      return Promise.race([late, run(
        callHandToAgentRequest(callId, instruction),
        readPhoneActionResponse,
        true,
        error => {
          const code = isRecord(error) && typeof error.code === "string" ? error.code : null
          const message = error instanceof Error ? error.message : isRecord(error) && typeof error.message === "string" ? error.message : ""
          if (code === "invalid_request" && /hand_to_agent|unknown variant/i.test(message)) {
            return new PhoneServiceError(handToAgentUpdateNeededMessage, "protocol_update_required")
          }
          return null
        },
      )]).finally(() => clearTimeout(limit))
    },
    sendDtmf: (callId, tones) => run(callSendDtmfRequest(callId, tones), readPhoneActionResponse, true),
    setAudioRoute: (callId, muted, speaker) => run(callSetAudioRouteRequest(callId, muted, speaker), readPhoneActionResponse, true),
    readCall: (callId, afterSeq) => run(callReadRequest(callId, afterSeq), readPhoneActionResponse),
    markMissedSeen: () => run(callMarkMissedSeenRequest(), readPhoneStatusResponse),
    deleteCall: async callId => {
      requireProtocol(deleteCallMinimumProtocolVersion, deleteCallUpdateNeededMessage)
      return run(callDeleteRequest(callId), readCallDeletedResponse, false, error =>
        callRefusalOf(error)?.code === "call_unsupported_operation"
          ? new PhoneServiceError(deleteCallUpdateNeededMessage, "protocol_update_required")
          : null)
    },
    onEvent: listener => {
      const first = listeners.size === 0
      listeners.add(listener)
      if (first) startStream()
      else ensureSubscribed()
      return () => {
        listeners.delete(listener)
        if (listeners.size === 0) stopStream()
      }
    },
  }
}
