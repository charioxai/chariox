// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { clearBrowserCatalogCache } from "@chariox/ui-web-platform/browser-catalog-cache"
import { clearAllBrowserPictures } from "../kernel-browser/last-picture.js"
import { clearAllKeptTerminalScreens } from "../terminal-os/kept-terminal-screens.js"
// private view data, separate from runtime authority.
import { pageRuntimeState } from "@chariox/kernel-transport/page-runtime-state"
import type { SessionHistoryOutlineAgent } from "@chariox/kernel-transport/kernel-requests"

type TerminalViewScope = {
  origin: string; userId: string; accountId: string; realmId: string
  kernelId: string; sessionId: string; agentId: string
}
export type TerminalViewPreview = {
  scope: TerminalViewScope; authBinding: string; protocol: number; savedAt: number
  sequence: number; html: string; className: string; label: string
  visibleAgents: string[]; rect: { x: number; y: number; width: number; height: number }
  scrollTop: number; background: string
}
export type TerminalViewSnapshot = {
  preview: TerminalViewPreview
  outline: SessionHistoryOutlineAgent
  expandedEntries: string[]
  expandedTurns: string[]
}
const databaseName = "chariox-terminal-views-v1"
const state = pageRuntimeState("terminal-view-cache", () => ({ epoch: 0 }))
const maxBytes = 16 * 1024 * 1024
const maxRecordBytes = 2 * 1024 * 1024
export const terminalViewOwnerStorageKey = "chariox.terminal-view-owner-v1"
export const terminalViewCacheInvalidatedEvent = "chariox:terminal-view-cache-invalidated"
const pagePreviewKey = "chariox.terminal-view-preview-v1"
const maxPagePreviewBytes = 128 * 1024
const storageEpochKey = "chariox.terminal-view-cache-epoch"
export const terminalViewStorageEpoch = () => { try { return window.localStorage.getItem(storageEpochKey) ?? "" } catch { return "" } }
export const terminalViewCacheEpoch = () => `${state.epoch}:${terminalViewStorageEpoch()}`
const ownerKey = (s: TerminalViewScope) => JSON.stringify([s.origin, s.userId, s.accountId, s.realmId])
const sessionKey = (s: Omit<TerminalViewScope, "agentId">) => JSON.stringify([s.origin, s.userId, s.accountId, s.realmId, s.kernelId, s.sessionId])
const recordKey = (s: TerminalViewScope) => JSON.stringify([sessionKey(s), s.agentId])
const sameSessionScope = (a: Omit<TerminalViewScope, "agentId">, b: Omit<TerminalViewScope, "agentId">) =>
  a.origin === b.origin && a.userId === b.userId && a.accountId === b.accountId
  && a.realmId === b.realmId && a.kernelId === b.kernelId && a.sessionId === b.sessionId
const sameRecordScope = (a: TerminalViewScope, b: TerminalViewScope) => a.agentId === b.agentId && sameSessionScope(a, b)
type Metadata = { key: string; owner: string; bytes: number; savedAt: number }

export async function clearTerminalViewCache(): Promise<void> {
  state.epoch++
  clearBrowserCatalogCache()
  clearAllBrowserPictures()
  clearAllKeptTerminalScreens()
  // OS previews and launch catalogs share the same sign-out fence, including other tabs.
  for (const name of ["localStorage", "sessionStorage"] as const) {
    try {
      const storage = window[name]
      for (const key of Object.keys(storage)) if (key.startsWith("chariox.os.room-views.v1.") || key.startsWith("chariox.os.painted-view.v1")) storage.removeItem(key)
    } catch { /* web storage may be blocked or unavailable */ }
  }
  try { window.localStorage.setItem(storageEpochKey, `${Date.now()}-${Math.random()}`) } catch { /* web storage may be blocked or full */ }
  try { window.sessionStorage.removeItem(terminalViewOwnerStorageKey); window.sessionStorage.removeItem(pagePreviewKey) } catch { /* session storage may be blocked */ }
  try { window.dispatchEvent(new window.Event(terminalViewCacheInvalidatedEvent)) } catch { /* non-browser hosts may lack Window Event dispatch */ }
  if (!globalThis.indexedDB) return
  // A privacy clear is never abandoned for slow storage: wait longer, then delete the database outright.
  await transaction("readwrite", stores => {
    for (const store of Object.values(stores)) store.clear()
    return () => undefined
  }, 10_000).catch(deleteDatabase)
}
const deleteDatabase = () => new Promise<void>(resolve => {
  try { const request = indexedDB.deleteDatabase(databaseName); request.onsuccess = request.onerror = request.onblocked = () => resolve() } catch { resolve() }
})

