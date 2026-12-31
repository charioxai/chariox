// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { answeringKernelIds, applyDirectory, applyLinkStatus, kernelConnectivity, noKernels } from "./kernels-store.js"
import { entry, kernelId } from "./test-support.js"
import { rememberedStore } from "../data/test-support.js"

test("directory heartbeat order never moves existing kernels", () => {
  const initial = applyDirectory(noKernels, [entry("a"), entry("b"), entry("c")])
  const reported = applyDirectory(initial, [entry("c"), entry("a"), entry("b")])
  assert.deepEqual(reported.order, initial.order)
  const added = applyDirectory(reported, [entry("d"), entry("b"), entry("c"), entry("a")])
  assert.deepEqual(added.order, [...initial.order, "d"])
})

test("one missed heartbeat cannot override a working kernel connection", () => {
  const connected = applyLinkStatus(applyDirectory(noKernels, [entry("a")]), kernelId("a"), { state: "ready", protocol: 636 })
  const missed = applyDirectory(connected, [entry("a", { presence: "offline" })])
  assert.deepEqual(kernelConnectivity(missed.byId.a!), { state: "connected", protocol: 636 })
})

test("short drops stay green, repeated failures show reconnecting then offline, recovery is immediate", async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeDirectory, FakeLink, manualTimers, settle } = await import("./test-support.js")
  let now = 1_000
  const directory = new FakeDirectory()
  directory.entries = [entry("a")]
  const link = new FakeLink(kernelId("a"))
  const timers = manualTimers()
  const navigator = startNavigator({ directory, openKernelLink: () => link, now: () => now, schedule: timers.schedule })
  const view = navigator.openViewLink(kernelId("a"))
  try {
    await settle()
    const status = () => kernelConnectivity(navigator.kernels.get().byId.a!).state
    link.setStatus({ state: "ready", protocol: 636 })
    directory.entries = [entry("a", { presence: "offline" })]; directory.changed(); await settle()
    assert.equal(status(), "connected", "a missed heartbeat leaves the working link green")
    link.setStatus({ state: "reconnecting", reason: "short silence", transportReady: true })
    now += 2_000; timers.fire(); await settle()
    assert.equal(status(), "connected", "a brief silent probe on an unchanged transport stays green inside grace")
    link.setStatus({ state: "ready", protocol: 636 })
    assert.equal(status(), "connected", "a short probe pause recovers without any display transition")
    link.setStatus({ state: "reconnecting", reason: "connection lost" })
    assert.equal(status(), "reconnecting", "row 2296: a lost link turns to Reconnecting immediately")
    assert.equal(navigator.kernels.get().byId.a!.failedAttempts, 0, "loss alone is not a failed attempt")
    link.setStatus({ state: "reconnecting", reason: "disconnected", attemptFailed: true })
    now += 5_000; timers.fire(); await settle()
    assert.equal(status(), "reconnecting")
    now += 55_000; timers.fire(); await settle()
    assert.equal(status(), "reconnecting", "time alone does not establish repeated connection failure")
    link.setStatus({ state: "reconnecting", reason: "retry failed", attemptFailed: true })
    assert.equal(status(), "offline")
    directory.entries = [entry("a", { lastSeenAt: now })]; directory.changed(); await settle()
    link.setStatus({ state: "ready", protocol: 636 })
    assert.equal(status(), "connected", "fresh presence revives the retired connection")
  } finally { await view.close(); await navigator.close() }
})

