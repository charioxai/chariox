// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Browser IndexedDB storage and orchestration for prompt draft attachments that exceed the 2 MB localStorage cap
// or use Row 3036 pending-upload file handles (Row 3024, tracker#1970).
// Lazy-loaded only when a draft carries, restores, or removes an offloaded attachment so cold startup stays minimal.
import {
  isExternalDraftAttachment,
  isPendingUploadAttachment,
  readPromptDraft,
  savePromptDraft,
  withoutExternalDraftAttachments,
  type ClientStorage,
  type ClientStorageKey,
  type PromptAttachment,
  type PromptDraft,
} from "@chariox/terminal-domain"
import {
  draftAttachmentLimitBytes,
  storedDraftAttachmentUrls,
  storedDraftDestinations,
} from "@chariox/terminal-domain/dist/prompt/draft-blob-index.js"
import { notifyPromptDraftChanged } from "./data/prompt-draft-events.js"
import { reportUiError } from "./ui-error.js"

export const promptDraftDatabaseName = "chariox-prompt-drafts-v1"
const attachmentsStore = "attachments"
const databaseVersion = 1

export interface StoredDraftAttachmentRow {
  readonly principal: string
  readonly url: string
  readonly filename: string | null
  readonly mime: string
  readonly blob: Blob
  readonly savedAt?: number
}

/** An unused file may still belong to the unsent text of another tab, which this tab cannot see: the sweep leaves it a week. */
const sweepAfterMs = 7 * 24 * 60 * 60 * 1000

export interface HydratedDraftAttachmentBlob {
  readonly blob: Blob
  readonly filename: string | null
  readonly mime: string
  readonly contents_base64?: string
}

interface OwnerBlobState {
  principal: string
  readonly stored: Set<string>
  readonly source: Map<string, Blob>
  readonly writing: Set<string>
  readonly inFlight: Map<string, number>
  readonly hydrating: Map<string, Promise<PromptDraft>>
}

const ownerStates = new WeakMap<object, OwnerBlobState>()

function stateFor(owner: object, principal: string): OwnerBlobState {
  let state = ownerStates.get(owner)
  if (!state) {
    state = { principal, stored: new Set(), source: new Map(), writing: new Set(), inFlight: new Map(), hydrating: new Map() }
    ownerStates.set(owner, state)
  } else {
    state.principal = principal
  }
  return state
}

export function resetDraftBlobs(owner: object, principal: string): void {
  const state = ownerStates.get(owner)
  if (!state) return
  state.principal = principal
  state.stored.clear()
  state.source.clear()
  state.writing.clear()
  state.inFlight.clear()
  state.hydrating.clear()
}

export function retainInFlightBlobs(owner: object, principal: string, urls: readonly string[]): () => void {
  if (urls.length === 0) return () => {}
  const state = stateFor(owner, principal)
  const unique = [...new Set(urls)]
  for (const url of unique) state.inFlight.set(url, (state.inFlight.get(url) ?? 0) + 1)
  let released = false
  return () => {
    if (released) return
    released = true
    for (const url of unique) {
      const next = (state.inFlight.get(url) ?? 0) - 1
      if (next > 0) state.inFlight.set(url, next)
      else state.inFlight.delete(url)
    }
  }
}

export function recordSourceBlobs(
  owner: object,
  principal: string,
  attachments: readonly PromptAttachment[],
  files: readonly File[],
  uploadFiles: ReadonlyMap<string, File>,
): void {
  const state = stateFor(owner, principal)
  attachments.forEach((attachment, index) => {
    const file = uploadFiles.get(attachment.url) ?? files[index]
    if (file) state.source.set(attachment.url, file)
  })
}

export interface DraftBlobContext {
  readonly owner: object
  readonly storage: ClientStorage
  readonly principal: string
  readonly key: string
  readonly activeDraftId: string
  readonly drafts: Map<string, PromptDraft>
  readonly uploadFiles: Map<string, File>
  readonly restored: Map<string, Set<string>>
  readonly redraw: (update: (value: number) => number) => void
  readonly put: (key: string, draft: PromptDraft) => boolean | void
  readonly notify: (message: string) => void
}

const singleAttachmentBytes = (attachment: PromptAttachment) => Math.ceil((attachment.contents_base64?.length ?? 0) * 3 / 4)
const attachmentBytes = (draft: PromptDraft) => draft.attachments.reduce((sum, attachment) => sum + singleAttachmentBytes(attachment), 0)

