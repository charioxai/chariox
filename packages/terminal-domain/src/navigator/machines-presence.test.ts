// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { applyDirectory, applyLinkStatus, applyMachinePresence, connectivityLabel, kernelConnectivity, kernelIsListed, kernelIsShown, kernelMachineIsUp, listedKernelIds, noKernels } from "./kernels-store.js"
import { applyMachines, expireCarried, machinePresence, machineReconnectingWindowMs, noMachines, offlineMachines, readMachines } from "./machines-store.js"
import { KernelRefusal } from "../platform/kernel-link.js"
import { startNavigator } from "./navigator.js"
import { entry, FakeDirectory, FakeLink, kernelId, manualTimers, settle } from "./test-support.js"
import { webMinimumKernelProtocol } from "@chariox/kernel-transport/kernel-protocol-minimum"

/** A listed machine runs the kernel of the same name (machine `m-a` runs kernel `a`). */
const machine = (id: string, presence: "online" | "reconnecting" = "online") => ({ machine_id: id, display_name: `${id} name`, presence, kernels: [{ kernel_id: id.replace(/^m-/, "") }] })
const known = (machines: readonly ReturnType<typeof machine>[], offline: readonly { machine_id: string; display_name: string; last_seen_ms: number }[] = []) =>
  applyMachines(kernelId("home"), readMachines({ machines, offline_machines: offline })!)
const withMachines = (...ids: string[]) => applyDirectory(noKernels, ids.map(id => entry(id, { machineId: `m-${id}` })))

// A carried machine keeps no name of its own: when its reconnecting window ends it must not take its raw id as a name, so the Offline
// group names it from Cloud or as an unnamed computer.
test("a carried machine that expires into Offline has no name of its own, never its raw machine id", () => {
  const first = applyMachines(kernelId("home"), readMachines({ machines: [machine("m-x")], offline_machines: [] })!, noMachines, 0)
  const carried = applyMachines(kernelId("other"), readMachines({ machines: [], offline_machines: [] })!, first, 1000)
  const expired = expireCarried(carried, 1000 + machineReconnectingWindowMs)
  assert.ok(expired.phase === "known")
  assert.deepEqual(expired.carriedOffline.map(row => [row.machineId, row.name]), [["m-x", ""]])
})

test("a payload that is not the machine list is refused", () => {
  assert.equal(readMachines({ machines: [{ machine_id: "a", online: true }], offline_machines: [] }), null, "the old online flag is not a presence")
  assert.equal(readMachines({ machines: [] }), null)
  assert.ok(readMachines({ machines: [machine("a")], offline_machines: [] }))
})

test("a machine the kernel lists is online or reconnecting; any other is unlisted, and nothing is known before a kernel answers", () => {
  const state = known([machine("a"), machine("b", "reconnecting")], [{ machine_id: "c", display_name: "c name", last_seen_ms: 5 }])
  assert.equal(machinePresence(state, "a"), "online")
  assert.equal(machinePresence(state, "b"), "reconnecting")
  assert.equal(machinePresence(state, "c"), "unlisted", "offline is not listed")
  assert.equal(machinePresence(state, "gone"), "unlisted", "a removed machine is not listed")
  assert.equal(machinePresence(noMachines, "a"), "unknown")
  assert.equal(machinePresence(state, null), "unknown", "a kernel that names no machine is unknown")
})

test("the kernel's list decides what pickers offer, whatever the directory heartbeat says", () => {
  const directory = applyDirectory(noKernels, [entry("on", { machineId: "m-on" }), entry("re", { machineId: "m-re" }), entry("off", { machineId: "m-off" }), entry("stale", { machineId: "m-stale", presence: "online" })])
  const state = applyMachinePresence(directory, known([machine("m-on"), machine("m-re", "reconnecting")], [{ machine_id: "m-off", display_name: "off", last_seen_ms: 1 }]))
  assert.deepEqual(listedKernelIds(state), ["on", "re"], "offline and removed machines are in no picker even while their kernel is still being tried")
  assert.equal(kernelIsListed(state.byId.stale!), false)
})

test("a machine the relay lists whose kernel this browser cannot reach is up, but no picker offers it", () => {
  let state = applyMachinePresence(withMachines("a"), known([machine("m-a")]))
  state = { ...state, byId: { a: { ...state.byId.a!, connectivity: { state: "unreachable", reason: "x" } } }, order: state.order }
  assert.equal(kernelMachineIsUp(state.byId.a!), true, "the Machines window still shows it, with its trouble")
  assert.equal(kernelIsListed(state.byId.a!), false)
})

test("a machine the kernel still lists is never labelled Offline: Cloud's heartbeat is behind the kernel, which decides", () => {
  for (const presence of ["online", "reconnecting"] as const) {
    let state = applyDirectory(noKernels, [entry("a", { machineId: "m-a", presence: "offline", lastSeenAt: 1_000 })])
    state = applyMachinePresence(state, known([machine("m-a", presence)]))
    state = { ...state, byId: { a: { ...state.byId.a!, connectivity: { state: "offline" } } } }
    assert.equal(connectivityLabel(kernelConnectivity(state.byId.a!)), "Reconnecting…", presence)
  }
  const unlisted = applyMachinePresence(applyDirectory(noKernels, [entry("a", { machineId: "m-a" })]), known([]))
  assert.equal(connectivityLabel(kernelConnectivity({ ...unlisted.byId.a!, connectivity: { state: "offline" } })), "Offline", "a machine the kernel does not list keeps the directory's word")
})

test("before any kernel has answered nothing is hidden because of it", () => {
  const state = applyMachinePresence(withMachines("a", "b"), noMachines)
  assert.deepEqual(listedKernelIds(state), ["a", "b"])
})

