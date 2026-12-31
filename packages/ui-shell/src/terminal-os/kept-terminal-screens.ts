// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/** Bounded, host-scoped in-memory screen byte cache so warm Terminal re-opens paint their last screen before the kernel stream attaches. */
export interface KeptTerminalScreen {
  readonly bytes: Uint8Array
  readonly offset: number
  readonly cols?: number
  readonly rows?: number
  readonly viewportY?: number
  readonly atBottom?: boolean
}

export interface KeptTerminalViewState {
  readonly cols?: number
  readonly rows?: number
  readonly viewportY?: number
  readonly atBottom?: boolean
}

/** Max retained raw output bytes for a single terminal. */
export const MAX_TERMINAL_SCREEN_BYTES = 64 * 1024
/** Bounded total memory across all kept terminal screens combined per host (in bytes). */
export const MAX_TOTAL_TERMINAL_SCREEN_BYTES = 512 * 1024

const MAX_ENTRIES = 16
const MAX_CLOSED_KEYS = 256

type Entry = {
  readonly kernelId: string
  readonly roomId: string | null
  readonly terminalId: string
  chunks: Uint8Array[]
  bytes: number
  offset: number
  overflowed: boolean
  cols?: number
  rows?: number
  viewportY?: number
  atBottom?: boolean
}

type HostStore = {
  readonly entries: Map<string, Entry>
  readonly closed: Set<string>
  totalBytes: number
}

const storesByHost = new WeakMap<object, HostStore>()
const activeStores = new Set<HostStore>()
let suspended = false

function parseKey(key: string): { readonly kernelId: string; readonly roomId: string | null; readonly terminalId: string } {
  const [kernelId = "", rawRoom = "", terminalId = ""] = key.split("\0")
  return { kernelId, roomId: rawRoom === "" ? null : rawRoom, terminalId }
}

function getOrCreateStore(host: object | undefined): HostStore | null {
  if (!host) return null
  let store = storesByHost.get(host)
  if (!store) {
    store = { entries: new Map(), closed: new Set(), totalBytes: 0 }
    storesByHost.set(host, store)
    activeStores.add(store)
  }
  return store
}

function deleteEntry(store: HostStore, key: string): void {
  const existing = store.entries.get(key)
  if (!existing) return
  store.entries.delete(key)
  store.totalBytes = Math.max(0, store.totalBytes - existing.bytes)
}

function markClosed(store: HostStore, key: string): void {
  store.closed.delete(key)
  store.closed.add(key)
  while (store.closed.size > MAX_CLOSED_KEYS) {
    const oldest = store.closed.values().next().value
    if (oldest !== undefined) store.closed.delete(oldest)
  }
}

function evictToBudget(store: HostStore, preserveKey?: string): void {
  while (store.entries.size > MAX_ENTRIES || store.totalBytes > MAX_TOTAL_TERMINAL_SCREEN_BYTES) {
    let victim: string | undefined
    for (const candidate of store.entries.keys()) {
      if (candidate !== preserveKey) { victim = candidate; break }
    }
    if (victim === undefined) break
    deleteEntry(store, victim)
  }
}

function touch(store: HostStore, key: string, entry: Entry): void {
  store.entries.delete(key)
  store.entries.set(key, entry)
  evictToBudget(store, key)
}

export const terminalScreenKey = (kernelId: string, roomId: string | null, terminalId: string): string =>
  `${kernelId}\0${roomId ?? ""}\0${terminalId}`

/** Binds kept terminal screens to one shell host lifetime; calling the returned cleanup (sign-out, unmount) clears them immediately. */
export function keepTerminalScreensOf(host: object | undefined): () => void {
  const store = getOrCreateStore(host)
  if (!store || !host) return () => {}
  return () => {
    store.entries.clear()
    store.closed.clear()
    store.totalBytes = 0
    activeStores.delete(store)
    if (storesByHost.get(host) === store) storesByHost.delete(host)
  }
}

/** Suspends kept terminal screens and clears all hosts immediately when the screen locks or blanks. */
export function setKeptTerminalScreensSuspended(next: boolean): void {
  suspended = next
  if (next) clearAllKeptTerminalScreens()
}

export const areKeptTerminalScreensSuspended = (): boolean => suspended

export function keptTerminalScreenBytes(host: object | undefined): number {
  return host ? (storesByHost.get(host)?.totalBytes ?? 0) : 0
}

