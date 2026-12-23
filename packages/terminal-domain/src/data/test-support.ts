// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createDataStore, type DataStore } from "./store.js"
import { launchCatalogResource } from "./resources.js"
import type { ExternalChange, RecordAddress, ResourcePersistence, StoredRecord, StoredWrite } from "../platform/resource-persistence.js"

const keyOf = (address: RecordAddress) => JSON.stringify([address.principal, address.kernel ?? "", address.resource, address.params])

/** In-memory records behind the persistence port, with other "tabs" that share them. */
export function memoryPersistence(shared: Map<string, StoredRecord> = new Map(), tabs: Set<(change: ExternalChange) => void> = new Set()) {
  let listener: ((change: ExternalChange) => void) | null = null
  const calls: string[] = []
  const tell = (change: ExternalChange) => { for (const other of tabs) if (other !== listener) other(change) }
  const persistence: ResourcePersistence = {
    async readAll(principal) { calls.push(`readAll:${principal}`); return [...shared.values()].filter(record => record.principal === principal) },
    async read(address) { return shared.get(keyOf(address)) },
    async write(batch: readonly StoredWrite[]) {
      calls.push(`write:${batch.length}`)
      for (const write of batch) { if (write.kind === "put") shared.set(keyOf(write.record), write.record); else shared.delete(keyOf(write.address)) }
      tell({ kind: "records", addresses: batch.map(write => write.kind === "put" ? write.record : write.address) })
    },
    async deleteExcept(principal) {
      calls.push(`deleteExcept:${principal}`)
      for (const [key, record] of shared) if (record.principal !== principal) shared.delete(key)
      tell({ kind: "purged", keep: principal })
    },
    onExternalChange(next) { listener = next; tabs.add(next); return () => { tabs.delete(next); if (listener === next) listener = null } },
  }
  return { persistence, shared, calls }
}

/** A clock and timers the test moves by hand. */
export function manualTime(start = 1_000) {
  let now = start
  const timers: { run: () => void; due: number; cancelled: boolean }[] = []
  return {
    now: () => now,
    schedule: (run: () => void, delayMs: number) => { const timer = { run, due: now + delayMs, cancelled: false }; timers.push(timer); return () => { timer.cancelled = true } },
    advance(ms: number) { now += ms; for (const timer of timers.splice(0)) { if (timer.cancelled) continue; if (timer.due <= now) timer.run(); else timers.push(timer) } },
  }
}

export const flushPromises = async () => { for (let i = 0; i < 20; i++) await Promise.resolve() }

/** A data store holding what an earlier page remembered: the kernels and their Room lists (and optionally launch data). */
export function rememberedStore(entries: readonly { readonly kernel: { readonly kernelId: string; readonly displayName: string; readonly issuer?: string; readonly machineName?: string | null; readonly machineId?: string | null }; readonly snapshot?: unknown; readonly confirmedAt?: number; readonly launch?: unknown }[]): DataStore {
  const stored = (kernel: string | null, resource: string, data: unknown, confirmedAt = 1, schema = 1): StoredRecord => ({ principal: "p", kernel, resource, params: "", data, revision: null, fetchedAt: confirmedAt, confirmedAt, schema })
  const records = [
    stored(null, "kernels", entries.map(({ kernel }) => ({ issuer: "cloud", machineName: null, machineId: null, ...kernel }))),
    ...entries.flatMap(entry => [
      ...(entry.snapshot ? [stored(entry.kernel.kernelId, "room_list", entry.snapshot, entry.confirmedAt)] : []),
      ...(entry.launch ? [stored(entry.kernel.kernelId, "launch.catalog", entry.launch, 1, launchCatalogResource.schema)] : []),
    ]),
  ]
  return createDataStore({ principal: "p", persistence: null, remembered: records })
}