test("a kernel with a ready link is online: the relay lists it now", () => {
  let state = withMachines("a")
  state = applyLinkStatus(state, kernelId("a"), { state: "ready", protocol: 1 }, 1)
  state = applyMachinePresence(state, known([], [{ machine_id: "m-a", display_name: "a", last_seen_ms: 1 }]))
  assert.equal(state.byId.a!.machinePresence, "online")
  assert.deepEqual(listedKernelIds(state), ["a"])
})

test("a machine that is online or reconnecting is offered even while its kernel link is not yet ready", () => {
  let state = applyMachinePresence(withMachines("a", "b"), known([machine("m-a"), machine("m-b", "reconnecting")]))
  assert.deepEqual(listedKernelIds(state), ["a", "b"], "a reconnecting machine stays listed")
  state = applyMachinePresence(state, known([machine("m-a")], [{ machine_id: "m-b", display_name: "b", last_seen_ms: 1 }]))
  assert.deepEqual(listedKernelIds(state), ["a"], "an offline one is not")
})

const home = (machines: unknown = { machines: [machine("m-a"), machine("m-b")], offline_machines: [] }) => {
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { machineId: "m-a" }), entry("b", { machineId: "m-b" })]
  const links = new Map([["a", new FakeLink(kernelId("a"))], ["b", new FakeLink(kernelId("b"))]])
  const timers = manualTimers()
  for (const link of links.values()) link.machinesAnswer = () => ({ RemoteMachinesListed: machines })
  const navigator = startNavigator({ directory, openKernelLink: id => links.get(id)!, schedule: timers.schedule })
  return { navigator, links, timers }
}

test("the Navigator reads the machine list from the first kernel of the directory that is connected and follows its change events", async () => {
  const { navigator, links } = home()
  try {
    await settle()
    assert.deepEqual(navigator.machines.get(), { phase: "unknown" })
    links.get("b")!.setStatus({ state: "ready", protocol: 1 })
    await settle()
    assert.equal(links.get("b")!.requests.filter(request => "ListRemoteMachines" in request).length, 1)
    assert.equal(navigator.machines.get().phase, "known")
    links.get("a")!.setStatus({ state: "ready", protocol: 1 })
    await settle()
    assert.equal(links.get("a")!.requests.filter(request => "ListRemoteMachines" in request).length, 1, "a, first in the directory, is the source once connected")
    assert.equal(links.get("b")!.requests.filter(request => "ListRemoteMachines" in request).length, 1, "one kernel is read at a time, not every connected one")
    links.get("a")!.emit({ event: "remote_machines_changed", machines: [machine("m-b")], offline_machines: [{ machine_id: "m-x", display_name: "x name", last_seen_ms: 7 }] } as never)
    const state = navigator.machines.get()
    assert.ok(state.phase === "known" && state.from === "a")
    assert.deepEqual(state.offline, [{ machineId: "m-x", name: "x name", lastSeenMs: 7, directory: null }])
    links.get("b")!.emit({ event: "remote_machines_changed", machines: [], offline_machines: [] } as never)
    assert.deepEqual(navigator.machines.get(), state, "an event of a kernel that is not the source changes nothing")
  } finally { await navigator.close() }
})

test("a machine the kernel says is offline leaves every picker without waiting for its own link to fail", async () => {
  const { navigator, links } = home({ machines: [machine("m-b")], offline_machines: [{ machine_id: "m-a", display_name: "a name", last_seen_ms: 7 }] })
  try {
    await settle()
    links.get("b")!.setStatus({ state: "ready", protocol: 1 })
    await settle()
    assert.deepEqual(listedKernelIds(navigator.kernels.get()), ["b"])
  } finally { await navigator.close() }
})

test("the machine list is read again on a pause when the kernel's answer fails", async () => {
  const { navigator, links, timers } = home()
  const link = links.get("a")!
  let attempts = 0
  link.machinesAnswer = () => attempts++ === 0 ? new Error("kernel busy") : { RemoteMachinesListed: { machines: [machine("m-a")], offline_machines: [] } }
  try {
    await settle()
    link.setStatus({ state: "ready", protocol: 1 })
    await settle()
    assert.equal(navigator.machines.get().phase, "unknown")
    timers.fire(); await settle()
    assert.equal(navigator.machines.get().phase, "known")
  } finally { await navigator.close() }
})

test("removing a machine asks the connected kernel, reads the list again and shows the kernel's answer", async () => {
  const { navigator, links } = home({ machines: [machine("m-b")], offline_machines: [{ machine_id: "m-a", display_name: "a name", last_seen_ms: 7 }] })
  const link = links.get("b")!
  try {
    await settle()
    assert.deepEqual(await navigator.forgetMachine("m-a"), { changed: false, reason: "No other connected machine can remove this machine. Connect one and try again." })
    link.setStatus({ state: "ready", protocol: 1 })
    await settle()
    link.machinesAnswer = request => "ListRemoteMachines" in request ? { RemoteMachinesListed: { machines: [machine("m-b")], offline_machines: [] } }
      : { RemoteMachineForgotten: { machine_id: "m-a", display_name: "a name" } }
    assert.deepEqual(await navigator.forgetMachine("m-a"), { changed: true })
    await settle()
    assert.deepEqual(link.requests.find(request => "ForgetRemoteMachine" in request), { ForgetRemoteMachine: { machine_ref: "m-a" } })
    const state = navigator.machines.get()
    assert.ok(state.phase === "known" && state.offline.length === 0)
  } finally { await navigator.close() }
})

test("a kernel that refuses the machine list is not asked again; the next connected kernel is", async () => {
  const { navigator, links, timers } = home()
  const refusing = links.get("a")!
  refusing.machinesAnswer = () => new KernelRefusal("user `viewer` cannot perform `use this kernel outside a room`")
  try {
    await settle()
    refusing.setStatus({ state: "ready", protocol: 1 })
    await settle()
    assert.deepEqual(navigator.machines.get(), { phase: "unknown" }, "a kernel that refuses says nothing")
    timers.fire(); await settle()
    assert.equal(refusing.requests.filter(request => "ListRemoteMachines" in request).length, 1, "a refusal is not retried")
    links.get("b")!.setStatus({ state: "ready", protocol: 1 })
    await settle()
    assert.equal(navigator.machines.get().phase, "known", "another connected kernel answers")
  } finally { await navigator.close() }
})

