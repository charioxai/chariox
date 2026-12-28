export type RuntimeNoticeKind = "status" | "error" | "internal"

export type TerminalRuntimeNoticeEffect = "failure" | "info"

export function terminalRuntimeNoticeEffect(noticeKind?: RuntimeNoticeKind): TerminalRuntimeNoticeEffect {
  return noticeKind === "error" ? "failure" : "info"
}

export function terminalRuntimeNoticeShouldRenderInAgentPane(
  message: string,
  noticeKind?: RuntimeNoticeKind,
): boolean {
  return typeof message === "string" && message.trim().length > 0 && noticeKind !== "internal"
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
