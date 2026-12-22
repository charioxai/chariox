// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agents panel's conversation search (TEMPORARY, with the domain's agents.search, until the kernel's own query): when the text
// settles, each connected machine is searched in the Rooms the person has there (its Room list), each Room's lines published in the
// layer as that Room completes and merged in place; a replaced text stops its search. A Room or machine that fails stays silent
// (the panel keeps what it shows) and is logged.
import { useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from "react"
import { agentsSearchMinLength, agentsSearchParams, agentsSearchResource, hitsByAgent, kernelPresenceValue, roomsOf, type AgentSearchHit, type KernelId, type Navigator } from "@chariox/terminal-domain"
// Imported from its own module, not the package index: only the panel's chunk loads the search requests.
import { searchConversations } from "@chariox/terminal-domain/dist/agents/agents-search-request.js"

import { reportBackgroundReadError } from "../ui-error.js"
import { useDataStore } from "./data-context.js"
import { useHolders } from "./use-resource.js"

/** Typing settles for this long before the machines are asked. */
export const agentsSearchSettleMs = 250
const emptyHits: ReadonlyMap<string, AgentSearchHit> = new Map()
const noopSubscribe = () => () => {}

export function useAgentsSearch(navigator: Navigator, query: string): ReadonlyMap<string, AgentSearchHit> {
  const store = useDataStore()
  const text = query.trim()
  const asked = text.length >= agentsSearchMinLength ? text : null
  const subscribeConnected = useCallback((listener: () => void) => {
    if (asked === null) return () => {}
    const stopKernels = navigator.kernels.subscribe(listener)
    const stopRooms = navigator.rooms.subscribe(listener)
    return () => { stopKernels(); stopRooms() }
  }, [navigator, asked !== null])
  // One line per connected machine with Rooms: its id, then its Room ids, tab-separated (a key the effect can compare).
  // Subscribing only while `asked !== null` avoids kernel/room churn in AgentsPanel whenever the search input is idle.
  const connected = useSyncExternalStore(
    asked === null ? noopSubscribe : subscribeConnected,
    () => {
      if (asked === null) return ""
      const kernels = navigator.kernels.get()
      const rooms = navigator.rooms.get()
      return kernels.order.flatMap(id => {
        const kernel = kernels.byId[id]
        const roomIds = roomsOf(rooms, id).rooms.map(room => room.id)
        return kernel && kernelPresenceValue(kernel).state === "online" && roomIds.length > 0 ? [[id, ...roomIds].join("\t")] : []
      }).join("\n")
    },
  )
  const held = useHolders(agentsSearchResource, asked !== null)
  // What each machine shows for a text, read when its search starts (the effect does not rerun on its own answers).
  const shownNow = useRef(held)
  shownNow.current = held
  useEffect(() => {
    if (asked === null || connected === "") return
    // Replaced or closed: every Room stops paging and nothing more is published.
    const replaced = new AbortController(), { signal } = replaced
    const report = (error: unknown) => { if (!signal.aborted) reportBackgroundReadError("agents.search", error) }
    const timer = setTimeout(() => {
      const params = agentsSearchParams.encode({ query: asked })
      for (const line of connected.split("\n")) {
        const [kernel, ...roomIds] = line.split("\t") as [KernelId, ...string[]]
        // The machine's lines for this text by Room: a Room's lines stay until that Room answers again (an empty answer
        // included), so the first Room to answer a repeated search never empties the others; a Room no longer listed drops out.
        const byRoom = new Map<string, AgentSearchHit[]>(roomIds.map(room => [room, []]))
        for (const hit of shownNow.current.find(holder => holder.kernel === kernel && holder.params === params)?.data ?? []) {
          byRoom.get(hit.room_id)?.push(hit)
        }
        const onRoom = (room: string, hits: readonly AgentSearchHit[]) => {
          if (signal.aborted) return
          byRoom.set(room, [...hits])
          store.put(agentsSearchResource, kernel, { query: asked }, [...byRoom.values()].flat().sort((left, right) => right.timestamp_ms - left.timestamp_ms))
        }
        searchConversations(navigator, kernel, asked, roomIds, { onRoom, onRoomFailure: report, signal }).catch(report)
      }
    }, agentsSearchSettleMs)
    return () => { replaced.abort(); clearTimeout(timer) }
  }, [navigator, store, asked, connected])
  // Until the machines answer the new text, the lines already shown that still hold it stay: typing on never empties the list.
  const shown = useRef<ReadonlyMap<string, AgentSearchHit>>(emptyHits)
  return useMemo(() => {
    if (asked === null) return (shown.current = emptyHits)
    const params = agentsSearchParams.encode({ query: asked })
    const answers = held.flatMap(holder => holder.kernel && holder.params === params ? [{ kernel: holder.kernel, hits: holder.data }] : [])
    const needle = asked.toLowerCase()
    shown.current = answers.length > 0 ? hitsByAgent(answers) : new Map([...shown.current].filter(([, hit]) => hit.line.toLowerCase().includes(needle)))
    return shown.current
  }, [held, asked])
}
