// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1409: what the page of a phone's own screen does for talking to the locked phone while it is still unlocked.
import { useEffect, useState } from "react"
import { deviceLockRequest, deviceLockResource, kernelTalksWhileLocked, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"

import { useOptionalResource } from "./data/use-resource.js"
import { reportUiError } from "./ui-error.js"

/** What the person agrees to, in one honest sentence. */
export const talkWhileLockedRisk = "Someone who imitates your voice, or plays a recording of it, can use your Apps and give your agents work while the phone is locked."

/** How it is used, on the question and in Settings. */
export const talkWhileLockedUse = "Press the power button twice and speak. The phone answers only you: record your voice in Settings → Voice."

/** Tells the phone which agent is open on its screen, and returns whether the person still has to be asked. */
export function useTalkWhileLocked(
  navigator: Navigator,
  outline: readonly OutlineKernel[],
  phone: KernelId | null,
  agent: { readonly kernelId: KernelId; readonly sessionId: string; readonly agentId: string } | null,
): boolean {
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
    navigator.requestKernel(phone, deviceLockRequest({ action: "talk_to", agent: { session_id: sessionId, agent_id: agentId } }) as unknown as Record<string, unknown>)
      .then(() => setTold(now), error => reportUiError("device.lock.talk_to", error))
  }, [navigator, phone, unlocked, told, now, sessionId, agentId])
  // A machine that started again no longer knows it.
  useEffect(() => { if (!able) setTold(null) }, [able])
  return unlocked && state.talk_while_locked === undefined
}
