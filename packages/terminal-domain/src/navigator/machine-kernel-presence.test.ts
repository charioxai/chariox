// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A machine speaks only for the kernels it lists. The shape is staging's on 2026-12-02: machine AEE8 runs two live kernels, and
// the directory still holds six dead kernels and one slice target on it that heartbeat no more.
import assert from "node:assert/strict"
import test from "node:test"
import { advanceConnectivity, applyDirectory, applyLinkStatus, applyMachinePresence, applyRemoteProtocols, connectivityLabel, kernelAvailability, kernelConnectivity, lastKnownKernelMs, listedKernelIds, noKernels } from "./kernels-store.js"
import { kernelRemovable } from "./kernel-management.js"
import { applyMachines, machineKernelMembership, readMachines } from "./machines-store.js"
import { startNavigator } from "./navigator.js"
import { entry, FakeDirectory, FakeLink, kernelId, settle, virtualClock } from "./test-support.js"
import { webMinimumKernelProtocol } from "@chariox/kernel-transport/kernel-protocol-minimum"
import { createDataStore } from "../data/store.js"

const current = webMinimumKernelProtocol
const dead = ["aee8-16", "aee8-17", "aee8-18", "aee8-19", "aee8-21", "aee8-22", "aee8-slice"]
const aee8 = { machine_id: "m-aee8", display_name: "ns3042610", presence: "online" as const, kernels: [{ kernel_id: "aee8-2", local_protocol: current }, { kernel_id: "aee8-5", local_protocol: current }] }

function stagingNavigator() {
  const clock = virtualClock()
  const directory = new FakeDirectory()
  const fiveDaysAgo = clock.now() - 5 * 24 * 3_600_000
  directory.entries = [
    entry("home", { displayName: "ns3042610 (20A7)", machineId: "m-home", lastSeenAt: clock.now() }),
    entry("aee8-2", { displayName: "ns3042610-2 (AEE8)", machineId: "m-aee8", lastSeenAt: clock.now() }),
    entry("aee8-5", { displayName: "ns3042610-5 (AEE8)", machineId: "m-aee8", lastSeenAt: clock.now() }),
    ...dead.map(id => entry(id, { displayName: id, machineId: "m-aee8", presence: "offline", lastSeenAt: fiveDaysAgo })),
  ]
  const links = new Map<string, FakeLink>()
  const navigator = startNavigator({ directory, now: clock.now, schedule: clock.schedule, openKernelLink: id => {
    const link = new FakeLink(id)
    links.set(id, link)
    link.machinesAnswer = () => ({ RemoteMachinesListed: { machines: [aee8], offline_machines: [] } })
    link.setStatus({ state: "ready", protocol: current })
    return link
  } })
  return { navigator, clock, links }
}

test("a dead kernel on a machine whose other kernels run settles Offline and leaves every picker, though its link is never opened", async () => {
  const { navigator, clock, links } = stagingNavigator()
  try {
    await settle()
    await clock.advance(3 * 60_000)
    const kernels = navigator.kernels.get()
    for (const id of dead) {
      assert.equal(links.has(id), false, `${id}: a kernel the directory calls offline is not opened`)
      assert.equal(connectivityLabel(kernelConnectivity(kernels.byId[id]!)), "Offline", `${id}: no spinner without end`)
      assert.equal(kernels.byId[id]!.machinePresence, "stopped", `${id}: its machine runs, but its list does not name this kernel`)
      assert.deepEqual(kernelAvailability(kernels.byId[id]!), { machineUp: true, shown: false, listed: false }, `${id}: the Machines window shows it under its running machine; no picker offers it`)
      assert.equal(kernelRemovable({ connectivity: kernelConnectivity(kernels.byId[id]!) }), "plain", `${id}: the Machines window removes it without asking`)
    }
    assert.deepEqual(listedKernelIds(kernels), ["home", "aee8-2", "aee8-5"])
  } finally { await navigator.close() }
})