/** Splits attachments that exceed the localStorage cap (or use pending-upload handles) into lightweight stubs plus offloaded payloads for IndexedDB. */
export function splitPromptDraftAttachments(
  draft: PromptDraft,
  limit = draftAttachmentLimitBytes,
): { readonly stored: PromptDraft; readonly offloaded: readonly PromptAttachment[] } {
  const hasPendingUpload = draft.attachments.some(isPendingUploadAttachment)
  if (!hasPendingUpload && attachmentBytes(draft) <= limit) return { stored: draft, offloaded: [] }
  const storedAttachments: PromptAttachment[] = []
  const offloaded: PromptAttachment[] = []
  let inlineBytes = 0
  for (const attachment of draft.attachments) {
    if (isPendingUploadAttachment(attachment)) {
      const stub: PromptAttachment = { url: attachment.url, mime: attachment.mime, filename: attachment.filename }
      storedAttachments.push(stub)
      offloaded.push(stub)
      continue
    }
    if (isExternalDraftAttachment(attachment)) {
      storedAttachments.push(attachment)
      continue
    }
    const size = singleAttachmentBytes(attachment)
    if (inlineBytes + size <= limit) {
      storedAttachments.push(attachment)
      inlineBytes += size
    } else {
      storedAttachments.push({ url: attachment.url, mime: attachment.mime, filename: attachment.filename })
      offloaded.push(attachment)
    }
  }
  return { stored: { ...draft, attachments: storedAttachments }, offloaded }
}

export const blobDraftsIndexKey = (principal: string): ClientStorageKey<readonly string[]> => ({
  name: `chariox.os.v1.prompt-blob-drafts:${encodeURIComponent(principal)}`,
  parse(stored) {
    try {
      const value = JSON.parse(stored) as { principal?: unknown; ids?: unknown }
      return value.principal === principal && Array.isArray(value.ids) && value.ids.every(entry => typeof entry === "string") ? value.ids : undefined
    } catch { return undefined }
  },
  serialize: ids => JSON.stringify({ principal, ids }),
})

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

function toUploadFile(blob: Blob, filename: string | null, mime: string): File {
  const name = filename?.trim() || "attachment"
  const type = blob.type || mime || "application/octet-stream"
  if (typeof File === "function" && blob instanceof File && blob.name === name) return blob
  return new File([blob], name, { type })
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
      savedAt: Date.now(),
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
    // Row 3036 pending-upload handles (> 4 MB) stay as raw Blobs/Files so chunked upload never base64-encodes them in memory.
    if (isPendingUploadAttachment({ url: row.url })) {
      result.set(row.url, { blob: row.blob, filename: row.filename, mime: row.mime })
    } else {
      result.set(row.url, { blob: row.blob, filename: row.filename, mime: row.mime, contents_base64: await blobToBase64(row.blob) })
    }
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
      if (!Array.isArray(key) || key[0] !== principal || keepUrls.has(key[1]!)) continue
      const row = await settled(store.get(key)) as StoredDraftAttachmentRow | undefined
      if (!row?.savedAt || Date.now() - row.savedAt > sweepAfterMs) store.delete(key)
    }
  }).catch(() => {})
}

export function rememberBlobDraft(storage: ClientStorage, principal: string, draftId: string): void {
  const key = blobDraftsIndexKey(principal)
  const ids = storage.read(key) ?? []
  if (!ids.includes(draftId)) storage.write(key, [...ids, draftId])
}

export function forgetBlobDraftIfUnused(storage: ClientStorage, principal: string, draftId: string): void {
  const key = blobDraftsIndexKey(principal)
  const ids = storage.read(key) ?? []
  if (!ids.includes(draftId)) return
  if (storedDraftAttachmentUrls(storage, principal, draftId).length > 0) return
  storage.write(key, ids.filter(candidate => candidate !== draftId))
}

function referencedAttachmentUrls(ctx: DraftBlobContext): Set<string> {
  const state = stateFor(ctx.owner, ctx.principal)
  const { storage, principal, drafts, activeDraftId } = ctx
  const referenced = new Set<string>(state.writing)
  for (const url of state.inFlight.keys()) referenced.add(url)
  for (const held of drafts.values()) {
    for (const attachment of held.attachments) referenced.add(attachment.url)
  }
  const indexedIds = new Set<string>([
    ...(storage.read(blobDraftsIndexKey(principal)) ?? []),
    ...storedDraftDestinations(storage, principal),
    activeDraftId,
  ])
  for (const draftId of indexedIds) {
    for (const url of storedDraftAttachmentUrls(storage, principal, draftId)) referenced.add(url)
  }
  return referenced
}