test("a pending kernel removal hides its row during directory refresh and rolls back in place on refusal", async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeDirectory, FakeLink, settle } = await import("./test-support.js")
  const directory = new FakeDirectory()
  directory.entries = [entry("a"), entry("b")]
  const links = new Map(directory.entries.map(each => [each.kernelId, new FakeLink(each.kernelId)]))
  let calls = 0
  let refuse!: (error: Error) => void
  const hold = new Promise<void>((_resolve, reject) => { refuse = reject })
  const navigator = startNavigator({ directory: { list: () => directory.list(), onChanged: listener => directory.onChanged(listener), forget: async () => { calls++; await hold } }, openKernelLink: id => links.get(id)! })
  try {
    await settle()
    const pending = navigator.forgetKernel(kernelId("a"))
    assert.equal(navigator.forgetKernel(kernelId("a")), pending)
    assert.deepEqual(navigator.kernels.get().order, ["b"])
    await navigator.refreshDirectory()
    assert.equal(calls, 1)
    assert.equal(links.get(kernelId("a"))!.closed, false)
    assert.deepEqual(navigator.kernels.get().order, ["b"])
    refuse(new Error("Cloud refused."))
    assert.deepEqual(await pending, { changed: false, reason: "Cloud refused." })
    assert.deepEqual(navigator.kernels.get().order, ["a", "b"])
  } finally { await navigator.close() }
})

test("forgetting closes the chosen connection and removes its rows after Cloud confirms, even if directory refresh fails", async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeDirectory, FakeLink, settle } = await import("./test-support.js")
  const directory = new FakeDirectory()
  directory.entries = [entry("a")]
  const link = new FakeLink(kernelId("a"))
  const forgotten: string[] = []
  const navigator = startNavigator({ directory: { list: () => directory.list(), onChanged: listener => directory.onChanged(listener), forget: async id => { forgotten.push(id); directory.failure = new Error("directory temporarily unavailable") } }, openKernelLink: () => link })
  try {
    await settle()
    link.setStatus({ state: "ready", protocol: 636 })
    assert.deepEqual(await navigator.forgetKernel(kernelId("a")), { changed: true })
    assert.deepEqual(forgotten, ["a"])
    assert.equal(link.closed, true)
    assert.deepEqual(navigator.kernels.get().order, [])
  } finally { await navigator.close() }
})

test("a link that recovers before its queued retry is not disconnected again", async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeDirectory, FakeLink, manualTimers, settle } = await import("./test-support.js")
  const directory = new FakeDirectory(); directory.entries = [entry("a")]
  const link = new FakeLink(kernelId("a")); const timers = manualTimers()
  let opens = 0
  const navigator = startNavigator({ directory, schedule: timers.schedule, openKernelLink: () => { opens++; return link } })
  try {
    await settle()
    link.setStatus({ state: "ready", protocol: 636 })
    link.setStatus({ state: "unreachable", reason: "health check failed" })
    link.setStatus({ state: "ready", protocol: 636 })
    timers.fire(); await settle()
    assert.equal(opens, 1)
    assert.equal(link.closed, false)
    assert.equal(kernelConnectivity(navigator.kernels.get().byId.a!).state, "connected")
  } finally { await navigator.close() }
})

test("a new chooser prefers a kernel being connected over an older offline enrollment", async () => {
  const { defaultKernel } = await import("./kernels-store.js")
  const state = applyDirectory(noKernels, [entry("a", { presence: "offline" }), entry("b")])
  assert.equal(defaultKernel(state), "b")
})

test("a chooser has no default when no kernel answers or is being reached", async () => {
  const { defaultKernel, listedKernelIds } = await import("./kernels-store.js")
  const state = applyDirectory(noKernels, [entry("a", { presence: "offline" }), entry("b", { presence: "offline" })])
  assert.equal(defaultKernel(state), null)
  assert.deepEqual(listedKernelIds(state), [])
})