test("a removal whose Cloud unlink fails leaves the machine removable, and Remove can be tried again", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { machineId: "m-a" }), entry("b", { machineId: "m-b" })]
  const links = new Map([["a", new FakeLink(kernelId("a"))], ["b", new FakeLink(kernelId("b"))]])
  let listing: unknown = { machines: [machine("m-b")], offline_machines: [{ machine_id: "m-a", display_name: "a name", last_seen_ms: 7 }] }
  for (const link of links.values()) link.machinesAnswer = request => {
    if ("ForgetRemoteMachine" in request) listing = { machines: [machine("m-b")], offline_machines: [] }
    return "ListRemoteMachines" in request ? { RemoteMachinesListed: listing } : { RemoteMachineForgotten: { machine_id: "m-a", display_name: "a name" } }
  }
  let unlinkFails = true
  const navigator = startNavigator({ directory: { list: () => directory.list(), onChanged: listener => directory.onChanged(listener), forget: async () => { if (unlinkFails) throw new Error("Cloud is unavailable") } }, openKernelLink: id => links.get(id)! })
  try {
    await settle()
    links.get("b")!.setStatus({ state: "ready", protocol: 1 })
    await settle()
    assert.deepEqual(await navigator.forgetMachine("m-a"), { changed: false, reason: "Cloud is unavailable" })
    await settle()
    const state = navigator.machines.get()
    assert.ok(state.phase === "known" && state.offline.length === 1, "the Offline row stays, so Remove can be tried again")
    unlinkFails = false
    assert.deepEqual(await navigator.forgetMachine("m-a"), { changed: true })
    await settle()
    const after = navigator.machines.get()
    assert.ok(after.phase === "known" && after.offline.length === 0)
  } finally { await navigator.close() }
})

test("removing an offline machine works via Cloud directory even when no kernel is connected", async () => {
  const directory = new FakeDirectory()
  directory.entries = [
    entry("a1", { machineId: "m-a", presence: "offline" }),
    entry("a2", { machineId: "m-a", presence: "offline" }),
    entry("b", { machineId: "m-b", presence: "online" }),
  ]
  const links = new Map([
    ["a1", new FakeLink(kernelId("a1"))],
    ["a2", new FakeLink(kernelId("a2"))],
    ["b", new FakeLink(kernelId("b"))],
  ])
  const forgotten: string[] = []
  let failUnlink = false
  const navigator = startNavigator({
    directory: {
      list: () => directory.list(),
      onChanged: listener => directory.onChanged(listener),
      forget: async id => {
        if (failUnlink) throw new Error("Cloud is unavailable")
        forgotten.push(id)
        directory.entries = directory.entries.filter(item => item.kernelId !== id)
      },
    },
    openKernelLink: id => links.get(id)!,
  })
  try {
    await settle()
    // No kernel is connected yet; m-b is still online/connecting so it must not be removed.
    assert.deepEqual(
      await navigator.forgetMachine("m-b"),
      { changed: false, reason: "This machine is no longer offline. Refresh the machine list and try again." },
    )
    assert.deepEqual(forgotten, [])
    // A machine with no Cloud kernel registrations cannot be removed without a connected kernel.
    assert.deepEqual(
      await navigator.forgetMachine("m-private"),
      { changed: false, reason: "No other connected machine can remove this machine. Connect one and try again." },
    )
    // A Cloud unlink failure keeps the registrations so Remove can be retried.
    failUnlink = true
    assert.deepEqual(await navigator.forgetMachine("m-a"), { changed: false, reason: "Cloud is unavailable" })
    assert.deepEqual(navigator.kernels.get().order, ["a1", "a2", "b"])
    failUnlink = false
    // Removing offline machine m-a forgets all its Cloud kernel registrations cleanly.
    assert.deepEqual(await navigator.forgetMachine("m-a"), { changed: true })
    await settle()
    assert.deepEqual(forgotten, ["a1", "a2"])
    assert.deepEqual(navigator.kernels.get().order, ["b"])
  } finally { await navigator.close() }
})

test("removing an offline machine after the source kernel disconnects unlinks its Cloud kernels and clears machines state", async () => {
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { machineId: "m-a" }), entry("b", { machineId: "m-b" })]
  const links = new Map([["a", new FakeLink(kernelId("a"))], ["b", new FakeLink(kernelId("b"))]])
  const cloud = "https://cloud.test/account/realm"
  links.get("b")!.machinesAnswer = () => ({
    RemoteMachinesListed: {
      directory: cloud,
      machines: [],
      offline_machines: [
        { machine_id: "m-a", display_name: "a name", last_seen_ms: 7, directory: cloud },
        { machine_id: "m-private", display_name: "private name", last_seen_ms: 5, directory: null },
      ],
    },
  })
  const forgotten: string[] = []
  const navigator = startNavigator({
    directory: {
      list: () => directory.list(),
      onChanged: listener => directory.onChanged(listener),
      forget: async id => {
        forgotten.push(id)
        directory.entries = directory.entries.filter(item => item.kernelId !== id)
      },
    },
    openKernelLink: id => links.get(id)!,
  })
  try {
    await settle()
    links.get("b")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    await settle()
    // Now the only connected kernel drops; no kernel is ready anymore.
    links.get("b")!.setStatus({ state: "reconnecting", reason: "relay dropped" })
    await settle()
    // Private-relay offline machine has no Cloud registration, so it still requires a connected kernel.
    assert.deepEqual(
      await navigator.forgetMachine("m-private"),
      { changed: false, reason: "No other connected machine can remove this machine. Connect one and try again." },
    )
    // Cloud offline machine m-a can be removed via Cloud directory forget and leaves machines state cleanly.
    assert.deepEqual(await navigator.forgetMachine("m-a"), { changed: true })
    await settle()
    assert.deepEqual(forgotten, ["a"])
    assert.equal(navigator.kernels.get().byId.a, undefined)
    const state = navigator.machines.get()
    assert.ok(state.phase === "known")
    assert.deepEqual(state.offline.map(machine => machine.machineId), ["m-private"])
  } finally { await navigator.close() }
})

