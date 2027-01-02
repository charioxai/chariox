// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Addresses (Row 1998): reads every HTTP address on the selected kernel through the data layer,
// keeps remembered rows visible across reloads/re-opens, and toggles on/off optimistically with visible rollback.
import { useCallback, useEffect, useRef, useState } from "react"
import { retryDelayAfter, withheldByDeviceLock, withRetryJitter, type KernelId, type Navigator } from "@chariox/terminal-domain"
// Deep import from dist: stays in the lazy Settings chunk, off the first load.
import {
  fetchKernelAddresses,
  kernelAddressesResource,
  setKernelAddressEnabled,
  type KernelAddress,
} from "@chariox/terminal-domain/dist/room/kernel-addresses.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { formatRollbackReason, useKeyedAction } from "./use-action.js"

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
  const [coldError, setColdError] = useState(false)
  const [retrySeq, setRetrySeq] = useState(0)
  const retry = useCallback(() => {
    setColdError(false)
    setRetrySeq(n => n + 1)
  }, [])

  useEffect(() => {
    setColdError(false)
    if (!kernelId) return
    let active = true
    let failures = 0
    let timer: ReturnType<typeof setTimeout> | undefined
    const load = () => {
      const seq = mutationSeqRef.current
      void fetchKernelAddresses(navigator, kernelId).then(rows => {
        if (!active || seq !== mutationSeqRef.current || inFlightMutationsRef.current > 0) return
        failures = 0
        setColdError(false)
        store.put(kernelAddressesResource, kernelId, undefined, rows)
      }).catch(error => {
        if (!active || withheldByDeviceLock(error)) return
        const hasCached = store.view(kernelAddressesResource, kernelId, undefined).state === "data"
        if (!hasCached) {
          setColdError(true)
          return
        }
        // Background read failure stays silent: keep last-known rows and retry with jittered backoff.
        timer = setTimeout(load, withRetryJitter(retryDelayAfter(++failures)))
      })
    }
    load()
    return () => { active = false; clearTimeout(timer) }
  }, [store, navigator, kernelId, retrySeq])

  const rows = view.state === "data" ? view.data : null
  const error = rows === null && coldError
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

  return { rows, error, retry, toggle }
}