export async function writeTerminalViewSnapshot(snapshot: TerminalViewSnapshot): Promise<void> {
  if (!globalThis.indexedDB) return
  const preview = snapshot.preview
  if (!validPreview(preview) || snapshot.outline.agent_id !== preview.scope.agentId) return
  const bytes = new TextEncoder().encode(JSON.stringify(snapshot)).byteLength
  if (bytes > maxRecordBytes) return
  const epoch = terminalViewCacheEpoch(), key = recordKey(preview.scope), owner = ownerKey(preview.scope)
  const written = await transaction("readwrite", stores => {
    let accepted = false
    const request = stores.records.getAll()
    request.onsuccess = () => {
      if (epoch !== terminalViewCacheEpoch()) return
      const remove = (key: IDBValidKey) => { for (const store of Object.values(stores)) store.delete(key) }
      const existing = request.result as Metadata[]
      if (existing.some(row => row.key === key && row.savedAt > preview.savedAt)) return
      for (const row of existing) if (row.owner !== owner) remove(row.key)
      const rows = existing.filter(row => row.owner === owner && row.key !== key).sort((a, b) => a.savedAt - b.savedAt)
      let total = bytes + rows.reduce((sum, row) => sum + row.bytes, 0)
      while (rows.length >= 32 || total > maxBytes) {
        const oldest = rows.shift()
        if (!oldest) break
        total -= oldest.bytes; remove(oldest.key)
      }
      stores.records.put({ key, owner, bytes, savedAt: preview.savedAt }, key)
      stores.previews.put({ ...preview, sessionKey: sessionKey(preview.scope) }, key)
      stores.history.put(snapshot, key)
      accepted = true
    }
    return () => accepted
  }).catch(() => false)
  if (written && epoch === terminalViewCacheEpoch()) savePagePreview(preview)
}

export async function readTerminalViewPreviews(
  scope: Omit<TerminalViewScope, "agentId">, authBinding: string,
): Promise<TerminalViewPreview[]> {
  if (!globalThis.indexedDB) return []
  const epoch = terminalViewCacheEpoch()
  return readRequest("previews", store => store.index("session").getAll(sessionKey(scope)))
    .then((rows: TerminalViewPreview[]) => epoch !== terminalViewCacheEpoch() ? [] : rows
      .filter(preview => validPreview(preview) && preview.authBinding === authBinding
        && sameSessionScope(preview.scope, scope)))
    .catch(() => [])
}

export async function readTerminalViewSnapshot(scope: TerminalViewScope, authBinding: string): Promise<TerminalViewSnapshot | null> {
  if (!globalThis.indexedDB) return null
  const epoch = terminalViewCacheEpoch()
  return readRequest("history", store => store.get(recordKey(scope)))
    .then((value: TerminalViewSnapshot | undefined) =>
      epoch === terminalViewCacheEpoch() && value && validPreview(value.preview)
        && sameRecordScope(value.preview.scope, scope) && value.preview.authBinding === authBinding
        && value.outline?.agent_id === scope.agentId ? value : null)
    .catch(() => null)
}

export async function readTerminalViewFirstPaintPreviews(scope: Omit<TerminalViewScope, "agentId">, authBinding: string): Promise<TerminalViewPreview[]> {
  return readPagePreviews(scope, authBinding) ?? readTerminalViewPreviews(scope, authBinding)
}

// the last small view in this tab is available during
// document parsing. IndexedDB remains the bounded persistent history cache and
// fallback; its IPC callbacks need not delay a warm reload's first frame.
function readPagePreviews(scope: Omit<TerminalViewScope, "agentId">, authBinding: string): TerminalViewPreview[] | null {
  try {
    const text = window.sessionStorage.getItem(pagePreviewKey)
    if (!text || text.length > maxPagePreviewBytes) return null
    const value = JSON.parse(text)
    if (value.epoch !== terminalViewStorageEpoch() || !Array.isArray(value.previews) || !value.previews.length || value.previews.length > 6) return null
    return value.previews.every((row: TerminalViewPreview) => validPreview(row) && row.authBinding === authBinding
      && sameSessionScope(row.scope, scope)) ? value.previews : null
  } catch { return null }
}

