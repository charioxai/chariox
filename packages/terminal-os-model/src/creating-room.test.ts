// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { creatingRoomOf, dropCreatingRooms, resolveCreatingRoom } from "./creating-room.js"
import { decodeShellState, encodeShellState } from "./shell-state-storage.js"
import { initialShellState, openWindow } from "./shell-state.js"
import { tabsForFrame } from "./window-tabs.js"

const creating = { id: "c1", provider: "codex", model: "gpt-0-demo", effort: "low", mode: "build", permission: "yolo" }
const waiting = () => openWindow(openWindow(initialShellState(), { id: "", title: "Old", kind: "room", kernel: "k1", roomId: "r1" }), { id: "", title: "New Room", kind: "room", kernel: "k1", roomId: "creating:c1", creating })

test("UX-NEW-ROOM-CREATE the Room the kernel created takes the place of the window that waited for it", () => {
  const next = resolveCreatingRoom(waiting(), "c1", { roomId: "r9", agentId: "a9", title: "Docs" })
  const tab = next.desks[0].windows.flatMap(tabsForFrame).find(candidate => candidate.roomId === "r9")
  assert.deepEqual([tab?.title, tab?.agentId, tab && creatingRoomOf(tab)], ["Docs", "a9", null])
  assert.equal(next.desks[0].windows.length, 2, "no window is added or lost")
})

test("UX-NEW-ROOM-CREATE a refused create closes the window that waited, and a reload drops one that waited for an answer that is not coming", () => {
  assert.deepEqual(dropCreatingRooms(waiting(), "c1").desks[0].windows.map(frame => frame.roomId), ["r1"])
  const restored = decodeShellState(encodeShellState(waiting(), "me"), "me")
  assert.equal(restored.kind, "restored")
  assert.deepEqual(restored.state.desks[0].windows.map(frame => frame.roomId), ["r1"])
})

test("UX-NEW-ROOM-CREATE a Room already open in another window is not opened a second time by the window that waited for it", () => {
  const open = openWindow(waiting(), { id: "", title: "Docs", kind: "room", kernel: "k1", roomId: "r9" })
  const next = resolveCreatingRoom(open, "c1", { roomId: "r9", agentId: "a9", title: "Docs" })
  assert.deepEqual(next.desks[0].windows.map(frame => frame.roomId), ["r1", "r9"], "the window that waited is closed, the open one stays")
  const other = openWindow(waiting(), { id: "", title: "Docs", kind: "room", kernel: "k2", roomId: "r9" })
  assert.deepEqual(resolveCreatingRoom(other, "c1", { roomId: "r9", agentId: "a9", title: "Docs" }).desks[0].windows.map(frame => frame.roomId), ["r1", "r9", "r9"], "the same id on another kernel is another Room")
})

test("G1-4 resolving a pending managed-machine Room updates its kernel id onto the new machine", () => {
  const pendingMachine = openWindow(initialShellState(), { id: "", title: "New Room", kind: "room", kernel: "creating-machine:c1", roomId: "creating:c1", creating: { ...creating, project: null, machine: { step: "preparing", name: "small in Germany", brings: false } } })
  const next = resolveCreatingRoom(pendingMachine, "c1", { kernelId: "k-rented", roomId: "r-new", agentId: "a-new", title: "Build" })
  const tab = next.desks[0].windows.flatMap(tabsForFrame)[0]
  assert.deepEqual([tab?.kernel, tab?.roomId, tab?.agentId, tab?.title, tab && creatingRoomOf(tab)], ["k-rented", "r-new", "a-new", "Build", null])
})