test("only connected, connecting and reconnecting kernels are listed, whatever the directory last said of the rest", async () => {
  const { applyLinkStatus, listedKernelIds, kernelIsListed } = await import("./kernels-store.js")
  const directory = applyDirectory(noKernels, [entry("b3"), entry("mac"), entry("linux"), entry("fresh"), entry("off", { presence: "offline" }), ...Array.from({ length: 16 }, (_, index) => entry(`old${index}`, { presence: "offline", lastSeenAt: 1 }))], 1_000_000)
  let state = applyLinkStatus(directory, kernelId("b3"), { state: "ready", protocol: 999 }, 1_000_000)
  state = applyLinkStatus(state, kernelId("linux"), { state: "ready", protocol: 999 }, 1_000_000)
  // The Mac's directory row says online, fresh, "0m ago"; the browser could not reach it for longer than the offline window.
  state = applyLinkStatus(state, kernelId("mac"), { state: "reconnecting", reason: "relay handshake timed out", attemptFailed: true }, 1_000_000)
  state = applyLinkStatus(state, kernelId("mac"), { state: "reconnecting", reason: "relay handshake timed out", attemptFailed: true }, 1_001_000)
  const { advanceConnectivity } = await import("./kernels-store.js")
  state = advanceConnectivity(state, 1_040_000)
  assert.equal(state.byId.mac!.presence, "online")
  assert.equal(state.byId.mac!.connectivity.state, "unreachable", "online in the directory, unreachable from this browser")
  assert.equal(kernelIsListed(state.byId.mac!), false)
  assert.deepEqual(listedKernelIds(state), ["b3", "fresh", "linux"])
})

for (const presence of ["offline", "unknown", "online"] as const) test(`a stale ${presence} target with the alias of a connected kernel is never listed and never the default`, async () => {
  const { applyLinkStatus, defaultKernel, listedKernelIds, listedKernels } = await import("./kernels-store.js")
  // An aborted first enrollment left a target with the machine's name; it sorts before the real one.
  let state = applyDirectory(noKernels, [entry("a-stale", { displayName: "Studio", presence }), entry("real", { displayName: "Studio" }), entry("other", { displayName: "Lab" })], 1_000_000)
  assert.ok(state.order.indexOf(kernelId("a-stale")) < state.order.indexOf(kernelId("real")), "the stale target comes first in the directory order")
  if (presence === "offline") assert.deepEqual(listedKernelIds(state), ["other", "real"], "an offline target is not offered even before the real one answers")
  state = applyLinkStatus(state, kernelId("real"), { state: "ready", protocol: 999 }, 1_000_000)
  assert.ok(!listedKernelIds(state).includes(kernelId("a-stale")), "once the machine answers, its stale namesake is not offered")
  assert.deepEqual(listedKernelIds(state), ["other", "real"])
  assert.equal(defaultKernel(state), "real")
  assert.deepEqual(listedKernels([{ name: " studio ", availability: { machineUp: true, shown: true, listed: true }, connectivity: { state: "connected" as const, protocol: 1 } }, { name: "STUDIO", availability: { machineUp: true, shown: true, listed: true }, connectivity: { state: "connecting" as const } }]).length, 1, "names compare without case or surrounding spaces")
  assert.deepEqual(listedKernels([{ name: "Pending" } as never, { name: "NoAvail", connectivity: { state: "connected" as const, protocol: 1 } } as never]), [], "machines missing availability or connectivity data do not throw")
})

test("two kernels that both answer under one name are both offered: the name alone never hides a machine that works", async () => {
  const { applyLinkStatus, listedKernelIds } = await import("./kernels-store.js")
  let state = applyDirectory(noKernels, [entry("one", { displayName: "Studio" }), entry("two", { displayName: "Studio" })], 1_000_000)
  state = applyLinkStatus(applyLinkStatus(state, kernelId("one"), { state: "ready", protocol: 999 }, 1_000_000), kernelId("two"), { state: "ready", protocol: 999 }, 1_000_000)
  assert.deepEqual(listedKernelIds(state), ["one", "two"])
})

test("new identities append once without moving rows even when their names sort earlier", () => {
  const before = applyDirectory(noKernels, [entry("z"), entry("a")])
  const added = applyDirectory(before, [entry("b"), entry("z"), entry("a"), entry("a")])
  const reopened = applyDirectory(noKernels, [entry("z"), entry("a"), entry("b")])
  assert.deepEqual(before.order, ["a", "z"])
  assert.deepEqual(reopened.order, ["a", "b", "z"])
  assert.deepEqual(added.order, ["a", "z", "b"])
})

