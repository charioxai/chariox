// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Commands for Settings, Notification Center, Skills, Extensions, Dictation, Provider Usage and Developer Tool views (S6 UI actions).
// Each command runs the mounted component's own real React handler; no synthetic clicks.
import { useEffect, type RefObject } from "react"

export const SETTINGS_COMMAND_EVENT = "chariox-settings-command"

export type SettingsCommand =
  | { readonly kind: "setTheme"; readonly theme: string }
  | { readonly kind: "addMachine"; readonly open: boolean }
  | { readonly kind: "kernel"; readonly action: "remove" | "confirm_remove" | "cancel_remove" | "undo_remove" | "retry"; readonly kernelId?: string; readonly confirm?: boolean }
  | { readonly kind: "cloudAccount"; readonly action: "sign_in" | "cancel_sign_in" | "sign_out" }
  | { readonly kind: "restartBrowser"; readonly kernelId: string }
  | { readonly kind: "dictation"; readonly action: "set_service" | "download_model"; readonly kernelId: string; readonly service?: "local" | "openai" | "elevenlabs" | null }
  | { readonly kind: "notificationsView"; readonly tab?: "inbox" | "subscriptions" | "sources"; readonly grouped?: boolean; readonly retry?: boolean }
  | { readonly kind: "notificationsCard"; readonly action: "mark_read" | "mark_unread" | "mark_all_read" | "snooze_hour" | "snooze_tomorrow" | "mute" | "unmute" | "open_in_room" | "read_detail" | "close_detail"; readonly cardId?: string; readonly kernelId?: string }
  | { readonly kind: "notificationsSubscription"; readonly action: "inspect" | "close_inspector" | "pause" | "resume" | "test" | "set_mode" | "change_subscriber" | "remove" | "open_turn"; readonly subscriptionId?: string; readonly kernelId?: string; readonly mode?: "queue" | "steer"; readonly agentId?: string; readonly occurrenceId?: string }
  | { readonly kind: "notificationsSource"; readonly action: "new" | "example" | "start" | "cancel" | "send_change" | "turn_on" | "discard"; readonly prompt?: string; readonly example?: string; readonly machine?: string; readonly name?: string; readonly subscribers?: readonly string[] }
  | { readonly kind: "extensionsOpenApp"; readonly app: string; readonly kernelId?: string }
  | { readonly kind: "skillsView"; readonly tab?: "chariox" | "project" | "providers"; readonly action?: "inspect" | "close_detail"; readonly skill?: string; readonly provider?: string }
  | { readonly kind: "skillsManage"; readonly action: string; readonly input: Readonly<Record<string, unknown>> }
  | { readonly kind: "skillsReview"; readonly action: "confirm" | "cancel" }
  | { readonly kind: "providerUsage"; readonly provider?: string; readonly open?: boolean }
  | { readonly kind: "developerInspector"; readonly target: "app" | "link"; readonly action: "close" }
  | { readonly kind: "developerLinkCarrier"; readonly kernelId: string; readonly mode: "auto" | "direct" | "relay" }

export interface SettingsCommandEnvelope {
  readonly command: SettingsCommand
  handled: boolean
  code?: string
  message?: string
  detail?: Readonly<Record<string, unknown>>
  pending?: Promise<void>
}

export type SettingsCommandResult =
  | { readonly ok: true; readonly detail?: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly code: string; readonly message: string }

/** Dispatches a command to mounted S6 surfaces matching `selector` under `scope` until one handles it. */
export async function sendSettingsCommand(scope: ParentNode | null, selector: string, command: SettingsCommand): Promise<SettingsCommandResult> {
  const hosts = scope ? [...scope.querySelectorAll<HTMLElement>(selector)] : []
  if (hosts.length === 0) return { ok: false, code: "surface_not_open", message: `No open view matching "${selector}" for ${command.kind}.` }
  for (const host of hosts) {
    const view = host.ownerDocument.defaultView
    if (!view) continue
    const detail: SettingsCommandEnvelope = { command, handled: false }
    host.dispatchEvent(new view.CustomEvent<SettingsCommandEnvelope>(SETTINGS_COMMAND_EVENT, { detail }))
    if (detail.pending) await detail.pending
    if (!detail.handled) continue
    if (detail.code) return { ok: false, code: detail.code, message: detail.message ?? detail.code }
    return { ok: true, ...(detail.detail ? { detail: detail.detail } : {}) }
  }
  return { ok: false, code: "not_applicable", message: `No matching target in the open view for ${command.kind}.` }
}

/** Listens for S6 UI action commands on the given element ref. */
export function useSettingsCommands(ref: RefObject<HTMLElement | null>, run: (envelope: SettingsCommandEnvelope) => void): void {
  useEffect(() => {
    const host = ref.current
    if (!host) return
    const listener = (event: Event) => run((event as CustomEvent<SettingsCommandEnvelope>).detail)
    host.addEventListener(SETTINGS_COMMAND_EVENT, listener)
    return () => host.removeEventListener(SETTINGS_COMMAND_EVENT, listener)
  })
}