test("a ready link proves its own kernel online, not the other kernels recorded on its machine", () => {
  let state = applyDirectory(noKernels, [entry("aee8-2", { machineId: "m-aee8" }), entry("aee8-16", { machineId: "m-aee8", presence: "offline" })])
  state = applyLinkStatus(state, kernelId("aee8-2"), { state: "ready", protocol: current })
  // The answering kernel's own machine is never in its list, so only the ready link speaks for it.
  state = applyMachinePresence(state, applyMachines(kernelId("aee8-2"), readMachines({ machines: [], offline_machines: [] })!))
  assert.equal(state.byId["aee8-2"]!.machinePresence, "online")
  assert.equal(state.byId["aee8-16"]!.machinePresence, "stopped", "its machine is up (its sibling answers), and the directory says this kernel is not running")
  assert.deepEqual(kernelAvailability(state.byId["aee8-16"]!), { machineUp: true, shown: false, listed: false }, "the Machines window shows it under its machine; no picker offers it")
  assert.equal(connectivityLabel(kernelConnectivity(state.byId["aee8-16"]!)), "Offline")
  assert.deepEqual(listedKernelIds(state), ["aee8-2"])
})

test("a kernel its machine lists stays up while Cloud's heartbeat lags behind the machine list", () => {
  let state = applyDirectory(noKernels, [entry("aee8-2", { machineId: "m-aee8", presence: "offline" })])
  state = applyMachinePresence(state, applyMachines(kernelId("home"), readMachines({ machines: [aee8], offline_machines: [] })!))
  assert.equal(state.byId["aee8-2"]!.machinePresence, "online")
  assert.equal(connectivityLabel(kernelConnectivity(state.byId["aee8-2"]!)), "Reconnecting…")
})

test("a kernel marked Update needed that its running machine stops naming is Offline: in the Machines window, in no chooser", () => {
  const old = (kernels: readonly { kernel_id: string; local_protocol: number }[]) => applyMachines(kernelId("home"), readMachines({ machines: [{ ...aee8, kernels }], offline_machines: [] })!)
  let state = applyDirectory(noKernels, [entry("aee8-5", { machineId: "m-aee8" })])
  const listed = old([{ kernel_id: "aee8-5", local_protocol: current - 2 }])
  state = applyRemoteProtocols(applyMachinePresence(state, listed), listed.phase === "known" ? listed.protocols : new Map())
  assert.equal(state.byId["aee8-5"]!.connectivity.state, "needs-update")
  const gone = old([{ kernel_id: "aee8-2", local_protocol: current }])
  state = applyRemoteProtocols(applyMachinePresence(state, gone), gone.phase === "known" ? gone.protocols : new Map())
  assert.equal(connectivityLabel(kernelConnectivity(state.byId["aee8-5"]!)), "Offline")
  assert.deepEqual(kernelAvailability(state.byId["aee8-5"]!), { machineUp: true, shown: false, listed: false })
})

// The pinned kernel's record of a machine it lost a moment ago (machine_presence.rs, Absence::Reconnecting): no live kernels, and
// serde leaves the empty `kernels` out.
const reconnectingAee8 = { machine_id: "m-aee8", machine_alias: null, display_name: "ns3042610", trust_status: "approved", presence: "reconnecting", pending: false, kernel_count: 0, available_providers: [], provider_accounts: [] }