function savePagePreview(preview: TerminalViewPreview): void {
  try {
    const previous = readPagePreviews(preview.scope, preview.authBinding) ?? []
    const visible = new Set(preview.visibleAgents)
    const rows = new Map(previous.filter(row => visible.has(row.scope.agentId)).map(row => [row.scope.agentId, row]))
    if ((rows.get(preview.scope.agentId)?.savedAt ?? -Infinity) <= preview.savedAt) rows.set(preview.scope.agentId, preview)
    const text = JSON.stringify({ epoch: terminalViewStorageEpoch(), previews: [...rows.values()] })
    if (new TextEncoder().encode(text).byteLength <= maxPagePreviewBytes) window.sessionStorage.setItem(pagePreviewKey, text)
    else window.sessionStorage.removeItem(pagePreviewKey)
  } catch {
    // Storage may be disabled or full. Discard an older view and use IndexedDB.
    try { window.sessionStorage.removeItem(pagePreviewKey) } catch { /* session storage may be blocked */ }
  }
}

function validPreview(value: TerminalViewPreview): boolean {
  const s = value?.scope, r = value?.rect
  return Boolean(s && [s.origin, s.userId, s.accountId, s.realmId, s.kernelId, s.sessionId, s.agentId]
    .every(id => typeof id === "string" && id.length > 0 && id.length <= 1024)
    && typeof value.html === "string" && value.html.length <= 512 * 1024
    && typeof value.authBinding === "string" && /^[a-f0-9]{64}$/.test(value.authBinding)
    && Number.isSafeInteger(value.sequence) && value.sequence >= 0
    && Number.isSafeInteger(value.protocol) && value.protocol > 0
    && Number.isFinite(value.savedAt) && Array.isArray(value.visibleAgents) && value.visibleAgents.length <= 6
    && value.visibleAgents.every(id => typeof id === "string" && id.length <= 1024)
    && typeof value.className === "string" && value.className.length <= 1024
    && typeof value.label === "string" && value.label.length <= 4096
    && typeof value.background === "string" && value.background.length <= 128
    && Number.isFinite(value.scrollTop) && value.scrollTop >= 0
    && r && [r.x, r.y, r.width, r.height].every(n => Number.isFinite(n) && n >= -1 && n <= 2)
    && r.width > 0 && r.height > 0)
}

type Stores = Record<"records" | "previews" | "history", IDBObjectStore>
function transaction<T>(mode: IDBTransactionMode, work: (stores: Stores) => () => T, timeoutMs = 500): Promise<T> {
  return databaseOperation((database, finish) => {
    const tx = database.transaction(["records", "previews", "history"], mode)
    const read = work({ records: tx.objectStore("records"), previews: tx.objectStore("previews"), history: tx.objectStore("history") })
    tx.oncomplete = () => finish(undefined, read())
    tx.onerror = tx.onabort = () => finish(tx.error ?? new Error("terminal view cache aborted"))
  }, timeoutMs)
}

// a readonly request already owns its consistent result.
// First paint need not wait for unrelated stores or transaction completion.
// Writes above still resolve only after their transaction commits.
function readRequest<T>(store: keyof Stores, request: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  return databaseOperation((database, finish) => {
    const tx = database.transaction(store, "readonly")
    const read = request(tx.objectStore(store))
    read.onsuccess = () => finish(undefined, read.result)
    read.onerror = tx.onabort = () => finish(read.error ?? tx.error ?? new Error("terminal view cache read aborted"))
  })
}

function databaseOperation<T>(work: (database: IDBDatabase, finish: (error?: unknown, value?: T) => void) => void, timeoutMs = 500): Promise<T> {
  return new Promise((resolve, reject) => {
    let database: IDBDatabase | undefined, done = false
    const finish = (error?: unknown, value?: T) => {
      if (done) return; done = true; clearTimeout(timer); database?.close()
      error ? reject(error) : resolve(value as T)
    }
    const timer = setTimeout(() => finish(new Error("terminal view cache timeout")), timeoutMs)
    const open = indexedDB.open(databaseName, 1)
    open.onupgradeneeded = () => {
      open.result.createObjectStore("records")
      open.result.createObjectStore("previews").createIndex("session", "sessionKey")
      open.result.createObjectStore("history")
    }
    open.onerror = () => finish(open.error)
    open.onsuccess = () => {
      if (done) { open.result.close(); return }
      database = open.result
      try { work(database, finish) } catch (error) { finish(error) }
    }
  })
}
