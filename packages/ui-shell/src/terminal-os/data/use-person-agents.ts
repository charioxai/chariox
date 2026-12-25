// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's agents over every machine, for the agents panel and Start's totals (TEMPORARY with the domain aggregator, until the
// kernel's own query). Every input is what the layer already holds: each machine's Room list and Inbox, and the one
// connection-status source; nothing here asks a kernel.
import { useMemo, useRef, useSyncExternalStore } from "react"
import { navigatorOutline, noAssistants, noPersonAgents, personAgents, personAgentTotals, personInboxResource, type AssistantsState, type KernelId, type KernelsState, type Navigator, type OutlineKernel, type PersonAgents, type PersonAgentTotals, type PersonInbox } from "@chariox/terminal-domain"

import { useKernelRoster } from "../kernel-status.js"
import { useStore } from "../use-store.js"
import { useHolders } from "./use-resource.js"

const noopSubscribe = () => () => {}
const getNull = () => null
const getNoAssistants = (): AssistantsState => noAssistants

function sameTotals(a: PersonAgentTotals, b: PersonAgentTotals): boolean {
  return a.working === b.working
    && a.waiting === b.waiting
    && a.blocked === b.blocked
    && a.done === b.done
    && a.idle === b.idle
}

function inboxesFromHolders(
  held: readonly { readonly kernel?: KernelId | null; readonly data: PersonInbox }[],
): Map<KernelId, PersonInbox> {
  const inboxes = new Map<KernelId, PersonInbox>()
  for (const holder of held) if (holder.kernel) inboxes.set(holder.kernel, holder.data)
  return inboxes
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
  const assistants = useSyncExternalStore(
    navigator.assistants ? navigator.assistants.subscribe : noopSubscribe,
    navigator.assistants ? navigator.assistants.get : getNoAssistants,
  )
  const held = useHolders(personInboxResource)
  return useMemo(() => {
    const outline = navigatorOutline(kernels, rooms, agents)
    if (outline.length === 0) return directoryState === "ready" ? noPersonAgents : null
    if (!outline.some(kernel => kernel.roomList.state !== "loading" || kernel.projects.length > 0)) return null
    return personAgents({ outline, kernels, inboxes: inboxesFromHolders(held), assistants })
  }, [directoryState, kernels, rooms, agents, assistants, held])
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
  const assistants = useSyncExternalStore(
    navigator.assistants ? navigator.assistants.subscribe : noopSubscribe,
    navigator.assistants ? navigator.assistants.get : getNoAssistants,
  )
  const held = useHolders(personInboxResource)
  const kernels = useExisting ? existing.kernels : ownKernels!
  const outline = useMemo(
    () => useExisting ? existing.outline : navigatorOutline(ownKernels!, ownRooms!, ownAgents!),
    [useExisting, existing?.outline, ownKernels, ownRooms, ownAgents],
  )
  const next = useMemo(
    () => personAgentTotals({ outline, kernels, inboxes: inboxesFromHolders(held), assistants }),
    [outline, kernels, held, assistants],
  )
  const stable = useRef<PersonAgentTotals>(noPersonAgents.totals)
  if (!sameTotals(stable.current, next)) stable.current = next
  return stable.current
}
