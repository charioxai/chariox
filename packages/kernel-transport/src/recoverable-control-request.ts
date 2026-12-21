// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { type PendingKernelRequest, type RelayRequestError, relayRequestErrorMessage } from "./browser-kernel-request-correlation.js"

export function isRecoverableRelayTargetError(error: RelayRequestError): boolean {
  if (error.retryable !== true) {
    return false
  }
  return error.code === "target_disconnected"
    || error.code === "target_not_connected"
    || relayRequestErrorMessage(error).includes("target daemon")
}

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

/** a person's typed Browser key (text/key input) is deduplicated by its command id in the
 * kernel, so a kernel relay blip replays it in order instead of losing the end of the typed text.
 * Pointer and wheel input aim at a frame that is gone and are never replayed. */
function isBrowserKeyInput(request: unknown): boolean {
  const command = (request as { KernelBrowser?: { command?: { op?: string; input?: { kind?: string }; action?: { kind?: string } } } } | null)?.KernelBrowser?.command
  // The mirror's request carries its payload as `action`, the other two as `input`.
  const payload = command?.op === "mirror_input" ? command.action : ["input", "display_input"].includes(command?.op ?? "") ? command?.input : undefined
  return ["text", "key"].includes(payload?.kind ?? "")
}

export function isRecoverableControlRequest(pending: PendingKernelRequest): boolean {
  return pending.lane === "control"
    && Boolean(pending.commandId)
    && pending.request !== undefined
    && (recoverableControlRequestKinds.has(pending.requestKind) || isBrowserKeyInput(pending.request))
}
