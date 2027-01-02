// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type DeviceLockCommand =
  | { readonly action: "status" }
  | { readonly action: "lock" }
  | { readonly action: "unlock"; readonly pin: string }
  /** Starts or stops listening on this device's own locked screen. */
  | { readonly action: "talk"; readonly on: boolean }
  /** Cancels active listening on this device's own screen, discarding the recording without sending. */
  | { readonly action: "cancel_talk" }
  /** Which agent the person sees on this device's own screen: a double press of the power key talks to it. */
  | { readonly action: "talk_to"; readonly agent?: LockTalkAgent }
  | { readonly action: "set_talk_while_locked"; readonly on: boolean }
  | { readonly action: "set_hey_phone_while_locked"; readonly on: boolean }
  | { readonly action: "set_pin"; readonly current_pin?: string; readonly new_pin: string }
  | { readonly action: "clear_pin"; readonly current_pin: string }
  | { readonly action: "set_auto_lock"; readonly seconds?: number }
  /** Protocol 1073: what `DeviceLockState.sound` shows, from the device's own screen only, also while locked. */
  | { readonly action: "pause_sound" }
  | { readonly action: "resume_sound" }

export interface LockTalkAgent {
  readonly follows_default?: boolean
  readonly kernel_id?: string
  readonly name?: string
  readonly room_title?: string
  readonly session_id: string
  readonly agent_id: string
}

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
  readonly talk?: LockTalk
  /** Which agent this device's own unlocked screen talks to (Home bar, Talk, and power-key double press). */
  readonly talk_to?: LockTalkAgent
  /** Whether a double press of the power key talks to an agent. Absent: the person was not asked yet. */
  readonly talk_while_locked?: boolean
  /** Whether "Hey phone" listens for the owner's voice while locked. Off unless turned on. */
  readonly hey_phone_while_locked?: boolean
  /** Plain pause reason while "Hey phone" is turned on but paused. */
  readonly hey_phone_status?: string
}

/** `listening` alone means that the microphone records. */
export type LockTalkState =
  | "listening"
  | "understanding"
  | "heard"
  | "thinking"
  | "answering"
  | "answered"
  | "waits_for_unlock"
  | "nothing_heard"
  | "no_microphone"
  | "no_speech_model"
  | "no_agent"
  | "remote_unreachable"
  | "remote_older"
  | "delivery_uncertain"
  | "turned_off"
  | "voice_not_recorded"
  | "another_voice"
  | "failed"

/** What the phone hears after a double press of its power key. Sent only to the phone's own locked screen. */
export interface LockTalk {
  readonly state: LockTalkState
  readonly words?: string
  /** How loud it was, 0 to 100, the newest last. Absent in silence and when the microphone is off. */
  readonly levels?: readonly number[]
  /** The name of the agent that listens and answers. */
  readonly agent?: string
  /** What it has answered so far. */
  readonly answer?: string
  /** True when listening ends on its own after speech stops (e.g. "Hey phone"). */
  readonly auto_ends?: boolean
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