export function deleteUnusedDraftBlobs(ctx: DraftBlobContext, candidateUrls: readonly string[]): void {
  if (candidateUrls.length === 0) return
  const state = stateFor(ctx.owner, ctx.principal)
  const referenced = referencedAttachmentUrls(ctx)
  const unused = [...new Set(candidateUrls)].filter(url => !referenced.has(url))
  if (unused.length === 0) return
  for (const url of unused) {
    state.stored.delete(url)
    state.source.delete(url)
    ctx.uploadFiles.delete(url)
  }
  const key = blobDraftsIndexKey(ctx.principal)
  const blobIds = ctx.storage.read(key) ?? []
  if (blobIds.length > 0) {
    const stillIndexed = blobIds.filter(draftId => storedDraftAttachmentUrls(ctx.storage, ctx.principal, draftId).length > 0)
    if (stillIndexed.length !== blobIds.length) ctx.storage.write(key, stillIndexed)
  }
  void deleteDraftAttachmentBlobs(ctx.principal, unused).catch(() => {})
}

export function pruneOrphanDraftBlobs(ctx: DraftBlobContext): void {
  const indexed = ctx.storage.read(blobDraftsIndexKey(ctx.principal)) ?? []
  if (indexed.length === 0) return
  void pruneDraftAttachmentBlobs(ctx.principal, referencedAttachmentUrls(ctx)).catch(() => {})
}

function hasWritableLocalBytes(ctx: DraftBlobContext, state: OwnerBlobState, attachment: PromptAttachment): boolean {
  return attachment.contents_base64 != null || ctx.uploadFiles.has(attachment.url) || state.source.has(attachment.url)
}

export async function ensureDraftBlobsStored(
  ctx: DraftBlobContext,
  attachments: readonly PromptAttachment[],
): Promise<boolean> {
  const state = stateFor(ctx.owner, ctx.principal)
  const missing = attachments.filter(attachment => !state.stored.has(attachment.url) && hasWritableLocalBytes(ctx, state, attachment))
  if (missing.length === 0) return true
  const scopedPrincipal = ctx.principal
  for (const attachment of missing) state.writing.add(attachment.url)
  try {
    const saved = await putDraftAttachmentBlobs(
      scopedPrincipal,
      missing.map(attachment => {
        const blob = ctx.uploadFiles.get(attachment.url) ?? state.source.get(attachment.url)
        return blob ? { attachment, blob } : { attachment }
      }),
    )
    if (saved && state.principal === scopedPrincipal) {
      for (const attachment of missing) state.stored.add(attachment.url)
    }
    return saved
  } catch {
    return false
  } finally {
    for (const attachment of missing) state.writing.delete(attachment.url)
  }
}

export async function storeDraftAttachments(ctx: DraftBlobContext, draft: PromptDraft): Promise<boolean> {
  const { offloaded } = splitPromptDraftAttachments(draft)
  return offloaded.length === 0 ? true : ensureDraftBlobsStored(ctx, offloaded)
}

export async function commitAttachedBlobs(
  ctx: DraftBlobContext,
  attachments: readonly PromptAttachment[],
  files: readonly File[],
  preparedUploadFiles: ReadonlyMap<string, File>,
  combined: PromptDraft,
  latestKey: () => string,
  shouldCommit?: () => boolean,
): Promise<boolean> {
  recordSourceBlobs(ctx.owner, ctx.principal, attachments, files, preparedUploadFiles)
  await storeDraftAttachments(ctx, combined)
  if (shouldCommit && !shouldCommit()) {
    deleteUnusedDraftBlobs(ctx, attachments.map(attachment => attachment.url))
    return false
  }
  const latestDest = latestKey()
  const latestDraft = ctx.drafts.get(latestDest) ?? readPromptDraft(ctx.storage, ctx.principal, latestDest)
  ctx.put(latestDest, { ...latestDraft, attachments: [...latestDraft.attachments, ...attachments] })
  return true
}

