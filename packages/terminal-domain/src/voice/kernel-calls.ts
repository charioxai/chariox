// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel phone calls (P4 Calls): the kernel owns ModemManager integration,
// person-owned CallPolicy enforcement, and PipeWire audio bridging. Clients
// stay thin policy & status endpoints.
import type { KernelId, KernelLink, KernelRequest } from "../platform/kernel-link.js"

export type InboundRule =
  | "reject_all"
  | "ask_owner"
  | "allowlist_auto_answer"

export const inboundRules: readonly { readonly id: InboundRule; readonly label: string }[] = [
  { id: "reject_all", label: "Reject all" },
  { id: "ask_owner", label: "Ask me" },
  { id: "allowlist_auto_answer", label: "Allowlisted numbers" },
]

export interface QuietHours {
  readonly start_hour: number
  readonly start_minute: number
  readonly end_hour: number
  readonly end_minute: number
}

export interface CallPolicy {
  readonly inbound_rule: InboundRule
  readonly default_country_code?: string
  readonly call_agent?: {
    readonly provider: string
    readonly model: string
    readonly account_id?: string | null
    readonly system_prompt_additions?: string | null
  }
  readonly agent_prompt_additions?: Readonly<Record<string, string>>
  readonly allowlist: readonly string[]
  readonly blocklist: readonly string[]
  readonly outbound_allowed_numbers?: readonly string[]
  readonly quiet_hours: QuietHours | null
  readonly outbound_requires_confirmation: boolean
  readonly max_call_duration_secs: number
}

export interface ModemInfo {
  readonly modem_id: string
  readonly model?: string
}

export type CallDirection = "incoming" | "outgoing"

export interface CallRecord {
  readonly call_id: string
  readonly number: string | null
  readonly direction: CallDirection
  readonly state: string
}

export interface CallStatus {
  readonly modems: readonly ModemInfo[]
  readonly policy: CallPolicy
  readonly active_calls: readonly CallRecord[]
}

export type CallCommand =
  | { readonly op: "status" }
  | { readonly op: "set_policy"; readonly policy: Record<string, unknown> }
  | { readonly op: "hangup"; readonly call_id: string }

export const MIN_CALL_DURATION_SECS = 30
export const MAX_CALL_DURATION_SECS = 3600
export const DEFAULT_CALL_DURATION_SECS = 600
const MIN_E164_DIGITS = 7
const MAX_E164_DIGITS = 15

export const DEFAULT_CALL_POLICY: CallPolicy = Object.freeze({
  inbound_rule: "reject_all",
  allowlist: Object.freeze([]),
  blocklist: Object.freeze([]),
  outbound_allowed_numbers: Object.freeze([]),
  quiet_hours: null,
  outbound_requires_confirmation: true,
  max_call_duration_secs: DEFAULT_CALL_DURATION_SECS,
})

export type CallServiceFailure =
  | "invalidNumber"
  | "invalidPolicy"
  | "policyDenied"
  | "noModem"
  | "notFound"
  | "invalidState"
  | "kernelOutdated"
  | "kernelUnreachable"
  | "callFailed"

export class CallServiceError extends Error {
  constructor(readonly failure: CallServiceFailure, message: string) {
    super(message)
    this.name = "CallServiceError"
  }
}

export type ValidationResult<T> =
  | { readonly ok: true; readonly value: T }
  | { readonly ok: false; readonly error: string }

/**
 * Normalizes a phone number into canonical E.164 (`+` followed by 7..=15 ASCII digits),
 * matching the kernel's `calls::policy::normalize_phone_number` rules.
 *
 * Strips ASCII spaces, dashes, and parentheses. Rejects control characters, empty input,
 * missing leading `+`, non-digit characters, or digit counts outside `7..=15`.
 */
