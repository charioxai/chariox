// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { formatRuntimeNoticeMessage } from "@chariox/kernel-client/runtime-notice"
import { isKernelTargetAwayMessage } from "@chariox/kernel-transport/kernel-target-away"
export { isKernelTargetAwayMessage } from "@chariox/kernel-transport/kernel-target-away"
// A kernel service's own refusal is relayed as "relay transport `<service>` failed with code `<code>` (retryable=…): <sentence>".
const transportWrapper = /(?:(?:kernel|local) transport `[^`]*` failed:|relay transport `[^`]*` failed with code `[^`]*` \(retryable=(?:true|false)\):)\s*/gi
const wrapped = /(?:kernel|local) transport `[^`]*` failed:|relay transport `[^`]*` failed with code `[^`]*` \(retryable=(?:true|false)\):|\(code=[^)]*\)\s*$/i

/** Files refuses the folders of the machine's own data. The kernel's sentence names the path and itself; a person needs the reason. */
function protectedPlace(message: string): string | null {
  if (!/\(code=file_state_protected\b|with code `file_state_protected`|\bown state or Vault\b/i.test(message)) return null
  if (/\boverlaps the kernel's own state\b/i.test(message)) return "Chariox keeps its own data and the Vault there. Choose another file path."
  const none = /\bNone of the (\d+) items could be done; (.+?): (?=`)/i.exec(message)
  if (none) return `None of the ${none[1]} items could be done. ${none[2]!.replace(/\/+$/, "").split("/").at(-1)}: ${protectedPlace(message.slice(none.index + none[0].length))}`
  if (/\bnever replaces or deletes\b/i.test(message)) return "Files does not replace or delete this folder: Chariox keeps its own data and the Vault in it."
  return "Files does not show this folder: Chariox keeps its own data and the Vault here."
}

// Only kernel refusal codes known to format a kernel-authored UTC timestamp are converted to local screen time;
// arbitrary program/command/file text stays letter-for-letter unchanged.
const kernelClockRefusalCode = /\b(?:code=|with code `)(?:agent_deadline_reached|provider_profile_usage_exhausted)\b/i

export const PROMPT_TOO_LARGE_MESSAGE = "This file is too large to send with a prompt. Files up to 8 MB total work."

/** Client or kernel refusal for a prompt + attachments exceeding the relay request size limit. */
export function isPromptTooLargeError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  return /exceed the \d+\s*MiB relay request limit/i.test(message)
}

/**
 * The sentence a person reads for a kernel refusal: the relay's or client's
 * "local/kernel transport `op` failed: … (code=… retryable=…)" or "relay transport `op` failed with code `…` (retryable=…): …"
 * wrapper is dropped and only the kernel's own explanation stays.
 */
export function plainKernelFailure(message: string): string {
  if (/exceed the \d+\s*MiB relay request limit/i.test(message)) return PROMPT_TOO_LARGE_MESSAGE
  if (/session alias .* is invalid: alias must use lowercase letters/i.test(message)) return "Use A-Z, 0-9, spaces, - or _. Capital letters become lowercase and spaces become underscores."
  if (isKernelAwayMessage(message)) return "Reconnecting to the machine…"
  if (/\(code=session_not_found\b/i.test(message)) return "This Room is no longer available. Close it and reopen it from the Sidebar."
  const place = protectedPlace(message)
  if (place) return place
  if (!wrapped.test(message)) return message
  const rawText = message
    .replace(transportWrapper, "")
    .replace(/\s*\(code=[^)]*\)\s*$/i, "")
    .trim()
  const text = kernelClockRefusalCode.test(message) ? formatRuntimeNoticeMessage(rawText) : rawText
  if (!text) return "The machine could not complete that."
  const sentence = text[0]!.toUpperCase() + text.slice(1)
  return /[.!?]$/.test(sentence) ? sentence : `${sentence}.`
}

/** The kernel (or its relay target) is briefly away: a restart, not a failure. */
export function isKernelAwayMessage(message: string): boolean {
  const unwrapped = message.replace(transportWrapper, "").replace(/\s*\(code=[^)]*\)\s*$/i, "").trim()
  return /^Reconnecting to the (?:kernel|machine)(?:…|\.\.\.)?$/i.test(unwrapped) || isKernelTargetAwayMessage(message) || /websocket (?:closed|error)/i.test(message)
}

const namedEntity = /\b(?:agent|account|profile|session|room)\s+`[^`]*`/gi

// What marks a message as machine text: a snake_case code, a file position, a transport or controller name, a process outcome, braces or a stack.
const machineText = [
  /\b[a-z][a-z0-9]*(?:_[a-z0-9]+)+\b/,
  /\bERR_[A-Z_]+\b/,
  /\.(?:mjs|cjs|js|ts|tsx|rs):\d+/,
  /\bat (?![0-2]?\d:\d{2}(?::\d{2})?\b)\S+:\d+/,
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
 * A sentence longer than `maxLength` reads as a dump, not a sentence.
 */
export function plainFailureText(error: unknown, fallback: string, maxLength = 200): string {
  const raw = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  const text = plainKernelFailure(raw).trim()
  if (isKernelAwayMessage(raw)) return text
  if (!text || text.length > maxLength || text.includes("\n") || !/\s/.test(text)) return fallback
  // A name the person or the kernel gave (agent `row_1`, account `work_account`) is not machine text, whatever its characters.
  const unnamed = text.replace(namedEntity, "")
  return machineText.some(pattern => pattern.test(unnamed)) ? fallback : text
}
