// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person document's copy in the browser: one row per principal in the `person` store of the data layer's database. An update reads
// and writes the row in one readwrite transaction, which IndexedDB runs one at a time across every tab of the profile, so the clock a tab
// advances is always the stored one. A tab that updated tells the others on a BroadcastChannel.
import { readPersonDocCopy, type PersonDocCopy } from "@chariox/terminal-domain/dist/person-doc/person-doc-copy.js"
import type { PersonDocPersistence } from "@chariox/terminal-domain/dist/platform/person-doc-persistence.js"

import type { PersonDocDatabase } from "./indexeddb-resource-persistence.js"

const channelName = "chariox-person-doc-v1"

const settled = <T>(request: IDBRequest<T>): Promise<T> => new Promise((resolve, reject) => { request.onsuccess = () => resolve(request.result); request.onerror = () => reject(request.error) })

export function indexedDbPersonDocPersistence(owner: PersonDocDatabase, channels: (name: string) => BroadcastChannel | null = name => typeof BroadcastChannel === "undefined" ? null : new BroadcastChannel(name)): PersonDocPersistence {
  const database = () => owner.open()
  const personStore = owner.store
  const channel = channels(channelName)
  ;(channel as { unref?: () => void } | null)?.unref?.()
  return {
    async read(principal) {
      const store = (await database()).transaction(personStore, "readonly").objectStore(personStore)
      return readPersonDocCopy(await settled(store.get(principal)))
    },
    async update(principal, change) {
      const transaction = (await database()).transaction(personStore, "readwrite")
      const done = new Promise<void>((resolve, reject) => {
        transaction.oncomplete = () => resolve()
        transaction.onerror = () => reject(transaction.error)
        transaction.onabort = () => reject(transaction.error ?? new Error("The person document's update was aborted"))
      })
      const store = transaction.objectStore(personStore)
      // Only IndexedDB requests run between the read and the write, so the transaction stays open and no other tab's update comes between.
      const next: PersonDocCopy = await new Promise((resolve, reject) => {
        const read = store.get(principal)
        read.onerror = () => reject(read.error)
        read.onsuccess = () => {
          try {
            const copy = change(readPersonDocCopy(read.result))
            store.put(copy)
            resolve(copy)
          } catch (error) { transaction.abort(); reject(error) }
        }
      })
      await done
      try { channel?.postMessage(principal) } catch { /* A closed channel only means no other tab is told. */ }
      return next
    },
    onExternalChange(listener) {
      if (!channel) return () => {}
      const receive = (event: MessageEvent) => { if (typeof event.data === "string") listener(event.data) }
      channel.addEventListener("message", receive)
      return () => { channel.removeEventListener("message", receive) }
    },
  }
}
