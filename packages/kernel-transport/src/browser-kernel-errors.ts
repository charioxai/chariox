// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { pageRuntimeState } from "./page-runtime-state.js"
import { userDomainRefusalReason } from "./user-domain-refusal.js"
import {
  relayRequestErrorMessage,
  type RelayRequestError,
} from "./browser-kernel-request-correlation.js"

/**
 * A structured error for a kernel request rejected by the relay/kernel.
 * Keeping the protocol code alongside the Error message lets shared terminal
 * controllers act only on positively identified terminal conditions.
 */
/** Codes of failures on the way to the kernel: the request may or may not have reached it. */
const transportCodes: ReadonlySet<string | null> = new Set(["local_transport_error", "target_not_connected", "target_disconnected", "unavailable"])

export const BrowserKernelRequestError = pageRuntimeState("kernel-request-error", () => class BrowserKernelRequestError extends Error {
  get refusalReason() { return userDomainRefusalReason(this.code) }
  /** The kernel answered with an error code of its own, so it did not apply the request (read by the domain's `refusedByKernel`). */
  get kernelRefused() { return this.code !== null && !transportCodes.has(this.code) }
  readonly code: string | null
  readonly retryable: boolean | null

  constructor(error: RelayRequestError) {
    super(relayRequestErrorMessage(error))
    this.name = "BrowserKernelRequestError"
    this.code = error.code ?? null
    this.retryable = typeof error.retryable === "boolean" ? error.retryable : null
  }
})
export type BrowserKernelRequestError = InstanceType<typeof BrowserKernelRequestError>

/** A subscription whose browser epoch has already retired is an expected lifecycle reply. */
export function isRetiredBrowserLifecycleFailure(_message: string, code?: string | null): boolean {
  return code === "user_domain_stale_reference"
}

/** True when the kernel has already retired this display reference or epoch. */
export function isRetiredDisplayReference(error: unknown): boolean {
  const code = typeof error === "object" && error !== null && "code" in error && typeof error.code === "string"
    ? error.code
    : ""
  return code === "user_domain_stale_reference" || code === "user_domain_stale_epoch"
}

export function isAttachmentNotFoundError(error: unknown): error is BrowserKernelRequestError {
  return error instanceof BrowserKernelRequestError && error.code === "attachment_not_found"
}

/**
 * Provider-isolation rejections are permanent request failures. They must not
 * be downgraded to reconnectable transport errors even when the relay wraps
 * them in a local transport envelope.
 */
export function isManagedProviderIsolationError(error: unknown): boolean {
  if (error instanceof BrowserKernelRequestError) {
    return error.code === "managed_provider_isolation"
      || (error.code === "local_transport_error"
        && managedProviderIsolationOperationPattern.test(error.message))
  }
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  if (!message) return false
  return managedProviderIsolationCodePattern.test(message)
    || (managedProviderIsolationOperationPattern.test(message)
      && localTransportErrorPattern.test(message))
}

const managedProviderIsolationCodePattern = /\bcode\s*=\s*managed_provider_isolation\b/i
const localTransportErrorPattern = /\blocal_transport_error\b/i
const managedProviderIsolationOperationPattern =
  /\blocal transport\s+[`'"]?managed_provider_isolation[`'"]?\s+failed\b/i

import { isKernelTargetAwayMessage } from "./kernel-target-away.js"

export { isKernelTargetAwayMessage }

/** A warning that only reports a kernel being away (restarting, stopped) is an expected state retried quietly: debug, not console noise. */
export function transportLogLevel(level: "debug" | "info" | "warn", fields: Readonly<Record<string, unknown>>): "debug" | "info" | "warn" {
  if (level !== "warn" || typeof fields.message !== "string") return level
  const message = fields.message
  if (message === "kernel client closed" || message === "kernel did not answer on the control socket" || isKernelTargetAwayMessage(message)) {
    return "debug"
  }
  return level
}
