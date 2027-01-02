// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Device screen lock over the kernel's protocol 1040 Device request and `device_area { area: "lock" }` feed.
import type {
  DeviceLockCommand,
  DeviceLockRequest,
  DeviceLockState as DeviceLockWireState,
  LockNotificationKind,
  LockNotificationSummary,
  LockScreenCard,
  LockScreenCardKind,
  LockTalk,
  LockTalkAgent,
} from "@chariox/kernel-client/lock"
import { mergeValue } from "../data/merge.js"
import { defineResource, noParams } from "../data/resource.js"
import { withoutSecretShapedFields } from "../data/sanitize.js"
import { plainFailureText } from "../failure/plain-kernel-failure.js"
import type { OutlineKernel } from "../navigator/outline.js"

export const deviceLockMinimumProtocolVersion = 1040

export function kernelSupportsDeviceLock(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connected"
    && (kernel.connectivity.protocol ?? 0) >= deviceLockMinimumProtocolVersion
}

/** Local 1065: a double press of the phone's power button talks to an agent. */
export function kernelTalksWhileLocked(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= 1065
}

/** Local 1124: the phone can keep talking to a focused agent on another machine while locked. */
export function kernelTalksRemotelyWhileLocked(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= 1124
}

/** Local 1103: opt-in "Hey phone" wake word while locked. */
export function kernelSupportsHeyPhoneWhileLocked(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= 1103
}

/** True only when the kernel is connected and explicitly speaks an older protocol below 1040. */
export function kernelRefusesDeviceLock(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connected"
    && typeof kernel.connectivity.protocol === "number"
    && kernel.connectivity.protocol < deviceLockMinimumProtocolVersion
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value)

const nonNegativeInt = (value: unknown): number | null =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null

const lockNotificationKinds: ReadonlySet<string> = new Set<LockNotificationKind>([
  "messages",
  "missed_calls",
  "notifications",
])

function parseLockNotifications(value: unknown): readonly LockNotificationSummary[] | undefined {
  if (value === undefined || value === null) return undefined
  if (!Array.isArray(value)) return undefined
  const out: LockNotificationSummary[] = []
  for (const item of value) {
    if (!isRecord(item)) continue
    if (typeof item.kind !== "string" || !lockNotificationKinds.has(item.kind)) continue
    const count = nonNegativeInt(item.count)
    if (count === null || count <= 0) continue
    const latest = item.latest_at_ms !== undefined && item.latest_at_ms !== null
      ? nonNegativeInt(item.latest_at_ms)
      : null
    out.push({
      kind: item.kind as LockNotificationKind,
      count,
      ...(latest !== null ? { latest_at_ms: latest } : {}),
    })
  }
  return out.length > 0 ? out : undefined
}

/**
 * The lock state as the shell holds it. Its cover-sheet cards and what plays stay as the kernel sent them: only the lock screen draws
 * them, so it checks them where it draws (`lock-screen-cards.ts`, in its own chunk) and a cold load does not carry that check.
 */
export type DeviceLockState = Omit<DeviceLockWireState, "cards" | "sound"> & { readonly cards?: unknown; readonly sound?: unknown }

function parseTalk(value: unknown): LockTalk | undefined {
  if (!isRecord(value) || typeof value.state !== "string") return undefined
  // A state this page does not know still says that the phone was asked to listen.
  return {
    state: value.state as LockTalk["state"],
    ...(typeof value.words === "string" ? { words: value.words } : {}),
    ...(typeof value.agent === "string" ? { agent: value.agent } : {}),
    ...(typeof value.answer === "string" ? { answer: value.answer } : {}),
    ...(value.auto_ends === true ? { auto_ends: true } : {}),
    ...(Array.isArray(value.levels) ? { levels: value.levels.filter(level => typeof level === "number") } : {}),
  }
}

