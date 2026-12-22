// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's agents over every machine, for the agents panel and Start's totals (TEMPORARY with the domain aggregator, until the
// kernel's own query). Every input is what the layer already holds: each machine's Room list and Inbox, and the one
// connection-status source; nothing here asks a kernel.
import { useMemo, useRef, useSyncExternalStore } from "react"
import { kernelPresenceValue, navigatorOutline, noPersonAgents, personAgents, personInboxResource, type KernelId, type KernelsState, type Navigator, type OutlineKernel, type PersonAgents, type PersonAgentTotals, type PersonInbox } from "@chariox/terminal-domain"

import { useKernelRoster } from "../kernel-status.js"
import { useStore } from "../use-store.js"
import { useHolders } from "./use-resource.js"

const noopSubscribe = () => () => {}
const getNull = () => null

function sameTotals(a: PersonAgentTotals, b: PersonAgentTotals): boolean {
  return a.working === b.working
    && a.waiting === b.waiting
    && a.blocked === b.blocked
    && a.done === b.done
    && a.idle === b.idle
}

function totalsFromOutline(
  outline: readonly OutlineKernel[],
  kernels: KernelsState,
  held: readonly { readonly kernel?: KernelId | null; readonly data: PersonInbox }[],
): PersonAgentTotals {
  if (outline.length === 0) return noPersonAgents.totals
  if (!outline.some(kernel => kernel.roomList.state !== "loading" || kernel.projects.length > 0)) return noPersonAgents.totals
  const inboxes = new Map<KernelId, PersonInbox>()
  for (const holder of held) if (holder.kernel) inboxes.set(holder.kernel, holder.data)
  let working = 0
  let waiting = 0
  let blocked = 0
  let done = 0
  let idle = 0
  for (const kernel of outline) {
    const item = kernels.byId[kernel.id]
    if (item && kernelPresenceValue(item).state === "offline") continue
    const asking = new Set<string>()
    for (const card of inboxes.get(kernel.id)?.cards ?? []) {
      if (card.kind !== "needs_you") continue
      const askingAgentId = card.interaction.agentId ?? card.interaction.shownInAgentId
      if (askingAgentId) asking.add(`${card.roomId}/${askingAgentId}`)
    }
    for (const project of kernel.projects) {
      for (const { room, agents } of project.rooms) {
        for (const agent of agents) {
          if (agent.hidden) continue
          const hasCard = asking.has(`${room.id}/${agent.id}`)
          switch (agent.status) {
            case "error": blocked += 1; break
            case "working": working += 1; break
            case "unread": if (hasCard) waiting += 1; else done += 1; break
            case "waiting": waiting += 1; break
            default: if (hasCard) waiting += 1; else idle += 1; break
          }
        }
      }
    }
  }
  return { working, waiting, blocked, done, idle }
}

/**
 * Null until one machine's Room list is known (from this page or remembered): the panel then draws its loading mark, never "No agents
 * yet". A person whose machine discovery found none has no agents: that is the empty answer, not a load that never ends.
 */
export function usePersonAgents(navigator: Navigator): PersonAgents | null {
  const directoryState = useSyncExternalStore(navigator.directoryPhase.subscribe, () => navigator.directoryPhase.get().state)
  const kernels = useKernelRoster(navigator.kernels)
  const rooms = useStore(navigator.rooms)
  const agents = useStore(navigator.agents)
  const held = useHolders(personInboxResource)
  return useMemo(() => {
    const outline = navigatorOutline(kernels, rooms, agents)
    if (outline.length === 0) return directoryState === "ready" ? noPersonAgents : null
    if (!outline.some(kernel => kernel.roomList.state !== "loading" || kernel.projects.length > 0)) return null
    const inboxes = new Map<KernelId, PersonInbox>(held.flatMap(holder => holder.kernel ? [[holder.kernel, holder.data] as const] : []))
    return personAgents({ outline, kernels, inboxes })
  }, [directoryState, kernels, rooms, agents, held])
}

/** Start's totals: the same aggregate the panel lists, reusing an existing outline when available and keeping reference identity across unchanged counts. */
export function usePersonAgentTotals(
  navigator: Navigator,
  existing?: { readonly outline: readonly OutlineKernel[]; readonly kernels: KernelsState },
): PersonAgentTotals {
  const useExisting = existing !== undefined
  const ownKernels = useSyncExternalStore(
    useExisting ? noopSubscribe : navigator.kernels.subscribe,
    useExisting ? getNull : navigator.kernels.get,
  )
  const ownRooms = useSyncExternalStore(
    useExisting ? noopSubscribe : navigator.rooms.subscribe,
    useExisting ? getNull : navigator.rooms.get,
  )
  const ownAgents = useSyncExternalStore(
    useExisting ? noopSubscribe : navigator.agents.subscribe,
    useExisting ? getNull : navigator.agents.get,
  )
  const held = useHolders(personInboxResource)
  const kernels = useExisting ? existing.kernels : ownKernels!
  const outline = useMemo(
    () => useExisting ? existing.outline : navigatorOutline(ownKernels!, ownRooms!, ownAgents!),
    [useExisting, existing?.outline, ownKernels, ownRooms, ownAgents],
  )
  const next = useMemo(() => totalsFromOutline(outline, kernels, held), [outline, kernels, held])
  const stable = useRef<PersonAgentTotals>(noPersonAgents.totals)
  if (!sameTotals(stable.current, next)) stable.current = next
  return stable.current
}
