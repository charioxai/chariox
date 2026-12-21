// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's agents over every machine, for the agents panel and Start's totals (TEMPORARY with the domain aggregator, until the
// kernel's own query). Every input is what the layer already holds: each machine's Room list and Inbox, and the one
// connection-status source; nothing here asks a kernel.
import { useMemo } from "react"
import { navigatorOutline, noPersonAgents, personAgents, personInboxResource, type KernelId, type Navigator, type PersonAgents, type PersonAgentTotals, type PersonInbox } from "@chariox/terminal-domain"

import { useStore } from "../use-store.js"
import { useHolders } from "./use-resource.js"

/**
 * Null until one machine's Room list is known (from this page or remembered): the panel then draws its loading mark, never "No agents
 * yet". A person whose machine discovery found none has no agents: that is the empty answer, not a load that never ends.
 */
export function usePersonAgents(navigator: Navigator): PersonAgents | null {
  const directory = useStore(navigator.directoryPhase)
  const kernels = useStore(navigator.kernels)
  const rooms = useStore(navigator.rooms)
  const agents = useStore(navigator.agents)
  const held = useHolders(personInboxResource)
  return useMemo(() => {
    const outline = navigatorOutline(kernels, rooms, agents)
    if (outline.length === 0) return directory.state === "ready" ? noPersonAgents : null
    if (!outline.some(kernel => kernel.roomList.state !== "loading" || kernel.projects.length > 0)) return null
    const inboxes = new Map<KernelId, PersonInbox>(held.flatMap(holder => holder.kernel ? [[holder.kernel, holder.data] as const] : []))
    return personAgents({ outline, kernels, inboxes })
  }, [directory, kernels, rooms, agents, held])
}

/** Start's totals: the same aggregate the panel lists, so the two never disagree. */
export function usePersonAgentTotals(navigator: Navigator): PersonAgentTotals {
  return (usePersonAgents(navigator) ?? noPersonAgents).totals
}