test("a machine list read that a replay gap interrupts is read again, and the newer list wins", async () => {
  const { navigator, links } = home({ machines: [machine("m-a"), machine("m-b")], offline_machines: [] })
  const link = links.get("b")!
  try {
    await settle()
    link.setStatus({ state: "ready", protocol: 1 })
    await settle()
    const lists = (): number => link.requests.filter(request => "ListRemoteMachines" in request).length
    const before = lists()
    let release: (answer: unknown) => void = () => {}
    let asked = 0
    link.machinesAnswer = () => asked++ === 0
      ? new Promise(resolve => { release = resolve })
      : { RemoteMachinesListed: { machines: [machine("m-b")], offline_machines: [{ machine_id: "m-a", display_name: "a name", last_seen_ms: 7 }] } }
    link.emit({ event: "replay_gap" } as never)
    await settle()
    link.emit({ event: "replay_gap" } as never)
    release({ RemoteMachinesListed: { machines: [machine("m-a"), machine("m-b")], offline_machines: [] } })
    await settle()
    assert.equal(lists() - before, 2, "a follow-up read happened after the first settled")
    const state = navigator.machines.get()
    assert.ok(state.phase === "known" && state.offline.length === 1, "the newer list wins over the pre-gap reply")
  } finally { await navigator.close() }
})

// L12: the protocol of a remote kernel comes from its own relay registration, as the connected kernel's machine list carries it.
test("a remote kernel the machine list names below the web's protocol, or with none, is Update needed in every list", async () => {
  const withKernel = (kernel: { kernel_id: string; local_protocol?: number }) => ({ machines: [{ ...machine("m-a"), kernels: [kernel] }, machine("m-b")], offline_machines: [] })
  const { navigator, links } = home(withKernel({ kernel_id: "a", local_protocol: 1005 }))
  const b = links.get("b")!
  try {
    await settle()
    b.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    await settle()
    assert.deepEqual(navigator.kernels.get().byId[kernelId("a")]!.connectivity, { state: "needs-update", protocol: 1005 })
    assert.deepEqual(listedKernelIds(navigator.kernels.get()), ["b"], "it cannot be chosen")
    assert.ok(kernelIsShown(navigator.kernels.get().byId[kernelId("a")]!), "but every list shows it, saying Update needed")
    b.emit({ event: "remote_machines_changed", ...withKernel({ kernel_id: "a" }) } as never); await settle()
    assert.deepEqual(navigator.kernels.get().byId[kernelId("a")]!.connectivity, { state: "needs-update", protocol: null }, "a kernel too old to register its protocol")
    b.emit({ event: "remote_machines_changed", ...withKernel({ kernel_id: "a", local_protocol: webMinimumKernelProtocol }) } as never); await settle()
    assert.notEqual(navigator.kernels.get().byId[kernelId("a")]!.connectivity.state, "needs-update", "an updated kernel is tried again")
  } finally { await navigator.close() }
})

// Row 464: the open page follows a kernel that registers again, whether or not the source kernel's change event reaches it.
const reregistering = (protocol: number | null) => ({ machines: [{ ...machine("m-a"), kernels: [{ kernel_id: "a", ...protocol === null ? {} : { local_protocol: protocol } }] }, machine("m-b")], offline_machines: [] })
const reregisterHome = (visibility?: { visible(): boolean; onChange(listener: () => void): () => void }) => {
  const directory = new FakeDirectory()
  directory.entries = [entry("a", { machineId: "m-a", lastSeenAt: 1_000 }), entry("b", { machineId: "m-b", lastSeenAt: 1_000 })]
  const links = new Map([["a", new FakeLink(kernelId("a"))], ["b", new FakeLink(kernelId("b"))]])
  let listed: unknown = reregistering(1013)
  for (const link of links.values()) link.machinesAnswer = () => ({ RemoteMachinesListed: listed })
  const navigator = startNavigator({ directory, openKernelLink: id => links.get(id)!, schedule: manualTimers().schedule, ...visibility ? { visibility } : {} })
  const lists = () => links.get("b")!.requests.filter(request => "ListRemoteMachines" in request).length
  return { navigator, directory, links, lists, relist: (next: unknown) => { listed = next } }
}
const stateOfA = (navigator: { kernels: { get(): { byId: Record<string, { connectivity: { state: string } }> } } }) => navigator.kernels.get().byId.a!.connectivity.state

test("a kernel that registers again at the web's protocol leaves Update needed when the directory shows it alive, though no change event arrived", async () => {
  const { navigator, directory, links, lists, relist } = reregisterHome()
  try {
    await settle()
    links.get("b")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    links.get("a")!.setStatus({ state: "needs-update", protocol: 1013 })
    await settle()
    assert.equal(stateOfA(navigator), "needs-update")
    const before = lists()
    relist(reregistering(webMinimumKernelProtocol))
    directory.entries = [entry("a", { machineId: "m-a", lastSeenAt: 2_000 }), entry("b", { machineId: "m-b", lastSeenAt: 2_000 })]
    directory.changed(); await settle()
    assert.equal(lists() - before, 1, "the source kernel is asked for its list once")
    assert.notEqual(stateOfA(navigator), "needs-update")
  } finally { await navigator.close() }
})

