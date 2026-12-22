// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The client's memory of kernel and Cloud values: what a window shows is read from here, synchronously, and the authority's answers are merged in place.
// Records are scoped to one principal: sign-out and account switch delete every record of another principal, in memory and on disk, in every tab.
import type { KernelId } from "../platform/kernel-link.js"
import type { ExternalChange, RecordAddress, ResourcePersistence, StoredRecord, StoredWrite } from "../platform/resource-persistence.js"
import { neverLoaded, type AnyResource, type Resource, type ResourceView, type WindowDecoder } from "./resource.js"
import { resources as knownResources } from "./resources.js"
import { serializedSize } from "./sanitize.js"

/** Writes are gathered this long: a burst is one write, and a change is on disk before anyone can reload after seeing it (a write still
 * pending when the page goes is not reliably committed, so a longer gather lost changes a person had already seen). */
export const persistBatchMs = 50
/** A restated value is written again only when its confirmation has moved this much; the time is read on load, not kept to the second. */
const confirmationWriteGapMs = 15_000

interface Entry {
  readonly kernel: KernelId | null
  readonly resource: string
  readonly params: string
  readonly data: unknown
  readonly revision: string | null
  readonly fetchedAt: number
  readonly confirmedAt: number
  /** Monotonic sequence for eviction tie-breaking when multiple writes share the same millisecond. */
  readonly writeSeq: number
  /** Whether this page heard the authority say it (as opposed to a record remembered from an earlier visit). */
  readonly confirmedHere: boolean
  readonly view: ResourceView<unknown>
}

export interface PutOptions {
  readonly revision?: string | null
  /** When the authority vouched for the value; now when absent. */
  readonly confirmedAt?: number
}

export interface DataStoreOptions {
  /** The person whose records these are; null until Cloud has said who is signed in. */
  readonly principal: string | null
  /** Where records are kept between page loads; null keeps them in memory only. */
  readonly persistence: ResourcePersistence | null
  /** What the last page remembered for `principal`, read before the first render. */
  readonly remembered?: readonly StoredRecord[]
  readonly resources?: readonly AnyResource[]
  readonly now?: () => number
  readonly schedule?: (run: () => void, delayMs: number) => () => void
  readonly report?: (message: string, error?: unknown) => void
}

export interface DataStore {
  readonly principal: () => string | null
  view<T, P>(resource: Resource<T, P>, kernel: KernelId | null, params: P): ResourceView<T>
  /** The last confirmed (non-predicted) value stored for the record, for recomposing independent pending predictions. */
  confirmed<T, P>(resource: Resource<T, P>, kernel: KernelId | null, params: P): T | undefined
  /** The kernels (or Cloud, `null`) that hold a record of the resource, in the order their records were first stored. */
  holders<T, P>(resource: Resource<T, P>): readonly { readonly kernel: KernelId | null; readonly params: string; readonly data: T; readonly confirmedAt: number }[]
  /** When the authority last vouched for the record. */
  confirmedAt<T, P>(resource: Resource<T, P>, kernel: KernelId | null, params: P): number | null
  /** The authority's revision of the record, which a kernel feed watch names to be told "unchanged". */
  revision<T, P>(resource: Resource<T, P>, kernel: KernelId | null, params: P): string | null
  put<T, P>(resource: Resource<T, P>, kernel: KernelId | null, params: P, data: T, options?: PutOptions): void
  /**
   * A change this client asked for that the authority has not answered yet, drawn over the record until it is cleared with
   * `undefined` (docs/CLIENT_DATA_PLANE.md 4.2: a pending overlay, never a replacement). It is kept in memory only: never
   * stored, confirmed or told to other tabs, so a refusal leaves the record the authority last confirmed.
   */
  predict<T, P>(resource: Resource<T, P>, kernel: KernelId | null, params: P, data: T | undefined): void
  /** The authority said "unchanged": only the confirmation time moves, so nothing is redrawn. */
  confirm<T, P>(resource: Resource<T, P>, kernel: KernelId | null, params: P, at?: number): void
  forget<T, P>(resource: Resource<T, P>, kernel: KernelId | null, params: P): void
  /** A kernel no longer in Cloud's directory loses its records. */
  retainKernels(kernels: ReadonlySet<string>): void
  subscribe(listener: () => void): () => void
  /** The records of the person this store served were deleted (another person, sign-out, a sibling tab's purge): whatever was derived from them must go. */
  onRetired(listener: () => void): () => void
  /** Cloud named a person after the records were retired with nobody signed in: a reader that stopped for the sign-out may read again. */
  onSettledAfterRetirement(listener: () => void): () => void
  /** Cloud has said who is signed in: records of anyone else are deleted, here and on disk. */
  settlePrincipal(principal: string | null): Promise<void>
  /** Explicit sign-out: every record goes, here and on disk, before the page leaves. */
  purge(): Promise<void>
  /** Writes what is waiting now (the page is being hidden). */
  flush(): Promise<void>
  /** How many records stayed in memory because they were over their resource's size cap. */
  readonly oversized: () => number
  close(): void
}