test("a machine that briefly loses its link keeps its kernels in the pickers, Reconnecting, and they come back", async () => {
  const directory = new FakeDirectory()
  directory.entries = [
    entry("home", { machineId: "m-home" }),
    entry("aee8-2", { machineId: "m-aee8" }),
    entry("aee8-5", { machineId: "m-aee8" }),
    entry("aee8-16", { machineId: "m-aee8", presence: "offline" }),
  ]
  const clock = virtualClock()
  const links = new Map<string, FakeLink>()
  const navigator = startNavigator({ directory, now: clock.now, schedule: clock.schedule, openKernelLink: id => {
    const link = new FakeLink(id)
    links.set(id, link)
    link.machinesAnswer = () => ({ RemoteMachinesListed: { machines: [aee8], offline_machines: [] } })
    // Only the answering kernel is reached; this browser has no ready link to the machine's own kernels.
    if (id === "home") link.setStatus({ state: "ready", protocol: current })
    return link
  } })
  try {
    await settle()
    assert.deepEqual(listedKernelIds(navigator.kernels.get()), ["aee8-2", "aee8-5", "home"])
    for (const machines of [[reconnectingAee8], [{ ...reconnectingAee8, kernels: [] }]]) {
      links.get("home")!.emit({ event: "remote_machines_changed", machines, offline_machines: [] } as never); await settle()
      const kernels = navigator.kernels.get()
      for (const id of ["aee8-2", "aee8-5"]) {
        assert.equal(kernels.byId[id]!.machinePresence, "reconnecting", `${id}: a reconnecting machine names no kernels; its absence proves nothing`)
        assert.equal(connectivityLabel(kernelConnectivity(kernels.byId[id]!)), "Reconnecting…")
      }
      assert.equal(kernels.byId["aee8-16"]!.machinePresence, "stopped", "a kernel its running machine had stopped naming stays stopped")
      assert.deepEqual(listedKernelIds(kernels), ["aee8-2", "aee8-5", "home"], "the pickers keep the machine's kernels while it reconnects")
    }
    links.get("home")!.emit({ event: "remote_machines_changed", machines: [aee8], offline_machines: [] } as never); await settle()
    assert.deepEqual(["aee8-2", "aee8-5"].map(id => navigator.kernels.get().byId[id]!.machinePresence), ["online", "online"])
    assert.deepEqual(listedKernelIds(navigator.kernels.get()), ["aee8-2", "aee8-5", "home"])
  } finally { await navigator.close() }
})

test("a connected kernel its running machine stops naming while the link reconnects settles Offline, removable without asking", () => {
  const listing = (kernels: readonly string[]) => applyMachines(kernelId("home"), readMachines({ machines: [{ ...aee8, kernels: kernels.map(kernel_id => ({ kernel_id, local_protocol: current })) }], offline_machines: [] })!)
  let state = applyDirectory(noKernels, [entry("aee8-2", { machineId: "m-aee8" }), entry("aee8-5", { machineId: "m-aee8" })], 0)
  state = applyMachinePresence(applyLinkStatus(state, kernelId("aee8-5"), { state: "ready", protocol: current }, 0), listing(["aee8-2", "aee8-5"]))
  assert.equal(connectivityLabel(kernelConnectivity(state.byId["aee8-5"]!)), "Connected")
  state = applyLinkStatus(state, kernelId("aee8-5"), { state: "reconnecting", reason: "relay dropped", attemptFailed: true }, 1_000)
  state = advanceConnectivity(state, 60_000)
  assert.equal(connectivityLabel(kernelConnectivity(state.byId["aee8-5"]!)), "Reconnecting…")
  // The link dropped at 1 s: until its reconnect grace ends, the list's silence proves nothing.
  const inGrace = applyMachinePresence(state, listing(["aee8-2"]), 1_000 + lastKnownKernelMs - 1)
  assert.notEqual(inGrace.byId["aee8-5"]!.machinePresence, "stopped")
  assert.equal(connectivityLabel(kernelConnectivity(inGrace.byId["aee8-5"]!)), "Reconnecting…")
  assert.equal(kernelAvailability(inGrace.byId["aee8-5"]!).listed, true)
  state = applyMachinePresence(inGrace, listing(["aee8-2"]), 1_000 + lastKnownKernelMs)
  const stopped = state.byId["aee8-5"]!
  assert.equal(stopped.machinePresence, "stopped")
  assert.equal(kernelAvailability(stopped).listed, false)
  assert.equal(connectivityLabel(kernelConnectivity(stopped)), "Offline", "confirmed stopped settles the dot: no spinner")
  assert.equal(kernelRemovable({ connectivity: kernelConnectivity(stopped) }), "plain", "Machines removes it as a stopped kernel, not a reconnecting one")
  state = applyLinkStatus(state, kernelId("aee8-5"), { state: "ready", protocol: current }, 90_000)
  assert.equal(connectivityLabel(kernelConnectivity(applyMachinePresence(state, listing(["aee8-2"])).byId["aee8-5"]!)), "Connected", "a ready link still speaks for its own kernel")
})

