// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Addresses (Row 1998): reads every HTTP address on the selected kernel through the data layer,
// keeps remembered rows visible across reloads/re-opens, and toggles on/off optimistically with visible rollback.
import { useEffect } from "react"
import { retryDelayAfter, withRetryJitter, type KernelId, type Navigator } from "@chariox/terminal-domain"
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

export function useKernelAddresses(navigator: Navigator, kernelId: KernelId | null) {
  const store = useDataStore()
  const view = useResource(kernelAddressesResource, kernelId, undefined)

  useEffect(() => {
    if (!kernelId) return
    let active = true
    let failures = 0
    let timer: ReturnType<typeof setTimeout> | undefined
    const load = () => {
      void fetchKernelAddresses(navigator, kernelId).then(rows => {
        if (!active) return
        failures = 0
        store.put(kernelAddressesResource, kernelId, undefined, rows)
      }).catch(() => {
        if (!active) return
        // Background read failure stays silent: keep last-known rows and retry with jittered backoff.
        timer = setTimeout(load, withRetryJitter(retryDelayAfter(++failures)))
      })
    }
    load()
    return () => { active = false; clearTimeout(timer) }
  }, [store, navigator, kernelId])

  const rows = view.state === "data" ? view.data : null
  const toggle = useKeyedAction("settings.address-toggle", rowKey, async (row: KernelAddress) => {
    if (!kernelId) return
    const nextEnabled = !row.enabled
    const currentView = store.view(kernelAddressesResource, kernelId, undefined)
    const previous = currentView.state === "data" ? currentView.data : []
    store.put(
      kernelAddressesResource,
      kernelId,
      undefined,
      previous.map(item => item.sessionId === row.sessionId && item.id === row.id ? { ...item, enabled: nextEnabled } : item),
    )
    const result = await setKernelAddressEnabled(navigator, kernelId, row.sessionId, row.id, nextEnabled)
    if (result.changed) return
    // Roll back visibly and report why the machine refused.
    const latestView = store.view(kernelAddressesResource, kernelId, undefined)
    const latest = latestView.state === "data" ? latestView.data : previous
    store.put(
      kernelAddressesResource,
      kernelId,
      undefined,
      latest.map(item => item.sessionId === row.sessionId && item.id === row.id ? { ...item, enabled: row.enabled } : item),
    )
    navigator.roomNotice.update(() => formatRollbackReason(`Couldn’t ${nextEnabled ? "turn on" : "turn off"} ${row.agentName}’s address`, result.reason))
  })

  return { rows, toggle }
}