test("a Room connection owns central health even when an offline directory arrives later", async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeLink, settle } = await import("./test-support.js")
  for (const beforeDirectory of [true, false]) {
    let release!: (entries: ReturnType<typeof entry>[]) => void
    const listed = new Promise<ReturnType<typeof entry>[]>(resolve => { release = resolve })
    const link = new FakeLink(kernelId("a")); let opens = 0
    const navigator = startNavigator({ directory: { list: () => listed, onChanged: () => () => {} }, openKernelLink: () => { opens++; return link } })
    let view: ReturnType<typeof navigator.openViewLink> | undefined
    try {
      if (!beforeDirectory) { release([entry("a", { presence: "offline" })]); await settle() }
      view = navigator.openViewLink(kernelId("a"))
      link.setStatus({ state: "ready", protocol: 636 })
      if (beforeDirectory) release([entry("a", { presence: "offline" })])
      await settle()
      assert.equal(kernelConnectivity(navigator.kernels.get().byId.a!).state, "connected")
      assert.equal(opens, 1)
      await view.close()
      assert.equal(link.closed, false, "the Navigator retains a successfully opened kernel")
    } finally { await view?.close(); await navigator.close() }
  }
})


for (const presence of ["offline", "online"] as const) test(`settled ${presence} kernels stop reopening until fresh directory presence revives the failed link`, async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeDirectory, FakeLink, manualTimers, settle } = await import("./test-support.js")
  const directory = new FakeDirectory(); directory.entries = [entry("a", { lastSeenAt: 1_000 })]
  const timers = manualTimers(); let now = 1_000
  const links: InstanceType<typeof FakeLink>[] = []
  const navigator = startNavigator({ directory, now: () => now, schedule: timers.schedule, openKernelLink: id => {
    const link = new FakeLink(id); links.push(link)
    return link
  } })
  try {
    await settle()
    links.at(-1)!.setStatus({ state: "unreachable", reason: "not answering" })
    directory.entries = [entry("a", { presence, lastSeenAt: 1_000 })]
    directory.changed(); await settle()
    now += 5_000; timers.fire(); await settle()
    links.at(-1)!.setStatus({ state: "unreachable", reason: "still not answering" })
    now += 30_000; timers.fire(); await settle()
    assert.equal(kernelConnectivity(navigator.kernels.get().byId.a!).state, presence === "offline" ? "offline" : "unreachable")
    const attempts = links.length
    for (let i = 0; i < 4; i++) {
      now += 30_000; timers.fire(); directory.changed(); await settle()
      if (!links.at(-1)!.closed) links.at(-1)!.setStatus({ state: "unreachable", reason: "still offline" })
      await settle()
    }
    assert.equal(links.length, attempts, "no new relay grants for a settled offline enrollment")
    directory.entries = [entry("a", { lastSeenAt: now })]; directory.changed(); await settle()
    assert.equal(links.length, attempts + 1, "fresh presence revives a recorded failed link")
    assert.equal(kernelConnectivity(navigator.kernels.get().byId.a!).state, "connecting")
    links.at(-1)!.setStatus({ state: "ready", protocol: 636 })
    assert.equal(kernelConnectivity(navigator.kernels.get().byId.a!).state, "connected")
  } finally { await navigator.close() }
})