test("source failover keeps a confirmed-stopped sibling out of the pickers until fresh membership names it", () => {
  const source = (from: string, machines: readonly unknown[]) => ({ from: kernelId(from), payload: readMachines({ machines, offline_machines: [] })! })
  let state = applyDirectory(noKernels, [entry("aee8-2", { machineId: "m-aee8" }), entry("aee8-16", { machineId: "m-aee8", presence: "offline" })], 0)
  const first = source("home", [aee8])
  let machines = applyMachines(first.from, first.payload, undefined, 0)
  state = applyMachinePresence(state, machines)
  assert.equal(state.byId["aee8-16"]!.machinePresence, "stopped")
  // The list's source fails over to a kernel that has not seen machine AEE8 yet: it is carried, Reconnecting.
  const next = source("other", [])
  machines = applyMachines(next.from, next.payload, machines, 1_000)
  assert.ok(machines.phase === "known" && "m-aee8" in machines.carried)
  state = applyMachinePresence(state, machines)
  assert.equal(state.byId["aee8-16"]!.machinePresence, "stopped", "carrying the machine does not undo what its own list confirmed")
  assert.equal(kernelAvailability(state.byId["aee8-16"]!).listed, false)
  assert.equal(connectivityLabel(kernelConnectivity(state.byId["aee8-16"]!)), "Offline")
  assert.equal(state.byId["aee8-2"]!.machinePresence, "reconnecting", "a running sibling is Reconnecting with its carried machine")
  assert.equal(kernelAvailability(state.byId["aee8-2"]!).listed, true)
  // Fresh membership replaces it: the new source names the kernel among the machine's live ones.
  const fresh = source("other", [{ ...aee8, kernels: [...aee8.kernels, { kernel_id: "aee8-16", local_protocol: current }] }])
  state = applyMachinePresence(state, applyMachines(fresh.from, fresh.payload, machines, 2_000))
  assert.equal(state.byId["aee8-16"]!.machinePresence, "online")
})

test("a source that drops hands its own machine over carried: its confirmed-stopped sibling is never offered on the way", async () => {
  // The live drill's order: "live" (machine 630-m, first in the directory) is the source while "home" is away; "home" never saw 630-m.
  const directory = new FakeDirectory()
  directory.entries = [
    entry("live", { displayName: "a live", machineId: "m-630" }),
    entry("home", { displayName: "b home", machineId: "m-home" }),
    entry("dead2", { displayName: "c dead2", machineId: "m-630", presence: "offline" }),
  ]
  const clock = virtualClock()
  const links = new Map<string, FakeLink>()
  const navigator = startNavigator({ directory, now: clock.now, schedule: clock.schedule, openKernelLink: id => {
    const link = new FakeLink(id)
    links.set(id, link)
    // Neither list names its own machine; home's names nothing of 630-m.
    link.machinesAnswer = () => ({ RemoteMachinesListed: { machines: id === "live" ? [{ machine_id: "m-home", display_name: "home", presence: "online", kernels: [{ kernel_id: "home", local_protocol: current }] }] : [], offline_machines: [] } })
    if (id === "live") link.setStatus({ state: "ready", protocol: current })
    return link
  } })
  const offered: string[] = []
  const stop = navigator.kernels.subscribe(() => { if (listedKernelIds(navigator.kernels.get()).includes(kernelId("dead2"))) offered.push(navigator.kernels.get().byId.dead2!.machinePresence) })
  try {
    await settle()
    assert.equal(navigator.kernels.get().byId.dead2!.machinePresence, "stopped")
    links.get("live")!.setStatus({ state: "reconnecting", reason: "relay dropped", attemptFailed: true }); await settle()
    links.get("home")!.setStatus({ state: "ready", protocol: current }); await settle()
    const machines = navigator.machines.get()
    assert.ok(machines.phase === "known" && machines.from === "home" && "m-630" in machines.carried, "the list now comes from home, and 630-m is carried")
    assert.equal(navigator.kernels.get().byId.dead2!.machinePresence, "stopped")
    assert.deepEqual(offered, [], "no picker offered the stopped kernel at any step of the failover")
    assert.deepEqual(listedKernelIds(navigator.kernels.get()), ["live", "home"], "the dropped source stays on offer, Reconnecting with its machine")
  } finally { stop(); await navigator.close() }
})

