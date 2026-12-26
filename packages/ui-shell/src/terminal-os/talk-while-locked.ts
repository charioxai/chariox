// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1409 & Row 2507: what the page of a phone's own screen does for talking to the phone while unlocked
// and keeping the chosen assistant persisted in the kernel across kernel and page restarts.
import { useEffect, useState } from "react"
import { deviceLockRequest, deviceLockResource, kernelTalksWhileLocked, type KernelId, type LockTalkAgent, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"

import { useOptionalResource } from "./data/use-resource.js"
import { reportUiError } from "./ui-error.js"

/** How it is used when no voice print is recorded yet. */
export const talkWhileLockedUse = "Press the power button twice and speak. The phone answers only you: record your voice in Settings → Voice."

/** How it is used once the owner's voice print is already recorded. */
export const talkWhileLockedReadyUse = "Press the power button twice and speak. The phone answers only you."

/** How "Hey phone" works in Settings. */
export const heyPhoneWhileLockedUse = "Say \"Hey phone\", then what you want. It listens only on this phone and answers only your voice. Pauses during calls."

function sameTalkAgent(a: LockTalkAgent | null | undefined, b: LockTalkAgent | null | undefined): boolean {
  if (!a && !b) return true
  if (!a || !b) return false
  return a.session_id === b.session_id && a.agent_id === b.agent_id
}

/**
 * Syncs which agent this phone talks to with its kernel (surviving kernel and page restarts)
 * and returns the persisted kernel target (`undefined` until the unlocked lock state loads).
 * Pass `agent === undefined` while the page is still restoring from the kernel so a reload never clobbers `talk_to`.
 */
export function useTalkWhileLocked(
  navigator: Navigator,
  outline: readonly OutlineKernel[],
  phone: KernelId | null,
  agent: { readonly kernelId: KernelId; readonly sessionId: string; readonly agentId: string } | null | undefined,
): LockTalkAgent | null | undefined {
  const kernel = phone ? outline.find(entry => entry.id === phone) : undefined
  const able = kernel !== undefined && kernelTalksWhileLocked(kernel)
  const lock = useOptionalResource(deviceLockResource, able ? phone : null, undefined)
  const state = lock?.state === "data" ? lock.data : null
  const unlocked = state !== null && !state.locked && state.enforced_for_client
  const savedTalkTo: LockTalkAgent | null | undefined = unlocked ? (state.talk_to ?? null) : undefined
  // An agent of another machine cannot be asked by this phone: its default Assistant is.
  const desired: LockTalkAgent | null | undefined = agent === undefined
    ? undefined
    : agent !== null && agent.kernelId === phone
      ? { session_id: agent.sessionId, agent_id: agent.agentId }
      : null
  const [told, setTold] = useState<string | null>(null)
  const now = desired === undefined ? null : JSON.stringify([phone, desired?.session_id ?? null, desired?.agent_id ?? null])
  useEffect(() => {
    if (!phone || !unlocked || desired === undefined || now === null || told === now) return
    if (told === null && sameTalkAgent(desired, savedTalkTo)) {
      setTold(now)
      return
    }
    const target = desired ? { agent: desired } : {}
    navigator.requestKernel(phone, deviceLockRequest({ action: "talk_to", ...target }) as unknown as Record<string, unknown>)
      .then(() => setTold(now), error => reportUiError("device.lock.talk_to", error))
  }, [navigator, phone, unlocked, told, now, desired?.session_id, desired?.agent_id, savedTalkTo?.session_id, savedTalkTo?.agent_id])
  // A machine that started again no longer knows it.
  useEffect(() => { if (!able) setTold(null) }, [able])
  return savedTalkTo
}
