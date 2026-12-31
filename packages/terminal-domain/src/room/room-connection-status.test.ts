// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { clearKernelTargetAway, isKernelTargetAway, markKernelTargetAway } from "@chariox/kernel-transport/kernel-target-away"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { startNavigator } from "../navigator/navigator.js"
import { entry, FakeDirectory, FakeLink, kernelId, virtualClock } from "../navigator/test-support.js"
import { startRoomSession } from "./room-session.js"

const settle = () => new Promise<void>(resolve => setImmediate(resolve))
const connection = (room: ReturnType<typeof startRoomSession>) => room.state.get() as unknown as { readonly connectionLost?: boolean; readonly manualRetry?: boolean }
function fixture() {
  const first = new FakeLink(kernelId("connection-status")), second = new FakeLink(first.kernelId)
  const state = recordedSessionStateReply({ session: { id: "room", agents: [], active_interactions: [] }, agent_activity: {} })
  for (const link of [first, second]) {
    link.statusValue = { state: "ready", protocol: 1017 }
    link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "room" }, state, history: { SessionHistoryOutline: { agents: [] } } } } : "GetSessionState" in request ? state : "ListKernelAccessGrants" in request ? link.accessReply : { SessionHistoryOutline: { agents: [] } }
  }
  let automatic: number | null = 0, opens = 0, reconnects = 0
  const room = startRoomSession({ kernelId: first.kernelId, roomId: "room", openKernelLink: () => opens++ ? second : first,
    acknowledge: async () => ({ acknowledged: true }), reconnect: () => { reconnects += 1 }, retry: { delay: () => automatic, connected: () => false, subscribe: () => () => {} }, schedule: () => () => {} })
  return { room, first, second, giveUp: () => { automatic = null }, opens: () => opens, reconnects: () => reconnects }
}

test("connection status follows actual link loss and recovery without a card", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle()
  h.first.setStatus({ state: "reconnecting", reason: "fixture transport loss" })
  assert.equal(connection(h.room).connectionLost, true)
  assert.equal(connection(h.room).manualRetry, false)
  assert.deepEqual(h.room.state.get().interactions, [])
  assert.deepEqual(h.room.state.get().decisions, [])
  h.first.setStatus({ state: "ready", protocol: 1017 }); await settle()
  assert.equal(connection(h.room).connectionLost, false)
})

test("normal retry policy give-up exposes Retry and the existing refresh reconnects", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle()
  h.giveUp(); h.first.setStatus({ state: "unreachable", reason: "fixture give-up" })
  assert.equal(connection(h.room).connectionLost, true)
  assert.equal(connection(h.room).manualRetry, true)
  await h.room.refresh(); await settle()
  assert.equal(h.opens(), 2)
  assert.equal(connection(h.room).connectionLost, false)
  assert.deepEqual(h.room.state.get().interactions, [])
})

test("a late health probe is not an actual link loss", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle()
  h.first.setStatus({ state: "reconnecting", reason: "late probe", transportReady: true })
  assert.equal(connection(h.room).connectionLost, false)
  assert.equal(connection(h.room).manualRetry, false)
})

function navigatorRoomFixture(options: { readonly presenceAfterDrop?: "online" | "offline" } = {}) {
  const clock = virtualClock()
  const id = kernelId("k-retry-774")
  const directory = new FakeDirectory()
  const initialSeen = clock.now()
  directory.entries = [entry(id, { displayName: "Drill", presence: "online", lastSeenAt: initialSeen })]
  const state = recordedSessionStateReply({ session: { id: "room", agents: [], active_interactions: [] }, agent_activity: {} })
  const roomList = { RoomListSnapshot: { schema_version: 14, inventory_version: "1", structural_version: "1", activity_revision: "1", projects: [], sessions: [{ id: "room", alias: "Room", status: "Active", agents: [] }] } }
  let reachable = true
  const links: FakeLink[] = []
  const navigator = startNavigator({
    directory,
    now: clock.now,
    schedule: clock.schedule,
    jitter: delay => delay,
    liveness: { quietMs: 16_000, answerMs: 1_250, tickMs: 250, now: clock.now, every: clock.every },
    openKernelLink: target => {
      const link = new FakeLink(target)
      link.statusValue = { state: "connecting" }
      link.answer = request => {
        if ("GetRoomListSnapshot" in request) return roomList
        if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: `att-${links.length}`, session_id: "room" }, state, history: { SessionHistoryOutline: { agents: [] } } } }
        if ("GetSessionState" in request) return state
        if ("ListKernelAccessGrants" in request) return link.accessReply
        if ("GetDaemonHealth" in request) return { DaemonHealth: { ok: true } }
        return { SessionHistoryOutline: { agents: [] } }
      }
      links.push(link)
      clock.schedule(() => {
        if (link.closed) return
        link.setStatus(reachable ? { state: "ready", protocol: 1017 } : { state: "unreachable", reason: "Selected relay kernel target is not online" })
      }, 200)
      return link
    },
  })
  const dropUntilGiveUp = async () => {
    reachable = false
    if (options.presenceAfterDrop) directory.entries = [entry(id, { displayName: "Drill", presence: options.presenceAfterDrop, lastSeenAt: initialSeen })]
    const active = links.at(-1)!
    active.setStatus({ state: "reconnecting", reason: "The connection to the relay was lost.", attemptFailed: true })
    await clock.advance(10_000)
    active.setStatus({ state: "reconnecting", reason: "The kernel connection attempt timed out.", attemptFailed: true })
    await clock.advance(65_000)
  }
  return { clock, id, directory, navigator, links, setReachable: (value: boolean) => { reachable = value }, dropUntilGiveUp }
}