export function normalizeE164(raw: string): ValidationResult<string> {
  for (let index = 0; index < raw.length; index++) {
    const code = raw.charCodeAt(index)
    if (code <= 0x1f || code === 0x7f) {
      return { ok: false, error: "Phone number must not contain control characters." }
    }
  }
  const stripped = raw.replace(/[ \-()]/g, "")
  if (stripped.length === 0) {
    return { ok: false, error: "Enter a phone number in E.164 format, like +14155552671." }
  }
  if (!stripped.startsWith("+")) {
    return { ok: false, error: "Phone number must start with + in E.164 format." }
  }
  const digits = stripped.slice(1)
  if (!/^[0-9]+$/.test(digits)) {
    return { ok: false, error: "Phone number may only contain digits after + (spaces, dashes, or parentheses are allowed)." }
  }
  if (digits.length < MIN_E164_DIGITS || digits.length > MAX_E164_DIGITS) {
    return { ok: false, error: `Phone number must contain between ${MIN_E164_DIGITS} and ${MAX_E164_DIGITS} digits.` }
  }
  return { ok: true, value: `+${digits}` }
}

export function validateQuietHours(hours: QuietHours): ValidationResult<QuietHours> {
  const { start_hour, start_minute, end_hour, end_minute } = hours
  if (
    !Number.isInteger(start_hour) || start_hour < 0 || start_hour > 23
    || !Number.isInteger(start_minute) || start_minute < 0 || start_minute > 59
    || !Number.isInteger(end_hour) || end_hour < 0 || end_hour > 23
    || !Number.isInteger(end_minute) || end_minute < 0 || end_minute > 59
  ) {
    return { ok: false, error: "Quiet hours must use valid 24-hour times (00:00 to 23:59)." }
  }
  if (start_hour * 60 + start_minute === end_hour * 60 + end_minute) {
    return { ok: false, error: "Quiet hours start and end times must differ." }
  }
  return { ok: true, value: { start_hour, start_minute, end_hour, end_minute } }
}

function normalizeNumberList(numbers: readonly string[], label: string): ValidationResult<readonly string[]> {
  const unique = new Set<string>()
  for (const raw of numbers) {
    const normalized = normalizeE164(raw)
    if (!normalized.ok) return { ok: false, error: `${label}: ${normalized.error}` }
    unique.add(normalized.value)
  }
  return { ok: true, value: [...unique].sort() }
}

export function isInboundRule(value: unknown): value is InboundRule {
  return value === "reject_all"
    || value === "ask_owner"
    || value === "allowlist_auto_answer"
}

export function validateCallPolicy(policy: CallPolicy): ValidationResult<CallPolicy> {
  if (!isInboundRule(policy.inbound_rule)) {
    return { ok: false, error: "Choose a valid inbound call rule." }
  }
  if (
    !Number.isInteger(policy.max_call_duration_secs)
    || policy.max_call_duration_secs < MIN_CALL_DURATION_SECS
    || policy.max_call_duration_secs > MAX_CALL_DURATION_SECS
  ) {
    return { ok: false, error: `Max call duration must be between ${MIN_CALL_DURATION_SECS} and ${MAX_CALL_DURATION_SECS} seconds.` }
  }
  const allowlist = normalizeNumberList(policy.allowlist, "Allowlist")
  if (!allowlist.ok) return allowlist
  const blocklist = normalizeNumberList(policy.blocklist, "Blocklist")
  if (!blocklist.ok) return blocklist
  const outboundAllowed = normalizeNumberList(policy.outbound_allowed_numbers ?? [], "Outbound allowlist")
  if (!outboundAllowed.ok) return outboundAllowed
  let quietHours: QuietHours | null = null
  if (policy.quiet_hours !== null) {
    const valid = validateQuietHours(policy.quiet_hours)
    if (!valid.ok) return valid
    quietHours = valid.value
  }
  return {
    ok: true,
    value: {
      ...policy,
      allowlist: allowlist.value,
      blocklist: blocklist.value,
      outbound_allowed_numbers: outboundAllowed.value,
      quiet_hours: quietHours,
      outbound_requires_confirmation: Boolean(policy.outbound_requires_confirmation),
      max_call_duration_secs: policy.max_call_duration_secs,
    },
  }
}

