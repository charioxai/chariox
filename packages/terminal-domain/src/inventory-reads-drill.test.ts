// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Inventory drill (A1): how many Room-list reads a kernel gets for the situations the polling audit measured (experiments A, B, D).
// The Navigator is the real one, over a fake link and a virtual clock; the cache entry is the shape the web's cache stores.
import assert from "node:assert/strict"
import test from "node:test"

import { startNavigator } from "./navigator/navigator.js"
import { launchOf } from "./navigator/launch-store.js"
import { roomsOf } from "./navigator/rooms-store.js"
import { entry, FakeDirectory, FakeLink, kernelId, reply, snapshot, virtualClock } from "./navigator/test-support.js"
import { rememberedStore } from "./data/test-support.js"

const readsOf = (link: FakeLink) => link.requests.filter(request => "GetRoomListSnapshot" in request || "ListRoomListSessions" in request).length

/** A page the drill can hide and show. */
function fakePage() {
  const listeners = new Set<() => void>()
  let visible = true
  return {
    visible: () => visible,
    onChange: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } },
    set(next: boolean) { visible = next; for (const listener of [...listeners]) listener() },
  }
}

async function open(options: { readonly cachedAgoMs: number | null; readonly cached?: ReturnType<typeof snapshot> }) {
  const page = fakePage()
  const clock = virtualClock()
  const directory = new FakeDirectory()
  directory.entries = [entry("k1")]
  const rooms = options.cached ?? snapshot([{ id: "room-1" }, { id: "room-2" }])
  const data = rememberedStore(options.cachedAgoMs === null ? [] : [{ kernel: entry("k1"), snapshot: rooms, confirmedAt: clock.now() - options.cachedAgoMs }])
  let link!: FakeLink
  const navigator = startNavigator({
    directory, now: clock.now, schedule: clock.schedule, jitter: delay => delay, visibility: page,
    data,
    openKernelLink: id => { link = new FakeLink(id); link.answer = request => "GetRoomListSnapshot" in request ? reply(rooms) : {}; return link },
  })
  await clock.advance(10)
  link.setStatus({ state: "ready", protocol: 1000 })
  await clock.advance(10)
  return { clock, link, navigator, page }
}

test("A: a cache written a moment ago paints the Rooms and the first ready link reads nothing", async () => {
  const { link, navigator } = await open({ cachedAgoMs: 1_000 })
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 2, "the cached Rooms are shown")
  assert.equal(readsOf(link), 0)
  await navigator.close()
})

test("B: a catalog change and a resumed transport 100 ms apart cost one read", async () => {
  const { clock, link, navigator } = await open({ cachedAgoMs: 1_000 })
  link.emit({ event: "client_catalog_changed" } as never); await clock.advance(100)
  link.emit({ event: "transport_resumed" } as never); await clock.advance(100)
  assert.equal(readsOf(link), 1)
  await navigator.close()
})

test("D: five Room changes that cannot be applied cost one read", async () => {
  const { clock, link, navigator } = await open({ cachedAgoMs: 1_000 })
  for (let index = 0; index < 5; index++) { link.emit({ event: "room_list_rows_changed" } as never); await clock.advance(100) }
  assert.equal(readsOf(link), 1)
  await navigator.close()
})

test("a cache that was not confirmed lately is read once, when the link is ready", async () => {
  const { link, navigator } = await open({ cachedAgoMs: 10 * 60_000 })
  assert.equal(roomsOf(navigator.rooms.get(), kernelId("k1")).rooms.length, 2, "the old Rooms are shown while the read is on its way")
  assert.equal(readsOf(link), 1)
  await navigator.close()
})

test("an idle kernel that sends heartbeats is not read for ten minutes, then once when the tab is shown", async () => {
  const { clock, link, navigator, page } = await open({ cachedAgoMs: 1_000 })
  for (let spent = 0; spent < 10 * 60_000; spent += 5_000) { link.emit({ event: "heartbeat" } as never); await clock.advance(5_000) }
  assert.equal(readsOf(link), 0, "an open tab that hears heartbeats and no change asks for nothing")
  page.set(false); await clock.advance(5_000); page.set(true); await clock.advance(100)
  assert.equal(readsOf(link), 1, "shown again after a long quiet: the list nobody vouched for lately is read once")
  await navigator.close()
})

test("a hidden tab is not read for, however many changes come, and is read once when shown", async () => {
  const { clock, link, navigator, page } = await open({ cachedAgoMs: 1_000 })
  page.set(false)
  for (let index = 0; index < 10; index++) { link.emit({ event: "client_catalog_changed" } as never); link.emit({ event: "room_list_rows_changed" } as never); await clock.advance(30_000) }
  assert.equal(readsOf(link), 0)
  page.set(true); await clock.advance(100)
  assert.equal(readsOf(link), 1)
  await navigator.close()
})

test("a list taken from the cache without a read still tells where a New Room goes and which accounts the kernel has", async () => {
  const cached = { ...snapshot([{ id: "room-1" }]), launch_target: { workspace_id: "w1", worktree_id: "t1" }, provider_accounts: [{ provider: "codex", profile_id: "work", label: "Work", is_default: false }] }
  const { link, navigator } = await open({ cachedAgoMs: 1_000, cached })
  assert.equal(readsOf(link), 0)
  assert.equal(launchOf(navigator.launch.get(), kernelId("k1")).target?.workspace_id, "w1")
  assert.ok(navigator.accountIdentities.get()[kernelId("k1")] !== undefined, "the account identities are known")
  await navigator.close()
})