for (const presence of ["offline", "online"] as const) test(`an open Room stops automatic links for a settled ${presence} Cloud kernel and recovers on fresh presence`, async () => {
  const { startNavigator } = await import("./navigator.js")
  const { recordedSessionStateReply } = await import("../kernel-wire/recorded-kernel-wire.fixture.js")
  const { FakeDirectory, FakeLink, manualTimers, settle, snapshot, reply } = await import("./test-support.js")
  const directory = new FakeDirectory(); directory.entries = [entry("a", { lastSeenAt: 1_000 })]
  const timers = manualTimers(); let now = 1_000, online = true
  const links: InstanceType<typeof FakeLink>[] = []
  const navigator = startNavigator({ directory, now: () => now, schedule: timers.schedule, openKernelLink: id => {
    const link = new FakeLink(id); links.push(link)
    link.statusValue = online ? { state: "ready", protocol: 636 } : { state: "unreachable", reason: "offline" }
    link.answer = request => {
      if (!online) throw new Error("The kernel is offline")
      if ("GetRoomListSnapshot" in request) return reply(snapshot([{ id: "r1" }]))
      if ("AttachSessionView" in request) return { SessionViewAttached: { attachment: { id: `attach-${links.length}`, session_id: "r1" }, state: recordedSessionStateReply({ session: { id: "r1", alias: "Room", agents: [] }, agent_activity: {} }), history: { SessionHistoryOutline: { session_id: "r1", agents: [] } } } }
      if ("GetSessionState" in request) return recordedSessionStateReply({ session: { id: "r1", alias: "Room", agents: [] }, agent_activity: {} })
      if ("GetSessionHistoryOutline" in request) return { SessionHistoryOutline: { session_id: "r1", agents: [] } }
      return {}
    }
    return link
  } })
  await settle()
  const room = navigator.openRoom(kernelId("a"), "r1")
  try {
    await settle(); await settle()
    assert.equal(room.state.get().phase, "ready")
    online = false
    directory.entries = [entry("a", { presence, lastSeenAt: 1_000 })]; directory.changed(); await settle()
    links.at(-1)!.setStatus({ state: "reconnecting", reason: "lost", attemptFailed: true })
    links.at(-1)!.setStatus({ state: "reconnecting", reason: "retry failed", attemptFailed: true })
    now += 61_000
    links.at(-1)!.setStatus({ state: "unreachable", reason: "kernel stopped" })
    timers.fire(); await settle()
    const atRest = links.length
    assert.equal(navigator.kernels.get().byId.a!.connectivity.state, presence === "offline" ? "offline" : "unreachable")
    await new Promise(resolve => setTimeout(resolve, 2_200))
    for (let i = 0; i < 4; i++) { now += 30_000; timers.fire(); directory.changed(); await settle() }
    assert.equal(links.length, atRest, "an open Room must not request new grants after settlement")
    online = true
    directory.entries = [entry("a", { lastSeenAt: now })]; directory.changed(); await settle()
    timers.fire(); await settle(); await settle()
    await new Promise(resolve => setTimeout(resolve, 2_200))
    assert.equal(navigator.kernels.get().byId.a!.connectivity.state, "connected")
    assert.equal(room.state.get().phase, "ready", "the existing Room reattaches without a page reload")
  } finally { await room.close(); await navigator.close() }
})

test("settlement retires the shared transport even while a Room view retains a lease", async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeDirectory, FakeLink, manualTimers, settle } = await import("./test-support.js")
  const directory = new FakeDirectory(); directory.entries = [entry("a", { lastSeenAt: 1_000 })]
  const link = new FakeLink(kernelId("a")), timers = manualTimers()
  let now = 1_000
  const navigator = startNavigator({ directory, now: () => now, schedule: timers.schedule, openKernelLink: () => link })
  await settle()
  const view = navigator.openViewLink(kernelId("a"))
  try {
    link.setStatus({ state: "ready", protocol: 636 })
    link.setStatus({ state: "reconnecting", reason: "lost", attemptFailed: true })
    link.setStatus({ state: "reconnecting", reason: "retry failed", attemptFailed: true })
    now += 61_000; timers.fire(); await settle()
    assert.equal(navigator.kernels.get().byId.a!.connectivity.state, "unreachable")
    assert.equal(link.closed, true, "retained leases cannot keep grant renewal alive after settlement")
    assert.equal(view.status().state, "unreachable", "all holders learn that this transport was retired")
  } finally { await view.close(); await navigator.close() }
})

