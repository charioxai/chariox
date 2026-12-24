// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import { KernelNeedsUpdate, requireWebKernelProtocol, webMinimumKernelProtocol } from "@chariox/kernel-transport/kernel-protocol-minimum"
import { publicSnapshotMinimumProtocolVersion } from "../inventory/public-snapshot.js"
import { finishedRoomWorkResource } from "../data/resources.js"
import { advanceConnectivity, applyDirectory, applyLinkStatus, applyMachinePresence, applyRemoteProtocols, connectivityLabel, defaultKernel, kernelChoices, kernelIsShown, listedKernelIds, listedKernels, noKernels, shownKernelIds } from "./kernels-store.js"
import { applyMachines } from "./machines-store.js"
import { automaticKernelRetryDelay } from "./kernel-retry-policy.js"

// Landing 8 item 5: a kernel this web cannot open ends in one final state, never a spinner.
const id = "old" as KernelId
const entry = (presence: "online" | "offline", lastSeenAt: number) => ({ kernelId: id, displayName: "Old Mac", issuer: "cloud" as const, presence, lastSeenAt })
const needsUpdate = (now = 1_000) => applyLinkStatus(applyDirectory(noKernels, [entry("online", 1)], now), id, { state: "needs-update", protocol: null }, now)

test("the web requires protocol 1023 for the Room's work names and completed work", () => {
  assert.equal(webMinimumKernelProtocol, 1023)
  // 1022 still answered `ListFinishedRoomTasks` with `done` rows, which the Room history cannot read.
  assert.throws(() => requireWebKernelProtocol(1022), (error: unknown) => error instanceof KernelNeedsUpdate && error.protocol === 1022)
  assert.match(new KernelNeedsUpdate(1011).message, /Update the machine\./)
  assert.throws(() => requireWebKernelProtocol(1011), (error: unknown) => error instanceof KernelNeedsUpdate && error.protocol === 1011)
  assert.ok(webMinimumKernelProtocol >= publicSnapshotMinimumProtocolVersion)
  assert.throws(() => requireWebKernelProtocol(undefined), KernelNeedsUpdate)
  assert.throws(() => requireWebKernelProtocol(webMinimumKernelProtocol - 1), (error: unknown) => error instanceof KernelNeedsUpdate && error.protocol === webMinimumKernelProtocol - 1)
  assert.doesNotThrow(() => requireWebKernelProtocol(webMinimumKernelProtocol))
})

test("the floor is no newer than the pinned machine and retains its Project contract", { skip: !process.env.CHARIOX_OSS_ROOT }, () => {
  const stamp = JSON.parse(readFileSync(join(process.env.CHARIOX_OSS_ROOT!, "fixtures/protocol-versions.json"), "utf8")) as { local: number }
  assert.ok(webMinimumKernelProtocol <= stamp.local)
  const fixture = JSON.parse(readFileSync(join(process.env.CHARIOX_OSS_ROOT!, "fixtures/multi-project-context-protocol.json"), "utf8")) as { retiredRequests: unknown }
  assert.ok(fixture.retiredRequests, "the pinned machine refuses the single-Project request the floor retires")
})

test("the floor machine's finished-work shapes are the ones the Room history sends and reads", { skip: !process.env.CHARIOX_OSS_ROOT }, () => {
  const shapes = join(process.env.CHARIOX_OSS_ROOT!, "apps/kernel/base/src/local/api/tests/protocol_shapes")
  const lean = JSON.parse(readFileSync(join(shapes, "lean-room-state-1013.json"), "utf8")) as { protocol_version: number; shapes: Record<string, unknown>[] }
  assert.doesNotThrow(() => requireWebKernelProtocol(lean.protocol_version))
  assert.deepEqual(Object.keys(lean.shapes[0]!), ["ListFinishedRoomWork"])
  assert.deepEqual(lean.shapes[1], { FinishedRoomWork: { work: [], next_before: null } })
  const parked = JSON.parse(readFileSync(join(shapes, "parked-stop-643.json"), "utf8")) as { response: { AgentWorkUpdated: { work: Record<string, unknown> } } }
  const row = parked.response.AgentWorkUpdated.work
  for (const state of ["cancelled", "completed"]) assert.equal(finishedRoomWorkResource.sanitize([{ ...row, state }])?.[0]?.state, state)
  assert.equal(finishedRoomWorkResource.sanitize([{ ...row, state: "done" }]), undefined)
})

