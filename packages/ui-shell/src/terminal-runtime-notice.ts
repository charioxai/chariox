// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RuntimeNoticeKind, SessionHistoryNoticeReason } from "@chariox/kernel-client"

export type TerminalRuntimeNoticeEffect = "failure" | "info"

export function parseRuntimeNoticeKind(value: unknown): RuntimeNoticeKind | undefined {
  return value === "status" || value === "error" || value === "workflow_note" || value === "internal"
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
  return message.trim().length > 0 && noticeKind !== "internal"
}

/** The machine names a permission by its stored value; the menus call the two "Full access" and "Ask first". */
export function terminalRuntimeNoticeText(message: string): string {
  return message.replace(/\b(permission change[ds] to )(yolo|required)\b/gi, (_, words: string, value: string) => words + (value.toLowerCase() === "yolo" ? "Full access" : "Ask first"))
}

export function terminalRuntimeNoticeEntryRole(
  noticeKind?: RuntimeNoticeKind,
): "assistant" | "error" | "status" {
  if (noticeKind === "error") {
    return "error"
  }
  if (noticeKind === "workflow_note") {
    return "assistant"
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