test("a heartbeat of a kernel that is not Update needed does not ask for the list", async () => {
  const { navigator, directory, links, lists } = reregisterHome()
  try {
    await settle()
    links.get("b")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    links.get("a")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    await settle()
    const before = lists()
    directory.entries = [entry("a", { machineId: "m-a", lastSeenAt: 2_000 }), entry("b", { machineId: "m-b", lastSeenAt: 2_000 })]
    directory.changed(); await settle()
    assert.equal(lists() - before, 0)
  } finally { await navigator.close() }
})

test("a page that was hidden reads the machine list when it is shown again", async () => {
  let visible = false
  const listeners = new Set<() => void>()
  const { navigator, links, lists, relist } = reregisterHome({ visible: () => visible, onChange: listener => { listeners.add(listener); return () => { listeners.delete(listener) } } })
  try {
    await settle()
    links.get("b")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    links.get("a")!.setStatus({ state: "needs-update", protocol: 1013 })
    await settle()
    const before = lists()
    relist(reregistering(webMinimumKernelProtocol))
    await settle()
    assert.equal(lists() - before, 0, "nothing is read for a page nobody sees")
    visible = true
    for (const listener of [...listeners]) listener()
    await settle()
    assert.equal(lists() - before, 1)
    assert.notEqual(stateOfA(navigator), "needs-update")
  } finally { await navigator.close() }
})

test("offlineMachines breaks equal lastSeenMs ties deterministically by name then machineId regardless of report order", () => {
  const kernels = applyDirectory(noKernels, [
    entry("home", { machineId: "m-home" }),
    entry("k-z", { machineId: "m-z", presence: "offline" }),
    entry("k-a", { machineId: "m-a", presence: "offline" }),
    entry("k-b", { machineId: "m-b", presence: "offline" }),
  ])
  const sameTs = 1_700_000_000_000
  const state = known([machine("m-home")], [
    { machine_id: "m-z", display_name: "zebra", last_seen_ms: sameTs },
    { machine_id: "m-b", display_name: "mac", last_seen_ms: sameTs },
    { machine_id: "m-a", display_name: "mac", last_seen_ms: sameTs },
  ])
  assert.deepEqual(
    offlineMachines(state, kernels).map(row => [row.name, row.machineId]),
    [["mac", "m-a"], ["mac", "m-b"], ["zebra", "m-z"]],
  )
})

test("row 1881: ListRemoteMachines refused with device_locked recovers immediately on unlock, while permanent refusal stays refused", async () => {
  const timers = manualTimers()
  const directory = new FakeDirectory()
  directory.entries = [entry("phone", { machineId: "m-phone" })]
  let locked = true
  let listCalls = 0
  const links = new Map<string, FakeLink>()
  const navigator = startNavigator({
    directory,
    schedule: timers.schedule,
    openKernelLink: id => {
      const link = new FakeLink(id)
      link.machinesAnswer = () => {
        listCalls += 1
        if (locked) {
          return Object.assign(new KernelRefusal("This device is locked. Enter your PIN to unlock."), { code: "device_locked", retryable: false })
        }
        return { RemoteMachinesListed: { machines: [machine("m-phone"), machine("m-mac")], offline_machines: [] } }
      }
      links.set(id, link)
      return link
    },
  })
  try {
    await settle()
    const link = links.get("phone")!
    link.setStatus({ state: "ready", protocol: 1051 })
    await settle()
    assert.equal(listCalls, 1, "initial read tried once while locked")
    assert.equal(navigator.machines.get().phase, "unknown", "machine list stays unknown while locked")

    // Advancing time while still locked must not poll ListRemoteMachines.
    timers.fire(); await settle()
    assert.equal(listCalls, 1, "device_locked must not spin-retry ListRemoteMachines while locked")

    // Unlock arrives on the single resource feed (device_area { area: "lock" }).
    locked = false
    link.emit({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "lock-2",
      body: {
        snapshot: {
          data: {
            result: {
              op: "lock",
              lock: {
                pin_configured: true,
                locked: false,
                chariox_locked: false,
                shell_locked: false,
                screen_blanked: false,
                failed_attempts: 0,
                enforced_for_client: true,
              },
            },
          },
        },
      },
    } as never)
    await settle()
    assert.equal(listCalls, 2, "unlock immediately retries ListRemoteMachines")
    assert.equal(navigator.machines.get().phase, "known")
    assert.equal(machinePresence(navigator.machines.get(), "m-mac"), "online")
  } finally { await navigator.close() }

  // A permanent non-lock refusal (e.g. collaborator) must remain refused after an unlock event.
  const permTimers = manualTimers()
  const permDirectory = new FakeDirectory()
  permDirectory.entries = [entry("guest", { machineId: "m-guest" })]
  let permCalls = 0
  const permLinks = new Map<string, FakeLink>()
  const permNav = startNavigator({
    directory: permDirectory,
    schedule: permTimers.schedule,
    openKernelLink: id => {
      const link = new FakeLink(id)
      link.machinesAnswer = () => {
        permCalls += 1
        return Object.assign(new KernelRefusal("user `viewer` cannot perform `list machines`"), { code: "permission_denied", retryable: false })
      }
      permLinks.set(id, link)
      return link
    },
  })
  try {
    await settle()
    const link = permLinks.get("guest")!
    link.setStatus({ state: "ready", protocol: 1051 })
    await settle()
    assert.equal(permCalls, 1)
    link.emit({
      event: "kernel_resource_changed",
      resource: "device_area",
      params: { area: "lock" },
      revision: "lock-2",
      body: { snapshot: { data: { result: { op: "lock", lock: { pin_configured: false, locked: false, chariox_locked: false, shell_locked: false, screen_blanked: false, failed_attempts: 0, enforced_for_client: false } } } } },
    } as never)
    await settle()
    assert.equal(permCalls, 1, "non-lock permanent refusal must not retry on unlock")
  } finally { await permNav.close() }
})