// The link of the page opens a machine only after `requireWebKernelProtocol(reported protocol)`, and turns what it throws into this status.
const connect = (protocol: number | null) => {
  try { requireWebKernelProtocol(protocol); return { state: "ready" as const, protocol } } catch (error) {
    if (error instanceof KernelNeedsUpdate) return { state: "needs-update" as const, protocol: error.protocol }
    throw error
  }
}

test("older machines are refused through the connection and its minimum protocol is accepted", () => {
  const refused = applyLinkStatus(applyDirectory(noKernels, [entry("online", 1)], 1_000), id, connect(1005), 1_000)
  assert.deepEqual(refused.byId[id]!.connectivity, { state: "needs-update", protocol: 1005 })
  assert.deepEqual(connect(1012), { state: "needs-update", protocol: 1012 })
  assert.equal(connectivityLabel(refused.byId[id]!.connectivity), `Update needed: this machine runs protocol 1005, needs ${webMinimumKernelProtocol}`)
  assert.equal(automaticKernelRetryDelay(refused.byId[id]), null)
  assert.deepEqual(connect(webMinimumKernelProtocol), { state: "ready", protocol: webMinimumKernelProtocol })
  assert.deepEqual(connect(1100), { state: "ready", protocol: 1100 })
})

test("a machine that needs an update is shown as such, and the label says it in two words", () => {
  const state = needsUpdate()
  assert.deepEqual(state.byId[id]!.connectivity, { state: "needs-update", protocol: null })
  assert.equal(connectivityLabel(state.byId[id]!.connectivity), `Update needed: this machine did not report its protocol, needs ${webMinimumKernelProtocol}`)
})

test("time never turns Needs update into a spinner or a red loss", () => {
  const later = advanceConnectivity(needsUpdate(), 1_000 + 10 * 60_000)
  assert.equal(later.byId[id]!.connectivity.state, "needs-update")
})

test("no automatic retry hammers it, and a heartbeat alone does not reopen it", () => {
  let state = needsUpdate()
  assert.equal(automaticKernelRetryDelay(state.byId[id]), null)
  state = applyDirectory(state, [entry("online", 50_000)], 50_000)
  assert.equal(state.byId[id]!.connectivity.state, "needs-update", "a machine that keeps heartbeating is still old")
})

test("a machine that went offline and came back is tried again", () => {
  let state = needsUpdate()
  state = applyDirectory(state, [entry("offline", 60_000)], 60_000)
  state = applyDirectory(state, [entry("online", 120_000)], 120_000)
  assert.equal(state.byId[id]!.connectivity.state, "connecting")
})

// L12: the connected kernel's machine list carries each remote kernel's own protocol, so every list says "Update needed" before any link is tried.
const listed = (protocol: number | null): ReadonlyMap<KernelId, number | null> => new Map([[id, protocol]])
const online = (lastSeenAt = 1) => applyDirectory(noKernels, [entry("online", lastSeenAt)], 1_000)

test("a remote machine registered with a protocol below the web's is Update needed, with no link attempt", () => {
  const state = applyRemoteProtocols(online(), listed(1005))
  assert.deepEqual(state.byId[id]!.connectivity, { state: "needs-update", protocol: 1005 })
  assert.equal(connectivityLabel(state.byId[id]!.connectivity), `Update needed: this machine runs protocol 1005, needs ${webMinimumKernelProtocol}`)
})

test("a remote machine too old to register its protocol is Update needed with the protocol unknown", () => {
  const state = applyRemoteProtocols(online(), listed(null))
  assert.deepEqual(state.byId[id]!.connectivity, { state: "needs-update", protocol: null })
})

