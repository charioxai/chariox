// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { isKernelAwayMessage, refusedByKernel } from "@chariox/terminal-domain"

const EXPLICIT_REFUSAL_PATTERN =
  /\b(permission denied|access denied|forbidden|unauthorized|unauthenticated|revoked|refused|rejected|not allowed|not permitted|vault (?:is )?locked|device (?:is )?locked|policy|disabled|unsupported|invalid[_ ]request)\b/i

const OFFLINE_OR_TRANSIENT_READ_PATTERN =
  /\b(offline|disconnected|unreachable|not connected|connection (?:closed|lost|reset)|socket closed|network error|failed to fetch|timed out|request timed out|econnrefused|enotfound|link failure|read interrupted|interrupted|transient(?:[_ ]read)?[_ ]error|transient)\b/i

/**
 * True when the machine explicitly refused or rejected a read (e.g. KernelRefusal,
 * permission denied, revoked, locked, disabled, unsupported). Must clear stale caches
 * instead of labeling them offline.
 */
export function isExplicitRefusalError(error: unknown): boolean {
  if (refusedByKernel(error)) return true
  const msg = error instanceof Error ? error.message : String(error)
  if (isKernelAwayMessage(msg)) return false
  return EXPLICIT_REFUSAL_PATTERN.test(msg)
}

/**
 * True when a background refresh failed due to offline, transport, or transient link
 * interruption rather than an explicit refusal from the machine.
 */
export function isOfflineReadError(error: unknown): boolean {
  if (isExplicitRefusalError(error)) return false
  if ((error as { readonly failure?: unknown } | null)?.failure === "kernelUnreachable") return true
  const msg = error instanceof Error ? error.message : String(error)
  return isKernelAwayMessage(msg) || OFFLINE_OR_TRANSIENT_READ_PATTERN.test(msg)
}