export function recordKeptTerminalOutput(
  host: object | undefined,
  key: string,
  data: Uint8Array,
  nextOffset: number,
  reset: boolean,
): void {
  if (suspended) return
  const store = getOrCreateStore(host)
  if (!store || store.closed.has(key)) return
  if (reset) {
    deleteEntry(store, key)
    const { kernelId, roomId, terminalId } = parseKey(key)
    if (data.length > MAX_TERMINAL_SCREEN_BYTES) {
      touch(store, key, { kernelId, roomId, terminalId, chunks: [], bytes: 0, offset: nextOffset, overflowed: true })
      return
    }
    const chunks = data.length > 0 ? [data.slice()] : []
    store.totalBytes += data.length
    touch(store, key, { kernelId, roomId, terminalId, chunks, bytes: data.length, offset: nextOffset, overflowed: false })
    return
  }
  const existing = store.entries.get(key)
  if (!existing) return
  if (existing.overflowed || existing.bytes + data.length > MAX_TERMINAL_SCREEN_BYTES) {
    store.totalBytes = Math.max(0, store.totalBytes - existing.bytes)
    existing.chunks = []
    existing.bytes = 0
    existing.offset = nextOffset
    existing.overflowed = true
    touch(store, key, existing)
    return
  }
  if (data.length > 0) {
    existing.chunks.push(data.slice())
    existing.bytes += data.length
    store.totalBytes += data.length
  }
  existing.offset = nextOffset
  touch(store, key, existing)
}

export function recordKeptTerminalViewState(
  host: object | undefined,
  key: string,
  view: KeptTerminalViewState,
): void {
  if (suspended || !host) return
  const store = storesByHost.get(host)
  if (!store || store.closed.has(key)) return
  const existing = store.entries.get(key)
  if (!existing || existing.overflowed) return
  if (view.cols !== undefined && view.cols > 0) existing.cols = view.cols
  if (view.rows !== undefined && view.rows > 0) existing.rows = view.rows
  if (view.viewportY !== undefined && view.viewportY >= 0) existing.viewportY = view.viewportY
  if (view.atBottom !== undefined) existing.atBottom = view.atBottom
}

export function keptTerminalScreen(host: object | undefined, key: string): KeptTerminalScreen | null {
  if (suspended || !host) return null
  const store = storesByHost.get(host)
  if (!store || store.closed.has(key)) return null
  const entry = store.entries.get(key)
  if (!entry || entry.overflowed || entry.bytes === 0 || entry.offset <= 0) return null
  let bytes: Uint8Array
  if (entry.chunks.length === 1) {
    bytes = entry.chunks[0]!
  } else {
    const merged = new Uint8Array(entry.bytes)
    let at = 0
    for (const chunk of entry.chunks) {
      merged.set(chunk, at)
      at += chunk.length
    }
    entry.chunks = [merged]
    bytes = merged
  }
  return {
    bytes,
    offset: entry.offset,
    ...(entry.cols !== undefined ? { cols: entry.cols } : {}),
    ...(entry.rows !== undefined ? { rows: entry.rows } : {}),
    ...(entry.viewportY !== undefined ? { viewportY: entry.viewportY } : {}),
    ...(entry.atBottom !== undefined ? { atBottom: entry.atBottom } : {}),
  }
}

export function clearKeptTerminalScreen(host: object | undefined, key: string): void {
  const store = getOrCreateStore(host)
  if (!store) return
  deleteEntry(store, key)
  markClosed(store, key)
}

/** Evicts any kept terminal screen for `(kernelId, roomId)` whose terminal was closed (locally or from elsewhere). */
export function pruneKeptTerminalScreens(
  host: object | undefined,
  kernelId: string,
  roomId: string | null,
  openTerminalIds: ReadonlySet<string>,
): void {
  if (!host) return
  const store = storesByHost.get(host)
  if (!store) return
  for (const id of openTerminalIds) store.closed.delete(terminalScreenKey(kernelId, roomId, id))
  for (const [entryKey, entry] of [...store.entries.entries()]) {
    if (entry.kernelId === kernelId && entry.roomId === roomId && !openTerminalIds.has(entry.terminalId)) {
      deleteEntry(store, entryKey)
      markClosed(store, entryKey)
    }
  }
}

/** Evicts all kept terminal screens belonging to a closing Room. */
export function clearKeptTerminalScreensForRoom(host: object | undefined, kernelId: string, roomId: string): void {
  if (!host || !roomId) return
  const store = storesByHost.get(host)
  if (!store) return
  for (const [entryKey, entry] of [...store.entries.entries()]) {
    if (entry.kernelId === kernelId && entry.roomId === roomId) {
      deleteEntry(store, entryKey)
      markClosed(store, entryKey)
    }
  }
}

export function clearAllKeptTerminalScreens(): void {
  for (const store of activeStores) {
    store.entries.clear()
    store.closed.clear()
    store.totalBytes = 0
  }
}
