// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The browser's home for the client data layer's records: one IndexedDB database shared by every tab of the profile. A tab that writes
// or deletes tells the others on a BroadcastChannel, so two tabs never show different remembered data. The person document's copy lives
// in the same database (its own store), so sign-out and an account switch delete it with the records.
import type { ExternalChange, RecordAddress, ResourcePersistence, StoredRecord, StoredWrite } from "@chariox/terminal-domain"

export const resourceDatabaseName = "chariox-data-v1"
const recordsStore = "records"
const principalIndex = "principal"
/** The person document's copy, one row per principal (indexeddb-person-doc-persistence.ts); it goes with the records at sign-out. */
const personStore = "person"
const databaseVersion = 2

/** The database and store the person document's copy lives in, handed to its adapter, which loads after the first render. */
export interface PersonDocDatabase {
  open(): Promise<IDBDatabase>
  readonly store: string
}

export function personDocDatabase(factory: IDBFactory | undefined = globalThis.indexedDB): PersonDocDatabase {
  let opened: Promise<IDBDatabase> | null = null
  return { open: () => opened ??= openResourceDatabase(factory, () => { opened = null }).catch(error => { opened = null; throw error }), store: personStore }
}

/**
 * Opens the shared database at its current version, adding the stores an older one lacks. A tab of the page before this version holds its
 * connection for its whole life and does not close it on `versionchange`, so the browser reports the upgrade `blocked` and keeps it pending
 * until that tab closes. Startup does not wait for that: a blocked open fails at once (the caller starts with nothing remembered and opens
 * again later), and the connection the pending upgrade brings when it finally goes through is closed unused. This page's own connections
 * close on `versionchange`, so they never block a later page's upgrade.
 */
function openResourceDatabase(factory: IDBFactory | undefined, closed: () => void): Promise<IDBDatabase> {
  return new Promise<IDBDatabase>((resolve, reject) => {
    if (!factory) { reject(new Error("IndexedDB is not available in this browser")); return }
    const request = factory.open(resourceDatabaseName, databaseVersion)
    request.onupgradeneeded = () => {
      const database = request.result
      if (!database.objectStoreNames.contains(recordsStore)) database.createObjectStore(recordsStore, { keyPath: ["principal", "kernelKey", "resource", "params"] }).createIndex(principalIndex, "principal")
      if (!database.objectStoreNames.contains(personStore)) database.createObjectStore(personStore, { keyPath: "principal" })
    }
    request.onblocked = () => {
      request.onsuccess = () => request.result.close()
      reject(new Error("an older tab holds the database open"))
    }
    request.onsuccess = () => {
      const database = request.result
      database.onversionchange = () => { database.close(); closed() }
      resolve(database)
    }
    request.onerror = () => reject(request.error)
  })
}

/** An IndexedDB key cannot hold null, so a Cloud-scoped record (no kernel) is keyed by the empty string; kernel ids are never empty. */
interface Row extends Omit<StoredRecord, "kernel"> { readonly kernelKey: string; readonly kernel: string | null }
const rowKey = (address: RecordAddress): IDBValidKey => [address.principal, address.kernel ?? "", address.resource, address.params]
const rowOf = (record: StoredRecord): Row => ({ ...record, kernelKey: record.kernel ?? "" })
const recordOf = ({ kernelKey: _kernelKey, ...record }: Row): StoredRecord => ({ ...record, kernel: record.kernel === "" ? null : record.kernel })

const settled = <T>(request: IDBRequest<T>): Promise<T> => new Promise((resolve, reject) => { request.onsuccess = () => resolve(request.result); request.onerror = () => reject(request.error) })
const completed = (transaction: IDBTransaction): Promise<void> => new Promise((resolve, reject) => {
  transaction.oncomplete = () => resolve()
  transaction.onerror = () => reject(transaction.error)
  transaction.onabort = () => reject(transaction.error)
})

export function indexedDbResourcePersistence(factory: IDBFactory | undefined = globalThis.indexedDB, channels: (name: string) => BroadcastChannel | null = name => typeof BroadcastChannel === "undefined" ? null : new BroadcastChannel(name)): ResourcePersistence {
  let opened: Promise<IDBDatabase> | null = null
  const database = () => opened ??= openResourceDatabase(factory, () => { opened = null }).catch(error => { opened = null; throw error })
  const channel = channels(resourceDatabaseName)
  // Node (unit tests) keeps the process alive for an open channel; browsers have no unref.
  ;(channel as { unref?: () => void } | null)?.unref?.()
  const post = (change: ExternalChange) => { try { channel?.postMessage(change) } catch { /* A closed channel only means no other tab is told. */ } }
  const run = async <T>(mode: IDBTransactionMode, work: (store: IDBObjectStore) => Promise<T> | T): Promise<T> => {
    const transaction = (await database()).transaction(recordsStore, mode)
    const done = completed(transaction)
    const result = await work(transaction.objectStore(recordsStore))
    await done
    return result
  }
  /** Deletes the records, and the person document copies, of everyone `keep` refuses, in one transaction. */
  const deleteWhere = async (keep: (principal: string) => boolean) => {
    const transaction = (await database()).transaction([recordsStore, personStore], "readwrite")
    const done = completed(transaction)
    for (const name of [recordsStore, personStore]) {
      const cursor = transaction.objectStore(name).openCursor()
      cursor.onsuccess = () => {
        const at = cursor.result
        if (!at) return
        if (!keep((at.value as { readonly principal: string }).principal)) at.delete()
        at.continue()
      }
    }
    await done
  }
  return {
    readAll: principal => run("readonly", async store => (await settled(store.index(principalIndex).getAll(principal)) as Row[]).map(recordOf)),
    read: address => run("readonly", async store => { const row = await settled(store.get(rowKey(address))) as Row | undefined; return row ? recordOf(row) : undefined }),
    async write(batch: readonly StoredWrite[]) {
      if (batch.length === 0) return
      await run("readwrite", store => { for (const write of batch) { if (write.kind === "put") store.put(rowOf(write.record)); else store.delete(rowKey(write.address)) } })
      post({ kind: "records", addresses: batch.map(write => write.kind === "put" ? write.record : write.address).map(({ principal, kernel, resource, params }) => ({ principal, kernel, resource, params })) })
    },
    async deleteExcept(principal) {
      await deleteWhere(owner => owner === principal)
      post({ kind: "purged", keep: principal })
    },
    onExternalChange(listener) {
      if (!channel) return () => {}
      const receive = (event: MessageEvent) => { listener(event.data as ExternalChange) }
      channel.addEventListener("message", receive)
      return () => { channel.removeEventListener("message", receive) }
    },
  }
}