/** Single-kernel P4 Calls operations; failures arrive as `CallServiceError`. */
export interface CallsPort {
  status(): Promise<CallStatus>
  setPolicy(policy: CallPolicy): Promise<CallStatus>
  hangupCall(callId: string): Promise<string>
}

/** Multi-kernel P4 Calls client keyed by `KernelId`. */
export interface KernelCalls {
  status(kernelId: KernelId): Promise<CallStatus>
  setPolicy(kernelId: KernelId, policy: CallPolicy): Promise<CallStatus>
  hangupCall(kernelId: KernelId, callId: string): Promise<string>
  close(): Promise<void>
}

const errorCode = (error: unknown): string | null =>
  /code=([a-z_]+)/.exec(error instanceof Error ? error.message : "")?.[1] ?? null

function isUnsupportedKernelMessage(message: string): boolean {
  return /unknown variant|unknown.*call|not supported|unsupported/i.test(message)
    && !/timed out|unreachable/i.test(message)
}

function failureOf(error: unknown): CallServiceError {
  if (error instanceof CallServiceError) return error
  const message = error instanceof Error ? error.message : String(error)
  const code = errorCode(error)
  const mapped: Record<string, CallServiceFailure> = {
    calls_invalid_number: "invalidNumber",
    calls_policy_invalid: "invalidPolicy",
    calls_policy_denied: "policyDenied",
    calls_no_modem: "noModem",
    calls_not_found: "notFound",
    calls_invalid_state: "invalidState",
  }
  if (code && mapped[code]) return new CallServiceError(mapped[code], message)
  if (code?.startsWith("calls_")) return new CallServiceError("callFailed", message)
  if (isUnsupportedKernelMessage(message)) return new CallServiceError("kernelOutdated", message)
  return new CallServiceError("kernelUnreachable", message)
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null
}

function invalidStatus(): never {
  throw new CallServiceError("callFailed", "The machine returned incomplete phone settings. Reload and try again.")
}

function numbers(value: unknown): string[] {
  if (!Array.isArray(value) || !value.every(entry => typeof entry === "string")) invalidStatus()
  return value
}

function parseQuietHours(value: unknown): QuietHours | null {
  if (value === null) return null
  const hours = asRecord(value)
  const start = hours?.start_minute
  const end = hours?.end_minute
  if (typeof start !== "number" || typeof end !== "number") invalidStatus()
  return {
    start_hour: Math.floor(start / 60), start_minute: start % 60,
    end_hour: Math.floor(end / 60), end_minute: end % 60,
  }
}

function parseCallAgent(value: unknown): CallPolicy["call_agent"] {
  if (value === undefined) return undefined
  const agent = asRecord(value)
  if (!agent) invalidStatus()
  const { provider, model, account_id, system_prompt_additions } = agent
  if (typeof provider !== "string" || !provider.trim() || typeof model !== "string" || !model.trim()
    || (account_id !== undefined && account_id !== null && typeof account_id !== "string")
    || (system_prompt_additions !== undefined && system_prompt_additions !== null && typeof system_prompt_additions !== "string")) invalidStatus()
  return {
    provider, model,
    ...(account_id !== undefined && { account_id }),
    ...(system_prompt_additions !== undefined && system_prompt_additions !== null && { system_prompt_additions }),
  }
}

function parseAgentPromptAdditions(value: unknown): Readonly<Record<string, string>> | undefined {
  if (value === undefined) return undefined
  const map = asRecord(value)
  if (!map) invalidStatus()
  const out: Record<string, string> = {}
  for (const [key, entry] of Object.entries(map)) {
    if (!key.trim() || typeof entry !== "string") invalidStatus()
    out[key] = entry
  }
  return out
}

