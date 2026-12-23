// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { connectivityLabel, kernelConnectivity, kernelIsListed, shownKernelIds, type KernelsState } from "../navigator/kernels-store.js"
import type { KernelId } from "../platform/kernel-link.js"
import { agentMoveUnsupportedReason } from "../requests/agent-move.js"
import type { AgentMove } from "./prompt-service.js"

export const cancelMoveChoice = "cancel-move"
export const retryMoveChoice = "retry-move"

export interface KernelMoveChoice { readonly value: string; readonly label: string; readonly reachable: boolean; readonly unavailable?: string }

/**
 * The rows of the Prompt bar's kernel menu: the kernels New Room shows. An agent that executes at home may move to any other kernel that
 * answers or is being reached (an offline or unreachable kernel is not offered at all; one too old to open is shown, disabled with its
 * Update needed words); one that
 * executes elsewhere may only return home. While the kernel holds a move for the turn or runs it, the menu offers only its
 * cancellation; a move that failed also offers to retry it, and picking another kernel cancels it first.
 */
export function agentMoveChoices(options: { readonly kernels: KernelsState; readonly homeKernelId: KernelId; readonly homeName: string; readonly executesOn: string | null; readonly provider: string | null; readonly move: AgentMove | null }): { readonly selected: string; readonly choices: readonly KernelMoveChoice[] } {
  const { kernels, homeKernelId, homeName, executesOn, provider, move } = options
  const away = executesOn !== null
  const selected = executesOn ?? homeKernelId
  const nameOf = (id: string) => id === homeKernelId ? homeName : kernels.byId[id]?.name ?? id
  const providerReason = provider === null ? "Reading this agent’s provider…" : agentMoveUnsupportedReason(provider) ?? undefined
  const choices: KernelMoveChoice[] = []
  const pushChoice = (id: string) => {
    const kernel = kernels.byId[id]
    const connectivity = kernel ? kernelConnectivity(kernel) : null
    const isReachable = connectivity !== null && connectivity.state === "connected"
    const label = nameOf(id)
    let reason: string | undefined
    if (id !== selected) {
      if (kernel && !kernelIsListed(kernel)) reason = connectivityLabel(connectivity!)
      else if (providerReason) reason = providerReason
      else if (!isReachable) reason = `${label} is not reachable`
    }
    choices.push(reason ? { value: id, label, reachable: isReachable, unavailable: reason } : { value: id, label, reachable: isReachable })
  }
  const holding = move !== null && move.state !== "failed"
  if (holding) {
    pushChoice(selected)
  } else if (away) {
    pushChoice(selected)
    pushChoice(homeKernelId)
  } else {
    pushChoice(homeKernelId)
    const shown = shownKernelIds(kernels)
    for (let i = 0; i < shown.length; i += 1) {
      const id = shown[i]!
      if (id !== homeKernelId) pushChoice(id)
    }
  }
  if (move) {
    const destination = nameOf(move.destination ?? homeKernelId)
    if (move.state === "failed") choices.push({ value: retryMoveChoice, label: `Retry move to ${destination}`, reachable: true })
    choices.push({ value: cancelMoveChoice, label: `Cancel move to ${destination}`, reachable: true })
  }
  return { selected, choices }
}
