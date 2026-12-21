// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"

import { favoriteRoomKey, loadFavoriteRooms, saveFavoriteRooms, toggledFavoriteRoom } from "./favorite-rooms.js"

const memory = (): ClientStorage & { values: Map<string, string> } => {
  const values = new Map<string, string>()
  return {
    values,
    read: <T,>(key: ClientStorageKey<T>) => (values.has(key.name) ? key.parse(values.get(key.name)!) : undefined),
    write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } },
  }
}

test("a star is toggled on a Room of one kernel and kept for the person who set it", () => {
  const storage = memory()
  const room = favoriteRoomKey("k1", "r1")
  assert.deepEqual(loadFavoriteRooms(storage, "ann"), [])
  const starred = toggledFavoriteRoom([], room)
  assert.deepEqual(saveFavoriteRooms(storage, "ann", starred), { saved: true })
  assert.deepEqual(loadFavoriteRooms(storage, "ann"), [room])
  assert.deepEqual(loadFavoriteRooms(storage, "bob"), [])
  assert.notEqual(favoriteRoomKey("k2", "r1"), room, "the same Room id on another kernel is another Room")
  assert.deepEqual(toggledFavoriteRoom(starred, room), [])
})

test("damaged storage starts with no stars", () => {
  const storage = memory()
  saveFavoriteRooms(storage, "ann", ["k1:r1"])
  storage.values.set([...storage.values.keys()][0]!, "{not json")
  assert.deepEqual(loadFavoriteRooms(storage, "ann"), [])
  storage.values.set([...storage.values.keys()][0]!, `["k1:r1", 7]`)
  assert.deepEqual(loadFavoriteRooms(storage, "ann"), ["k1:r1"])
})