test("row 2325: undoing removal of an offline machine restores it on connected kernels via removal.machineId and brings it back into offlineMachines", async () => {
  const cloud = "https://cloud.test/account/realm"
  const directory = new FakeDirectory()
  const offlineEntry = entry("old", { machineId: "m-old", machineName: "old-mac", presence: "offline", lastSeenAt: 7 })
  directory.entries = [
    entry("home", { machineId: "m-home", machineName: "studio" }),
    entry("sib", { machineId: "m-sib", machineName: "sibling" }),
    offlineEntry,
  ]
  const links = new Map([
    ["home", new FakeLink(kernelId("home"))],
    ["sib", new FakeLink(kernelId("sib"))],
    ["old", new FakeLink(kernelId("old"))],
  ])
  const remembered = { machine_id: "m-old", display_name: "old-mac", last_seen_ms: 7, directory: cloud }
  let homeOffline = [remembered]
  let homeForgotten: typeof remembered | null = null
  links.get("home")!.machinesAnswer = request => {
    if ("ListRemoteMachines" in request) return { RemoteMachinesListed: { directory: cloud, machines: [machine("m-sib")], offline_machines: homeOffline } }
    if ("ForgetRemoteMachine" in request) {
      const ref = (request.ForgetRemoteMachine as { machine_ref: string }).machine_ref
      assert.equal(ref, "m-old")
      homeForgotten = homeOffline.find(item => item.machine_id === ref) ?? null
      homeOffline = homeOffline.filter(item => item.machine_id !== ref)
      return { RemoteMachineForgotten: { machine_id: ref, display_name: "old-mac" } }
    }
    if ("ApproveRemoteMachine" in request) {
      const { machine_ref, forgotten_only } = request.ApproveRemoteMachine as { machine_ref: string; forgotten_only?: boolean }
      assert.equal(forgotten_only, true)
      if (!homeForgotten || homeForgotten.machine_id !== machine_ref) {
        return Object.assign(new Error(`no machine named \`${machine_ref}\` was forgotten on this kernel`), { code: "local_transport_error" })
      }
      homeOffline = [homeForgotten]
      homeForgotten = null
      return { RemoteMachineApproved: { machine: { machine_id: machine_ref, display_name: "old-mac", presence: "reconnecting", trust_status: "approved", pending: false } } }
    }
    return {}
  }
  // Sibling never knew m-old and refuses forgotten_only restore with the standard not-forgotten transport error.
  links.get("sib")!.machinesAnswer = request => {
    if ("ListRemoteMachines" in request) return { RemoteMachinesListed: { directory: cloud, machines: [machine("m-home")], offline_machines: [] } }
    if ("ApproveRemoteMachine" in request) {
      const { machine_ref } = request.ApproveRemoteMachine as { machine_ref: string }
      return Object.assign(new Error(`no machine named \`${machine_ref}\` was forgotten on this kernel`), { code: "local_transport_error" })
    }
    return {}
  }
  const pending: { targetId: string; kernelName: string; removedAt: string; undoUntil: string; machineId?: string }[] = []
  const navigator = startNavigator({
    directory: {
      list: () => directory.list(),
      onChanged: listener => directory.onChanged(listener),
      forget: async id => {
        const item = directory.entries.find(e => e.kernelId === id)
        directory.entries = directory.entries.filter(e => e.kernelId !== id)
        pending.push({
          targetId: `target-${id}`,
          kernelName: item?.machineName ?? id,
          removedAt: "2027-01-01T14:00:00.000Z",
          undoUntil: "2027-01-02T14:00:00.000Z",
          machineId: "m-old",
        })
      },
      listPendingRemovals: async () => pending.map(item => ({ ...item })),
      undoRemoval: async removal => {
        const idx = pending.findIndex(item => item.targetId === removal.targetId)
        assert.notEqual(idx, -1)
        pending.splice(idx, 1)
        directory.entries = [...directory.entries, offlineEntry]
      },
    },
    openKernelLink: id => links.get(id)!,
  })
  try {
    await settle()
    links.get("home")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    links.get("sib")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    await settle()
    assert.deepEqual(offlineMachines(navigator.machines.get(), navigator.kernels.get()).map(m => m.machineId), ["m-old"])

    assert.deepEqual(await navigator.forgetMachine("m-old"), { changed: true })
    await settle()
    assert.deepEqual(offlineMachines(navigator.machines.get(), navigator.kernels.get()), [])
    assert.equal(pending.length, 1)

    await navigator.undoKernelRemoval!(pending[0]!)
    await settle()
    assert.deepEqual(
      links.get("home")!.requests.filter(request => "ApproveRemoteMachine" in request),
      [{ ApproveRemoteMachine: { machine_ref: "m-old", forgotten_only: true } }],
      "connected kernel must receive forgotten_only restore",
    )
    assert.deepEqual(
      offlineMachines(navigator.machines.get(), navigator.kernels.get()).map(m => m.machineId),
      ["m-old"],
      "Undo must bring the offline machine back into offlineMachines",
    )

    // When the restored offline machine later comes back online, it transitions cleanly from Offline to Online.
    links.get("home")!.emit({
      event: "remote_machines_changed",
      directory: cloud,
      machines: [machine("m-sib"), machine("m-old")],
      offline_machines: [],
    } as never)
    await settle()
    assert.deepEqual(offlineMachines(navigator.machines.get(), navigator.kernels.get()), [])
    assert.equal(machinePresence(navigator.machines.get(), "m-old"), "online")
  } finally { await navigator.close() }
})

