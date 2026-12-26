export type TerminalRuntimeNoticeEffect = "failure" | "info"

const terminalFailureNoticePatterns = [
  /^Provider launch `[^`]+` failed before it became ready:/i,
  /^Prompt dispatch failed after acknowledgement:/i,
  /^Remote prompt dispatch failed after acknowledgement:/i,
  /^Provider prompt dispatch failed:/i,
  /^Provider run `[^`]+` for `[^`]+` ended unexpectedly[.:]/i,
  /^Provider exited before the prompt was delivered:/i,
  /^Workflow run `[^`]+` failed after provider turn failure:/i,
  /\b(?:access|refresh|oauth) token\b.*\b(?:could not be refreshed|failed to refresh|expired|invalid|revoked)\b/i,
  /\b(?:authentication|authorization)\b.*\b(?:failed|invalid|expired|revoked|unauthorized)\b/i,
  /^(?:unauthorized|invalid api key|api key (?:is )?invalid)\b/i,
]

// Internal kernel plumbing and legacy single-word task-transition lines stay out of the conversation;
// every other runtime notice the kernel writes is shown to the person as status unless it is an error or corrective reply.
const terminalPaneSuppressedNoticePatterns = [
  /^A queued message from attachment `[^`]+` was added to agent `[^`]+` in session `[^`]+` as `[^`]+`\. Queue depth is now \d+\.$/i,
  /^Attachment `[^`]+` (?:queued prompt|steered queued prompt|cancelled queued prompt|updated queued prompt|requested cancellation of active (?:remote )?prompt|updated configuration for session) /i,
  /^Recovered accepted queued steer `[^`]+` from its exact worker receipt\.$/i,
  /^Agent inbox: event \d+ from /i,
  /^Event \d+ is durable and pending:/i,
  /^.+: (?:Working|Waiting|Done|Paused|Idle)\.$/i,
]

const terminalWorkflowCorrectiveOutcomePatterns = [
  /^Workflow run `[^`]+` produced no structured output on attempt \d+\/\d+; a corrective turn was scheduled\.$/i,
  /^Workflow run `[^`]+` final output failed validation on attempt \d+\/\d+; a corrective turn was scheduled:/i,
]

function terminalRuntimeNoticeIsSuppressed(message: string): boolean {
  return terminalPaneSuppressedNoticePatterns.some((pattern) => pattern.test(message))
}

export function terminalRuntimeNoticeEffect(message: string): TerminalRuntimeNoticeEffect {
  return terminalFailureNoticePatterns.some((pattern) => pattern.test(message.trim()))
    || terminalRuntimeNoticeJsonError(message)
    ? "failure"
    : "info"
}

export function terminalRuntimeNoticeShouldRenderInAgentPane(message: string): boolean {
  if (typeof message !== "string") {
    return false
  }
  const trimmed = message.trim()
  return trimmed.length > 0 && !terminalRuntimeNoticeIsSuppressed(trimmed)
}

export function terminalRuntimeNoticeIsTaskStatus(message: string): boolean {
  if (typeof message !== "string") {
    return false
  }
  const trimmed = message.trim()
  return trimmed.length > 0
    && !terminalRuntimeNoticeIsSuppressed(trimmed)
    && terminalRuntimeNoticeEntryRole(trimmed) === "status"
}

export function terminalRuntimeNoticeEntryRole(message: string): "assistant" | "error" | "status" {
  if (terminalRuntimeNoticeEffect(message) === "failure") {
    return "error"
  }
  return terminalWorkflowCorrectiveOutcomePatterns.some((pattern) => pattern.test(message.trim()))
    ? "assistant"
    : "status"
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

function terminalRuntimeNoticeJsonError(message: string): boolean {
  let parsed: unknown
  try {
    parsed = JSON.parse(message)
  } catch {
    return false
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return false
  }
  const record = parsed as Record<string, unknown>
  if (Object.hasOwn(record, "type") && record.type === "error") {
    return true
  }
  const status = Object.hasOwn(record, "status") ? record.status : undefined
  if (typeof status === "number" && Number.isFinite(status) && status >= 400 && status <= 599) {
    return true
  }
  const error = Object.hasOwn(record, "error") ? record.error : undefined
  return Boolean(error && typeof error === "object" && !Array.isArray(error))
}
