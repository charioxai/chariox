// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// the trusted local browser keeps one relay key across reloads and
// tabs, so its kernel grant is reused. The private key is never extractable. A kernel
// whose owner revoked that key gets its own stored replacement; other kernels keep theirs.
import { createRelayKeypair, type RelayKeypair } from "./relay-crypto.js"

export type BrowserRelayIdentity = {
  readonly keypair: RelayKeypair
  // "ephemeral": a local key that could not be stored, so the local service replaces idle ones.
  readonly persistence: "stored" | "ephemeral" | "page"
}

export type BrowserRelayKeyStore = {
  // Without `target`, the page key; with it, the key that replaced it for that kernel.
  readonly get: (target?: string) => Promise<RelayKeypair | undefined>
  readonly add: (keypair: RelayKeypair) => Promise<boolean>
  // Stores `next` for `target` unless that kernel already has a key other than `revoked`;
  // returns the key stored for that kernel.
  readonly replace: (target: string, revoked: RelayKeypair, next: RelayKeypair) => Promise<RelayKeypair | undefined>
}

const databaseName = "chariox-browser-relay-identity"
const storeName = "keys"
const recordKey = "local-browser-terminal"
const loopbackHostnames = ["localhost", "127.0.0.1", "[::1]", "::1"]
const storeTimeoutMs = 5_000

export async function loadBrowserRelayIdentity(store: BrowserRelayKeyStore | null): Promise<BrowserRelayIdentity> {
  if (!store) return { keypair: await createRelayKeypair(), persistence: "page" }
  try {
    const existing = await store.get()
    if (usable(existing)) return { keypair: existing, persistence: "stored" }
    const created = await createRelayKeypair(false)
    if (await store.add(created)) return { keypair: created, persistence: "stored" }
    const winner = await store.get() // Another tab stored its key first.
    if (usable(winner)) return { keypair: winner, persistence: "stored" }
  } catch {
    // Storage is unavailable in this browser profile.
  }
  return { keypair: await createRelayKeypair(), persistence: "ephemeral" }
}

// The key that replaced the page key for this kernel after its owner revoked it, if any.
export async function loadTargetBrowserRelayIdentity(
  store: BrowserRelayKeyStore | null,
  target: string,
): Promise<BrowserRelayIdentity | undefined> {
  try {
    const stored = await store?.get(target)
    return usable(stored) ? { keypair: stored, persistence: "stored" } : undefined
  } catch {
    return undefined
  }
}

// The owner of kernel `target` revoked this key. Its grant stays revoked; the browser pairs
// a fresh key with that kernel only. Tabs that see the same revocation converge on one key.
export async function replaceRevokedBrowserRelayIdentity(
  store: BrowserRelayKeyStore | null,
  revoked: BrowserRelayIdentity,
  target: string,
): Promise<BrowserRelayIdentity> {
  if (!store || revoked.persistence !== "stored") return { keypair: await createRelayKeypair(), persistence: revoked.persistence }
  try {
    const stored = await store.replace(target, revoked.keypair, await createRelayKeypair(false))
    if (usable(stored)) return { keypair: stored, persistence: "stored" }
  } catch {
    // Storage became unavailable; continue with a key for this page only.
  }
  return { keypair: await createRelayKeypair(), persistence: "ephemeral" }
}

// Hosted pages keep a per-page key: their Cloud grants are session-bound and short-lived,
// and a stored key would outlive an account switch.
export function localBrowserRelayKeyStore(
  location: { readonly hostname: string },
  factory: IDBFactory | undefined,
  timeoutMs = storeTimeoutMs,
): BrowserRelayKeyStore | null {
  return loopbackHostnames.includes(location.hostname) ? browserRelayKeyStore(factory, timeoutMs) : null
}

// The page of a self-hosted terminal keeps its key on any origin: the kernel admits one key
// per pairing, so a key that did not survive a reload would need a new pairing link each time.
export function browserRelayKeyStore(factory: IDBFactory | undefined, timeoutMs = storeTimeoutMs): BrowserRelayKeyStore | null {
  if (!factory) return null
  // `operation` queues its requests and returns a reader for the committed result.
  const run = <T>(mode: IDBTransactionMode, operation: (store: IDBObjectStore) => () => T): Promise<T> => (
    new Promise<T>((resolve, reject) => {
      let settled = false
      let database: IDBDatabase | null = null
      const finish = (settle: () => void) => {
        database?.close()
        database = null
        if (settled) return
        settled = true
        clearTimeout(timer)
        settle()
      }
      // A profile that never settles the open falls back like one that rejects it.
      const timer = setTimeout(() => finish(() => reject(new Error("browser key store timed out"))), timeoutMs)
      let request: IDBOpenDBRequest
      try {
        request = factory.open(databaseName, 1)
      } catch (error) {
        finish(() => reject(error))
        return
      }
      request.onupgradeneeded = () => {
        if (!request.result.objectStoreNames?.contains?.(storeName)) {
          request.result.createObjectStore(storeName)
        }
      }
      request.onerror = () => finish(() => reject(request.error ?? new Error("browser key store open failed")))
      request.onsuccess = () => {
        if (settled) return request.result.close()
        database = request.result
        try {
          const transaction = database.transaction(storeName, mode)
          const result = operation(transaction.objectStore(storeName))
          transaction.oncomplete = () => finish(() => resolve(result()))
          transaction.onerror = transaction.onabort = () => finish(() => (
            reject(transaction.error ?? new Error("browser key store transaction aborted"))
          ))
        } catch (error) {
          finish(() => reject(error))
        }
      }
    })
  )
  return {
    get: target => run("readonly", store => {
      const request = store.get(target ? targetRecordKey(target) : recordKey) as IDBRequest<RelayKeypair | undefined>
      return () => request.result
    }),
    add: keypair => run("readwrite", store => {
      store.add(keypair, recordKey)
      return () => true
    }).catch((error: unknown) => (error as { name?: string } | null)?.name === "ConstraintError" ? false : Promise.reject(error)),
    replace: (target, revoked, next) => run("readwrite", store => {
      let stored: RelayKeypair | undefined
      const request = store.get(targetRecordKey(target)) as IDBRequest<RelayKeypair | undefined>
      request.onsuccess = () => {
        stored = request.result
        if (!usable(stored) || stored.publicKeyBase64 === revoked.publicKeyBase64) {
          store.put(next, targetRecordKey(target))
          stored = next
        }
      }
      return () => stored
    }),
  }
}

function targetRecordKey(target: string): string {
  return `${recordKey}:${target}`
}

function usable(value: RelayKeypair | undefined): value is RelayKeypair {
  return typeof value?.publicKeyBase64 === "string" && typeof value.privateKey === "object" && value.privateKey !== null
}
