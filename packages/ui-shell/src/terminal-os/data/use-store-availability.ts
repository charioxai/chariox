// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useEffect, useRef, useState } from "react"
import type { ClientStorage, KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { pollDone, pollWhileVisible } from "../visible-poll.js"
import { askAgainWhenMissed } from "./ask-again-when-missed.js"

const EMPTY_STORES: readonly OutlineKernel[] = []
// Minimum backoff floor for retrying a failed availability check; successful reads return pollDone and stop immediately.
const STORE_RETRY_FLOOR_MS = 5_000

export const StoreAvailable = createContext(false)

export const reachableStoresStoragePrefix = "chariox.reachable-stores.v1:"

type StoredStoresRecord = Record<string, boolean>

const storageKey = (principal: string) => ({
  name: `${reachableStoresStoragePrefix}${principal}`,
  serialize: (value: StoredStoresRecord) => JSON.stringify(value),
  parse: (raw: string): StoredStoresRecord | undefined => {
    try {
      const parsed = JSON.parse(raw) as unknown
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return undefined
      const out: StoredStoresRecord = {}
      for (const [id, value] of Object.entries(parsed as Record<string, unknown>)) {
        if (id && typeof value === "boolean") out[id] = value
      }
      return out
    } catch {
      return undefined
    }
  },
})

function readRememberedStores(storage: ClientStorage | undefined, principal: string | null | undefined): ReadonlySet<KernelId> {
  if (!storage || !principal) return new Set()
  const record = storage.read(storageKey(principal)) ?? {}
  const next = new Set<KernelId>()
  for (const [id, available] of Object.entries(record)) {
    if (available) next.add(id as KernelId)
  }
  return next
}

// The machine checks signatures, expiry and its own registry settings. Remember the last
// authoritative result per machine so reloads keep the Store icon in place on frame 1 and
// transient reconnects or RPC errors never shift Home icons mid-stay (Row 1567).
// Ask when the page opens, when a machine connects or recovers from missed events, and
// when its Store setting changes — never on a repeating clock (Row 2621).
export function useReachableStores(
  navigator: Pick<Navigator, "requestKernel" | "onMissedEvents"> & Partial<Pick<Navigator, "onStoreSettingChanged">>,
  machines: readonly OutlineKernel[],
  storage?: ClientStorage,
  principal?: string | null,
) {
  const connected = machines.filter(machine => !machine.shared && machine.connectivity.state === "connected")
    .map(machine => machine.id).join("\n")
  const known = machines.filter(machine => !machine.shared)
    .map(machine => machine.id).join("\n")
  const scopeKey = storage && principal ? principal : ""
  const scopeRef = useRef<{ storage: ClientStorage | undefined; principal: string | null | undefined; scopeKey: string }>({
    storage,
    principal,
    scopeKey,
  })
  const [available, setAvailable] = useState<ReadonlySet<KernelId>>(() => readRememberedStores(storage, principal))
  if (scopeRef.current.storage !== storage || scopeRef.current.principal !== principal) {
    scopeRef.current = { storage, principal, scopeKey }
    const remembered = readRememberedStores(storage, principal)
    if (remembered.size !== available.size || [...remembered].some(id => !available.has(id))) {
      setAvailable(remembered)
    }
  }
  useEffect(() => {
    let closed = false
    const connectedIds = connected.split("\n").filter(Boolean) as KernelId[]
    const knownIds = known.split("\n").filter(Boolean) as KernelId[]
    if (knownIds.length > 0) {
      setAvailable(previous => {
        if (previous.size === 0) return previous
        const filtered = [...previous].filter(id => knownIds.includes(id))
        return filtered.length === previous.size ? previous : new Set(filtered)
      })
    }
    const stops = connectedIds.map(id => askAgainWhenMissed(navigator, id, async () => {
      try {
        const { listStoreApps } = await import("@chariox/terminal-domain/app-store")
        if (closed) return pollDone
        const catalog = await listStoreApps(request => navigator.requestKernel(id, request))
        if (closed) return pollDone
        const reachable = Boolean(catalog.storeUrl && !catalog.notConfiguredMessage)
        setAvailable(previous => {
          if (previous.has(id) === reachable) return previous
          const next = new Set(previous)
          if (reachable) next.add(id)
          else next.delete(id)
          return next
        })
        if (storage && principal) {
          const current = storage.read(storageKey(principal)) ?? {}
          if (current[id] !== reachable) {
            storage.write(storageKey(principal), { ...current, [id]: reachable })
          }
        }
        return pollDone
      } catch (error) {
        // Transient timeout or busy machine does not prove the Store is unconfigured;
        // keep the last authoritative availability so Home icons never shift mid-stay.
        if (!closed) reportUiError("store.availability", error)
        // The failure goes on, so that backoff retries, reconnects or unlocks ask again.
        throw error
      }
    }, run => {
      let stopRetry = pollWhileVisible(run, { intervalMs: STORE_RETRY_FLOOR_MS })
      const stopSetting = navigator.onStoreSettingChanged?.(id, () => {
        stopRetry()
        stopRetry = pollWhileVisible(run, { intervalMs: STORE_RETRY_FLOOR_MS })
      }) ?? (() => {})
      return () => { stopSetting(); stopRetry() }
    }))
    return () => { closed = true; for (const stop of stops) stop() }
  }, [navigator, connected, known, storage, principal])
  const storesRef = useRef<readonly OutlineKernel[]>(EMPTY_STORES)
  const next = available.size === 0 ? EMPTY_STORES : machines.filter(machine => !machine.shared && available.has(machine.id))
  if (storesRef.current.length !== next.length || next.some((machine, index) => storesRef.current[index] !== machine)) {
    storesRef.current = next.length === 0 ? EMPTY_STORES : next
  }
  return storesRef.current
}