// Design K: a list's silence about a kernel is a stop verdict only once the kernel's own link has stayed down through the grace a
// dropped link gets (lastKnownKernelMs), and a verdict holds until fresh positive membership or heartbeat for that kernel.
function siblingsNavigator(data?: ReturnType<typeof createDataStore>) {
  const clock = virtualClock()
  const directory = new FakeDirectory()
  directory.entries = [
    entry("home", { displayName: "a home", machineId: "m-home", lastSeenAt: clock.now() }),
    entry("aee8-2", { displayName: "b aee8-2", machineId: "m-aee8", lastSeenAt: clock.now() }),
    entry("aee8-5", { displayName: "c aee8-5", machineId: "m-aee8", lastSeenAt: clock.now() }),
  ]
  const named = (ids: readonly string[]) => ({ ...aee8, kernels: ids.map(kernel_id => ({ kernel_id, local_protocol: current })) })
  let aee8Kernels: readonly string[] = ["aee8-2", "aee8-5"]
  const down = new Set<string>()
  const links = new Map<string, FakeLink>()
  const navigator = startNavigator({ directory, data, now: clock.now, schedule: clock.schedule, openKernelLink: id => {
    const link = new FakeLink(id)
    links.set(id, link)
    // home lists machine AEE8 with the kernels it reaches; aee8-2 never names its own machine (pinned remote_inventory.rs).
    link.machinesAnswer = () => ({ RemoteMachinesListed: { machines: id === "home" ? [named(aee8Kernels)] : [], offline_machines: [] } })
    link.setStatus(down.has(id) ? { state: "reconnecting", reason: "relay dropped", attemptFailed: true } : { state: "ready", protocol: current })
    return link
  } })
  /** The kernel drops from the relay: its link reconnects, and home's next list no longer names it. */
  const drop = async (id: string) => {
    down.add(id)
    links.get(id)!.setStatus({ state: "reconnecting", reason: "relay dropped", attemptFailed: true })
    if (id !== "home") {
      aee8Kernels = aee8Kernels.filter(kernel => kernel !== id)
      links.get("home")!.emit({ event: "remote_machines_changed", machines: [named(aee8Kernels)], offline_machines: [] } as never)
    }
    await settle()
  }
  const comeBack = async (id: string) => {
    down.delete(id)
    aee8Kernels = [...aee8Kernels, id]
    links.get("home")!.emit({ event: "remote_machines_changed", machines: [named(aee8Kernels)], offline_machines: [] } as never)
    links.get(id)!.setStatus({ state: "ready", protocol: current })
    await settle()
  }
  return { navigator, clock, directory, links, drop, comeBack }
}

test("a kernel that drops briefly while its sibling stays listed keeps its place in the pickers, Reconnecting, and comes back", async () => {
  const { navigator, clock, drop, comeBack } = siblingsNavigator()
  try {
    await settle()
    assert.deepEqual(listedKernelIds(navigator.kernels.get()), ["home", "aee8-2", "aee8-5"])
    await drop("aee8-5")
    for (const wait of [0, 10_000, 30_000]) {
      await clock.advance(wait)
      const b = navigator.kernels.get().byId["aee8-5"]!
      assert.notEqual(b.machinePresence, "stopped", `+${wait} ms: one list's silence inside the link's reconnect grace is no stop verdict`)
      assert.equal(kernelAvailability(b).listed, true, `+${wait} ms: every picker still offers it`)
      assert.equal(kernelRemovable({ connectivity: kernelConnectivity(b) }), wait >= 10_000 ? "confirm" : null, `+${wait} ms: Machines asks before removing a reconnecting kernel`)
    }
    assert.equal(connectivityLabel(kernelConnectivity(navigator.kernels.get().byId["aee8-5"]!)), "Reconnecting…")
    await comeBack("aee8-5")
    const b = navigator.kernels.get().byId["aee8-5"]!
    assert.equal(connectivityLabel(kernelConnectivity(b)), "Connected")
    assert.equal(b.machinePresence, "online")
    assert.deepEqual(listedKernelIds(navigator.kernels.get()), ["home", "aee8-2", "aee8-5"])
  } finally { await navigator.close() }
})

