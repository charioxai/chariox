// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared tap-to-open navigation for Inbox cards (used by both Row 1225 Notification Center and Row 1226 banners).
import type { KernelId } from "@chariox/terminal-domain"
import { isSavingStopped, type InboxEntry } from "../data/use-person-inbox.js"
import type { OpenAppItem } from "../pane-turn-info.js"

export interface OpenInboxTargetHandlers {
  readonly openRoom: (entry: InboxEntry) => void
  readonly openAssistant?: ((kernelId: KernelId, sessionId: string | null) => boolean | void) | null
  readonly openPhone?: ((kernelId: KernelId, tab?: "keypad" | "recents" | "contacts") => void) | null
  readonly openMessages?: ((kernelId: KernelId, threadId?: string) => void) | null
  readonly openApp?: ((kernelId: KernelId, appId: string, item?: OpenAppItem) => boolean | void) | null
  readonly openAccounts?: ((kernelId: KernelId) => void) | null
  /** Where the notice of a machine that can no longer save leads (row 2135). */
  readonly openSoftwareUpdate?: ((kernelId: KernelId) => void) | null
}

/** Opens the exact Room, Assistant, App item, Phone recents, Messages thread, or Accounts section that raised an Inbox card. */
export function openInboxTarget(entry: InboxEntry, handlers: OpenInboxTargetHandlers): boolean {
  if (isSavingStopped(entry)) {
    handlers.openSoftwareUpdate?.(entry.kernel.id)
    return Boolean(handlers.openSoftwareUpdate)
  }
  const target = entry.card.origin.itemTarget, appName = entry.card.origin.appName
  if (target) {
    switch (target.kind) {
      case "open_room":
        handlers.openRoom(entry)
        return true
      case "open_assistant": {
        if (handlers.openAssistant) {
          return handlers.openAssistant(entry.kernel.id, target.sessionId ?? (entry.card.roomId || null)) !== false
        }
        handlers.openRoom(entry)
        return true
      }
      case "open_phone":
        if (!handlers.openPhone) return false
        handlers.openPhone(target.kernelId as KernelId, "recents")
        return true
      case "open_messages":
        if (!handlers.openMessages) return false
        handlers.openMessages(target.kernelId as KernelId, target.threadId)
        return true
      case "open_app":
        if (!handlers.openApp) return false
        return handlers.openApp(target.kernelId as KernelId, target.appId, { itemId: target.itemId, itemData: target.itemData, appName }) !== false
      case "open_accounts":
        if (!handlers.openAccounts) return false
        handlers.openAccounts(target.kernelId as KernelId)
        return true
    }
  }
  if (entry.card.origin.kind === "assistant" && handlers.openAssistant) {
    return handlers.openAssistant(entry.kernel.id, entry.card.roomId || null) !== false
  }
  if (entry.card.origin.kind === "app" && entry.card.origin.appId) {
    const appId = entry.card.origin.appId
    if (appId === "builtin:phone" && handlers.openPhone) {
      handlers.openPhone(entry.kernel.id, "recents")
      return true
    }
    if (appId === "builtin:messages" && handlers.openMessages) {
      handlers.openMessages(entry.kernel.id)
      return true
    }
    if (handlers.openApp) {
      return handlers.openApp(entry.kernel.id, appId, { appName }) !== false
    }
  }
  if (entry.card.kind === "notice" && entry.card.notice.action) {
    const action = entry.card.notice.action
    if (action.kind === "open_phone" && handlers.openPhone) {
      handlers.openPhone(action.kernelId as KernelId, "recents")
      return true
    }
    if (action.kind === "open_messages" && handlers.openMessages) {
      handlers.openMessages(action.kernelId as KernelId, action.threadId)
      return true
    }
    if (action.kind === "open_app" && handlers.openApp) {
      return handlers.openApp(action.kernelId as KernelId, action.appId, { itemId: action.itemId, itemData: action.itemData, appName }) !== false
    }
    if (action.kind === "provider_sign_in" && handlers.openAccounts) {
      handlers.openAccounts(action.kernelId as KernelId)
      return true
    }
  }
  if (entry.card.kind === "notice" && entry.card.notice.agentId.startsWith("app-notify:") && handlers.openApp) {
    const installationId = entry.card.notice.agentId.slice("app-notify:".length).trim()
    if (installationId) {
      return handlers.openApp(entry.kernel.id, `install:${installationId}`, { appName }) !== false
    }
  }
  if (entry.card.roomId !== "" && entry.card.roomId !== "kernel-access") {
    handlers.openRoom(entry)
    return true
  }
  return false
}

/**
 * Resolves an installed App on the exact originating machine for an App notification.
 * Supports both canonical `appId` and `install:<installationId>` fallback; never redirects to another machine.
 */
export function resolveNotificationAppEntry<T extends { readonly kernelId: KernelId; readonly appId: string; readonly installationId?: string }>(
  machineApps: readonly T[],
  kernelId: KernelId,
  appId: string,
): T | null {
  const installationId = appId.startsWith("install:") ? appId.slice("install:".length).trim() : ""
  return machineApps.find(entry =>
    entry.kernelId === kernelId
    && (entry.appId === appId || (installationId.length > 0 && entry.installationId === installationId))) ?? null
}