test("row 2325: undoKernelRemoval restores only removal.machineId and never another newly linked forgotten machine", async () => {
  const cloud = "https://cloud.test/account/realm"
  const directory = new FakeDirectory()
  const targetEntry = entry("old-a", { machineId: "m-a", machineName: "mac-a", presence: "offline", lastSeenAt: 7 })
  const bystanderEntry = entry("old-b", { machineId: "m-b", machineName: "mac-b", presence: "offline", lastSeenAt: 6 })
  directory.entries = [entry("home", { machineId: "m-home", machineName: "studio" })]
  const links = new Map([
    ["home", new FakeLink(kernelId("home"))],
    ["old-a", new FakeLink(kernelId("old-a"))],
    ["old-b", new FakeLink(kernelId("old-b"))],
  ])
  links.get("home")!.machinesAnswer = request => {
    if ("ListRemoteMachines" in request) return { RemoteMachinesListed: { directory: cloud, machines: [], offline_machines: [] } }
    if ("ApproveRemoteMachine" in request) {
      const { machine_ref } = request.ApproveRemoteMachine as { machine_ref: string }
      return { RemoteMachineApproved: { machine: { machine_id: machine_ref, display_name: machine_ref, presence: "reconnecting", trust_status: "approved", pending: false } } }
    }
    return {}
  }
  const pending = [{
    targetId: "target-old-a",
    kernelName: "mac-a",
    machineId: "m-a",
    removedAt: "2027-01-01T14:00:00.000Z",
    undoUntil: "2027-01-02T14:00:00.000Z",
  }]
  const navigator = startNavigator({
    directory: {
      list: () => directory.list(),
      onChanged: listener => directory.onChanged(listener),
      forget: async () => {},
      listPendingRemovals: async () => pending.map(item => ({ ...item })),
      undoRemoval: async () => {
        pending.length = 0
        // Simulate another previously forgotten machine (m-b) also appearing in the same directory read.
        directory.entries = [...directory.entries, targetEntry, bystanderEntry]
      },
    },
    openKernelLink: id => links.get(id)!,
  })
  try {
    await settle()
    links.get("home")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    await settle()

    await navigator.undoKernelRemoval!(pending[0]!)
    await settle()
    assert.deepEqual(
      links.get("home")!.requests.filter(request => "ApproveRemoteMachine" in request),
      [{ ApproveRemoteMachine: { machine_ref: "m-a", forgotten_only: true } }],
      "Undo must only restore removal.machineId, never another newly appearing kernel's machine",
    )
  } finally { await navigator.close() }
})

test("row 2325: undoKernelRemoval surfaces restore failure naming the machine and keeps Cloud removal intact for retry", async () => {
  const cloud = "https://cloud.test/account/realm"
  const directory = new FakeDirectory()
  const offlineEntry = entry("old", { machineId: "m-old", machineName: "old-mac", presence: "offline", lastSeenAt: 7 })
  directory.entries = [entry("home", { machineId: "m-home", machineName: "studio" })]
  const links = new Map([
    ["home", new FakeLink(kernelId("home"))],
    ["old", new FakeLink(kernelId("old"))],
  ])
  let locked = true
  let homeOffline: { machine_id: string; display_name: string; last_seen_ms: number; directory: string }[] = []
  links.get("home")!.machinesAnswer = request => {
    if ("ListRemoteMachines" in request) return { RemoteMachinesListed: { directory: cloud, machines: [], offline_machines: homeOffline } }
    if ("ApproveRemoteMachine" in request) {
      if (locked) return Object.assign(new Error("Unlock this device first."), { code: "device_locked" })
      homeOffline = [{ machine_id: "m-old", display_name: "old-mac", last_seen_ms: 7, directory: cloud }]
      return { RemoteMachineApproved: { machine: { machine_id: "m-old", display_name: "old-mac", presence: "reconnecting", trust_status: "approved", pending: false } } }
    }
    return {}
  }
  const pending = [{
    targetId: "target-old",
    kernelName: "old-mac",
    machineId: "m-old",
    removedAt: "2027-01-01T14:00:00.000Z",
    undoUntil: "2027-01-02T14:00:00.000Z",
  }]
  let cloudUndone = 0
  const navigator = startNavigator({
    directory: {
      list: () => directory.list(),
      onChanged: listener => directory.onChanged(listener),
      forget: async () => {},
      listPendingRemovals: async () => pending.map(item => ({ ...item })),
      undoRemoval: async removal => {
        cloudUndone += 1
        const idx = pending.findIndex(item => item.targetId === removal.targetId)
        assert.notEqual(idx, -1)
        pending.splice(idx, 1)
        directory.entries = [...directory.entries, offlineEntry]
      },
    },
    openKernelLink: id => links.get(id)!,
  })
  try {
    await settle()
    links.get("home")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    await settle()

    // First attempt while kernel is locked must fail naming old-mac and keep the Cloud pending removal intact.
    await assert.rejects(
      () => navigator.undoKernelRemoval!(pending[0]!),
      (error: unknown) => error instanceof Error && error.message.includes("old-mac"),
      "restore failure must name the machine that was not restored",
    )
    assert.equal(cloudUndone, 0, "Cloud removal must stay pending when kernel restore fails so Undo can be retried")
    assert.equal(pending.length, 1)

    // After unlocking, pressing Undo again succeeds and restores old-mac into offlineMachines.
    locked = false
    await navigator.undoKernelRemoval!(pending[0]!)
    await settle()
    assert.equal(cloudUndone, 1)
    assert.equal(pending.length, 0)
    assert.deepEqual(offlineMachines(navigator.machines.get(), navigator.kernels.get()).map(m => m.machineId), ["m-old"])
  } finally { await navigator.close() }
})

