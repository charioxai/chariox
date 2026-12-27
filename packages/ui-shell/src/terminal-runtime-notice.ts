// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RuntimeNoticeKind, SessionHistoryNoticeReason } from "@chariox/kernel-client"
import { catalogModelDisplayName, type ProviderCatalog } from "@chariox/terminal-domain"

export type TerminalRuntimeNoticeEffect = "failure" | "info"

export function parseRuntimeNoticeKind(value: unknown): RuntimeNoticeKind | undefined {
  return value === "status" || value === "error" || value === "internal"
    ? value
    : undefined
}

export function parseRuntimeNoticeReason(value: unknown): SessionHistoryNoticeReason | undefined {
  return value === "agent_deadline_reached" || value === "steer_unconfirmed" || value === "prompt_unconfirmed"
    ? value
    : undefined
}

export function terminalRuntimeNoticeEffect(noticeKind?: RuntimeNoticeKind): TerminalRuntimeNoticeEffect {
  return noticeKind === "error" ? "failure" : "info"
}

export function terminalRuntimeNoticeShouldRenderInAgentPane(
  message: string,
  noticeKind?: RuntimeNoticeKind,
): boolean {
  return typeof message === "string" && message.trim().length > 0 && noticeKind !== "internal"
}

const settingsChangeNoticePattern = /^(?:provider|account|model|effort|mode|permission|directory) change[ds] to /i

/** Present a settings-change notice in the words of the menus: clean model display names, permission labels, and no redundant "by you". */
export function terminalRuntimeNoticeText(message: string, catalog?: ProviderCatalog | null): string {
  if (!settingsChangeNoticePattern.test(message.trim())) return message
  return message
    .replace(/\b(permission change[ds] to )(yolo|required)\b/gi, (_, words: string, value: string) => words + (value.toLowerCase() === "yolo" ? "Full access" : "Ask first"))
    .replace(/\b(model change[ds] to )([^\s,]+?)(?=(?:, | by | when |\.$|$))/gi, (_, words: string, value: string) => words + catalogModelDisplayName(catalog, value))
    .replace(/ by you(?=(?: when (?:this turn|its background command) ends|, continuing)?\.$)/, "")
}

export function terminalRuntimeNoticeEntryRole(
  noticeKind?: RuntimeNoticeKind,
): "error" | "status" {
  if (noticeKind === "error") {
    return "error"
  }
  return "status"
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
