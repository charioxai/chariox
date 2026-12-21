// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A small IndexedDB for tests: object stores keyed by a key path (one name or a list), a `principal` index, cursors, all keys, and transactions
// that apply their requests in order and complete after them. Opening at a higher version than the database has upgrades it as a browser
// does: every open connection hears `versionchange`, and while one stays open the request is `blocked` and waits until they all close.

type Row = Record<string, unknown>

export function fakeIndexedDb() {
  const stores = new Map<string, { readonly keyPath: string | readonly string[]; readonly rows: Map<string, Row> }>()
  const keyOf = (keyPath: string | readonly string[], row: Row) => JSON.stringify(typeof keyPath === "string" ? row[keyPath] : keyPath.map(name => row[name]))
  const request = <T>(run: () => T) => {
    const r: { result?: T; error?: unknown; onsuccess?: () => void; onerror?: () => void } = {}
    queueMicrotask(() => { try { r.result = run() } catch (error) { r.error = error; r.onerror?.(); return } r.onsuccess?.() })
    return r
  }
  const objectStore = (name: string) => {
    const store = stores.get(name)
    if (!store) throw new Error(`no object store ${name}`)
    const { keyPath, rows } = store
    return {
      put: (row: Row) => request(() => { rows.set(keyOf(keyPath, row), structuredClone(row)); return undefined }),
      delete: (key: unknown) => request(() => { rows.delete(JSON.stringify(key)); return undefined }),
      get: (key: unknown) => request(() => structuredClone(rows.get(JSON.stringify(key)))),
      getAllKeys: () => request(() => [...rows.keys()].map(key => JSON.parse(key) as unknown)),
      index: () => ({ getAll: (principal: string) => request(() => [...rows.values()].filter(row => row.principal === principal).map(row => structuredClone(row))) }),
      openCursor: () => {
        const keys = [...rows.keys()]
        let at = -1
        const cursor: { result: unknown; onsuccess?: () => void; onerror?: () => void } = { result: null }
        const advance = () => {
          at++
          while (at < keys.length && !rows.has(keys[at]!)) at++
          const key = keys[at]
          cursor.result = key === undefined ? null : { value: structuredClone(rows.get(key)), delete: () => { rows.delete(key) }, continue: () => queueMicrotask(() => { advance(); cursor.onsuccess?.() }) }
        }
        queueMicrotask(() => { advance(); cursor.onsuccess?.() })
        return cursor
      },
    }
  }
  const database = {
    objectStoreNames: { contains: (name: string) => stores.has(name) },
    createObjectStore: (name: string, options: { keyPath: string | readonly string[] }) => { stores.set(name, { keyPath: options.keyPath, rows: new Map() }); return { createIndex: () => {} } },
    transaction: () => {
      const transaction: { oncomplete?: () => void; onerror?: () => void; onabort?: () => void; objectStore: typeof objectStore } = { objectStore }
      // Requests queue as microtasks; the transaction completes after them.
      setTimeout(() => transaction.oncomplete?.(), 5)
      return transaction
    },
  }
  type Connection = typeof database & { onversionchange: (() => void) | null; close(): void }
  let version = 0
  const connections = new Set<Connection>()
  const waiting: (() => void)[] = []
  const connect = (): Connection => {
    const connection: Connection = { ...database, onversionchange: null, close: () => {
      connections.delete(connection)
      if (connections.size === 0) for (const upgrade of waiting.splice(0)) upgrade()
    } }
    connections.add(connection)
    return connection
  }
  const factory = {
    open: (_name: string, requested?: number) => {
      const r: { result: unknown; error: unknown; onupgradeneeded?: () => void; onsuccess?: () => void; onerror?: () => void; onblocked?: () => void } = { result: undefined, error: undefined }
      queueMicrotask(() => {
        const wanted = requested ?? Math.max(version, 1)
        if (wanted < version) { r.error = new Error(`VersionError: the database is at version ${version}`); r.onerror?.(); return }
        const finish = () => {
          const upgrade = wanted > version
          version = wanted
          r.result = connect()
          if (upgrade) r.onupgradeneeded?.()
          r.onsuccess?.()
        }
        if (wanted === version) { finish(); return }
        for (const connection of [...connections]) connection.onversionchange?.()
        if (connections.size === 0) { finish(); return }
        r.onblocked?.()
        waiting.push(finish)
      })
      return r
    },
  }
  return { factory: factory as unknown as IDBFactory, rows: (name = "records") => stores.get(name)?.rows ?? new Map<string, Row>(), version: () => version, openConnections: () => connections.size }
}

export class FakeChannel {
  static all = new Set<FakeChannel>()
  private listeners = new Set<(event: MessageEvent) => void>()
  constructor(readonly name = "") { FakeChannel.all.add(this) }
  postMessage(data: unknown) { for (const other of FakeChannel.all) if (other !== this && other.name === this.name) for (const listener of other.listeners) listener({ data } as MessageEvent) }
  addEventListener(_type: string, listener: (event: MessageEvent) => void) { this.listeners.add(listener) }
  removeEventListener(_type: string, listener: (event: MessageEvent) => void) { this.listeners.delete(listener) }
}
