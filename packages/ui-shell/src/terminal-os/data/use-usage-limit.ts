// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useSyncExternalStore } from "react"
import { launchOf, updateAgentConfigRequest, usageLimitAlternatives, type AgentRef, type Navigator, type RoomAgent, type RoomSession, type RoomUsageLimit, type UsageLimitAction } from "@chariox/terminal-domain"
import { useAction } from "./use-action.js"

/** The person's decision for an agent a usage limit stopped: the kernel keeps the stop, so the pane follows what it reports next. */
export function useUsageLimitDecision(navigator: Navigator, agent: AgentRef, session: RoomSession) {
  return useAction("usage-limit.decide", async (usageLimit: UsageLimitAction) => {
    const reply = await navigator.requestKernel(agent.kernelId, updateAgentConfigRequest({ sessionId: agent.sessionId, agentId: agent.agentId, usageLimit }))
    if (!reply.AgentConfigUpdated) throw Error("The machine did not confirm your decision. Try again.")
    await session.refresh()
  })
}

/** The accounts the same provider offers to go on with, read from the kernel's account catalog like the account picker does. */
export function useUsageLimitAlternatives(navigator: Navigator, agent: AgentRef, model: RoomAgent["model"], limit: RoomUsageLimit) {
  const getAccounts = useCallback(
    () => launchOf(navigator.launch.get(), agent.kernelId).catalog?.accounts ?? undefined,
    [navigator, agent.kernelId],
  )
  const accounts = useSyncExternalStore(navigator.launch.subscribe, getAccounts)
  useEffect(() => { navigator.warmLaunch(agent.kernelId) }, [navigator, agent.kernelId])
  return usageLimitAlternatives(limit, model, accounts, Date.now())
}
