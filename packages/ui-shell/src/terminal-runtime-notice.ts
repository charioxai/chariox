// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { catalogModelDisplayName, type ProviderCatalog } from "@chariox/terminal-domain"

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

const terminalPaneSuppressedNoticePatterns = [
  /^A queued message from attachment `[^`]+` was added to agent `[^`]+` in session `[^`]+` as `[^`]+`\. Queue depth is now \d+\.$/i,
]

// G17: kernel lifecycle notices are public status.
const terminalTaskStatusNoticePatterns = [
  /^Blocked: /i,
  /^Stopped from Health\.$/i,
  /^.+: Worker connection (?:uncertain\. (?:Chariox|The kernel) is checking for reconnection\.|restored\.)$/i,
  // A change of the agent's own settings: "Model changed to X, continuing." or "Model changes to X when this turn ends."
  /^(?:provider|account|model|effort|mode|permission|directory) changed to .+(?:, continuing)?\.$/i,
  /^(?:provider|account|model|effort|mode|permission|directory) changes to .+ when (?:this turn|its background command) ends\.$/i,
  // Row 1809: an agent lost an account whose sign-in never worked.
  /^Account ".+" could not sign in and was removed\. /,
  // Row 325: turn-less Room and workspace notices from the kernel.
  /^Chariox trusted .+ for Claude Code\.$/,
  /^\/sudo <prompt> replaces \/meta\./,
  /^Kernel storage (?:is full|has space again)\./,
  /^The kernel stopped saving changes after a save whose outcome it could not confirm\./,
  // Row 2144: the first start with OpenCode tools of the person's own takes minutes.
  /^OpenCode is being prepared: /,
]

// The kernel narrates each task transition as "<agent>: <state>." Task state is projected from agent_work
// (chip, goal bar, summary), so a transition line must not linger in the status strip beside it.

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

export function terminalRuntimeNoticeShouldRenderInAgentPane(message: string): boolean {
  const trimmed = message.trim()
  return trimmed.length > 0
    && (terminalRuntimeNoticeEffect(trimmed) === "failure"
      || terminalWorkflowCorrectiveOutcomePatterns.some((pattern) => pattern.test(trimmed))
      || terminalRuntimeNoticeIsSteerDelivery(trimmed)
      || terminalRuntimeNoticeIsPromptDelivery(trimmed)
      || terminalRuntimeNoticeIsTaskStatus(trimmed))
    && !terminalPaneSuppressedNoticePatterns.some((pattern) => pattern.test(trimmed))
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

export function terminalRuntimeNoticeIsTaskStatus(message: string): boolean {
  return terminalTaskStatusNoticePatterns.some((pattern) => pattern.test(message.trim()))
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
