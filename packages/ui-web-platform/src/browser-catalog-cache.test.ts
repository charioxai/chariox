// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { clearBrowserCatalogCache, fenceBrowserCatalogStorage } from "./browser-catalog-cache.js"

test("sign-out clears remembered catalogs and agent settings without deleting other preferences", () => {
  const before = Object.getOwnPropertyDescriptor(globalThis, "window")
  const storage: Record<string, unknown> = { "chariox.os.v1.new-room.person": "catalog", "chariox.os.v1.new-room.other": "catalog", "chariox.os.v1.look": "dark" }
  Object.defineProperty(storage, "removeItem", { value: (key: string) => { delete storage[key] } })
  Object.defineProperty(globalThis, "window", { configurable: true, value: { localStorage: storage } })
  try {
    clearBrowserCatalogCache()
    assert.deepEqual(Object.keys(storage), ["chariox.os.v1.look"])
  } finally { if (before) Object.defineProperty(globalThis, "window", before); else Reflect.deleteProperty(globalThis, "window") }
})


test("pending catalogs cannot repopulate after sign-out or a principal switch", () => {
  let principal: string | null = "one", valid = true
  const values = new Map<string, unknown>()
  const storage = fenceBrowserCatalogStorage({ read: key => values.get(key.name) as never, write: (key, value) => { values.set(key.name, value); return { saved: true } } }, () => principal, () => valid)
  const key = { name: "chariox.os.v1.new-room.one", parse: (s: string) => s, serialize: (s: string) => s }
  assert.equal(storage.write(key, "old catalog").saved, true)
  principal = null
  assert.equal(storage.write(key, "late catalog").saved, false)
  principal = "two"
  assert.equal(storage.write(key, "wrong user").saved, false)
  principal = "one"; valid = false
  assert.equal(storage.write(key, "same user, old generation").saved, false)
  assert.equal(values.get(key.name), "old catalog")
  assert.equal(storage.write({ ...key, name: "chariox.os.v1.look" }, "dark").saved, true)
})

test("sign-out also clears catalogs from Storage instances exposed only via length and key()", () => {
  const before = Object.getOwnPropertyDescriptor(globalThis, "window")
  const map = new Map<string, string>([
    ["chariox.os.v1.new-room.person", "catalog"],
    ["chariox.os.v1.look", "dark"],
  ])
  const backing: Storage = {
    get length() { return map.size },
    clear: () => map.clear(),
    getItem: k => map.get(k) ?? null,
    key: i => [...map.keys()][i] ?? null,
    removeItem: k => { map.delete(k) },
    setItem: (k, v) => { map.set(k, v) },
  }
  Object.defineProperty(globalThis, "window", { configurable: true, value: { localStorage: backing, sessionStorage: backing } })
  try {
    clearBrowserCatalogCache()
    assert.deepEqual([...map.keys()], ["chariox.os.v1.look"])
  } finally { if (before) Object.defineProperty(globalThis, "window", before); else Reflect.deleteProperty(globalThis, "window") }
})