test("a kernel its running machine stops naming settles Offline once its link has stayed down through the reconnect grace", async () => {
  const { navigator, clock, drop } = siblingsNavigator()
  try {
    await settle()
    await drop("aee8-5")
    await clock.advance(lastKnownKernelMs - 1_000)
    assert.equal(connectivityLabel(kernelConnectivity(navigator.kernels.get().byId["aee8-5"]!)), "Reconnecting…", "still inside the grace")
    await clock.advance(2_000)
    const b = navigator.kernels.get().byId["aee8-5"]!
    assert.equal(b.machinePresence, "stopped", "absent from the list through the whole grace, its link never back: stopped")
    assert.equal(connectivityLabel(kernelConnectivity(b)), "Offline", "settled: no spinner")
    assert.deepEqual(kernelAvailability(b), { machineUp: true, shown: false, listed: false }, "in the Machines window under its machine; in no picker")
    assert.equal(kernelRemovable({ connectivity: kernelConnectivity(b) }), "plain")
    assert.deepEqual(listedKernelIds(navigator.kernels.get()), ["home", "aee8-2"])
  } finally { await navigator.close() }
})

test("failover to the stopped kernel's own machine keeps it hidden until a fresh heartbeat for it", async () => {
  const { navigator, clock, directory, drop } = siblingsNavigator()
  const offered: number[] = []
  try {
    await settle()
    await drop("aee8-5")
    await clock.advance(lastKnownKernelMs + 1_000)
    assert.equal(navigator.kernels.get().byId["aee8-5"]!.machinePresence, "stopped")
    const stop = navigator.kernels.subscribe(() => { if (listedKernelIds(navigator.kernels.get()).includes(kernelId("aee8-5"))) offered.push(clock.now()) })
    try {
      // home drops: its sole surviving sibling aee8-2 becomes the source, and its list never names its own machine.
      await drop("home")
      const machines = navigator.machines.get()
      assert.ok(machines.phase === "known" && machines.from === "aee8-2", "the list now comes from aee8-2")
      await clock.advance(30_000)
      const b = navigator.kernels.get().byId["aee8-5"]!
      assert.equal(b.machinePresence, "stopped", "a source with no membership for the machine does not clear the verdict (Cloud's heartbeat unchanged)")
      assert.equal(connectivityLabel(kernelConnectivity(b)), "Offline")
      assert.deepEqual(offered, [], "no picker offered it at any step of the failover")
    } finally { stop() }
    // A fresh heartbeat for the kernel itself is positive evidence: the verdict ends.
    directory.entries = directory.entries.map(item => item.kernelId === "aee8-5" ? { ...item, lastSeenAt: clock.now() } : item)
    directory.changed(); await settle(); await clock.advance(0)
    assert.notEqual(navigator.kernels.get().byId["aee8-5"]!.machinePresence, "stopped", "a fresh heartbeat ends the stopped verdict")
    assert.ok(listedKernelIds(navigator.kernels.get()).includes(kernelId("aee8-5")))
  } finally { await navigator.close() }
})

