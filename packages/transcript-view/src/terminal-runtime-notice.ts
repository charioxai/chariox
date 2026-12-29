// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import {
  runtimeNoticeEffect,
  runtimeNoticeEntryRole,
  runtimeNoticeShouldRenderInAgentPane,
  type RuntimeNoticeKind,
  type TerminalRuntimeNoticeEffect,
} from "@chariox/kernel-client"

export type { RuntimeNoticeKind, TerminalRuntimeNoticeEffect }

export function terminalRuntimeNoticeEffect(noticeKind?: RuntimeNoticeKind): TerminalRuntimeNoticeEffect {
  return runtimeNoticeEffect(noticeKind)
}

export function terminalRuntimeNoticeShouldRenderInAgentPane(
  message: string,
  noticeKind?: RuntimeNoticeKind,
): boolean {
  return runtimeNoticeShouldRenderInAgentPane(message, noticeKind)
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