export function persistDraftWithBlobs(
  ctx: DraftBlobContext,
  draft: PromptDraft,
  previousAttachments?: readonly PromptAttachment[],
  attemptedUrls?: ReadonlySet<string>,
): boolean {
  const state = stateFor(ctx.owner, ctx.principal)
  const { storage, principal, key } = ctx
  const { stored, offloaded } = splitPromptDraftAttachments(draft)
  const removedUrls = (previousAttachments ?? [])
    .map(attachment => attachment.url)
    .filter(url => !draft.attachments.some(attachment => attachment.url === url))
  const toWrite = offloaded.filter(attachment =>
    !state.stored.has(attachment.url)
    && !attemptedUrls?.has(attachment.url)
    && hasWritableLocalBytes(ctx, state, attachment),
  )
  if (toWrite.length === 0) {
    const result = savePromptDraft(storage, principal, key, stored, [...ctx.restored.get(key) ?? []])
    if (result.saved) {
      if (stored.attachments.some(isExternalDraftAttachment)) rememberBlobDraft(storage, principal, key)
      else forgetBlobDraftIfUnused(storage, principal, key)
      ctx.restored.delete(key)
      notifyPromptDraftChanged(principal, key, draft)
      if (removedUrls.length > 0) deleteUnusedDraftBlobs(ctx, removedUrls)
    } else {
      reportUiError("prompt-bar.draft-save", result.reason)
    }
    return result.saved
  }
  const nextAttempted = new Set(attemptedUrls)
  for (const attachment of toWrite) nextAttempted.add(attachment.url)
  const scopedPrincipal = principal
  void ensureDraftBlobsStored(ctx, toWrite).then(savedToIdb => {
    if (state.principal !== scopedPrincipal) return
    const latestDraft = ctx.drafts.get(key) ?? draft
    if (savedToIdb) {
      persistDraftWithBlobs(ctx, latestDraft, previousAttachments, nextAttempted)
      return
    }
    const fallback = savePromptDraft(storage, scopedPrincipal, key, withoutExternalDraftAttachments(latestDraft), [...ctx.restored.get(key) ?? []])
    if (fallback.saved) {
      ctx.restored.delete(key)
      notifyPromptDraftChanged(scopedPrincipal, key, latestDraft)
    } else {
      reportUiError("prompt-bar.draft-save", fallback.reason)
    }
  }).catch(() => {})
  return true
}

function needsAttachmentHydration(attachment: PromptAttachment, uploadFiles: ReadonlyMap<string, File>): boolean {
  if (!isExternalDraftAttachment(attachment)) return false
  return !isPendingUploadAttachment(attachment) || !uploadFiles.has(attachment.url)
}

export function hydrateDraftBlobs(ctx: DraftBlobContext): Promise<PromptDraft> {
  const state = stateFor(ctx.owner, ctx.principal)
  const { storage, principal, key, drafts, uploadFiles } = ctx
  const currentDraft = drafts.get(key) ?? readPromptDraft(storage, principal, key)
  const stubUrls = currentDraft.attachments
    .filter(attachment => needsAttachmentHydration(attachment, uploadFiles))
    .map(attachment => attachment.url)
  if (stubUrls.length === 0) return Promise.resolve(currentDraft)
  const existing = state.hydrating.get(key)
  if (existing) return existing
  const scopedPrincipal = principal
  for (const url of stubUrls) state.stored.add(url)
  const stubUrlSet = new Set(stubUrls)
  const promise = readDraftAttachmentBlobs(scopedPrincipal, stubUrls)
    .then(loaded => {
      if (state.principal !== scopedPrincipal) return currentDraft
      const latestDraft = drafts.get(key) ?? readPromptDraft(storage, scopedPrincipal, key)
      let changed = false
      let droppedMissing = false
      const nextAttachments: PromptAttachment[] = []
      for (const attachment of latestDraft.attachments) {
        if (needsAttachmentHydration(attachment, uploadFiles) && stubUrlSet.has(attachment.url)) {
          const found = loaded.get(attachment.url)
          if (found) {
            if (isPendingUploadAttachment(attachment)) {
              const file = toUploadFile(found.blob, found.filename ?? attachment.filename, attachment.mime)
              uploadFiles.set(attachment.url, file)
              state.source.set(attachment.url, file)
              nextAttachments.push(attachment)
              changed = true
            } else if (found.contents_base64 !== undefined) {
              state.source.set(attachment.url, found.blob)
              nextAttachments.push({ ...attachment, contents_base64: found.contents_base64 })
              changed = true
            } else {
              state.stored.delete(attachment.url)
              droppedMissing = true
              changed = true
            }
          } else {
            state.stored.delete(attachment.url)
            droppedMissing = true
            changed = true
          }
        } else {
          nextAttachments.push(attachment)
        }
      }
      if (!changed) return latestDraft
      const hydrated: PromptDraft = { ...latestDraft, attachments: nextAttachments }
      drafts.set(key, hydrated)
      if (droppedMissing) persistDraftWithBlobs(ctx, hydrated)
      ctx.redraw(value => value + 1)
      return hydrated
    })
    .catch(error => {
      reportUiError("prompt-bar.draft-blob-read", error)
      return drafts.get(key) ?? currentDraft
    })
    .finally(() => {
      if (state.hydrating.get(key) === promise) state.hydrating.delete(key)
    })
  state.hydrating.set(key, promise)
  return promise
}

