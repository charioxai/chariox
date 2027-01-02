// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  formatRuntimeNoticeMessage,
  parseRuntimeNoticeKind,
  runtimeNoticeEffect,
  runtimeNoticeEntryRole,
  runtimeNoticeShouldRenderInAgentPane,
  type TerminalRuntimeNoticeEffect,
} from "@chariox/kernel-client/runtime-notice"
import type { RuntimeNoticeKind, SessionHistoryNoticeReason } from "@chariox/kernel-client"
import { catalogModelDisplayName, type ProviderCatalog } from "@chariox/terminal-domain"

export { parseRuntimeNoticeKind }
export type { TerminalRuntimeNoticeEffect }

export function parseRuntimeNoticeReason(value: unknown): SessionHistoryNoticeReason | undefined {
  return value === "agent_deadline_reached"
    || value === "steer_unconfirmed"
    || value === "prompt_unconfirmed"
    || value === "inbox_deferred"
    || value === "sudo_inbox_deferred"
    ? value
    : undefined
}

export function terminalRuntimeNoticeEffect(noticeKind?: RuntimeNoticeKind): TerminalRuntimeNoticeEffect {
  return runtimeNoticeEffect(noticeKind)
}

export function terminalRuntimeNoticeShouldRenderInAgentPane(
  message: string,
  noticeKind?: RuntimeNoticeKind,
): boolean {
  return runtimeNoticeShouldRenderInAgentPane(message, noticeKind)
}

const settingsChangeNoticePattern = /^(?:provider|account|model|effort|mode|permission|directory) change[ds] to /i

/** Present a shown notice in plain local words (local time instead of UTC; clean model/permission labels if ever formatted directly). */
export function terminalRuntimeNoticeText(
  message: string,
  catalog?: ProviderCatalog | null,
  options?: { readonly timestampMs?: number | undefined; readonly timeZone?: string | undefined },
): string {
  const localized = formatRuntimeNoticeMessage(message, options)
  if (!settingsChangeNoticePattern.test(localized.trim())) return localized
  return localized
    .replace(/\b(permission change[ds] to )(yolo|required)\b/gi, (_, words: string, value: string) => words + (value.toLowerCase() === "yolo" ? "Full access" : "Ask first"))
    .replace(/\b(model change[ds] to )([^\s,]+?)(?=(?:, | by | when |\.$|$))/gi, (_, words: string, value: string) => words + catalogModelDisplayName(catalog, value))
    .replace(/ by you(?=(?: when (?:this turn|its background command) ends(?: \([^\n]+\))?|, continuing)?\.$)/, "")
}

export function terminalRuntimeNoticeEntryRole(
  noticeKind?: RuntimeNoticeKind,
): "error" | "status" {
  return runtimeNoticeEntryRole(noticeKind)
}

export function terminalRuntimeNoticeEntryKey(agentId: string, providerRunId: string | null, message: string): string {
  return `runtime-notice:${providerRunId ?? "session"}:${agentId}:${terminalRuntimeNoticeMessageHash(message)}`
}

export function terminalRuntimeNoticeMessageHash(message: string): string {
  let hash = 0
  for (const char of message) {
    hash = (hash * 31 + (char.codePointAt(0) ?? char.charCodeAt(0))) >>> 0
  }
  return hash.toString(16)
}
