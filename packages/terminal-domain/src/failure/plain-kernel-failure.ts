// SPDX-License-Identifier: AGPL-3.0-only
// A kernel service's own refusal is relayed as "relay transport `<service>` failed with code `<code>` (retryable=…): <sentence>".
const transportWrapper = /(?:(?:kernel|local) transport `[^`]*` failed:|relay transport `[^`]*` failed with code `[^`]*` \(retryable=(?:true|false)\):)\s*/gi
const wrapped = /(?:kernel|local) transport `[^`]*` failed:|relay transport `[^`]*` failed with code `[^`]*` \(retryable=(?:true|false)\):|\(code=[^)]*\)\s*$/i

/**
 * The sentence a person reads for a kernel refusal: the relay's or client's
 * "local/kernel transport `op` failed: … (code=… retryable=…)" or "relay transport `op` failed with code `…` (retryable=…): …"
 * wrapper is dropped and only the kernel's own explanation stays.
 */
export function plainKernelFailure(message: string): string {
  if (/session alias .* is invalid: alias must use lowercase letters/i.test(message)) return "Use A-Z, 0-9, spaces, - or _. Capital letters become lowercase and spaces become underscores."
  if (isKernelAwayMessage(message)) return "Reconnecting to the machine…"
  if (/\(code=session_not_found\b/i.test(message)) return "This Room is no longer available. Close it and reopen it from the Sidebar."
  if (!wrapped.test(message)) return message
  const text = message
    .replace(transportWrapper, "")
    .replace(/\s*\(code=[^)]*\)\s*$/i, "")
    .trim()
  if (!text) return "The machine could not complete that."
  const sentence = text[0]!.toUpperCase() + text.slice(1)
  return /[.!?]$/.test(sentence) ? sentence : `${sentence}.`
}

/** The kernel (or its relay target) is briefly away: a restart, not a failure. */
export function isKernelAwayMessage(message: string): boolean {
  const unwrapped = message.replace(transportWrapper, "").replace(/\s*\(code=[^)]*\)\s*$/i, "").trim()
  return /^Reconnecting to the (?:kernel|machine)(?:…|\.\.\.)?$/i.test(unwrapped) || isKernelTargetAwayMessage(message) || /websocket (?:closed|error)/i.test(message)
}

/** The relay or Cloud says the kernel target is away (restarting), not that a request failed. */
export function isKernelTargetAwayMessage(message: string): boolean {
  return /target daemon (?:is not connected|disconnected)|code=target_(?:not_connected|disconnected)|Selected relay kernel target is (?:not online|stale|draining)|No fresh online relay kernel target|No local relay kernel target matches the requested daemon id or alias/i.test(message)
}

// What marks a message as machine text: a snake_case code, a file position, a transport or controller name, a process outcome, braces or a stack.
const machineText = [
  /\b[a-z][a-z0-9]*(?:_[a-z0-9]+)+\b/,
  /\bERR_[A-Z_]+\b/,
  /\.(?:mjs|cjs|js|ts|tsx|rs):\d+/,
  /\bat \S+:\d+/,
  /\b(?:kernel_browser|transport|controller|host\.[a-z]+|stderr|exit status|exited|os error|diagnostic|errno)\b/i,
  /\(code=|\bcode=[a-z_]+/i,
  /[{}[\]<>]|\bundefined\b|\bnull\b|\[object/,
  /\bMD-\d|\bMP-\d/,
  /\bE[A-Z]{3,}\b/,
  /\bkernel request timed out\b|\btimed out after\b|\bstatus \d{3}\b/i,
]

/**
 * What a person reads for a failure: the failure's own sentence when it reads as one, otherwise the plain `fallback` the caller
 * wrote for that action (a state and what to do next). The raw text never reaches the person; the caller logs it.
 */
export function plainFailureText(error: unknown, fallback: string): string {
  const raw = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  const text = plainKernelFailure(raw).trim()
  if (isKernelAwayMessage(raw)) return text
  if (!text || text.length > 200 || text.includes("\n") || !/\s/.test(text)) return fallback
  return machineText.some(pattern => pattern.test(text)) ? fallback : text
}