export function reconcileConcurrentDraft(ctx: DraftBlobContext, sentAttachments: readonly PromptAttachment[]): void {
  const kept = ctx.drafts.get(ctx.key)
  if (!kept) return
  const sentUrls = new Set(sentAttachments.map(attachment => attachment.url))
  const remaining = { ...kept, attachments: kept.attachments.filter(attachment => !sentUrls.has(attachment.url)) }
  if (remaining.attachments.length !== kept.attachments.length) {
    ctx.put(ctx.key, remaining)
  } else if (remaining.text || remaining.attachments.length > 0) {
    ctx.drafts.set(ctx.key, remaining)
    persistDraftWithBlobs(ctx, remaining)
  }
}

export async function prepareAndStoreSend(
  ctx: DraftBlobContext,
  sent: PromptDraft,
  preserveDraft: boolean,
): Promise<{
  readonly readySent: PromptDraft
  readonly draftToHold: PromptDraft
  readonly storedInIdb: boolean
  readonly releaseInFlight: () => void
} | null> {
  const state = stateFor(ctx.owner, ctx.principal)
  let readySent = sent
  if (readySent.attachments.some(attachment => needsAttachmentHydration(attachment, ctx.uploadFiles))) {
    const hydratedDraft = await hydrateDraftBlobs(ctx)
    const byUrl = new Map(hydratedDraft.attachments.map(attachment => [attachment.url, attachment]))
    const stillMissing = readySent.attachments
      .filter(attachment => {
        if (!needsAttachmentHydration(attachment, ctx.uploadFiles)) return false
        if (isPendingUploadAttachment(attachment)) return !ctx.uploadFiles.has(attachment.url)
        return !byUrl.get(attachment.url)?.contents_base64
      })
      .map(attachment => attachment.url)
    const directLoaded = stillMissing.length > 0
      ? await readDraftAttachmentBlobs(ctx.principal, stillMissing).catch(() => new Map<string, HydratedDraftAttachmentBlob>())
      : new Map<string, HydratedDraftAttachmentBlob>()
    readySent = {
      ...readySent,
      attachments: readySent.attachments.map(attachment => {
        if (!needsAttachmentHydration(attachment, ctx.uploadFiles)) return attachment
        if (isPendingUploadAttachment(attachment)) {
          if (!ctx.uploadFiles.has(attachment.url)) {
            const fromDb = directLoaded.get(attachment.url)
            if (fromDb) {
              const file = toUploadFile(fromDb.blob, fromDb.filename ?? attachment.filename, attachment.mime)
              ctx.uploadFiles.set(attachment.url, file)
              state.source.set(attachment.url, file)
            }
          }
          return attachment
        }
        const fromDraft = byUrl.get(attachment.url)
        if (fromDraft && !isExternalDraftAttachment(fromDraft)) return fromDraft
        const fromDb = directLoaded.get(attachment.url)
        return fromDb?.contents_base64 !== undefined ? { ...attachment, contents_base64: fromDb.contents_base64 } : attachment
      }),
    }
    const missingUrls = new Set(
      readySent.attachments
        .filter(attachment => needsAttachmentHydration(attachment, ctx.uploadFiles))
        .map(attachment => attachment.url),
    )
    if (missingUrls.size > 0) {
      if (!preserveDraft) {
        const latestDraft = ctx.drafts.get(ctx.key) ?? readPromptDraft(ctx.storage, ctx.principal, ctx.key)
        if (latestDraft.attachments.some(attachment => missingUrls.has(attachment.url))) {
          ctx.put(ctx.key, { ...latestDraft, attachments: latestDraft.attachments.filter(attachment => !missingUrls.has(attachment.url)) })
        }
      }
      reportUiError("prompt-bar.draft-blob-missing", "Attached file is no longer in browser storage.")
      ctx.notify("An attached file is no longer in browser storage. Attach it again.")
      return null
    }
  }
  const { stored, offloaded } = splitPromptDraftAttachments(readySent)
  const storedInIdb = offloaded.length === 0 ? true : await ensureDraftBlobsStored(ctx, offloaded)
  if (storedInIdb && stored.attachments.some(isExternalDraftAttachment)) rememberBlobDraft(ctx.storage, ctx.principal, ctx.key)
  const releaseInFlight = retainInFlightBlobs(ctx.owner, ctx.principal, readySent.attachments.map(attachment => attachment.url))
  return {
    readySent,
    draftToHold: storedInIdb ? stored : withoutExternalDraftAttachments(readySent),
    storedInIdb,
    releaseInFlight,
  }
}