function parsePolicy(value: unknown): CallPolicy {
  const policy = asRecord(value)
  if (!policy || typeof policy.max_call_duration_secs !== "number"
    || typeof policy.outbound_requires_confirmation !== "boolean") invalidStatus()
  const mode = policy.inbound_mode
  if (mode !== "auto_answer_allowed" && mode !== "ask_owner" && mode !== "reject_all") invalidStatus()
  const country = policy.default_country_code
  if (country !== undefined && typeof country !== "string") invalidStatus()
  const parsed = validateCallPolicy({
    inbound_rule: mode === "auto_answer_allowed" ? "allowlist_auto_answer" : mode,
    allowlist: numbers(policy.allowed_numbers),
    blocklist: numbers(policy.blocked_numbers),
    outbound_allowed_numbers: numbers(policy.outbound_allowed_numbers),
    outbound_requires_confirmation: policy.outbound_requires_confirmation,
    max_call_duration_secs: policy.max_call_duration_secs,
    quiet_hours: parseQuietHours(policy.quiet_hours),
    default_country_code: country,
    call_agent: parseCallAgent(policy.call_agent),
    ...(policy.agent_prompt_additions !== undefined ? { agent_prompt_additions: parseAgentPromptAdditions(policy.agent_prompt_additions) } : {}),
  })
  if (!parsed.ok) invalidStatus()
  return parsed.value
}

function parseCallRecord(entry: unknown): CallRecord {
  const call = asRecord(asRecord(entry)?.call)
  const phase = asRecord(call?.state)?.phase
  if (!call || typeof call.call_id !== "string" || typeof phase !== "string"
    || (call.direction !== "incoming" && call.direction !== "outgoing")
    || (call.number !== null && typeof call.number !== "string")) invalidStatus()
  return { call_id: call.call_id, number: call.number, direction: call.direction, state: phase }
}

function unwrapCallResult(reply: unknown): Record<string, unknown> {
  const envelope = asRecord(reply)
  const callBody = asRecord(envelope?.Call)
  const result = asRecord(callBody?.result)
  if (!result) {
    throw new CallServiceError("kernelOutdated", "The machine did not answer with a Call result.")
  }
  return result
}

function statusOf(reply: unknown): CallStatus {
  const result = unwrapCallResult(reply)
  if (result.event !== "status") {
    throw new CallServiceError("kernelOutdated", "The machine did not answer with a call status.")
  }
  const payload = asRecord(result.status)
  const modem = asRecord(payload?.modem)
  if (!payload || !Array.isArray(payload.open_calls) || !modem) invalidStatus()
  const modems: ModemInfo[] = []
  if (modem.state === "watching") {
    if (typeof modem.modem_id !== "string" || (modem.model !== undefined && typeof modem.model !== "string")) invalidStatus()
    modems.push({ modem_id: modem.modem_id, model: modem.model })
  } else if (modem.state !== "no_modem") invalidStatus()
  return { modems, policy: parsePolicy(payload.policy), active_calls: payload.open_calls.map(parseCallRecord) }
}

type Send = (request: KernelRequest, options?: { readonly timeoutMs?: number }) => Promise<unknown>

function serializePolicyForWire(policy: CallPolicy): Record<string, unknown> {
  return {
    inbound_mode: policy.inbound_rule === "allowlist_auto_answer" ? "auto_answer_allowed" : policy.inbound_rule,
    ...(policy.call_agent && { call_agent: policy.call_agent }),
    ...(policy.agent_prompt_additions && Object.keys(policy.agent_prompt_additions).length > 0 && { agent_prompt_additions: policy.agent_prompt_additions }),
    ...(policy.default_country_code && { default_country_code: policy.default_country_code }),
    allowed_numbers: [...policy.allowlist],
    blocked_numbers: [...policy.blocklist],
    outbound_requires_confirmation: policy.outbound_requires_confirmation,
    outbound_allowed_numbers: [...(policy.outbound_allowed_numbers ?? [])],
    max_call_duration_secs: policy.max_call_duration_secs,
    quiet_hours: policy.quiet_hours === null
      ? null
      : {
          start_minute: policy.quiet_hours.start_hour * 60 + policy.quiet_hours.start_minute,
          end_minute: policy.quiet_hours.end_hour * 60 + policy.quiet_hours.end_minute,
        },
  }
}

