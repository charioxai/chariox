// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person's files in the browser (local 1031, "Person assets"): one row per principal and sha256 in a database of their own. Only the
// person-doc client, which loads after the first render, opens it, so the first load neither carries nor waits for it; the data layer's
// database (`chariox-data-v1`, beside it) keeps its version. A blocked upgrade fails at once, as that database's does: the read or write
// that opened it fails (the client logs it; `put` rejects with it) and the next one opens the database again.
import type { PersonAssetStore } from "@chariox/terminal-domain/dist/platform/person-asset-store.js"

export const personAssetDatabaseName = "chariox-person-assets-v1"
const filesStore = "files"
const databaseVersion = 1

interface Row { readonly principal: string; readonly sha256: string; readonly bytes: Uint8Array<ArrayBuffer> }

const settled = <T>(request: IDBRequest<T>): Promise<T> => new Promise((resolve, reject) => { request.onsuccess = () => resolve(request.result); request.onerror = () => reject(request.error) })
const completed = (transaction: IDBTransaction): Promise<void> => new Promise((resolve, reject) => {
  transaction.oncomplete = () => resolve()
  transaction.onerror = () => reject(transaction.error)
  transaction.onabort = () => reject(transaction.error)
})

function openAssetDatabase(factory: IDBFactory | undefined, closed: () => void): Promise<IDBDatabase> {
  return new Promise<IDBDatabase>((resolve, reject) => {
    if (!factory) { reject(new Error("IndexedDB is not available in this browser")); return }
    const request = factory.open(personAssetDatabaseName, databaseVersion)
    request.onupgradeneeded = () => {
      const database = request.result
      if (!database.objectStoreNames.contains(filesStore)) database.createObjectStore(filesStore, { keyPath: ["principal", "sha256"] })
    }
    request.onblocked = () => {
      request.onsuccess = () => request.result.close()
      reject(new Error("an older tab holds the person's files open"))
    }
    request.onsuccess = () => {
      const database = request.result
      database.onversionchange = () => { database.close(); closed() }
      resolve(database)
    }
    request.onerror = () => reject(request.error)
  })
}

export function indexedDbPersonAssetStore(factory: IDBFactory | undefined = globalThis.indexedDB): PersonAssetStore {
  let opened: Promise<IDBDatabase> | null = null
  const database = () => opened ??= openAssetDatabase(factory, () => { opened = null }).catch(error => { opened = null; throw error })
  const run = async <T>(mode: IDBTransactionMode, work: (store: IDBObjectStore) => Promise<T> | T): Promise<T> => {
    const transaction = (await database()).transaction(filesStore, mode)
    const done = completed(transaction)
    const result = await work(transaction.objectStore(filesStore))
    await done
    return result
  }
  return {
    read: (principal, sha256) => run("readonly", async store => (await settled(store.get([principal, sha256])) as Row | undefined)?.bytes),
    write: (principal, sha256, bytes) => run("readwrite", store => { store.put({ principal, sha256, bytes } satisfies Row) }),
    delete: (principal, sha256) => run("readwrite", store => { store.delete([principal, sha256]) }),
    // Keys only: the files' bytes are never read to find whose they are.
    deleteExcept: principal => run("readwrite", async store => {
      for (const key of await settled(store.getAllKeys()) as [string, string][]) if (key[0] !== principal) store.delete(key)
    }),
  }
}
