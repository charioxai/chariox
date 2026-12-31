// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Deferred RPC senders for active agent call actions so cold Room first paint never bundles phone call RPC builders.
import {
  callHangupRequest,
  callInstructRequest,
  callSetAudioRouteRequest,
  callTakeOverRequest,
  phoneStatusResource,
  readPhoneActionResponse,
  type CallSnapshot,
  type KernelId,
  type KernelRequest,
  type Navigator,
  type PhoneStatus,
} from "@chariox/terminal-domain"

export function mergeCallSnapshot(status: PhoneStatus, updated: CallSnapshot): PhoneStatus | null {
  const existing = status.open_calls.find(call => call.call_id === updated.call_id)
  // Never resurrect a call that already ended or disappeared on the live `calls` feed while the RPC was in flight.
  if (updated.state !== "ended" && (!existing || existing.state === "ended")) return null
  const openCalls = updated.state === "ended"
    ? status.open_calls.filter(call => call.call_id !== updated.call_id)
    : status.open_calls.map(call => (call.call_id === updated.call_id ? updated : call))
  return { ...status, open_calls: openCalls }
}

export async function sendTakeOverCall(navigator: Navigator, kernelId: KernelId, callId: string): Promise<CallSnapshot | null> {
  const response = await navigator.requestKernel(kernelId, callTakeOverRequest(callId))
  if (!response || typeof response !== "object" || !("Call" in response)) {
    throw new Error("The machine did not confirm the call action.")
  }
  try {
    return readPhoneActionResponse(response).detail.call
  } catch {
    // Live `calls` feed will still deliver the updated snapshot.
    return null
  }
}

export async function sendRemoteCallHangup(requestKernel: Navigator["requestKernel"], kernelId: KernelId, callId: string): Promise<void> {
  const response = await requestKernel(kernelId, callHangupRequest(callId))
  if (!response || typeof response !== "object" || !("Call" in response)) {
    throw new Error("The machine did not confirm the call action.")
  }
}

export async function sendHangupCall(navigator: Navigator, kernelId: KernelId, callId: string): Promise<CallSnapshot | null> {
  const response = await navigator.requestKernel(kernelId, callHangupRequest(callId))
  if (!response || typeof response !== "object" || !("Call" in response)) {
    throw new Error("The machine did not confirm the call action.")
  }
  try {
    return readPhoneActionResponse(response).detail.call
  } catch {
    // Live `calls` feed will still deliver the updated snapshot.
    return null
  }
}

export async function sendSetCallAudioRoute(navigator: Navigator, kernelId: KernelId, callId: string, muted: boolean, speaker: boolean): Promise<CallSnapshot | null> {
  const response = await navigator.requestKernel(kernelId, callSetAudioRouteRequest(callId, muted, speaker))
  if (!response || typeof response !== "object" || !("Call" in response)) {
    throw new Error("The machine did not confirm the audio change.")
  }
  try {
    return readPhoneActionResponse(response).detail.call
  } catch {
    // Live `calls` feed will still deliver the updated snapshot.
    return null
  }
}

export async function sendGuideCall(navigator: Navigator, kernelId: KernelId, callId: string, text: string): Promise<void> {
  const trimmed = text.trim()
  if (!trimmed) return
  const response = await navigator.requestKernel(kernelId, callInstructRequest(callId, trimmed))
  if (!response || typeof response !== "object" || !("Call" in response)) {
    throw new Error("The machine did not confirm the call guidance.")
  }
}

export async function pollQueuedHangupStatus(params: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly isActive: () => boolean
  readonly stillQueued: () => boolean
  readonly onFresh: (status: PhoneStatus) => void
}): Promise<void> {
  const statusReq: KernelRequest = { Call: { command: { op: "status" } } }
  for (let attempt = 0; attempt < 12 && params.isActive(); attempt++) {
    if (!params.stillQueued()) return
    try {
      const response = await params.navigator.requestKernel(params.kernelId, statusReq)
      if (!params.isActive() || !response || typeof response !== "object" || !("Call" in response)) return
      const fresh = phoneStatusResource.sanitize((response as { readonly Call: unknown }).Call)
      if (fresh) {
        params.onFresh(fresh)
        return
      }
      return
    } catch {
      if (attempt < 11) await new Promise(resolve => setTimeout(resolve, 300))
    }
  }
}