/** Single-kernel P4 Calls port over any kernel request sender. */
export function callsPort(send: Send): CallsPort {
  const command = async (body: CallCommand): Promise<unknown> => {
    try {
      return await send({ Call: { command: body } })
    } catch (error) {
      throw failureOf(error)
    }
  }

  return {
    async status(): Promise<CallStatus> {
      return statusOf(await command({ op: "status" }))
    },

    async setPolicy(policy: CallPolicy): Promise<CallStatus> {
      const valid = validateCallPolicy(policy)
      if (!valid.ok) throw new CallServiceError("invalidPolicy", valid.error)
      const saved = statusOf(await command({ op: "set_policy", policy: serializePolicyForWire(valid.value) }))
      // SetPolicy confirms the policy but omits ongoing calls. Only Status lists them.
      const current = statusOf(await command({ op: "status" }))
      return { ...saved, active_calls: current.active_calls }
    },

    async hangupCall(callId: string): Promise<string> {
      if (!callId.trim()) throw new CallServiceError("notFound", "Call id must not be empty.")
      const result = unwrapCallResult(await command({ op: "hangup", call_id: callId }))
      if (result.event !== "call" || asRecord(result.call)?.call_id !== callId) {
        throw new CallServiceError("callFailed", "The machine did not confirm ending the call.")
      }
      return callId
    },
  }
}

export function startKernelCalls(open: (kernelId: KernelId) => KernelLink): KernelCalls {
  const links = new Map<KernelId, KernelLink>()
  let closed = false
  const use = async <T>(kernelId: KernelId, work: (port: CallsPort) => Promise<T>): Promise<T> => {
    if (closed) throw new CallServiceError("kernelUnreachable", "Calls client is closed. Reopen the terminal.")
    let link = links.get(kernelId)
    if (link && (link.status().state === "unreachable" || link.status().state === "access-expired")) {
      void link.close().catch(() => {})
      links.delete(kernelId)
      link = undefined
    }
    if (!link) {
      link = open(kernelId)
      links.set(kernelId, link)
    }
    const active = link
    return work(callsPort((request, options) => active.send(request, options)))
  }
  return {
    status: kernelId => use(kernelId, port => port.status()),
    setPolicy: (kernelId, policy) => use(kernelId, port => port.setPolicy(policy)),
    hangupCall: (kernelId, callId) => use(kernelId, port => port.hangupCall(callId)),
    async close() {
      closed = true
      await Promise.all([...links.values()].map(link => link.close().catch(() => {})))
      links.clear()
    },
  }
}

interface CallsLinkSource {
  readonly openViewLink: (kernelId: KernelId) => KernelLink
  readonly onClose?: (listener: () => void | Promise<void>) => () => void
}

let navigatorCalls: WeakMap<CallsLinkSource, KernelCalls> | undefined

/** Shared lazy KernelCalls instance for a Navigator so calls code stays out of the initial bundle. */
export function kernelCallsFor(source: CallsLinkSource): KernelCalls {
  navigatorCalls ??= new WeakMap()
  let calls = navigatorCalls.get(source)
  if (!calls) {
    calls = startKernelCalls(kernelId => source.openViewLink(kernelId))
    navigatorCalls.set(source, calls)
    const created = calls
    source.onClose?.(() => {
      navigatorCalls?.delete(source)
      return created.close()
    })
  }
  return calls
}
