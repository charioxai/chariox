// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { kernelsResource, roomListResource } from "../data/resources.js"
import { createDataStore } from "../data/store.js"
import { agentsOfRoom } from "./agents-store.js"
import { kernelPresenceValue, lastKnownKernelMs } from "./kernels-store.js"
import { startNavigator } from "./navigator.js"
import { entry, FakeDirectory, FakeLink, kernelId, manualTimers, settle, snapshot } from "./test-support.js"

const rooms = snapshot([{ id: "room-1", alias: "One", agents: [{ id: "agent-1", alias: "one", working: true }] }])
const remember = (kernels: readonly { id: string; lastPresence?: "online" | "offline"; presenceAt?: number }[]) => {
  const data = createDataStore({ principal: "p", persistence: null })
  data.put(kernelsResource, null, undefined, kernels.map(({ id, ...presence }) => ({ kernelId: kernelId(id), displayName: id, issuer: "cloud" as const, ...presence })))
  for (const { id } of kernels) data.put(roomListResource, kernelId(id), undefined, rooms)
  return data
}
/** The relay goes away: the directory stops hearing it, the link fails repeatedly, and after the grace the kernel is certainly offline. */
const dropKernel = async (link: FakeLink, directory: FakeDirectory, listed: ReturnType<typeof entry>, grace: () => void, silence: () => void, others: ReturnType<typeof entry>[]) => {
  directory.entries = [listed, ...others]; directory.changed(); await settle()
  link.setStatus({ state: "reconnecting", reason: "disconnected", attemptFailed: true })
  grace(); await settle()
  silence(); await settle()
  link.setStatus({ state: "reconnecting", reason: "retry failed", attemptFailed: true })
  await settle()
}
const status = (navigator: ReturnType<typeof startNavigator>, id: string) => agentsOfRoom(navigator.agents.get(), kernelId(id), "room-1")[0]
const start = (data: ReturnType<typeof remember>, now: () => number, directoryEntries = [entry("a"), entry("b"), entry("c")]) => {
  const directory = new FakeDirectory()
  directory.entries = directoryEntries
  const links = new Map<string, FakeLink>()
  const timers = manualTimers()
  const navigator = startNavigator({ directory, data, now, schedule: timers.schedule, openKernelLink: id => { const link = new FakeLink(id); links.set(id, link); return link } })
  return { navigator, directory, links, timers }
}

test("kernel presence is drawn from what the last page knew, before anything answers", async () => {
  const t = 1_000_000
  const data = remember([{ id: "a", lastPresence: "offline", presenceAt: t - 3_600_000 }, { id: "b", lastPresence: "online", presenceAt: t - 5_000 }, { id: "c", lastPresence: "online", presenceAt: t - lastKnownKernelMs - 1 }])
  const { navigator } = start(data, () => t)
  const byId = navigator.kernels.get().byId
  assert.equal(byId.a!.connectivity.state, "offline", "last known offline: red from the first paint")
  assert.equal(byId.b!.connectivity.state, "connecting", "a recent online: steady, not a spinner")
  assert.equal(byId.c!.connectivity.state, "unknown", "an online older than the presence window is only checking")
  assert.equal(kernelPresenceValue(byId.a!).state, "offline")
  assert.equal(kernelPresenceValue(byId.c!).state, "checking")
  assert.deepEqual([status(navigator, "a")?.status, status(navigator, "a")?.working], ["unreachable", false], "an agent of a kernel that cannot be reached shows no state, not working")
  assert.deepEqual([status(navigator, "b")?.status, status(navigator, "c")?.status], ["working", "working"], "the other kernels' agents are untouched")
  await navigator.close()
})

test("a kernel last seen offline that the directory still says offline never changes state", async () => {
  const t = 1_000_000
  const { navigator } = start(remember([{ id: "a", lastPresence: "offline", presenceAt: t - 60_000 }]), () => t, [entry("a", { presence: "offline" })])
  const seen: string[] = [navigator.kernels.get().byId.a!.connectivity.state]
  navigator.kernels.subscribe(() => seen.push(navigator.kernels.get().byId.a!.connectivity.state))
  await settle()
  assert.deepEqual([...new Set(seen)], ["offline"], "no green frame and no spinner on the way")
  await navigator.close()
})

test("a kernel that came back while the page was closed goes from the remembered red to its real state, and its agents resume", async () => {
  const t = 1_000_000
  const { navigator, links } = start(remember([{ id: "a", lastPresence: "offline", presenceAt: t - 60_000 }]), () => t, [entry("a", { presence: "online" })])
  await settle()
  assert.equal(navigator.kernels.get().byId.a!.connectivity.state, "connecting", "red ends as soon as the directory lists it")
  assert.equal(status(navigator, "a")?.status, "working", "the agent shows what it last really did")
  links.get("a")!.setStatus({ state: "ready", protocol: 1000 })
  await settle()
  assert.equal(navigator.kernels.get().byId.a!.connectivity.state, "connected")
  assert.equal(status(navigator, "a")?.status, "working")
  await navigator.close()
})

