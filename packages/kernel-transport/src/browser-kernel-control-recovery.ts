// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { PendingKernelRequest } from "./browser-kernel-request-correlation.js"

// only reads can move to a new target, identity or local carrier.
const recoverableControlRequestKinds = new Set([
  "GetSessionHistoryOutline",
  "GetSessionHistoryBlobContent",
  "GetProviderCatalog",
  "GetTerminalCommandCatalog",
  "GetPromptInputHistory",
  "GetSessionState",
  "ListSessions",
  "ListWorkflowRegistry",
])

export function isRecoverableControlRequest(pending: PendingKernelRequest): boolean {
  return pending.lane === "control"
    && Boolean(pending.commandId)
    && pending.request !== undefined
    && recoverableControlRequestKinds.has(pending.requestKind)
}

/**
 * a stream's own reads (mirror credits, display pulls and acks) and the
 * browser view's long-poll reads (grant and state waits) also move when only the
 * carrier to the same kernel changes. The kernel answers the replay
 * by command id from the command cache it shares across carriers, and a read for
 * a stream the new carrier has not bound yet fails into the stream's own
 * resubscribe. Never used across a target or identity change.
 */
export function isCarrierPortableRequest(pending: PendingKernelRequest): boolean {
  return isRecoverableControlRequest(pending) || (pending.lane === "control"
    && Boolean(pending.commandId)
    && pending.request !== undefined
    && (
      carrierPortableControlKinds.has(pending.requestKind)
      || kernelBrowserStreamReads.has((pending.request as KernelBrowserRequest)?.KernelBrowser?.command?.op ?? "")
    ))
}

// Idempotent UI surface replies/state pushes that stay valid across a carrier switch to the same kernel.
const carrierPortableControlKinds = new Set(["AnswerUiAction", "UpdateUiState"])

const kernelBrowserStreamReads = new Set(["mirror_next", "display_next", "display_ack", "state_wait"])

type KernelBrowserRequest = { readonly KernelBrowser?: { readonly command?: { readonly op?: string } } } | null

const parkedBrowserReads = new Set(["mirror_next", "display_next", "state_wait"])

/** A Browser read the kernel holds until something changes: its silence is the answer, not a sign of a dead socket. */
export function isParkedBrowserRead(pending: PendingKernelRequest): boolean {
  return pending.lane === "control" && parkedBrowserReads.has((pending.request as KernelBrowserRequest)?.KernelBrowser?.command?.op ?? "")
}
