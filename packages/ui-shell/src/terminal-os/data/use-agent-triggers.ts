// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useMemo, useState } from "react"
import { type AgentRef, type Navigator, type RoomBanner, type VisitorPermission } from "@chariox/terminal-domain"
import { requestPublicAddress, requestVisitorAccess } from "@chariox/terminal-domain/workflows"
import { useOptimisticAction } from "./use-action.js"

type TriggerPrediction = { readonly kind: "toggle"; readonly enabled: boolean } | { readonly kind: "delete" }

/** The switch that opens the address, beside those for single permissions. */
const everybody = "everybody"
type VisitorSwitch = VisitorPermission | typeof everybody
const isOn = (banner: RoomBanner | undefined, name: VisitorSwitch) => name === everybody ? banner?.publicAddress?.open : banner?.visitorAccess?.[name]

/**
 * Shared optimistic trigger actions for RoomWork (Row 670): toggling or deleting an agent trigger updates the row immediately
 * and rolls back visibly with a reason if the machine refuses.
 */
export function useAgentTriggers(navigator: Navigator, agent: AgentRef, banners: readonly RoomBanner[]) {
  const [predictions, setPredictions] = useState<ReadonlyMap<string, TriggerPrediction>>(() => new Map())
  // What visitors' agents may use, one entry for each switch: two switches pressed quickly do not undo each other.
  const [allowed, setAllowed] = useState<ReadonlyMap<string, boolean>>(() => new Map())

  // Once the machine's banner list matches a predicted toggle or deletion, drop the local overlay.
  useEffect(() => {
    setPredictions(current => {
      if (current.size === 0) return current
      let changed = false
      const next = new Map(current)
      for (const [triggerId, prediction] of current) {
        const banner = banners.find(item => item.triggerId === triggerId)
        if ((prediction.kind === "delete" && !banner) || (prediction.kind === "toggle" && banner?.triggerEnabled === prediction.enabled)) {
          next.delete(triggerId)
          changed = true
        }
      }
      return changed ? next : current
    })
    setAllowed(current => {
      const waiting = [...current].filter(([key, on]) => {
        const [triggerId, name] = key.split("\n") as [string, VisitorSwitch]
        const banner = banners.find(item => item.triggerId === triggerId)
        return banner?.visitorAccess !== undefined && isOn(banner, name) !== on
      })
      return waiting.length === current.size ? current : new Map(waiting)
    })
  }, [banners])

  const setPrediction = (triggerId: string, prediction: TriggerPrediction | null) => {
    setPredictions(current => {
      const next = new Map(current)
      if (prediction === null) next.delete(triggerId)
      else next.set(triggerId, prediction)
      return next
    })
  }

  const toggle = useOptimisticAction<[string, boolean]>("room-work.trigger.toggle", {
    key: triggerId => triggerId,
    apply: (triggerId, enabled) => {
      setPrediction(triggerId, { kind: "toggle", enabled })
      return () => setPrediction(triggerId, null)
    },
    send: async (triggerId, enabled) => {
      const response = await navigator.requestKernel(agent.kernelId, { UpdateAgentTrigger: { session_id: agent.sessionId, trigger_id: triggerId, enabled } })
      if (!response.AgentTriggerUpdated) throw new Error("The machine did not confirm the trigger change.")
    },
    failureMessage: (_triggerId, enabled) => enabled ? "Couldn’t turn on trigger" : "Couldn’t turn off trigger",
    failureDetails: (_triggerId, enabled) => ({
      machineName: navigator.kernels?.get().byId[agent.kernelId]?.name,
      revertedTo: enabled ? "Off" : "On",
    }),
  })

  const remove = useOptimisticAction<[string]>("room-work.trigger.delete", {
    key: triggerId => triggerId,
    apply: triggerId => {
      setPrediction(triggerId, { kind: "delete" })
      return () => setPrediction(triggerId, null)
    },
    send: async triggerId => {
      const response = await navigator.requestKernel(agent.kernelId, { DeleteAgentTrigger: { session_id: agent.sessionId, trigger_id: triggerId } })
      if (!response.AgentTriggerDeleted) throw new Error("The machine did not confirm removing the trigger.")
    },
    failureMessage: "Couldn’t delete trigger",
    failureDetails: () => ({ machineName: navigator.kernels?.get().byId[agent.kernelId]?.name }),
  })

  // Not shown before the machine has it: until then the old address is the right one to copy.
  const newKey = useOptimisticAction<[string]>("room-work.trigger.new-key", {
    key: triggerId => triggerId,
    apply: () => () => {},
    send: async triggerId => {
      const response = await navigator.requestKernel(agent.kernelId, { UpdateAgentTrigger: { session_id: agent.sessionId, trigger_id: triggerId, new_key: true } })
      if (!response.AgentTriggerUpdated) throw new Error("The machine did not confirm the new key.")
    },
    failureMessage: "Couldn’t make a new key",
    failureDetails: () => ({ machineName: navigator.kernels?.get().byId[agent.kernelId]?.name }),
  })

  const allow = useOptimisticAction<[string, VisitorSwitch, boolean]>("room-work.trigger.visitors", {
    key: (triggerId, name) => `${triggerId}\n${name}`,
    apply: (triggerId, name, on) => {
      const key = `${triggerId}\n${name}`
      setAllowed(current => new Map(current).set(key, on))
      return () => setAllowed(current => { const next = new Map(current); next.delete(key); return next })
    },
    send: (triggerId, name, on) => name === everybody
      ? requestPublicAddress(navigator, agent.kernelId, agent.sessionId, triggerId, on).then(() => {})
      : requestVisitorAccess(navigator, agent.kernelId, agent.sessionId, triggerId, name, on),
    failureMessage: (_triggerId, name, on) => name !== everybody ? "Couldn’t change what visitors’ agents may use" : on ? "Couldn’t open the address" : "Couldn’t close the address",
    failureDetails: (_triggerId, _name, on) => ({
      machineName: navigator.kernels?.get().byId[agent.kernelId]?.name,
      revertedTo: on ? "Off" : "On",
    }),
  })

  const shownBanners = useMemo(() => {
    if (predictions.size === 0 && allowed.size === 0) return banners
    return banners.flatMap(banner => {
      if (!banner.triggerId) return [banner]
      const prediction = predictions.get(banner.triggerId)
      if (prediction?.kind === "delete") return []
      const shown = prediction ? { ...banner, triggerEnabled: prediction.enabled } : banner
      const pressed = banner.visitorAccess ? [...allowed].filter(([key]) => key.startsWith(`${banner.triggerId}\n`)) : []
      if (!pressed.length) return [shown]
      const states = new Map(pressed.map(([key, on]) => [key.split("\n")[1] as VisitorSwitch, on]))
      const open = states.get(everybody)
      states.delete(everybody)
      return [{ ...shown, visitorAccess: { ...banner.visitorAccess, ...Object.fromEntries(states) },
        ...(open !== undefined && banner.publicAddress ? { publicAddress: { ...banner.publicAddress, open, changing: true } } : {}) }]
    })
  }, [banners, predictions, allowed])

  const ask = useCallback(
    (request: Record<string, unknown>) => navigator.requestKernel(agent.kernelId, request),
    [navigator, agent.kernelId],
  )

  return { banners: shownBanners, toggle: toggle.run, remove: remove.run, newKey: newKey.run, allow: allow.run, ask, openToEverybody: (triggerId: string, open: boolean) => allow.run(triggerId, everybody, open) }
}