test("a kernel that goes down turns its agents offline and only its own", async () => {
  let t = 1_000_000
  const { navigator, directory, links, timers } = start(remember([{ id: "a" }, { id: "b" }]), () => t, [entry("a"), entry("b")])
  await settle()
  for (const link of links.values()) link.setStatus({ state: "ready", protocol: 1000 })
  await settle()
  assert.deepEqual([status(navigator, "a")?.status, status(navigator, "b")?.status], ["working", "working"])
  await dropKernel(links.get("a")!, directory, entry("a", { presence: "offline" }), () => { t += 5_000; timers.fire() }, () => { t += 55_000; timers.fire() }, [entry("b")])
  assert.deepEqual([status(navigator, "a")?.status, status(navigator, "b")?.status], ["unreachable", "working"])
  await navigator.close()
})

test("the last presence is kept with its age: online when the link is ready, offline once certain", async () => {
  let t = 1_000_000
  const data = remember([{ id: "a" }])
  const { navigator, directory, links, timers } = start(data, () => t, [entry("a")])
  await settle()
  links.get("a")!.setStatus({ state: "ready", protocol: 1000 })
  await settle()
  const read = () => { const view = data.view(kernelsResource, null, undefined); return view.state === "data" ? view.data[0]! : null }
  assert.deepEqual([read()?.lastPresence, read()?.presenceAt], ["online", t])
  await dropKernel(links.get("a")!, directory, entry("a", { presence: "offline" }), () => { t += 5_000; timers.fire() }, () => { t += 55_000; timers.fire() }, [])
  assert.equal(read()?.lastPresence, "offline")
  await navigator.close()
})

test("while the link stays connected, each kernel heartbeat it hears refreshes the remembered online stamp", async () => {
  let t = 1_000_000
  const data = remember([{ id: "a" }])
  const { navigator, links } = start(data, () => t, [entry("a")])
  await settle()
  links.get("a")!.setStatus({ state: "ready", protocol: 1000 })
  await settle()
  const read = () => { const view = data.view(kernelsResource, null, undefined); return view.state === "data" ? view.data[0]!.presenceAt : null }
  const readyAt = t
  assert.equal(read(), readyAt)
  t += 5_000
  links.get("a")!.emit({ event: "heartbeat" } as never)
  assert.equal(read(), t, "the kernel's own heartbeat is the proof of life")
  t += 90_000
  links.get("a")!.emit({ event: "transport_closed" } as never)
  assert.equal(read(), t - 90_000, "a client-side transport notice proves nothing")
  links.get("a")!.emit({ event: "heartbeat" } as never)
  assert.equal(read(), t, "a link connected for longer than the window is still fresh after the next heartbeat")
  await navigator.close()
})

test("C889 a fresh ready transition advances an existing online stamp", async () => {
  const now = 1_000_000
  const data = remember([{id: "a", lastPresence: "online", presenceAt: now - lastKnownKernelMs - 1}])
  const {navigator, links} = start(data, () => now, [entry("a")])
  try {
    await settle()
    links.get("a")!.setStatus({state: "ready", protocol: 1000})
    await settle()
    const view = data.view(kernelsResource, null, undefined)
    assert.equal(view.state, "data")
    const stored = view.state === "data" ? view.data[0] : undefined
    assert.ok(stored)
    assert.deepEqual([stored.lastPresence, stored.presenceAt], ["online", now])
  } finally { await navigator.close() }
})

test("C889 a new principal never stores the previous principal's shared kernel presence", async () => {
  const now = 1_000_000
  const data = remember([{id: "a", lastPresence: "offline", presenceAt: now - 60_000}])
  const {navigator, directory} = start(data, () => now, [entry("a")])
  try {
    await settle()
    await data.settlePrincipal("next-principal")
    directory.changed()
    await settle()
    const view = data.view(kernelsResource, null, undefined)
    assert.equal(view.state, "data")
    const stored = view.state === "data" ? view.data[0] : undefined
    assert.ok(stored)
    assert.equal(stored.kernelId, kernelId("a"))
    assert.equal(stored.lastPresence, undefined)
    assert.equal(stored.presenceAt, undefined)
  } finally { await navigator.close() }
})

