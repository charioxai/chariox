// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Browser IndexedDB storage for prompt draft attachments that exceed the 2 MB localStorage cap (Row 3024, tracker#1970).
// Lazy-loaded only when a draft carries or restores an offloaded attachment, keeping cold startup cost at zero.
import type { PromptAttachment } from "@chariox/terminal-domain"

export const promptDraftDatabaseName = "chariox-prompt-drafts-v1"
const attachmentsStore = "attachments"
const databaseVersion = 1

export interface StoredDraftAttachmentRow {
  readonly principal: string
  readonly url: string
  readonly filename: string | null
  readonly mime: string
  readonly blob: Blob
}

export interface HydratedDraftAttachmentBlob {
  readonly blob: Blob
  readonly contents_base64: string
}

const settled = <T>(request: IDBRequest<T>): Promise<T> =>
  new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error)
  })

const completed = (transaction: IDBTransaction): Promise<void> =>
  new Promise((resolve, reject) => {
    transaction.oncomplete = () => resolve()
    transaction.onerror = () => reject(transaction.error)
    transaction.onabort = () => reject(transaction.error)
  })

function base64ToBlob(base64: string, mime: string): Blob {
  const binary = atob(base64)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i)
  return new Blob([bytes], { type: mime || "application/octet-stream" })
}

async function blobToBase64(blob: Blob): Promise<string> {
  const buffer = await blob.arrayBuffer()
  const bytes = new Uint8Array(buffer)
  const chunkSize = 0x8000
  const chunks: string[] = []
  for (let offset = 0; offset < bytes.length; offset += chunkSize) {
    const slice = bytes.subarray(offset, offset + chunkSize)
    chunks.push(String.fromCharCode(...slice))
  }
  return btoa(chunks.join(""))
}

interface DatabaseSlot {
  opened: Promise<IDBDatabase> | null
}

const slots = new WeakMap<IDBFactory, DatabaseSlot>()

function openDraftDatabase(factory: IDBFactory, onClosed: () => void): Promise<IDBDatabase> {
  return new Promise<IDBDatabase>((resolve, reject) => {
    const request = factory.open(promptDraftDatabaseName, databaseVersion)
    request.onupgradeneeded = () => {
      const database = request.result
      if (!database.objectStoreNames.contains(attachmentsStore)) {
        database.createObjectStore(attachmentsStore, { keyPath: ["principal", "url"] })
      }
    }
    request.onblocked = () => {
      request.onsuccess = () => request.result.close()
      reject(new Error("another tab holds the draft attachments database open"))
    }
    request.onsuccess = () => {
      const database = request.result
      database.onversionchange = () => {
        database.close()
        onClosed()
      }
      resolve(database)
    }
    request.onerror = () => reject(request.error)
  })
}

async function runTransaction<T>(
  factory: IDBFactory | undefined,
  mode: IDBTransactionMode,
  work: (store: IDBObjectStore) => Promise<T> | T,
): Promise<T> {
  if (!factory) throw new Error("IndexedDB is not available in this browser")
  let slot = slots.get(factory)
  if (!slot) {
    slot = { opened: null }
    slots.set(factory, slot)
  }
  const database = await (slot.opened ??= openDraftDatabase(factory, () => { slot!.opened = null }).catch(error => {
    slot!.opened = null
    throw error
  }))
  const transaction = database.transaction(attachmentsStore, mode)
  const done = completed(transaction)
  const result = await work(transaction.objectStore(attachmentsStore))
  await done
  return result
}

export async function putDraftAttachmentBlobs(
  principal: string,
  items: readonly { readonly attachment: PromptAttachment; readonly blob?: Blob }[],
  factory: IDBFactory | undefined = globalThis.indexedDB,
): Promise<boolean> {
  if (items.length === 0) return true
  const rows: StoredDraftAttachmentRow[] = []
  for (const item of items) {
    const blob = item.blob ?? (item.attachment.contents_base64 != null ? base64ToBlob(item.attachment.contents_base64, item.attachment.mime) : null)
    if (!blob) continue
    rows.push({
      principal,
      url: item.attachment.url,
      filename: item.attachment.filename,
      mime: item.attachment.mime,
      blob,
    })
  }
  if (rows.length === 0) return true
  try {
    await runTransaction(factory, "readwrite", store => {
      for (const row of rows) store.put(row)
    })
    return true
  } catch {
    return false
  }
}

export async function readDraftAttachmentBlobs(
  principal: string,
  urls: readonly string[],
  factory: IDBFactory | undefined = globalThis.indexedDB,
): Promise<ReadonlyMap<string, HydratedDraftAttachmentBlob>> {
  const unique = [...new Set(urls)]
  if (unique.length === 0 || !factory) return new Map()
  const rows = await runTransaction(factory, "readonly", async store => {
    const found: StoredDraftAttachmentRow[] = []
    for (const url of unique) {
      const row = await settled(store.get([principal, url])) as StoredDraftAttachmentRow | undefined
      if (row && row.principal === principal && row.blob && typeof row.blob.arrayBuffer === "function") found.push(row)
    }
    return found
  })
  const result = new Map<string, HydratedDraftAttachmentBlob>()
  for (const row of rows) {
    result.set(row.url, { blob: row.blob, contents_base64: await blobToBase64(row.blob) })
  }
  return result
}

export async function deleteDraftAttachmentBlobs(
  principal: string,
  urls: readonly string[],
  factory: IDBFactory | undefined = globalThis.indexedDB,
): Promise<void> {
  const unique = [...new Set(urls)]
  if (unique.length === 0 || !factory) return
  await runTransaction(factory, "readwrite", store => {
    for (const url of unique) store.delete([principal, url])
  }).catch(() => {})
}

export async function pruneDraftAttachmentBlobs(
  principal: string,
  keepUrls: ReadonlySet<string>,
  factory: IDBFactory | undefined = globalThis.indexedDB,
): Promise<void> {
  if (!factory) return
  await runTransaction(factory, "readwrite", async store => {
    const keys = await settled(store.getAllKeys()) as [string, string][]
    for (const key of keys) {
      if (Array.isArray(key) && key[0] === principal && !keepUrls.has(key[1]!)) store.delete(key)
    }
  }).catch(() => {})
}
