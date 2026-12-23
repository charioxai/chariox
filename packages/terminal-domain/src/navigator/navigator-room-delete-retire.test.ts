// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { createDataStore } from "../data/store.js"
import { startNavigator } from "./navigator.js"
import { roomsOf } from "./rooms-store.js"
import { entry, FakeDirectory, FakeLink, kernelId, manualTimers, reply, settle, snapshot } from "./test-support.js"

const rooms = [{ id: "room-1", alias: "One" }, { id: "room-2", alias: "Two" }]

const open = (data = createDataStore({ principal: "p", persistence: null })) => {
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { displayName: "Studio" })]
  const links = new Map<string, FakeLink>()
  const timers = manualTimers()
  const navigator = startNavigator({
    directory, data, now: () => 1_000, schedule: timers.schedule,
    openKernelLink: id => { const link = new FakeLink(id); link.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot(rooms)) : "DeleteSession" in request ? { SessionDeleted: { session: { id: "room-1", alias: "One", status: "Active" } } } : {}; links.set(id, link); return link },
  })
  return { navigator, data, directory, links, timers }
}

const ready = async (links: Map<string, FakeLink>) => { await settle(); for (const link of links.values()) link.setStatus({ state: "ready", protocol: 1000 }); await settle() }
const deletes = (links: Map<string, FakeLink>) => [...links.values()].flatMap(link => link.requests).filter(request => "DeleteSession" in request).length

test("N1 a Room deleted just before sign-out leaves no title, Undo or delete behind", async () => {
  const { navigator, data, links, timers } = open()
  await ready(links)
  navigator.deleteRoomWithUndo(kernelId("a"), "room-1")
  assert.equal(navigator.pendingRoomDeletes.get().length, 1)
  await data.purge()
  await settle()
  assert.deepEqual(navigator.pendingRoomDeletes.get(), [], "no Undo for the old account")
  assert.equal(navigator.roomNotice.get(), null)
  timers.fire(); await settle()
  assert.equal(deletes(links), 0, "the timer sends nothing of the old account")
  assert.equal(navigator.pendingRoomDeletes.get().length, 0)
  await navigator.close()
})

test("N2 an account change keeps no old title or Undo, and the new account's Room with the same id is neither hidden nor deleted", async () => {
  const { navigator, data, directory, links, timers } = open()
  await ready(links)
  navigator.deleteRoomWithUndo(kernelId("a"), "room-1")
  await data.settlePrincipal("q")
  await settle()
  assert.deepEqual(navigator.pendingRoomDeletes.get(), [], "no Undo for the old account")
  directory.entries = [entry("a", { displayName: "Studio of Q" })]
  directory.changed()
  await ready(links)
  assert.deepEqual(roomsOf(navigator.rooms.get(), kernelId("a")).rooms.map(room => room.title), ["One", "Two"], "the new account sees its own Room")
  timers.fire(); await settle()
  assert.equal(deletes(links), 0, "the old timer deletes nothing of the new account")
  assert.deepEqual(navigator.pendingRoomDeletes.get(), [])
  await navigator.close()
})

test("N3 a normal delete: the Room leaves, Undo brings it back, and the delete is sent once the window passes", async () => {
  const { navigator, links, timers } = open()
  await ready(links)
  navigator.deleteRoomWithUndo(kernelId("a"), "room-1")
  assert.equal(navigator.pendingRoomDeletes.get().length, 1)
  navigator.undoRoomDelete(kernelId("a"), "room-1")
  assert.equal(navigator.pendingRoomDeletes.get().length, 0)
  timers.fire(); await settle()
  assert.equal(deletes(links), 0)
  navigator.deleteRoomWithUndo(kernelId("a"), "room-1")
  timers.fire(); await settle()
  assert.equal(deletes(links), 1)
  assert.equal(navigator.pendingRoomDeletes.get().length, 0)
  await navigator.close()
})

test("N4 a reload inside the Undo window sends no delete and the next page starts clean", async () => {
  const { navigator, links, timers } = open()
  await ready(links)
  navigator.deleteRoomWithUndo(kernelId("a"), "room-1")
  await navigator.close()
  timers.fire(); await settle()
  assert.equal(deletes(links), 0, "the closed page's timer sends nothing")
  const racing = open()
  await ready(racing.links)
  racing.navigator.deleteRoomWithUndo(kernelId("a"), "room-1")
  const closing = racing.navigator.close()
  racing.timers.fire()
  await closing; await settle()
  assert.equal(deletes(racing.links), 0, "an Undo window that ends while shutdown is still waiting sends no delete")
  const next = open()
  await ready(next.links)
  assert.equal(next.navigator.pendingRoomDeletes.get().length, 0)
  await next.navigator.close()
})

test("N5 a delete the kernel refused after the sign-out shows no notice naming the old Room", async () => {
  const { navigator, data, links } = open()
  await ready(links)
  const link = links.get("a")!
  let refuse: (error: Error) => void = () => {}
  link.answer = request => "DeleteSession" in request ? new Promise((_, reject) => { refuse = reject }) as never : reply(snapshot(rooms))
  const deleting = navigator.changeRoom(kernelId("a"), "room-1", { kind: "delete" })
  await settle()
  await data.purge()
  await settle()
  refuse(new Error("refused"))
  await deleting
  assert.equal(navigator.roomNotice.get(), null)
  await navigator.close()
})