function parseTalkAgent(value: unknown): LockTalkAgent | undefined {
  if (!isRecord(value)) return undefined
  if (typeof value.session_id !== "string" || typeof value.agent_id !== "string") return undefined
  const sessionId = value.session_id.trim(), agentId = value.agent_id.trim()
  if (!sessionId || !agentId) return undefined
  if (value.kernel_id !== undefined && (typeof value.kernel_id !== "string" || !value.kernel_id.trim())) return undefined
  return {
    session_id: sessionId, agent_id: agentId,
    ...(typeof value.kernel_id === "string" ? { kernel_id: value.kernel_id } : {}),
    ...(typeof value.kernel_id === "string" && value.follows_default === true ? { follows_default: true } : {}),
    ...(typeof value.name === "string" ? { name: value.name } : {}),
    ...(typeof value.room_title === "string" && value.room_title.trim() ? { room_title: value.room_title } : {}),
  }
}

export function parseDeviceLockState(value: unknown): DeviceLockState | null {
  if (!isRecord(value)) return null
  if (
    typeof value.pin_configured !== "boolean"
    || typeof value.locked !== "boolean"
    || typeof value.chariox_locked !== "boolean"
    || typeof value.shell_locked !== "boolean"
    || typeof value.screen_blanked !== "boolean"
  ) return null
  const failedAttempts = nonNegativeInt(value.failed_attempts)
  if (failedAttempts === null) return null
  let pinLength: number | undefined
  if (value.pin_length !== undefined && value.pin_length !== null) {
    const parsed = nonNegativeInt(value.pin_length)
    if (parsed === null || parsed < 4 || parsed > 12) return null
    pinLength = parsed
  }
  let autoLockSecs: number | undefined
  if (value.auto_lock_secs !== undefined && value.auto_lock_secs !== null) {
    const parsed = nonNegativeInt(value.auto_lock_secs)
    if (parsed === null) return null
    autoLockSecs = parsed
  }
  let retryAfterMs: number | undefined
  if (value.retry_after_ms !== undefined && value.retry_after_ms !== null) {
    const parsed = nonNegativeInt(value.retry_after_ms)
    if (parsed === null) return null
    retryAfterMs = parsed
  }
  const enforced = value.enforced_for_client === undefined ? false : value.enforced_for_client
  if (typeof enforced !== "boolean") return null
  if (value.do_not_disturb !== undefined && typeof value.do_not_disturb !== "boolean") return null
  const doNotDisturb = value.do_not_disturb
  const notifications = parseLockNotifications(value.notifications)
  const talk = parseTalk(value.talk)
  const talkTo = parseTalkAgent(value.talk_to)
  return {
    pin_configured: value.pin_configured,
    ...(pinLength !== undefined ? { pin_length: pinLength } : {}),
    locked: value.locked,
    chariox_locked: value.chariox_locked,
    shell_locked: value.shell_locked,
    screen_blanked: value.screen_blanked,
    ...(autoLockSecs !== undefined ? { auto_lock_secs: autoLockSecs } : {}),
    failed_attempts: failedAttempts,
    ...(retryAfterMs !== undefined ? { retry_after_ms: retryAfterMs } : {}),
    enforced_for_client: enforced,
    ...(doNotDisturb !== undefined ? { do_not_disturb: doNotDisturb } : {}),
    ...(notifications !== undefined ? { notifications } : {}),
    ...(value.cards !== undefined && value.cards !== null ? { cards: value.cards } : {}),
    ...(value.sound ? { sound: value.sound } : {}),
    ...(talk ? { talk } : {}),
    ...(talkTo ? { talk_to: talkTo } : {}),
    ...(typeof value.talk_while_locked === "boolean" ? { talk_while_locked: value.talk_while_locked } : {}),
    ...(typeof value.hey_phone_while_locked === "boolean" ? { hey_phone_while_locked: value.hey_phone_while_locked } : {}),
    ...(typeof value.hey_phone_status === "string" && value.hey_phone_status.length > 0 ? { hey_phone_status: value.hey_phone_status } : {}),
  }
}

export function deviceLockStateOf(reply: unknown): DeviceLockState | null {
  if (!isRecord(reply) || !isRecord(reply.Device)) return null
  return deviceLockFeedOf(reply.Device)
}

export function deviceLockFeedOf(data: unknown): DeviceLockState | null {
  if (!isRecord(data) || !isRecord(data.result)) return null
  const { result } = data
  if (result.op !== "lock") return null
  return parseDeviceLockState(result.lock)
}

