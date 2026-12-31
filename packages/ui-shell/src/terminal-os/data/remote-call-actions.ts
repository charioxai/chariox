// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Remote phone-call hangup & post-reconnect confirmation helpers, used only by the lazy IncomingCallSurface.
import { phoneStatusResource, whenKernelReady, type KernelRequest, type Navigator } from "@chariox/terminal-domain"
import { useKeyedAction } from "./use-action.js"
import { sendRemoteCallHangup } from "./active-agent-calls-rpc.js"
import type { ActiveRemoteCallEntry } from "./use-active-agent-calls.js"

export function useRemoteCallHangup() {
  return useKeyedAction<[ActiveRemoteCallEntry, Navigator["requestKernel"]]>(
    "phone.remote-call.hangup",
    entry => entry.key,
    async (entry, requestKernel) => {
      await sendRemoteCallHangup(requestKernel, entry.kernel.id, entry.call.call_id)
    },
    {
      failureMessage: "Couldn’t hang up the call",
      failureDetails: entry => ({ machineName: entry.kernel.name }),
    },
  )
}

// After a reconnect only a fresh status can confirm the original call. Retry the read, never the hangup.
export async function remoteCallStillOpen(
  entry: ActiveRemoteCallEntry,
  kernels: Navigator["kernels"],
  requestKernel: Navigator["requestKernel"],
  cancelled: () => boolean,
): Promise<boolean> {
  const kernelId = entry.kernel.id
  const statusRequest: KernelRequest = { Call: { command: { op: "status" } } }
  for (let attempt = 0; attempt < 12; attempt++) {
    await whenKernelReady(kernels, kernelId)
    if (cancelled()) return false
    try {
      const response = await requestKernel(kernelId, statusRequest)
      if (cancelled() || !response || typeof response !== "object" || !("Call" in response)) return false
      const fresh = phoneStatusResource.sanitize(response.Call)
      return fresh?.open_calls.some(call => call.call_id === entry.call.call_id && call.state !== "ended") ?? false
    } catch {
      if (attempt < 11) await new Promise(resolve => setTimeout(resolve, 300))
    }
  }
  return false
}
