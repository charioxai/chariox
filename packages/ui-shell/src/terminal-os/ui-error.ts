// SPDX-License-Identifier: AGPL-3.0-only
import { isKernelAccessPendingError, isKernelAwayMessage } from "@chariox/terminal-domain"

// The new UI never shows a failure to the person (owner decision 2026-10-30): the surface draws its neutral state and the failure goes to the console.
export function reportUiError(scope: string, error: unknown): void {
  console.error(`[terminal-os] ${scope}`, error instanceof Error ? error : String(error))
}

/** A background read interrupted by reconnecting, startup handshake or its deadline keeps its remembered state and retries. */
export function reportBackgroundReadError(scope: string, error: unknown): void {
  const message = error instanceof Error ? error.message : String(error)
  if (
    isKernelAwayMessage(message)
    || /^(?:kernel client closed|kernel request timed out|kernel did not answer on the control socket|The kernel is not connected\.?)$/.test(message)
    || isKernelAccessPendingError(error)
  ) {
    console.debug(`[terminal-os] ${scope}`, error)
  } else reportUiError(scope, error)
}
