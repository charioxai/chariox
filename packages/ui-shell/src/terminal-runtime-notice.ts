// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
type TerminalRuntimeNoticeEffect = "failure" | "info"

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
  // Task state is projected from agent_work (chip, goal bar, summary), so bare "<agent>: <state>." lines must not linger beside it.
  /^.+: (?:Working|Waiting|Done|Paused|Idle)\.$/i,
]

// Nobody can say whether the agent has the message above it. The kernel's sentences stand in steer_delivery_notes.rs.
const terminalSteerDeliveryNoticePatterns = [
  /^The agent did not confirm this message in time\. /,
  /^The turn ended before the agent confirmed this message\. /,
  /^Chariox stopped while this message was being sent\. /,
]

// Another machine has not confirmed the message above it, or its confirmation is not saved. The kernel's sentences stand in
// remote_prompt_receipt_reconciliation_runtime.rs.
const terminalPromptDeliveryNoticePatterns = [
  /^The other machine has not confirmed this message yet\. /,
  /^The connection to the other machine was replaced before that machine confirmed this message\. /,
  /^The other machine has this message, but this machine could not save that yet\. /,
]

const terminalWorkflowCorrectiveOutcomePatterns = [
  /^Workflow run `[^`]+` produced no structured output on attempt \d+\/\d+; a corrective turn was scheduled\.$/i,
  /^Workflow run `[^`]+` final output failed validation on attempt \d+\/\d+; a corrective turn was scheduled:/i,
]

export function terminalRuntimeNoticeEffect(message: string): TerminalRuntimeNoticeEffect {
  return terminalFailureNoticePatterns.some((pattern) => pattern.test(message.trim()))
    || terminalRuntimeNoticeJsonError(message)
    ? "failure"
    : "info"
}

function terminalRuntimeNoticeIsSuppressed(message: string): boolean {
  return terminalPaneSuppressedNoticePatterns.some((pattern) => pattern.test(message))
}

export function terminalRuntimeNoticeShouldRenderInAgentPane(message: string): boolean {
  const trimmed = message.trim()
  return trimmed.length > 0 && !terminalRuntimeNoticeIsSuppressed(trimmed)
}

/** The machine names a permission by its stored value; the menus call the two "Full access" and "Ask first". */
export function terminalRuntimeNoticeText(message: string): string {
  return message.replace(/\b(permission change[ds] to )(yolo|required)\b/gi, (_, words: string, value: string) => words + (value.toLowerCase() === "yolo" ? "Full access" : "Ask first"))
}

export function terminalRuntimeNoticeIsTaskStatus(message: string): boolean {
  const trimmed = message.trim()
  return trimmed.length > 0
    && !terminalRuntimeNoticeIsSuppressed(trimmed)
    && terminalRuntimeNoticeEntryRole(trimmed) === "status"
    && !terminalRuntimeNoticeIsSteerDelivery(trimmed)
    && !terminalRuntimeNoticeIsPromptDelivery(trimmed)
}

export function terminalRuntimeNoticeIsSteerDelivery(message: string): boolean {
  return terminalSteerDeliveryNoticePatterns.some((pattern) => pattern.test(message.trim()))
}

export function terminalRuntimeNoticeIsPromptDelivery(message: string): boolean {
  return terminalPromptDeliveryNoticePatterns.some((pattern) => pattern.test(message.trim()))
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
    hash = (hash * 31 + char.charCodeAt(0)) >>> 0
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
  if (record.type === "error") {
    return true
  }
  const status = record.status
  if (typeof status === "number" && status >= 400) {
    return true
  }
  const error = record.error
  return Boolean(error && typeof error === "object" && !Array.isArray(error))
}
