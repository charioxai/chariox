// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { newRoomPicksStoragePrefix } from "@chariox/terminal-domain"
import { deleteRetiredStorage } from "./retired-storage.js"

function storage(initial: Record<string, string>): Storage {
  const values = new Map(Object.entries(initial))
  return new Proxy({ removeItem: (key: string) => values.delete(key) }, { ownKeys: () => [...values.keys(), "removeItem"], getOwnPropertyDescriptor: () => ({ enumerable: true, configurable: true }) }) as unknown as Storage
}

test("dp-S2 / B2 the retired caches are deleted at startup and everything else stays", () => {
  const kept = { "chariox.os.v1.look": "{}", [`${newRoomPicksStoragePrefix}person`]: "{}", "chariox.os.painted-view.v1": "x" }
  const store = storage({ ...kept, 'chariox.os.v1.inventory:person': "[]", "chariox.os.room-views.v1.person": "{}", "chariox.os.v1.new-room.person": "{}", "chariox-os-shared-rooms-v2": "{}", "chariox.os.v1.theme": "nord", "chariox-theme": "dark", "chariox.os.v1.dock:person": "{}", "chariox.os.v1.agents-panel:person": "{}", "chariox.os.v1.agents-panel-choices:person": "{}" })
  assert.equal(deleteRetiredStorage([() => store]), 9, "the theme, dock and agents panel keys the person document replaced go too")
  assert.deepEqual(Object.keys(store).filter(key => key !== "removeItem").sort(), Object.keys(kept).sort())
})

test("dp-S2 a browser that denies storage on access still starts: the other storage is cleaned", () => {
  const store = storage({ "chariox.os.v1.new-room.person": "{}" })
  const denied = (): Storage => { throw new DOMException("The operation is insecure.", "SecurityError") }
  assert.equal(deleteRetiredStorage([denied, () => store]), 1)
})

test("deleteRetiredStorage scans Storage.key() for non-enumerable implementations and isolates per-key removeItem throws", () => {
  const map = new Map<string, string>([
    ["chariox.os.v1.theme", "nord"],
    ["chariox-theme", "dark"],
    ["chariox.os.v1.dock:person", "{}"],
    ["chariox.os.v1.look", "{}"],
  ])
  const keyOnlyStore = {
    get length() { return map.size },
    key(i: number) { return [...map.keys()][i] ?? null },
    removeItem(k: string) {
      if (k === "chariox-theme") throw new Error("locked key")
      map.delete(k)
    },
  } as unknown as Storage

  assert.equal(deleteRetiredStorage([() => keyOnlyStore]), 2)
  assert.deepEqual([...map.keys()].sort(), ["chariox-theme", "chariox.os.v1.look"])
})
