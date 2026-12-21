// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage, ClientStorageKey } from "@chariox/terminal-domain"
import { MOST_PANE_PLACES, forgetRoomPlaces, placeOfReader, readPanePlace, savePanePlace, scrollTopOfPlace } from "./pane-place.js"

function storage(): ClientStorage & { values: Map<string, string> } {
  const values = new Map<string, string>()
  return { values, read: <T>(key: ClientStorageKey<T>) => (values.has(key.name) ? key.parse(values.get(key.name)!) : undefined), write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } } }
}
const address = { kernelId: "k1", roomId: "room-1", agentId: "agent-1" }

test("D7 a reader's place is the first turn showing at the top of the pane and how far into it they are", () => {
  const turns = [{ turnId: "a", top: -900, bottom: -400 }, { turnId: "b", top: -391, bottom: 109 }, { turnId: "c", top: 109, bottom: 609 }]
  assert.deepEqual(placeOfReader(3000, 24, turns), { turnId: "b", offset: 391 })
  assert.deepEqual(placeOfReader(3000, 24, [{ turnId: "c", top: 40, bottom: 540 }]), { turnId: "c", offset: 0 }, "a gap above the first turn is no offset into it")
})

test("D7 a reader within the end gap, or with no turn in view, is at the end", () => {
  const turns = [{ turnId: "b", top: -391, bottom: 109 }]
  assert.equal(placeOfReader(24, 24, turns), "end")
  assert.equal(placeOfReader(0, 24, []), "end")
  assert.equal(placeOfReader(3000, 24, []), "end")
})

test("D7 a place scrolls the pane so its turn starts above the top by the saved offset", () => {
  assert.equal(scrollTopOfPlace({ turnId: "b", offset: 391 }, 2000, 0), 2391)
  assert.equal(scrollTopOfPlace({ turnId: "b", offset: 391 }, -100, 2500), 2791, "measured from where the turn sits now")
  assert.equal(scrollTopOfPlace({ turnId: "b", offset: 0 }, -50, 20), 0, "never above the start")
})

test("D7 a place belongs to one person's agent pane and is read back exactly", () => {
  const store = storage()
  savePanePlace(store, "person-1", address, { turnId: "b", offset: 391 })
  assert.deepEqual(readPanePlace(store, "person-1", address), { turnId: "b", offset: 391 })
  assert.equal(readPanePlace(store, "person-2", address), undefined, "another person's panes do not read it")
  assert.equal(readPanePlace(store, "person-1", { ...address, agentId: "agent-2" }), undefined, "another agent's pane does not read it")
  assert.equal(readPanePlace(store, "person-1", { ...address, roomId: "room-2" }), undefined, "another Room's pane does not read it")
  savePanePlace(store, "person-1", address, "end")
  assert.equal(readPanePlace(store, "person-1", address), undefined, "a reader back at the end has no place to restore")
})

test("D7 a damaged saved record is ignored", () => {
  const store = storage()
  savePanePlace(store, "person-1", address, { turnId: "b", offset: 3 })
  const [name] = [...store.values.keys()]
  for (const stored of ["not json", JSON.stringify({ principal: "person-1", panes: [{ ...address, place: { turnId: "", offset: 3 } }] }), JSON.stringify({ principal: "person-1", panes: [{ ...address, place: { turnId: "b", offset: -1 } }] }), JSON.stringify({ principal: "other", panes: [{ ...address, place: { turnId: "b", offset: 3 } }] })]) {
    store.values.set(name!, stored)
    assert.equal(readPanePlace(store, "person-1", address), undefined, stored)
  }
})

test("D7 only the most recently saved places are kept", () => {
  const store = storage()
  const pane = (index: number) => ({ ...address, agentId: `agent-${index}` })
  for (let index = 0; index < MOST_PANE_PLACES + 50; index++) savePanePlace(store, "person-1", pane(index), { turnId: `turn-${index}`, offset: index })
  assert.equal(readPanePlace(store, "person-1", pane(0)), undefined, "the oldest save is dropped")
  assert.equal(readPanePlace(store, "person-1", pane(49)), undefined)
  assert.deepEqual(readPanePlace(store, "person-1", pane(50)), { turnId: "turn-50", offset: 50 }, "the oldest of the kept")
  assert.deepEqual(readPanePlace(store, "person-1", pane(MOST_PANE_PLACES + 49)), { turnId: `turn-${MOST_PANE_PLACES + 49}`, offset: MOST_PANE_PLACES + 49 })
  // A pane saved again is the newest again.
  savePanePlace(store, "person-1", pane(50), { turnId: "again", offset: 1 })
  savePanePlace(store, "person-1", pane(1000), { turnId: "new", offset: 1 })
  assert.deepEqual(readPanePlace(store, "person-1", pane(50)), { turnId: "again", offset: 1 })
  assert.equal(readPanePlace(store, "person-1", pane(51)), undefined)
})

test("D7 a Room that is gone takes its places with it and leaves the others", () => {
  const store = storage()
  savePanePlace(store, "person-1", address, { turnId: "b", offset: 3 })
  savePanePlace(store, "person-1", { ...address, agentId: "agent-2" }, { turnId: "c", offset: 4 })
  savePanePlace(store, "person-1", { ...address, roomId: "room-2" }, { turnId: "d", offset: 5 })
  assert.equal(forgetRoomPlaces(store, "person-1", "k1", "room-1").saved, true)
  assert.equal(readPanePlace(store, "person-1", address), undefined)
  assert.equal(readPanePlace(store, "person-1", { ...address, agentId: "agent-2" }), undefined)
  assert.deepEqual(readPanePlace(store, "person-1", { ...address, roomId: "room-2" }), { turnId: "d", offset: 5 })
})