test("an old machine whose machine is offline is Offline, not Update needed", () => {
  const known = applyDirectory(noKernels, [{ ...entry("online", 1), machineId: "m-old" }], 1_000)
  const marked = applyRemoteProtocols(applyMachinePresence(known, applyMachines("home" as KernelId, { machines: [{ machine_id: "m-old", presence: "online" as const, kernels: [{ kernel_id: id }] }], offline_machines: [] })), listed(1005))
  assert.equal(marked.byId[id]!.connectivity.state, "needs-update")
  const gone = applyRemoteProtocols(applyMachinePresence(marked, applyMachines("home" as KernelId, { machines: [], offline_machines: [{ machine_id: "m-old", display_name: "Old Mac", last_seen_ms: 1 }] })), listed(1005))
  assert.equal(gone.byId[id]!.connectivity.state, "offline")
})

test("a machine at the web's protocol, or one the inventory does not list, is not marked", () => {
  assert.notEqual(applyRemoteProtocols(online(), listed(webMinimumKernelProtocol)).byId[id]!.connectivity.state, "needs-update")
  assert.notEqual(applyRemoteProtocols(online(), new Map()).byId[id]!.connectivity.state, "needs-update")
})

test("the machine that was updated is tried again once the inventory lists its new protocol", () => {
  const state = applyRemoteProtocols(applyRemoteProtocols(online(), listed(1005)), listed(webMinimumKernelProtocol))
  assert.equal(state.byId[id]!.connectivity.state, "connecting")
})

test("a chooser lists the machine that needs an update, never as the default, and shows it beside a reachable one", () => {
  const ready = "ready" as KernelId
  let state = applyRemoteProtocols(applyDirectory(noKernels, [entry("online", 1), { ...entry("online", 1), kernelId: ready, displayName: "Mac" }], 1_000), listed(1005))
  state = applyLinkStatus(state, ready, { state: "ready", protocol: 1010 }, 1_000)
  assert.ok(kernelIsShown(state.byId[id]!))
  assert.deepEqual(listedKernels(kernelChoices(state)).map(kernel => kernel.id), [ready, id]) // reachable kernels come first
  assert.deepEqual(listedKernelIds(state), [ready], "nothing selects it")
  assert.equal(defaultKernel(state), ready)
  assert.equal(defaultKernel(applyRemoteProtocols(online(), listed(1005))), null)
})

const onMachine = (state: ReturnType<typeof online>, presence: "online" | "offline") =>
  applyMachinePresence({ ...state, byId: { ...state.byId, [id]: { ...state.byId[id]!, machineId: "m-old" } } }, applyMachines("home" as KernelId, presence === "online"
    ? { machines: [{ machine_id: "m-old", presence: "online" as const, kernels: [{ kernel_id: id }] }], offline_machines: [] }
    : { machines: [], offline_machines: [{ machine_id: "m-old", display_name: "Old Mac", last_seen_ms: 1 }] }))

test("an online old machine that then goes offline is Offline and leaves every chooser; coming back online marks it again", () => {
  let state = applyRemoteProtocols(onMachine(online(), "online"), listed(1005))
  assert.equal(state.byId[id]!.connectivity.state, "needs-update")
  state = applyRemoteProtocols(onMachine(state, "offline"), listed(1005))
  assert.equal(state.byId[id]!.connectivity.state, "offline")
  assert.equal(kernelIsShown(state.byId[id]!), false)
  assert.deepEqual(shownKernelIds(state), [])
  state = applyRemoteProtocols(onMachine(state, "online"), listed(1005))
  assert.deepEqual(state.byId[id]!.connectivity, { state: "needs-update", protocol: 1005 })
})

test("a link that said Update needed is not shown once the machine's machine is offline", () => {
  const state = onMachine(applyLinkStatus(online(), id, { state: "needs-update", protocol: 1005 }, 1_000), "offline")
  assert.equal(kernelIsShown(state.byId[id]!), false)
  assert.deepEqual(shownKernelIds(state), [])
})

test("the machines a New Room offers to see include the one that needs an update; only the selectable ones can be chosen", () => {
  const ready = "ready" as KernelId
  let state = applyRemoteProtocols(applyDirectory(noKernels, [entry("online", 1), { ...entry("online", 1), kernelId: ready, displayName: "Mac" }], 1_000), listed(1005))
  state = applyLinkStatus(state, ready, { state: "ready", protocol: webMinimumKernelProtocol }, 1_000)
  assert.deepEqual(shownKernelIds(state), [ready, id])
  assert.deepEqual(listedKernelIds(state), [ready])
  assert.deepEqual(shownKernelIds(applyRemoteProtocols(online(), listed(1005))), [id])
})

