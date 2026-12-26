// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1409: what the page of a phone's own screen does for talking to the locked phone while it is still unlocked.
import { useEffect, useState } from "react"
import { deviceLockResource, kernelTalksWhileLocked, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"

import { sendDeviceLockAction } from "./data/use-lock-enforcement.js"
import { useOptionalResource } from "./data/use-resource.js"
import { reportUiError } from "./ui-error.js"

/** How it is used when no voice print is recorded yet. */
export const talkWhileLockedUse = "Press the power button twice and speak. The phone answers only you: record your voice in Settings → Voice."

/** How it is used once the owner's voice print is already recorded. */
export const talkWhileLockedReadyUse = "Press the power button twice and speak. The phone answers only you."

/** How "Hey phone" works in Settings. */
export const heyPhoneWhileLockedUse = "Say \"Hey phone\", then what you want. It listens only on this phone and answers only your voice. Pauses during calls."

/** Tells the phone which agent is open on its screen. */
export function useTalkWhileLocked(
  navigator: Navigator,
  outline: readonly OutlineKernel[],
  phone: KernelId | null,
  agent: { readonly kernelId: KernelId; readonly sessionId: string; readonly agentId: string } | null,
): void {
  const kernel = phone ? outline.find(entry => entry.id === phone) : undefined
  const able = kernel !== undefined && kernelTalksWhileLocked(kernel)
  const lock = useOptionalResource(deviceLockResource, able ? phone : null, undefined)
  const state = lock?.state === "data" ? lock.data : null
  const unlocked = state !== null && !state.locked && state.enforced_for_client
  // Row 2429: remember the last agent focused on this phone so switching to an App or the Browser
  // keeps power-key talk aimed at that focused agent instead of resetting to the default Assistant.
  const here = agent !== null && agent.kernelId === phone
  const [lastHere, setLastHere] = useState<{
    readonly phone: KernelId
    readonly sessionId: string
    readonly agentId: string
  } | null>(null)
  useEffect(() => {
    if (!phone || !here) return
    setLastHere(prev => (
      prev && prev.phone === phone && prev.sessionId === agent.sessionId && prev.agentId === agent.agentId
        ? prev
        : { phone, sessionId: agent.sessionId, agentId: agent.agentId }
    ))
  }, [phone, here, agent?.sessionId, agent?.agentId])
  const remembered = phone && lastHere && lastHere.phone === phone ? lastHere : null
  const sessionId = here ? agent.sessionId : remembered?.sessionId ?? null
  const agentId = here ? agent.agentId : remembered?.agentId ?? null
  const [told, setTold] = useState<string | null>(null)
  const now = JSON.stringify([phone, sessionId, agentId])
  useEffect(() => {
    if (!phone || !unlocked || !sessionId || !agentId || told === now) return
    sendDeviceLockAction(navigator, phone, { action: "talk_to", agent: { session_id: sessionId, agent_id: agentId } })
      .then(() => setTold(now), error => reportUiError("device.lock.talk_to", error))
  }, [navigator, phone, unlocked, told, now, sessionId, agentId])
  // A machine that started again no longer knows it.
  useEffect(() => { if (!able) setTold(null) }, [able])
}
