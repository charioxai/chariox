// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react"
import { agentStatusOnKernel, kernelConnectivity, kernelPresenceValue, type AgentStatus, type KernelId, type Navigator } from "@chariox/terminal-domain"

/** What a pane says while its agents' kernel cannot be reached: no promise, and no claim that they stopped. */
export const unreachableNotice = "Can't reach this machine right now. Its agents may still be working; you'll see their progress when it's back."

/** Whether this client cannot reach the kernel: the one presence value every agent entry point (Room panes, sub-agents, the carried agent) reads. */
export function useKernelUnreachable(navigator: Navigator, kernelId: KernelId): boolean {
  return useSyncExternalStore(
    navigator.kernels.subscribe,
    () => {
      const kernel = navigator.kernels.get().byId[kernelId]
      return kernel ? kernelPresenceValue(kernel).state === "offline" : false
    },
  )
}

/** Whether this page's own local Chariox session ended because Chariox was restarted. */
export function useKernelRestarted(navigator: Navigator, kernelId: KernelId | null | undefined): boolean {
  return useSyncExternalStore(
    navigator.kernels.subscribe,
    () => {
      if (!kernelId) return false
      const kernel = navigator.kernels.get().byId[kernelId]
      if (!kernel) return false
      const conn = kernelConnectivity(kernel)
      return conn.state === "access-expired" && conn.issuer === "local"
    },
  )
}

/** An agent as it is shown: not reachable while its kernel is, whatever it last reported. */
export const shownOnKernel = <Agent extends { readonly status: AgentStatus }>(agent: Agent, unreachable: boolean): Agent => unreachable ? { ...agent, status: agentStatusOnKernel(agent.status, true) } : agent
