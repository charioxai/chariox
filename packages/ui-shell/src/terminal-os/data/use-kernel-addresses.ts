// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Addresses (Row 1998): reads every HTTP address on the selected kernel through the data layer,
// keeps remembered rows visible across reloads/re-opens, and toggles on/off optimistically with visible rollback.
import { useEffect, useRef } from "react"
import { withheldByDeviceLock, type KernelId, type Navigator } from "@chariox/terminal-domain"
// Deep import from dist: stays in the lazy Settings chunk, off the first load.
import {
  fetchKernelAddresses,
  kernelAddressesResource,
  setKernelAddressEnabled,
  type KernelAddress,
} from "@chariox/terminal-domain/dist/room/kernel-addresses.js"
import { pollDone, pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { formatRollbackReason, useKeyedAction } from "./use-action.js"

const ADDRESS_RETRY_FLOOR_MS = 1_000

const rowKey = (row: KernelAddress) => `${row.sessionId}/${row.id}`

const withRowEnabled = (
  rows: readonly KernelAddress[],
  sessionId: string,
  triggerId: string,
  enabled: boolean,
): readonly KernelAddress[] =>
  rows.map(item => item.sessionId === sessionId && item.id === triggerId ? { ...item, enabled } : item)

export function useKernelAddresses(navigator: Navigator, kernelId: KernelId | null) {
  const store = useDataStore()
  const view = useResource(kernelAddressesResource, kernelId, undefined)
  // Monotonic fence: a background ListSessions read started before a toggle must never overwrite the toggled state.
  const mutationSeqRef = useRef(0)
  const inFlightMutationsRef = useRef(0)

  useEffect(() => {
    if (!kernelId) return
    let active = true
    const stop = pollWhileVisible(async () => {
      const seq = mutationSeqRef.current
      try {
        const rows = await fetchKernelAddresses(navigator, kernelId)
        if (active && seq === mutationSeqRef.current && inFlightMutationsRef.current === 0) {
          store.put(kernelAddressesResource, kernelId, undefined, rows)
        }
        return pollDone
      } catch (error) {
        if (!active || withheldByDeviceLock(error)) return pollDone
        // Background read failure stays silent: keep last-known rows and retry with jittered backoff while visible.
        throw error
      }
    }, { intervalMs: ADDRESS_RETRY_FLOOR_MS })
    return () => { active = false; stop() }
  }, [store, navigator, kernelId])

  const rows = view.state === "data" ? view.data : null
  const toggle = useKeyedAction("settings.address-toggle", rowKey, async (row: KernelAddress) => {
    if (!kernelId) return
    const nextEnabled = !row.enabled
    mutationSeqRef.current += 1
    inFlightMutationsRef.current += 1
    const currentView = store.view(kernelAddressesResource, kernelId, undefined)
    const previous = currentView.state === "data" ? currentView.data : []
    store.put(kernelAddressesResource, kernelId, undefined, withRowEnabled(previous, row.sessionId, row.id, nextEnabled))
    try {
      const result = await setKernelAddressEnabled(navigator, kernelId, row.sessionId, row.id, nextEnabled)
      mutationSeqRef.current += 1
      const latestView = store.view(kernelAddressesResource, kernelId, undefined)
      const latest = latestView.state === "data" ? latestView.data : previous
      if (result.changed) {
        // Apply the kernel's confirmed `enabled` state so no concurrent update can leave stale UI.
        store.put(kernelAddressesResource, kernelId, undefined, withRowEnabled(latest, row.sessionId, row.id, result.enabled))
        return
      }
      // Roll back visibly and report why the machine refused.
      store.put(kernelAddressesResource, kernelId, undefined, withRowEnabled(latest, row.sessionId, row.id, row.enabled))
      navigator.roomNotice.update(() => formatRollbackReason(`Couldn’t ${nextEnabled ? "turn on" : "turn off"} ${row.agentName}’s address`, result.reason))
    } finally {
      inFlightMutationsRef.current = Math.max(0, inFlightMutationsRef.current - 1)
    }
  })

  return { rows, toggle }
}