test("Row 774: pressing Retry after Navigator give-up wakes the kernel and reconnects without retiring the fresh link", async t => {
  const h = navigatorRoomFixture()
  t.after(async () => { clearKernelTargetAway(h.id); await h.navigator.close() })
  await h.clock.advance(500)
  const room = h.navigator.openRoom(h.id, "room")
  t.after(() => room.close())
  await h.clock.advance(500)
  assert.equal(room.state.get().phase, "ready")
  assert.equal(connection(room).connectionLost, false)

  await h.dropUntilGiveUp()
  markKernelTargetAway(h.id)
  assert.equal(h.navigator.kernels.get().byId[h.id]?.connectivity.state, "unreachable")
  assert.equal(connection(room).connectionLost, true)
  assert.equal(connection(room).manualRetry, true)

  // Kernel is back on the relay, even before Cloud publishes a newer heartbeat.
  h.setReachable(true)
  const retrying = room.refresh()
  // Retry immediately leaves the give-up state while the fresh connection opens.
  assert.equal(connection(room).manualRetry, false)
  assert.equal(isKernelTargetAway(h.id), false)
  await h.clock.advance(1_000)
  await retrying

  assert.equal(h.navigator.kernels.get().byId[h.id]?.connectivity.state, "connected")
  assert.equal(connection(room).connectionLost, false)
  assert.equal(connection(room).manualRetry, false)
  assert.equal(room.state.get().phase, "ready")
  assert.deepEqual(room.state.get().interactions, [])
  assert.deepEqual(room.state.get().decisions, [])
})

test("Row 774: Retry recovers across consecutive drop/give-up cycles even when directory presence is still stale offline", async t => {
  const h = navigatorRoomFixture({ presenceAfterDrop: "offline" })
  t.after(async () => { clearKernelTargetAway(h.id); await h.navigator.close() })
  await h.clock.advance(500)
  const room = h.navigator.openRoom(h.id, "room")
  t.after(() => room.close())
  await h.clock.advance(500)

  for (let cycle = 1; cycle <= 3; cycle++) {
    await h.dropUntilGiveUp()
    assert.equal(connection(room).connectionLost, true, `cycle ${cycle}: connection lost`)
    assert.equal(connection(room).manualRetry, true, `cycle ${cycle}: Retry shown`)

    h.setReachable(true)
    const retrying = room.refresh()
    // A concurrent directory poll returning stale offline must not abort the user's Retry.
    void h.navigator.refreshDirectory()
    await h.clock.advance(1_000)
    await retrying

    assert.equal(h.navigator.kernels.get().byId[h.id]?.connectivity.state, "connected", `cycle ${cycle}: kernel connected`)
    assert.equal(connection(room).connectionLost, false, `cycle ${cycle}: connection lost cleared`)
    assert.equal(connection(room).manualRetry, false, `cycle ${cycle}: manualRetry cleared`)
    assert.equal(room.state.get().phase, "ready", `cycle ${cycle}: room ready`)
  }
})

test("Row 774: reconnectKernel retires a wedged shared link held by a Room so a fresh transport opens", async t => {
  const h = navigatorRoomFixture()
  t.after(() => h.navigator.close())
  await h.clock.advance(500)
  const room = h.navigator.openRoom(h.id, "room")
  t.after(() => room.close())
  await h.clock.advance(500)

  const wedged = h.links.at(-1)!
  h.setReachable(true)
  wedged.setStatus({ state: "reconnecting", reason: "wedged transport" })
  await h.clock.advance(1_000)
  assert.equal(connection(room).connectionLost, true)

  const beforeCount = h.links.length
  h.navigator.reconnectKernel(h.id)
  await h.clock.advance(500)

  assert.equal(wedged.closed, true, "the wedged transport was retired and closed")
  assert.ok(h.links.length > beforeCount, "a fresh transport was opened")
  assert.equal(h.navigator.kernels.get().byId[h.id]?.connectivity.state, "connected")
  assert.equal(connection(room).connectionLost, false)
  assert.equal(room.state.get().phase, "ready")
})

test("Row 774: refresh keeps an already-ready link when retry policy returns null (cold-open before directory resolves)", async t => {
  const h = fixture(); t.after(() => h.room.close()); await settle()
  h.giveUp()
  assert.equal(h.first.status().state, "ready")
  await h.room.refresh(); await settle()
  assert.equal(h.opens(), 1, "ready link must not be replaced when retry.delay() is null")
  assert.equal(h.first.closed, false, "ready link must remain open")
  assert.equal(h.reconnects(), 0, "reconnect hook must not fire for an already-ready link")

  // Once the link is no longer ready and retry policy has given up, refresh still replaces it.
  h.first.setStatus({ state: "reconnecting", reason: "wedged transport" })
  await h.room.refresh(); await settle()
  assert.equal(h.opens(), 2, "non-ready link with retry.delay() === null is replaced on refresh")
  assert.equal(h.reconnects(), 1)
})