export const deviceLockResource = defineResource<DeviceLockState, undefined>({
  name: "device.lock",
  scope: "kernel",
  params: noParams,
  cache: "memory",
  maxBytes: 16 * 1024,
  schema: 1,
  revision: "kernel-feed",
  feed: "device_area",
  owners: ["settings"],
  sanitize: value => {
    const clean: unknown = withoutSecretShapedFields(value)
    return (deviceLockFeedOf(clean) ?? parseDeviceLockState(clean)) ?? undefined
  },
  merge: mergeValue,
})

export function deviceLockPath(kernelId: string): string {
  return `${kernelId}\ndevice.lock`
}

export function deviceLockRequest(command: DeviceLockCommand): DeviceLockRequest {
  return { Device: { command: { op: "lock", ...command } } }
}

export interface DeviceLockRefusal {
  readonly code: string | null
  readonly message: string
}

const codePattern = /\(code=([a-z0-9_]+)(?:\s+retryable=(?:true|false))?\)\s*$/i

export function deviceLockRefusal(error: unknown): DeviceLockRefusal {
  const raw = error instanceof Error ? error.message : String(error ?? "")
  const explicitCode = isRecord(error) && typeof error.code === "string" ? error.code : null
  const code = explicitCode ?? codePattern.exec(raw)?.[1] ?? null
  const stripped = raw
    .replace(/^(?:kernel|local) transport `[^`]*` failed:\s*/i, "")
    .replace(codePattern, "")
    .trim()
  const message = stripped || plainFailureText(error, "The lock request could not be completed.")
  return { code, message }
}

export type DeviceLockSender = (request: DeviceLockRequest) => Promise<unknown>

export interface KernelDeviceLock {
  status(): Promise<DeviceLockState>
  lock(): Promise<DeviceLockState>
  unlock(pin: string): Promise<DeviceLockState>
  talk(on: boolean): Promise<DeviceLockState>
  cancelTalk(): Promise<DeviceLockState>
  talkTo(agent: LockTalkAgent | null): Promise<DeviceLockState>
  setTalkWhileLocked(on: boolean): Promise<DeviceLockState>
  setHeyPhoneWhileLocked(on: boolean): Promise<DeviceLockState>
  setPin(params: { readonly currentPin?: string; readonly newPin: string }): Promise<DeviceLockState>
  clearPin(currentPin: string): Promise<DeviceLockState>
  setAutoLock(seconds: number | null): Promise<DeviceLockState>
}

export function startKernelDeviceLock(send: DeviceLockSender): KernelDeviceLock {
  const call = async (command: DeviceLockCommand): Promise<DeviceLockState> => {
    const reply = await send(deviceLockRequest(command))
    const state = deviceLockStateOf(reply)
    if (!state) throw new Error("The machine returned an unexpected lock status reply.")
    return state
  }
  return {
    status: () => call({ action: "status" }),
    lock: () => call({ action: "lock" }),
    unlock: pin => call({ action: "unlock", pin }),
    talk: on => call({ action: "talk", on }),
    cancelTalk: () => call({ action: "cancel_talk" }),
    talkTo: agent => call(agent ? { action: "talk_to", agent } : { action: "talk_to" }),
    setTalkWhileLocked: on => call({ action: "set_talk_while_locked", on }),
    setHeyPhoneWhileLocked: on => call({ action: "set_hey_phone_while_locked", on }),
    setPin: ({ currentPin, newPin }) => call({
      action: "set_pin",
      ...(currentPin !== undefined ? { current_pin: currentPin } : {}),
      new_pin: newPin,
    }),
    clearPin: currentPin => call({ action: "clear_pin", current_pin: currentPin }),
    setAutoLock: seconds => call(
      seconds === null || seconds <= 0
        ? { action: "set_auto_lock" }
        : { action: "set_auto_lock", seconds },
    ),
  }
}

export type {
  DeviceLockCommand,
  DeviceLockRequest,
  LockNotificationKind,
  LockNotificationSummary,
  LockScreenCard,
  LockScreenCardKind,
  LockTalk,
  LockTalkAgent,
}
