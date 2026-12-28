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

/** Only the local, unlocked screen owns focus. No focus lets the kernel use its default. */
export function useTalkWhileLocked(navigator: Navigator, kernel: OutlineKernel | undefined, agent: AgentRef | null | undefined) {
  const phone = kernel && kernelTalksWhileLocked(kernel) ? kernel.id : null
  const lock = useOptionalResource(deviceLockResource, phone, undefined)
  const unlocked = lock?.state === "data" && !lock.data.locked && lock.data.enforced_for_client
  const pending = useRef(Promise.resolve())
  useEffect(() => {
    if (!phone || !unlocked || agent === undefined) return
    const action = agent?.kernelId === phone
      ? { action: "talk_to" as const, agent: { session_id: agent.sessionId, agent_id: agent.agentId } }
      : { action: "talk_to" as const }
    // A close must arrive after the focus it clears, even over a slow connection.
    pending.current = pending.current.then(async () => {
      await sendDeviceLockAction(navigator, phone, action)
    }).catch(error => reportUiError("device.lock.talk_to", error))
  }, [navigator, phone, unlocked, agent === undefined, agent?.kernelId, agent?.sessionId, agent?.agentId])
}