const addressKey = (kernel: string | null, resource: string, params: string) => JSON.stringify([kernel ?? "", resource, params])
const defaultSchedule = (run: () => void, delayMs: number) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) }

export function createDataStore(options: DataStoreOptions): DataStore {
  const now = options.now ?? Date.now
  const schedule = options.schedule ?? defaultSchedule
  const report = options.report ?? ((message, error) => { console.debug(`[chariox:data] ${message}`, error ?? "") })
  const byName = new Map<string, AnyResource>((options.resources ?? knownResources).map(resource => [resource.name, resource]))
  const persistence = options.persistence
  let principal = options.principal
  let entries = new Map<string, Entry>()
  /** Records remembered for a resource this store cannot read yet: one not registered, or a window resource whose decoder has not loaded. */
  const deferredRemembered = new Map<string, Map<string, StoredRecord>>()
  /** Writes to a window resource that came before its decoder (a feed snapshot during the load), applied in order once it loads. */
  const awaitingDecoder = new Map<string, (() => void)[]>()
  const decoding = new Set<string>()
  const decoderWaits = new Map<string, () => void>()
  const readEarly = new Set<string>()
  const listeners = new Set<() => void>()
  const pending = new Map<string, StoredWrite>()
  const predictions = new Map<string, { readonly kernel: KernelId | null; readonly resource: string; readonly params: string; readonly view: ResourceView<unknown> }>()
  let cancelFlush: (() => void) | null = null
  let oversize = 0
  let generation = 0
  let writeSeq = 0
  let closed = false
  /** Set when the person these records belonged to is gone and nobody is settled yet: answers meant for them are dropped, in memory and on disk. */
  let retired = false
  const retiredListeners = new Set<() => void>()
  const settledListeners = new Set<() => void>()
  const notify = () => { for (const listener of [...listeners]) listener() }
  /** The records of the person are deleted from memory and the writer is closed to anything they were still going to say; derived state is told. */
  const retire = (nextPrincipal: string | null) => {
    generation++
    principal = nextPrincipal
    retired = nextPrincipal === null
    entries = new Map(); predictions.clear(); deferredRemembered.clear(); awaitingDecoder.clear(); pending.clear(); cancelFlush?.(); cancelFlush = null
    for (const listener of [...retiredListeners]) listener()
    notify()
  }
  const entryOf = (resource: string, kernel: KernelId | null, params: string, data: unknown, revision: string | null, fetchedAt: number, confirmedAt: number, confirmedHere: boolean): Entry =>
    ({ kernel, resource, params, data, revision, fetchedAt, confirmedAt, writeSeq: ++writeSeq, confirmedHere, view: { state: "data", data, fresh: confirmedHere } })

  const adopt = (record: StoredRecord) => {
    if (closed || retired || record.principal !== principal) return false
    const resource = byName.get(record.resource)
    if (!resource || !decoded(resource)) {
      let bucket = deferredRemembered.get(record.resource)
      if (!bucket) { bucket = new Map(); deferredRemembered.set(record.resource, bucket) }
      bucket.set(addressKey(record.kernel, record.resource, record.params), record)
      return false
    }
    if (record.schema !== resource.schema) return false
    const data = resource.sanitize(record.data)
    if (data === undefined) return false
    entries.set(addressKey(record.kernel, record.resource, record.params), entryOf(record.resource, record.kernel as KernelId | null, record.params, data, resource.partialWhenRemembered ? null : record.revision, record.fetchedAt, record.confirmedAt, false))
    return true
  }
  /**
   * A record a sibling tab wrote. What this page confirmed itself stays confirmed here: its own feed or read keeps it current and, holding
   * the same revision, would not answer again (row 1225: the first tab's Inbox waited for its machines forever). A newer copy is shown; an
   * older one, or the partial copy of a resource whose remembered value leaves out live parts, does not replace what this page heard.
   */
  const adoptExternal = (record: StoredRecord): boolean => {
    const key = addressKey(record.kernel, record.resource, record.params)
    const held = entries.get(key)
    if (!held?.confirmedHere) return adopt(record)
    if (byName.get(record.resource)?.partialWhenRemembered || record.confirmedAt <= held.confirmedAt || !adopt(record)) return false
    const taken = entries.get(key)!
    entries.set(key, entryOf(taken.resource, taken.kernel, taken.params, taken.data, taken.revision, taken.fetchedAt, taken.confirmedAt, true))
    return true
  }
  const decoded = (resource: AnyResource) => resource.windowDecoder?.loaded() ?? true
  /** Starts loading a window resource's decoder; once it is in, the records remembered for it are read and the writes that waited are applied. */
  const decode = (resource: AnyResource, decoder: WindowDecoder) => {
    // The store waits for the decoder whoever loads it, so a window's Retry after a failed load also applies the waiting writes.
    if (!decoderWaits.has(resource.name)) {
      decoderWaits.set(resource.name, decoder.onLoaded(() => {
        decoderWaits.get(resource.name)?.()
        decoderWaits.delete(resource.name)
        if (closed) return
        ensureRegistered(resource)
        const writes = awaitingDecoder.get(resource.name) ?? []
        awaitingDecoder.delete(resource.name)
        for (const write of writes) write()
        notify()
      }))
    }
    if (decoding.has(resource.name)) return
    decoding.add(resource.name)
    decoder.load().then(() => { decoding.delete(resource.name) }, error => {
      // The writes stay queued until the decoder is in, from the next use of the resource or from a window that loads it.
      decoding.delete(resource.name)
      report(`the decoder of ${resource.name} did not load`, error)
    })
  }
  /** False while the resource's decoder loads (which this starts); its remembered records are read as soon as it is in. */
  const ensureRegistered = (resource: AnyResource): boolean => {
    if (!byName.has(resource.name)) byName.set(resource.name, resource)
    const decoder = resource.windowDecoder
    if (decoder && !decoder.loaded()) { decode(resource, decoder); return false }
    const bucket = deferredRemembered.get(resource.name)
    if (!bucket) return true
    deferredRemembered.delete(resource.name)
    for (const record of bucket.values()) adopt(record)
    return true
  }
  /** A window reads a window resource only after its decoder loaded (docs/CLIENT_DATA_PLANE.md 4.6); an earlier read is a bug, reported once. */
  const readable = (resource: AnyResource): boolean => {
    if (ensureRegistered(resource)) return true
    if (!readEarly.has(resource.name)) { readEarly.add(resource.name); report(`${resource.name} was read before its decoder loaded`) }
    return false
  }
  /** Runs a write now, or keeps it until the resource's decoder loaded. */
  const whenDecoded = (resource: AnyResource, write: () => void): boolean => {
    if (ensureRegistered(resource)) return true
    let writes = awaitingDecoder.get(resource.name)
    if (!writes) { writes = []; awaitingDecoder.set(resource.name, writes) }
    writes.push(write)
    return false
  }
  for (const record of options.remembered ?? []) if (principal !== null && record.principal === principal) adopt(record)

  const addressOf = (entry: Pick<Entry, "kernel" | "resource" | "params">, owner: string): RecordAddress => ({ principal: owner, kernel: entry.kernel, resource: entry.resource, params: entry.params })
  const flushNow = async (): Promise<void> => {
    cancelFlush?.(); cancelFlush = null
    if (!persistence || principal === null || pending.size === 0) return
    const batch = [...pending.values()]
    pending.clear()
    try { await persistence.write(batch) } catch (error) { report("a batch of records was not written", error) }
  }
  const queue = (key: string, write: (owner: string) => StoredWrite) => {
    if (!persistence || principal === null) return
    pending.set(key, write(principal))
    cancelFlush ??= schedule(() => { void flushNow() }, persistBatchMs)
  }
  /** The record is stored if its resource persists it and it fits; a record that grew past its cap also removes the older, smaller one. */
  const persist = (resource: AnyResource, entry: Entry) => {
    const key = addressKey(entry.kernel, entry.resource, entry.params)
    if (resource.cache !== "persist") return
    const dataToPersist = resource.persistData ? resource.persistData(entry.data) : entry.data
    if (serializedSize(dataToPersist) > resource.maxBytes) {
      oversize++
      report(`record ${entry.resource} is over its ${resource.maxBytes} byte cap and stays in memory`)
      queue(key, owner => ({ kind: "delete", address: addressOf(entry, owner) }))
      return
    }
    queue(key, owner => ({ kind: "put", record: { principal: owner, kernel: entry.kernel, resource: entry.resource, params: entry.params, data: dataToPersist, revision: entry.revision, fetchedAt: entry.fetchedAt, confirmedAt: entry.confirmedAt, schema: resource.schema } }))
  }

  /** Keeps the `limit` most recently written records of a resource; the rest are deleted here and on disk. */
  const evictBeyond = (resource: AnyResource, limit: number) => {
    const held = [...entries].filter(([, entry]) => entry.resource === resource.name)
    if (held.length <= limit) return
    for (const [key, entry] of held.sort((a, b) => b[1].fetchedAt - a[1].fetchedAt || b[1].writeSeq - a[1].writeSeq).slice(limit)) {
      entries.delete(key)
      queue(key, owner => ({ kind: "delete", address: addressOf(entry, owner) }))
    }
  }

  const stopExternal = persistence?.onExternalChange(change => { void applyExternal(change) })
  async function applyExternal(change: ExternalChange): Promise<void> {
    if (closed || !persistence || retired) return
    if (change.kind === "purged") {
      if (principal === null || change.keep === principal) return
      // The sibling already deleted the disk: nothing queued here may bring the records back, and this tab writes again only once an identity is settled.
      retire(null)
      return
    }
    const owner = principal, token = generation
    let changed = false
    for (const address of change.addresses) {
      if (address.principal !== owner) continue
      const key = addressKey(address.kernel, address.resource, address.params)
      const stored = await persistence.read(address).catch(() => undefined)
      if (closed || retired || generation !== token || principal !== owner) return
      if (stored) { if (adoptExternal(stored)) changed = true } else {
        deferredRemembered.get(address.resource)?.delete(key)
        if (entries.delete(key)) changed = true
      }
    }
    if (changed) notify()
  }

  const store: DataStore = {
    principal: () => principal,
    view(resource, kernel, params) {
      if (!readable(resource)) return neverLoaded
      const key = addressKey(kernel, resource.name, resource.params.encode(params))
      const entry = entries.get(key)
      return (predictions.get(key)?.view ?? entry?.view ?? neverLoaded) as ResourceView<never>
    },
    confirmed(resource, kernel, params) {
      if (!readable(resource)) return undefined
      const key = addressKey(kernel, resource.name, resource.params.encode(params))
      return entries.get(key)?.data as never
    },
    holders(resource) {
      if (!readable(resource)) return []
      const list: { readonly kernel: KernelId | null; readonly params: string; readonly data: never; readonly confirmedAt: number }[] = []
      const seen = new Set<string>()
      for (const [key, entry] of entries) {
        if (entry.resource !== resource.name) continue
        seen.add(key)
        const predicted = predictions.get(key)
        const data = predicted?.view.state === "data" ? predicted.view.data : entry.data
        list.push({ kernel: entry.kernel, params: entry.params, data: data as never, confirmedAt: entry.confirmedAt })
      }
      for (const [key, predicted] of predictions) {
        if (predicted.resource !== resource.name || seen.has(key) || predicted.view.state !== "data") continue
        list.push({ kernel: predicted.kernel, params: predicted.params, data: predicted.view.data as never, confirmedAt: 0 })
      }
      return list
    },
    confirmedAt: (resource, kernel, params) => { if (!readable(resource)) return null; return entries.get(addressKey(kernel, resource.name, resource.params.encode(params)))?.confirmedAt ?? null },
    revision: (resource, kernel, params) => { if (!readable(resource)) return null; return entries.get(addressKey(kernel, resource.name, resource.params.encode(params)))?.revision ?? null },
    put(resource, kernel, params, data, putOptions = {}) {
      if (retired || !whenDecoded(resource, () => store.put(resource, kernel, params, data, putOptions))) return
      const stored = resource.sanitize(data)
      if (stored === undefined) { report(`${resource.name} was not remembered: it is not a value this resource may keep`); return }
      const encoded = resource.params.encode(params)
      const key = addressKey(kernel, resource.name, encoded)
      const previous = entries.get(key)
      const merged = resource.merge(previous?.data as typeof stored | undefined, stored)
      const at = now()
      const confirmedAt = putOptions.confirmedAt ?? at
      const revision = putOptions.revision ?? null
      // The same value again only moves the times: nothing is redrawn, and the record is written again only when its confirmation has moved a while.
      if (previous && previous.data === merged && previous.revision === revision) { store.confirm(resource, kernel, params, confirmedAt); return }
      const entry = entryOf(resource.name, kernel, encoded, merged, revision, at, confirmedAt, true)
      entries.set(key, entry)
      persist(resource, entry)
      if (resource.limit !== undefined) evictBeyond(resource, resource.limit)
      notify()
    },
    confirm(resource, kernel, params, at = now()) {
      if (retired || !whenDecoded(resource, () => store.confirm(resource, kernel, params, at))) return
      const key = addressKey(kernel, resource.name, resource.params.encode(params))
      const previous = entries.get(key)
      if (!previous) return
      const confirmedAt = Math.max(previous.confirmedAt, at)
      if (previous.confirmedHere) {
        if (confirmedAt === previous.confirmedAt) {
          entries.set(key, { ...previous, writeSeq: ++writeSeq })
          return
        }
        // Same view object: nothing is redrawn. The new time is written once it has moved a while, not on every restatement.
        entries.set(key, { ...previous, fetchedAt: at, confirmedAt, writeSeq: ++writeSeq })
        if (confirmedAt - previous.confirmedAt >= confirmationWriteGapMs) persist(resource, entries.get(key)!)
        return
      }
      const entry = entryOf(previous.resource, previous.kernel, previous.params, previous.data, previous.revision, at, confirmedAt, true)
      entries.set(key, entry)
      persist(resource, entry)
      notify()
    },
    predict(resource, kernel, params, data) {
      if (retired || !whenDecoded(resource, () => store.predict(resource, kernel, params, data))) return
      const encoded = resource.params.encode(params)
      const key = addressKey(kernel, resource.name, encoded)
      if (data === undefined) { if (predictions.delete(key)) notify(); return }
      const base = entries.get(key)?.view
      predictions.set(key, { kernel, resource: resource.name, params: encoded, view: { state: "data", data, fresh: base?.state === "data" && base.fresh } })
      notify()
    },
    forget(resource, kernel, params) {
      if (retired || !whenDecoded(resource, () => store.forget(resource, kernel, params))) return
      const encoded = resource.params.encode(params), key = addressKey(kernel, resource.name, encoded)
      const previous = entries.get(key)
      if (!previous) return
      entries.delete(key)
      queue(key, owner => ({ kind: "delete", address: addressOf(previous, owner) }))
      notify()
    },
    retainKernels(kernels) {
      let changed = false
      for (const [key, entry] of entries) {
        if (entry.kernel === null || kernels.has(entry.kernel)) continue
        entries.delete(key); changed = true
        queue(key, owner => ({ kind: "delete", address: addressOf(entry, owner) }))
      }
      for (const [key, predicted] of predictions) {
        if (predicted.kernel === null || kernels.has(predicted.kernel)) continue
        predictions.delete(key); changed = true
      }
      for (const bucket of deferredRemembered.values()) {
        for (const [key, record] of bucket) {
          if (record.kernel === null || kernels.has(record.kernel)) continue
          bucket.delete(key)
          queue(key, owner => ({ kind: "delete", address: { principal: owner, kernel: record.kernel, resource: record.resource, params: record.params } }))
        }
      }
      if (changed) notify()
    },
    subscribe(listener) { listeners.add(listener); return () => { listeners.delete(listener) } },
    onRetired(listener) { retiredListeners.add(listener); return () => { retiredListeners.delete(listener) } },
    onSettledAfterRetirement(listener) { settledListeners.add(listener); return () => { settledListeners.delete(listener) } },
    async settlePrincipal(next) {
      const before = principal
      if (next === before) { if (next !== null && persistence) await persistence.deleteExcept(next).catch(error => report("records of another person were not deleted", error)); return }
      // A retired writer has nothing of its own to carry over: it reads the new person's records like a switch does.
      const switched = before !== null || retired
      if (before !== null) {
        // Another person: nothing of the previous one stays on screen or on disk.
        retire(next)
      } else {
        const wasRetired = retired
        generation++; principal = next; retired = false
        if (wasRetired && next !== null) for (const listener of [...settledListeners]) listener()
      }
      const token = generation
      if (!persistence) return
      await persistence.deleteExcept(next).catch(error => report("records of another person were not deleted", error))
      if (next === null) return
      if (switched) {
        const stored = await persistence.readAll(next).catch(() => [])
        if (token !== generation || closed) return
        for (const record of stored) adopt(record)
        notify()
        return
      }
      // First sign-in or cold boot without cached principal in localStorage: adopt any persisted records for `next`
      // that are not already fresher in memory, and persist what this page already heard under `next`.
      const stored = await persistence.readAll(next).catch(() => [])
      if (token !== generation || closed) return
      let adopted = false
      for (const record of stored) {
        const key = addressKey(record.kernel, record.resource, record.params)
        if (!entries.has(key) && adopt(record)) adopted = true
      }
      for (const entry of entries.values()) {
        if (!entry.confirmedHere) continue
        const resource = byName.get(entry.resource)
        if (resource) persist(resource, entry)
      }
      if (adopted) notify()
    },
    async purge() {
      retire(null)
      await persistence?.deleteExcept(null).catch(error => report("records were not deleted at sign-out", error))
    },
    flush: flushNow,
    oversized: () => oversize,
    close() { closed = true; for (const stop of decoderWaits.values()) stop(); decoderWaits.clear(); stopExternal?.(); cancelFlush?.(); cancelFlush = null; listeners.clear() },
  }
  return store
}
