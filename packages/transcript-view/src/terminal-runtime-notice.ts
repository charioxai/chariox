export type RuntimeNoticeKind = "status" | "error" | "workflow_note" | "internal"

export type TerminalRuntimeNoticeEffect = "failure" | "info"

export function terminalRuntimeNoticeEffect(noticeKind?: RuntimeNoticeKind): TerminalRuntimeNoticeEffect {
  return noticeKind === "error" ? "failure" : "info"
}

export function terminalRuntimeNoticeShouldRenderInAgentPane(
  message: string,
  noticeKind?: RuntimeNoticeKind,
): boolean {
  return message.trim().length > 0 && noticeKind !== "internal"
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