test("row 2325: undoing removal of an online or reconnecting machine never sends ApproveRemoteMachine", async () => {
  const cloud = "https://cloud.test/account/realm"
  const directory = new FakeDirectory()
  const ghostEntry = entry("ghost", { machineId: "m-ghost", machineName: "ghost-mac", presence: "offline", lastSeenAt: 10 })
  const liveEntry = entry("live", { machineId: "m-live", machineName: "live-mac", presence: "online", lastSeenAt: 10 })
  directory.entries = [entry("home", { machineId: "m-home", machineName: "studio" }), ghostEntry, liveEntry]
  const links = new Map([
    ["home", new FakeLink(kernelId("home"))],
    ["ghost", new FakeLink(kernelId("ghost"))],
    ["live", new FakeLink(kernelId("live"))],
  ])
  links.get("home")!.machinesAnswer = () => ({
    RemoteMachinesListed: {
      directory: cloud,
      machines: [machine("m-ghost", "reconnecting"), machine("m-live", "online")],
      offline_machines: [],
    },
  })
  const pending: { targetId: string; kernelName: string; removedAt: string; undoUntil: string; machineId?: string }[] = []
  const restoredByTarget = new Map<string, ReturnType<typeof entry>>()
  const navigator = startNavigator({
    directory: {
      list: () => directory.list(),
      onChanged: listener => directory.onChanged(listener),
      forget: async id => {
        const item = directory.entries.find(e => e.kernelId === id)!
        directory.entries = directory.entries.filter(e => e.kernelId !== id)
        const targetId = `target-${id}`
        restoredByTarget.set(targetId, item)
        pending.push({
          targetId,
          kernelName: item.machineName ?? id,
          removedAt: "2027-01-01T14:00:00.000Z",
          undoUntil: "2027-01-02T14:00:00.000Z",
          machineId: item.machineId ?? undefined,
        })
      },
      listPendingRemovals: async () => pending.map(item => ({ ...item })),
      undoRemoval: async removal => {
        const idx = pending.findIndex(item => item.targetId === removal.targetId)
        pending.splice(idx, 1)
        const item = restoredByTarget.get(removal.targetId)
        if (item) directory.entries = [...directory.entries, item]
      },
    },
    openKernelLink: id => links.get(id)!,
  })
  try {
    await settle()
    links.get("home")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    links.get("live")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    await settle()

    assert.deepEqual(await navigator.forgetKernel(kernelId("ghost")), { changed: true })
    await settle()
    await navigator.undoKernelRemoval!(pending[0]!)
    await settle()

    assert.deepEqual(await navigator.forgetKernel(kernelId("live")), { changed: true })
    await settle()
    await navigator.undoKernelRemoval!(pending[0]!)
    await settle()

    assert.deepEqual(
      links.get("home")!.requests.filter(request => "ApproveRemoteMachine" in request),
      [],
      "online and reconnecting Undo must not send ApproveRemoteMachine",
    )
  } finally { await navigator.close() }
})

test("row 2325: undoKernelRemoval skips shared kernels so a connected shared Room kernel never blocks Undo", async () => {
  const cloud = "https://cloud.test/account/realm"
  const directory = new FakeDirectory()
  const oldMac = entry("old", { machineId: "m-old", machineName: "old-mac", presence: "offline", lastSeenAt: 10 })
  const sharedPeer = entry("shared-peer", { machineId: "m-shared", machineName: "teammate-box", shared: true })
  directory.entries = [entry("home", { machineId: "m-home", machineName: "studio" }), sharedPeer]
  let offlineOnHome: { machine_id: string; display_name: string; last_seen_ms: number; directory: string }[] = []
  const homeLink = new FakeLink(kernelId("home"))
  homeLink.machinesAnswer = request => {
    if ("ListRemoteMachines" in request) return { RemoteMachinesListed: { directory: cloud, machines: [], offline_machines: offlineOnHome } }
    if ("ApproveRemoteMachine" in request) {
      const body = request.ApproveRemoteMachine as { machine_ref: string; forgotten_only?: boolean }
      if (body.machine_ref === "m-old" && body.forgotten_only === true) {
        offlineOnHome = [{ machine_id: "m-old", display_name: "old-mac", last_seen_ms: 10, directory: cloud }]
        return { RemoteMachineApproved: { machine: { machine_id: "m-old", display_name: "old-mac", presence: "reconnecting", trust_status: "approved", pending: false } } }
      }
      return Object.assign(new Error("no matching forgotten machine"), { code: "local_transport_error" })
    }
    return {}
  }
  const sharedLink = new FakeLink(kernelId("shared-peer"))
  sharedLink.machinesAnswer = request => {
    if ("ApproveRemoteMachine" in request) {
      return Object.assign(new Error("Collaborators cannot approve remote machines."), { code: "forbidden" })
    }
    return {}
  }
  const links = new Map([
    ["home", homeLink],
    ["shared-peer", sharedLink],
    ["old", new FakeLink(kernelId("old"))],
  ])
  const pending: { targetId: string; kernelName: string; removedAt: string; undoUntil: string; machineId?: string }[] = [{
    targetId: "target-old",
    kernelName: "old-mac",
    removedAt: "2027-01-01T14:00:00.000Z",
    undoUntil: "2027-01-02T14:00:00.000Z",
    machineId: "m-old",
  }]
  let cloudUndone = 0
  const navigator = startNavigator({
    directory: {
      list: () => directory.list(),
      onChanged: listener => directory.onChanged(listener),
      listPendingRemovals: async () => pending.map(item => ({ ...item })),
      undoRemoval: async removal => {
        cloudUndone++
        const idx = pending.findIndex(item => item.targetId === removal.targetId)
        if (idx >= 0) pending.splice(idx, 1)
        directory.entries = [...directory.entries, oldMac]
      },
    },
    openKernelLink: id => links.get(id)!,
  })
  try {
    await settle()
    homeLink.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    sharedLink.setStatus({ state: "ready", protocol: webMinimumKernelProtocol })
    await settle()

    await navigator.undoKernelRemoval!(pending[0]!)
    await settle()

    assert.equal(cloudUndone, 1, "Undo must complete when only a shared kernel would refuse ApproveRemoteMachine")
    assert.equal(pending.length, 0)
    assert.deepEqual(
      sharedLink.requests.filter(request => "ApproveRemoteMachine" in request),
      [],
      "shared kernel must never receive ApproveRemoteMachine during Undo",
    )
    assert.deepEqual(offlineMachines(navigator.machines.get(), navigator.kernels.get()).map(m => m.machineId), ["m-old"])
  } finally { await navigator.close() }
})
