// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type DeviceLockCommand =
  | { readonly action: "status" }
  | { readonly action: "lock" }
  | { readonly action: "unlock"; readonly pin: string }
  | { readonly action: "set_pin"; readonly current_pin?: string; readonly new_pin: string }
  | { readonly action: "clear_pin"; readonly current_pin: string }
  | { readonly action: "set_auto_lock"; readonly seconds?: number }
  /** Protocol 1073: what `DeviceLockState.sound` shows, from the device's own screen only, also while locked. */
  | { readonly action: "pause_sound" }
  | { readonly action: "resume_sound" }

export interface DeviceLockRequest {
  readonly Device: {
    readonly command: {
      readonly op: "lock"
    } & DeviceLockCommand
  }
}

export type LockNotificationKind = "messages" | "missed_calls" | "notifications"

export interface LockNotificationSummary {
  readonly kind: LockNotificationKind
  readonly count: number
  readonly latest_at_ms?: number
}

export type LockScreenCardKind = "needs_you" | "message" | "call" | "notice"

export interface LockScreenCard {
  readonly card_id: string
  readonly kind: LockScreenCardKind
  readonly origin_label?: string
  readonly title: string
  readonly body?: string
  readonly created_at_ms: number
}

/** What an App plays on this device's own speaker. */
export interface LockScreenSound {
  readonly title: string
  readonly line?: string
  readonly playing: boolean
}

export interface DeviceLockState {
  readonly pin_configured: boolean
  readonly pin_length?: number
  readonly locked: boolean
  readonly chariox_locked: boolean
  readonly shell_locked: boolean
  readonly screen_blanked: boolean
  readonly auto_lock_secs?: number
  readonly failed_attempts: number
  readonly retry_after_ms?: number
  readonly enforced_for_client: boolean
  readonly do_not_disturb?: boolean
  readonly notifications?: readonly LockNotificationSummary[]
  readonly cards?: readonly LockScreenCard[]
  readonly sound?: LockScreenSound
}

export interface DeviceLockResponse {
  readonly Device: {
    readonly result: {
      readonly op: "lock"
      readonly lock: DeviceLockState
    }
  }
}

export interface DeviceLockFeedSnapshot {
  readonly result: {
    readonly op: "lock"
    readonly lock: DeviceLockState
  }
}
