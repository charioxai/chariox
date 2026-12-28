// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef } from "react"
import { deviceLockResource, kernelTalksWhileLocked, type AgentRef, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"

import { sendDeviceLockAction } from "./data/use-lock-enforcement.js"
import { useOptionalResource } from "./data/use-resource.js"
import { reportUiError } from "./ui-error.js"

/** How it is used when no voice print is recorded yet. */
export const talkWhileLockedUse = "Press the power button twice and speak. The phone answers only you: record your voice in Settings → Voice."

/** How it is used once the owner's voice print is already recorded. */
export const talkWhileLockedReadyUse = "Press the power button twice and speak. The phone answers only you."

/** How "Hey phone" works in Settings. */
export const heyPhoneWhileLockedUse = "Say \"Hey phone\", then what you want. It listens only on this phone and answers only your voice. Pauses during calls."

export function usePhoneFocus(kernel: OutlineKernel | undefined) {
  const phone = kernel && kernelTalksWhileLocked(kernel) ? kernel.id : null
  const lock = useOptionalResource(deviceLockResource, phone, undefined)
  const unlocked = lock?.state === "data" && !lock.data.locked && lock.data.enforced_for_client
  const reported = lock?.state === "data" ? lock.data.talk_to : undefined
  const remote = kernel?.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= 1124
  return { phone, unlocked, reported, remote }
}

/** Only the local, unlocked screen owns focus. No focus lets the kernel use its default. */
export function useTalkWhileLocked(navigator: Navigator, { phone, unlocked, reported, remote }: ReturnType<typeof usePhoneFocus>, agent: AgentRef | null | undefined, name: string, followsDefault: boolean) {
  const pending = useRef(Promise.resolve())
  useEffect(() => {
    if (!phone || !unlocked || agent === undefined) return
    const away = agent && agent.kernelId !== phone
    if (away && (!remote || !name)) return
    if (agent && agent.kernelId === (reported?.kernel_id ?? phone) && agent.sessionId === reported?.session_id &&
      agent.agentId === reported.agent_id && (!away || reported.name === name && !!reported.follows_default === followsDefault)) return
    const action = agent
      ? { action: "talk_to" as const, agent: { session_id: agent.sessionId, agent_id: agent.agentId, ...(away ? { kernel_id: agent.kernelId, name, ...(followsDefault ? { follows_default: true } : {}) } : {}) } }
      : { action: "talk_to" as const }
    // Keep selections in order over a slow connection, including clearing a deleted agent.
    pending.current = pending.current.then(async () => {
      await sendDeviceLockAction(navigator, phone, action)
    }).catch(error => reportUiError("device.lock.talk_to", error))
  }, [navigator, phone, unlocked, remote, name, followsDefault, reported?.follows_default, reported?.kernel_id, reported?.name, reported?.session_id, reported?.agent_id, agent === undefined, agent?.kernelId, agent?.sessionId, agent?.agentId])
}