// Review 5967465864 P2-1: with only an outdated kernel no machine list answers, so the directory is the only word on its machine.
test("an outdated machine that stops while no machine supplies a machine list leaves every list once the directory says it is offline", async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeDirectory, FakeLink, manualTimers, settle } = await import("./test-support.js")
  const { navigatorOutline } = await import("./outline.js")
  const { noRooms } = await import("./rooms-store.js")
  const { noAgents } = await import("./agents-store.js")
  const directory = new FakeDirectory()
  directory.entries = [entry("online", 1_000)]
  const link = new FakeLink(id)
  const timers = manualTimers()
  const navigator = startNavigator({ directory, openKernelLink: () => link, schedule: timers.schedule })
  const view = navigator.openViewLink(id)
  try {
    await settle()
    link.setStatus({ state: "needs-update", protocol: 1005 })
    await settle()
    assert.deepEqual(shownKernelIds(navigator.kernels.get()), [id], "running, it is shown with Update needed")
    assert.equal(navigator.machines.get().phase, "unknown", "no machine can supply a machine list")
    directory.entries = [entry("offline", 1_000)]; directory.changed(); await settle()
    assert.deepEqual(shownKernelIds(navigator.kernels.get()), [], "stopped, it is in no New Room picker")
    const outlined = navigatorOutline(navigator.kernels.get(), noRooms, noAgents).find(kernel => kernel.id === id)!
    assert.equal(outlined.availability.machineUp, false, "nor in the Machines tree")
    assert.equal(connectivityLabel(outlined.connectivity), "Offline")
    directory.entries = [entry("online", 5_000)]; directory.changed(); await settle()
    assert.deepEqual(shownKernelIds(navigator.kernels.get()), [id], "back online, it is shown again")
  } finally { await view.close(); await navigator.close() }
})

// Review 5968317336: what earlier connection attempts counted must not undo the directory's Offline.
test("a stopped outdated machine stays Offline when a connection attempt had failed before its refusal and the grace period passed", async () => {
  const { startNavigator } = await import("./navigator.js")
  const { FakeDirectory, FakeLink, manualTimers, settle } = await import("./test-support.js")
  let now = 1_000
  const directory = new FakeDirectory()
  directory.entries = [entry("online", 1_000)]
  const link = new FakeLink(id)
  const timers = manualTimers()
  const navigator = startNavigator({ directory, openKernelLink: () => link, now: () => now, schedule: timers.schedule })
  const view = navigator.openViewLink(id)
  try {
    await settle()
    link.setStatus({ state: "reconnecting", reason: "refused", attemptFailed: true }); await settle()
    link.setStatus({ state: "needs-update", protocol: 1005 }); await settle()
    assert.equal(navigator.kernels.get().byId[id]!.connectivity.state, "needs-update")
    now += 10_000
    directory.entries = [entry("offline", 1_000)]; directory.changed(); await settle()
    timers.fire(); await settle()
    assert.equal(navigator.kernels.get().byId[id]!.connectivity.state, "offline", "the earlier failure does not turn it back to Reconnecting")
    assert.deepEqual(shownKernelIds(navigator.kernels.get()), [])
    now += 10_000; directory.changed(); await settle(); timers.fire(); await settle()
    assert.deepEqual(shownKernelIds(navigator.kernels.get()), [], "and it stays out of every list")
  } finally { await view.close(); await navigator.close() }
})

// Row 464: a kernel the list no longer names is gone, not still an old one.
test("a machine marked Update needed that the list stops naming, on a machine it no longer lists, is Offline", () => {
  let state = applyRemoteProtocols(onMachine(online(), "online"), listed(1005))
  assert.equal(state.byId[id]!.connectivity.state, "needs-update")
  state = applyRemoteProtocols(onMachine(state, "offline"), new Map())
  assert.equal(state.byId[id]!.connectivity.state, "offline")
  assert.equal(kernelIsShown(state.byId[id]!), false)
})
