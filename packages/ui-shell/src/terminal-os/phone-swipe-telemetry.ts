// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Development-only phone swipe outcome hook (row 2371 / row 2249).
// Inactive unless the local UI server injects phone_timing.js under CHARIOX_DEV_PHONE_TIMING=1.
// Never sends page content, typed text, or touch coordinates — only fixed reason enums and whole-number counters.

export type PhoneSwipeSurface = "lock" | "keyboard_home" | "home_edge" | "status_bar"

export type PhoneBlankSource = "idle" | "kernel"

export type PhoneSwipeOutcome =
  | "unlocked"
  | "pin_stage_opened"
  | "home_sent"
  | "quick_opened"
  | "above_edge"
  | "excluded"
  | "arrived_guard"
  | "woke"
  | "short"
  | "sideways"
  | "cancelled"
  | "no_start"
  | "no_end"
  | "busy"
  | "submitting"
  | "refused"
  | "shell_only_lock"
  | "holding_screen"
  | "not_cover"
  | "multi_touch"
  | "list_scroll"
  | "blanked_at_end"
  | "not_at_bottom"
  | "no_hit"
  | "pointer_id_mismatch"
  | "dx_exceeded"
  | "key_gesture_taken"
  | "typed_key"

export interface PhoneSwipeReport {
  readonly surface: PhoneSwipeSurface
  readonly outcome: PhoneSwipeOutcome
  readonly upward_px: number
  readonly sideways_px: number
  readonly duration_ms: number
  readonly since_wake_ms: number | null
  readonly since_connect_ms: number | null
  readonly blank_source?: PhoneBlankSource
}

interface PhoneSwipeGlobal {
  __charioxReportPhoneSwipe?: (report: PhoneSwipeReport) => void
}

/** Watchdog window after touchstart/pointerdown before reporting that no end/cancel arrived. */
export const PHONE_SWIPE_NO_END_MS = 2_000

let lastConnectedAtMs: number | null = null
let wasConnected = false
let lastLockWakeAtMs: number | null = null

function monoNow(): number {
  return typeof performance !== "undefined" && typeof performance.now === "function" ? performance.now() : Date.now()
}

function wholeNonNeg(value: number): number {
  if (!Number.isFinite(value)) return 0
  return Math.max(0, Math.round(value))
}

function wholeSigned(value: number): number {
  if (!Number.isFinite(value)) return 0
  return Math.round(value)
}

/** True only when the kernel injected phone_timing.js (CHARIOX_DEV_PHONE_TIMING=1). */
export function isPhoneSwipeTelemetryEnabled(): boolean {
  return typeof globalThis !== "undefined"
    && typeof (globalThis as unknown as PhoneSwipeGlobal).__charioxReportPhoneSwipe === "function"
}

export function notePhoneKernelConnected(connected: boolean): void {
  if (connected && !wasConnected) {
    lastConnectedAtMs = monoNow()
  } else if (!connected) {
    lastConnectedAtMs = null
  }
  wasConnected = connected
}

export function notePhoneLockWake(): void {
  lastLockWakeAtMs = monoNow()
}

export function resetPhoneSwipeTelemetryStateForTest(): void {
  lastConnectedAtMs = null
  wasConnected = false
  lastLockWakeAtMs = null
}

export function reportPhoneSwipe(input: {
  readonly surface: PhoneSwipeSurface
  readonly outcome: PhoneSwipeOutcome
  readonly upwardPx: number
  readonly sidewaysPx: number
  readonly durationMs: number
  readonly blankSource?: PhoneBlankSource | undefined
}): void {
  if (!isPhoneSwipeTelemetryEnabled()) return
  const hook = (globalThis as unknown as PhoneSwipeGlobal).__charioxReportPhoneSwipe
  if (!hook) return
  const now = monoNow()
  const payload: PhoneSwipeReport = {
    surface: input.surface,
    outcome: input.outcome,
    upward_px: wholeSigned(input.upwardPx),
    sideways_px: wholeNonNeg(input.sidewaysPx),
    duration_ms: wholeNonNeg(input.durationMs),
    since_wake_ms: lastLockWakeAtMs === null ? null : wholeNonNeg(now - lastLockWakeAtMs),
    since_connect_ms: lastConnectedAtMs === null ? null : wholeNonNeg(now - lastConnectedAtMs),
    ...(input.blankSource ? { blank_source: input.blankSource } : {}),
  }
  hook(payload)
}
