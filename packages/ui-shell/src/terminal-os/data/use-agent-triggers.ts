// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useMemo, useState } from "react"
import type { AgentRef, Navigator, RoomBanner } from "@chariox/terminal-domain"
import { useOptimisticAction } from "./use-action.js"

type TriggerPrediction = { readonly kind: "toggle"; readonly enabled: boolean } | { readonly kind: "delete" }

/**
 * Shared optimistic trigger actions for RoomWork (Row 670): toggling or deleting an agent trigger updates the row immediately
 * and rolls back visibly with a reason if the machine refuses.
 */
export function useAgentTriggers(navigator: Navigator, agent: AgentRef, banners: readonly RoomBanner[]) {
  const [predictions, setPredictions] = useState<ReadonlyMap<string, TriggerPrediction>>(() => new Map())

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

  const shownBanners = useMemo(() => {
    if (predictions.size === 0) return banners
    return banners.flatMap(banner => {
      if (!banner.triggerId) return [banner]
      const prediction = predictions.get(banner.triggerId)
      if (!prediction) return [banner]
      if (prediction.kind === "delete") return []
      return [{ ...banner, triggerEnabled: prediction.enabled }]
    })
  }, [banners, predictions])

  return { banners: shownBanners, toggle: toggle.run, remove: remove.run, newKey: newKey.run }
}