test("a fresh heartbeat for a stopped kernel outranks the older list that still omits it: offered again before the list catches up", async () => {
  const { navigator, clock, directory, links, drop } = siblingsNavigator()
  try {
    await settle()
    await drop("aee8-5")
    await clock.advance(lastKnownKernelMs + 1_000)
    assert.equal(navigator.kernels.get().byId["aee8-5"]!.machinePresence, "stopped")
    // home's list still names AEE8 with aee8-2 only when aee8-5's newer heartbeat reaches Cloud.
    const machines = navigator.machines.get()
    assert.ok(machines.phase === "known" && machines.from === "home" && machineKernelMembership(machines, "m-aee8", kernelId("aee8-5")) === "stopped")
    await clock.advance(5_000)
    directory.entries = directory.entries.map(item => item.kernelId === "aee8-5" ? { ...item, lastSeenAt: clock.now() } : item)
    directory.changed(); await settle(); await clock.advance(0)
    const b = navigator.kernels.get().byId["aee8-5"]!
    assert.notEqual(b.machinePresence, "stopped", "the newer heartbeat ends the verdict the older omission gave")
    assert.ok(listedKernelIds(navigator.kernels.get()).includes(kernelId("aee8-5")), "every picker offers it again")
    assert.notEqual(kernelRemovable({ connectivity: kernelConnectivity(b) }), "plain", "Machines does not remove it without asking")
    // home renews its list after that heartbeat, still without aee8-5: the newer omission speaks again.
    await clock.advance(1_000)
    links.get("home")!.emit({ event: "remote_machines_changed", machines: [{ ...aee8, kernels: [{ kernel_id: "aee8-2", local_protocol: current }] }], offline_machines: [] } as never)
    await settle()
    assert.equal(navigator.kernels.get().byId["aee8-5"]!.machinePresence, "stopped", "a list newer than the heartbeat decides again")
  } finally { await navigator.close() }
})

test("a reload keeps a stopped kernel stopped while Cloud repeats the heartbeat it was stopped against", async () => {
  const data = createDataStore({ principal: "p", persistence: null })
  const first = siblingsNavigator(data)
  await settle()
  await first.drop("aee8-5")
  await first.clock.advance(lastKnownKernelMs + 1_000)
  assert.equal(first.navigator.kernels.get().byId["aee8-5"]!.machinePresence, "stopped")
  await first.navigator.close()
  // The new page: Cloud's dashboard answers with the same online entry it had before the stop; no kernel has listed machines yet.
  const clock = virtualClock(first.clock.now() + 10_000)
  const directory = new FakeDirectory()
  directory.entries = first.directory.entries
  const links = new Map<string, FakeLink>()
  const navigator = startNavigator({ directory, data, now: clock.now, schedule: clock.schedule, openKernelLink: id => {
    const link = new FakeLink(id)
    links.set(id, link)
    // aee8-2 answers for its own machine, of which its list holds no membership; home stays silent.
    link.machinesAnswer = () => ({ RemoteMachinesListed: { machines: [], offline_machines: [] } })
    return link
  } })
  const offered: string[] = []
  const stop = navigator.kernels.subscribe(() => { if (listedKernelIds(navigator.kernels.get()).includes(kernelId("aee8-5"))) offered.push(String(navigator.machines.get().phase)) })
  try {
    assert.equal(connectivityLabel(kernelConnectivity(navigator.kernels.get().byId["aee8-5"]!)), "Offline", "first paint: the remembered Offline")
    await settle(); await clock.advance(0)
    const b = navigator.kernels.get().byId["aee8-5"]!
    assert.equal(b.machinePresence, "stopped", "the same heartbeat is not fresh: the remembered verdict stands")
    assert.equal(connectivityLabel(kernelConnectivity(b)), "Offline")
    links.get("aee8-2")!.setStatus({ state: "ready", protocol: current })
    await settle(); await clock.advance(1_000)
    const machines = navigator.machines.get()
    assert.ok(machines.phase === "known" && machines.from === "aee8-2", "the list now comes from aee8-2, with no membership for its own machine")
    assert.equal(navigator.kernels.get().byId["aee8-5"]!.machinePresence, "stopped")
    assert.deepEqual(offered, [], "no picker offered it before or after the machine list arrived")
    directory.entries = directory.entries.map(item => item.kernelId === "aee8-5" ? { ...item, lastSeenAt: clock.now() } : item)
    directory.changed(); await settle(); await clock.advance(0)
    assert.notEqual(navigator.kernels.get().byId["aee8-5"]!.machinePresence, "stopped", "a newer heartbeat still ends it")
  } finally { stop(); await navigator.close() }
})