test("a remembered kernel that the directory reports offline is not kept connecting, never listed and never the default", async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeDirectory, FakeLink, snapshot, settle, virtualClock } = await import("./test-support.js")
  const { defaultKernel, listedKernelIds } = await import("./kernels-store.js")
  // The last page cached the Mac's inventory; since then the Mac died, so the directory says offline and its link is never opened.
  const data = rememberedStore([{ kernel: entry("mac", { displayName: "Owners-MacBook-Pro", presence: "unknown" }), snapshot: snapshot([]) }])
  const clock = virtualClock()
  const directory = new FakeDirectory()
  directory.entries = [entry("mac", { displayName: "Owners-MacBook-Pro", presence: "offline", lastSeenAt: clock.now() - 19 * 3_600_000 }), entry("b3", { lastSeenAt: clock.now() })]
  const links: InstanceType<typeof FakeLink>[] = []
  const navigator = startNavigator({ directory, data, now: clock.now, schedule: clock.schedule, openKernelLink: id => { const link = new FakeLink(id); links.push(link); if (id === kernelId("b3")) link.setStatus({ state: "ready", protocol: 999 }); return link } })
  try {
    assert.equal(kernelConnectivity(navigator.kernels.get().byId.mac!).state, "unknown", "before the directory is read the cached kernel is remembered, not offline and not yet tried")
    await settle()
    await clock.advance(3 * 60_000)
    const kernels = navigator.kernels.get()
    assert.equal(kernelConnectivity(kernels.byId.mac!).state, "offline", "three minutes after the directory said offline, with no link ever opened")
    assert.deepEqual(listedKernelIds(kernels), ["b3"])
    assert.equal(defaultKernel(kernels), "b3")
  } finally { await navigator.close() }
})

test("only the kernels that answer now are offered as the source of a copy", () => {
  const answering = applyLinkStatus(applyDirectory(noKernels, [entry("a"), entry("b")]), kernelId("a"), { state: "ready", protocol: 636 })
  assert.deepEqual([...answeringKernelIds(answering)], ["a"])
})

test("forgetting a kernel refreshes watched pending removals immediately without waiting for a directory event", async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeDirectory, FakeLink, settle } = await import("./test-support.js")
  const { createDataStore } = await import("../data/store.js")
  const { pendingKernelRemovalsResource } = await import("../data/resources.js")
  const directory = new FakeDirectory()
  directory.entries = [
    entry("k1", { displayName: "ns3042610" }),
    entry("k2", { displayName: "ns3042610-2" }),
    entry("k3", { displayName: "ns3042610-3" }),
  ]
  const pending: Array<{ targetId: string; kernelName: string; removedAt: string; undoUntil: string }> = []
  const data = createDataStore({ principal: "p", persistence: null })
  const links = new Map(directory.entries.map(each => [each.kernelId, new FakeLink(each.kernelId)]))
  const navigator = startNavigator({
    data,
    directory: {
      list: () => directory.list(),
      onChanged: listener => directory.onChanged(listener),
      forget: async id => {
        const removed = directory.entries.find(each => each.kernelId === id)!
        directory.entries = directory.entries.filter(each => each.kernelId !== id)
        pending.push({ targetId: id, kernelName: removed.displayName, removedAt: new Date(1_000).toISOString(), undoUntil: new Date(86_401_000).toISOString() })
      },
      listPendingRemovals: async () => pending.map(each => ({ ...each })),
      undoRemoval: async removal => {
        const index = pending.findIndex(each => each.targetId === removal.targetId)
        if (index >= 0) pending.splice(index, 1)
        directory.entries = [...directory.entries, entry(removal.targetId, { displayName: removal.kernelName })]
      },
    },
    openKernelLink: id => links.get(id) ?? new FakeLink(id),
  })
  const stopWatching = navigator.watchKernelRemovals!()
  try {
    await settle()
    assert.deepEqual(await navigator.forgetKernel(kernelId("k2")), { changed: true })
    const view = data.view(pendingKernelRemovalsResource, null, undefined)
    assert.equal(view.state, "data")
    assert.deepEqual(view.data.map(each => each.kernelName), ["ns3042610-2"])
    stopWatching()
    const listedWithoutWatcher = await navigator.listPendingKernelRemovals!()
    assert.deepEqual(listedWithoutWatcher.map(each => each.kernelName), ["ns3042610-2"])
  } finally {
    stopWatching()
    await navigator.close()
  }
})
