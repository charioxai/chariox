// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { relayStatusRequest } from "@chariox/kernel-client/ipc-relay-control-requests"
import type { RelayStatus } from "@chariox/kernel-client/kernel-types"
import { pollWhileVisible } from "../visible-poll.js"

const readMs = 10_000

const sentence = (words: string) => `${words[0]?.toUpperCase() ?? ""}${words.slice(1).replace(/\.$/, "")}.`

/** Why this device has no remote connection and what to do about it, in the kernel's words; null while it is connected or not refused. */
export function useRelayRefusal(navigator: Pick<Navigator, "requestKernel">, thisDevice: KernelId | null, shown: boolean): string | null {
  const [refusal, setRefusal] = useState<string | null>(null)
  useEffect(() => {
    if (!thisDevice || !shown) return
    let closed = false
    // The kernel announces no change of its relay status, so it is read while the person looks at Machines.
    const stop = pollWhileVisible(async () => {
      const response = await navigator.requestKernel(thisDevice, relayStatusRequest()) as { RelayStatus?: { status?: RelayStatus } }
      const refused = response.RelayStatus?.status?.registration_refused
      if (!closed) setRefusal(refused ? `${sentence(refused.reason)} ${sentence(refused.next_step)}` : null)
    }, { intervalMs: readMs })
    return () => { closed = true; stop() }
  }, [navigator, thisDevice, shown])
  return thisDevice ? refusal : null
}