// A Room can keep the old link leased until its asynchronous unwatch finishes.
test("C889 account retirement clears presence after a ready Room lease retires", async () => {
  const now = 1_000_000
  const data = remember([{id: "a"}])
  const {navigator, links} = start(data, () => now, [entry("a")])
  await settle()
  const old = links.get("a")!
  const state = {session: {id: "room-1", alias: "One", agents: []}, agent_activity: {}}
  old.answer = request => "GetRoomListSnapshot" in request ? {RoomListSnapshot: {snapshot: rooms}}
    : "AttachSessionView" in request ? {SessionViewAttached: {attachment: {id: "old-attachment", session_id: "room-1"}, state: {SessionState: state}, history: {SessionHistoryOutline: {session_id: "room-1", agents: []}}}}
    : "GetSessionState" in request ? {SessionState: state} : {}
  old.setStatus({state: "ready", protocol: 1000})
  await settle()
  const room = navigator.openRoom(kernelId("a"), "room-1")
  await settle(); await settle()
  assert.equal(room.state.get().phase, "ready")
  assert.ok(old.subscriptions.has("old-attachment"), "the ready Room holds the old link")
  let finishUnwatch = () => {}
  const pendingUnwatch = new Promise<void>(resolve => { finishUnwatch = resolve })
  const unwatch = old.unwatchSession.bind(old)
  old.unwatchSession = async (...args) => { await pendingUnwatch; await unwatch(...args) }
  const writes: {lastPresence: unknown; presenceAt: unknown}[] = []
  const stop = data.subscribe(() => {
    if (data.principal() !== "next-principal") return
    const view = data.view(kernelsResource, null, undefined)
    const shared = view.state === "data" ? view.data.find(kernel => kernel.kernelId === kernelId("a")) : undefined
    if (shared) writes.push({lastPresence: shared.lastPresence, presenceAt: shared.presenceAt})
  })
  try {
    await data.settlePrincipal("next-principal")
    await settle()
    assert.ok(links.get("a") !== old, "the new principal has its own unanswered link")
    assert.notEqual(links.get("a")!.statusValue.state, "ready")
    assert.ok(writes.length > 0, "the first new-principal directory response was remembered")
    assert.deepEqual(writes[0], {lastPresence: undefined, presenceAt: undefined}, "an old ready lease cannot stamp the new principal's first directory write")
  } finally {
    stop(); finishUnwatch(); await settle(); await room.close(); await navigator.close()
  }
})

test("ROW680 reloading an open Room while its kernel is offline stays offline across directory polls and recovers when the kernel returns", async () => {
  let t = 1_000_000
  const data = remember([{ id: "a", lastPresence: "offline", presenceAt: t - 90_000 }])
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { presence: "offline", lastSeenAt: t - 100_000 })]
  const timers = manualTimers()
  const links: FakeLink[] = []
  let online = false
  const roomState = { session: { id: "room-1", alias: "One", agents: [{ id: "agent-1", alias: "one", status: "idle" }] }, agent_activity: {} }
  const navigator = startNavigator({
    directory, data, now: () => t, schedule: timers.schedule, jitter: delay => delay,
    openKernelLink: id => {
      const link = new FakeLink(id)
      links.push(link)
      link.answer = request => {
        if (!online) throw new Error("The kernel is offline")
        if ("GetRoomListSnapshot" in request) return { RoomListSnapshot: { snapshot: rooms } }
        if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: `attach-${links.length}`, session_id: "room-1" }, state: { SessionState: roomState }, history: { SessionHistoryOutline: { session_id: "room-1", agents: [] } } } }
        if ("GetSessionState" in request) return { SessionState: roomState }
        if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { session_id: "room-1", agents: [] } }
        return {}
      }
      return link
    },
  })
  const room = navigator.openRoom(kernelId("a"), "room-1")
  const seenConnectivity: string[] = [navigator.kernels.get().byId.a!.connectivity.state]
  const stopWatching = navigator.kernels.subscribe(() => {
    const state = navigator.kernels.get().byId.a?.connectivity.state
    if (state) seenConnectivity.push(state)
  })
  try {
    await settle()
    // Directory polls at +1 s, +3 s, +7 s, +10 s, +30 s, +60 s must never flip an offline kernel back to reconnecting or show its agents idle/working.
    for (const stepMs of [1_000, 2_000, 4_000, 3_000, 20_000, 30_000]) {
      t += stepMs
      timers.fire()
      await settle()
      assert.equal(navigator.kernels.get().byId.a!.connectivity.state, "offline", `still offline at +${(t - 1_000_000) / 1_000}s`)
      assert.equal(kernelPresenceValue(navigator.kernels.get().byId.a!).state, "offline", `presence stays offline at +${(t - 1_000_000) / 1_000}s`)
      assert.deepEqual([status(navigator, "a")?.status, status(navigator, "a")?.working], ["unreachable", false], `agent stays unreachable at +${(t - 1_000_000) / 1_000}s`)
    }
    assert.deepEqual([...new Set(seenConnectivity)], ["offline"], "never flipped to reconnecting or connecting while offline")
    // SIGCONT: Cloud sees a fresh heartbeat and the kernel answers again.
    online = true
    t += 2_000
    directory.entries = [entry("a", { presence: "online", lastSeenAt: t })]
    directory.changed()
    await settle()
    links.at(-1)!.setStatus({ state: "ready", protocol: 1000 })
    await settle(); await settle()
    assert.equal(navigator.kernels.get().byId.a!.connectivity.state, "connected")
    assert.equal(room.state.get().phase, "ready", "the open Room reattaches once the kernel returns")
    assert.equal(status(navigator, "a")?.status, "working")
  } finally {
    stopWatching(); await room.close(); await navigator.close()
  }
})
