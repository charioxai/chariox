// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { createDataStore } from "../data/store.js"
import { kernelsResource } from "../data/resources.js"
import { applyDirectory, applyKernelRenamed, applyMachineNames, noKernels } from "./kernels-store.js"
import { applyMachines } from "./machines-store.js"
import { startNavigator } from "./navigator.js"
import { entry, FakeDirectory, FakeLink, kernelId, manualTimers, reply, snapshot } from "./test-support.js"

const settle = () => new Promise(resolve => setImmediate(resolve))

test("row 1032: a renamed machine shows its new name at once; the directory's older name does not bring the old one back, and its new name ends the override", () => {
  const first = applyDirectory(noKernels, [entry("mac", { displayName: "Mac" })])
  const renamed = applyKernelRenamed(first, kernelId("mac"), "Studio Mac")
  assert.equal(renamed.byId["mac"]?.name, "Studio Mac")
  const staleDirectory = applyDirectory(renamed, [entry("mac", { displayName: "Mac" })])
  assert.equal(staleDirectory.byId["mac"]?.name, "Studio Mac", "the directory has not heard of the rename yet")
  const caughtUp = applyDirectory(staleDirectory, [entry("mac", { displayName: "Studio Mac" })])
  assert.equal(caughtUp.byId["mac"]?.name, "Studio Mac")
  assert.ok(caughtUp.byId["mac"]?.renamed === undefined, "once the directory agrees the override is gone")
  const elsewhere = applyDirectory(caughtUp, [entry("mac", { displayName: "Renamed elsewhere" })])
  assert.equal(elsewhere.byId["mac"]?.name, "Renamed elsewhere", "a later change by someone else shows")
})

test("row 2436: applyKernelRenamed updates only the target kernel (leaving siblings untouched) and survives two renames in a row against stale directory reads", () => {
  const initial = applyDirectory(noKernels, [
    entry("mac-1", { displayName: "Mac", machineId: "m-mac", machineName: "Mac" }),
    entry("mac-2", { displayName: "Mac-2", machineId: "m-mac", machineName: "Mac-2" }),
    entry("mac-custom", { displayName: "Reviewer", machineId: "m-mac", machineName: "Mac" }),
  ])
  const first = applyKernelRenamed(initial, kernelId("mac-1"), "Studio")
  assert.equal(first.byId["mac-1"]?.name, "Studio")
  assert.equal(first.byId["mac-2"]?.name, "Mac-2", "sibling kernel on the same computer keeps its own name")
  assert.equal(first.byId["mac-2"]?.machineName, "Mac-2", "sibling kernel machineName is not overwritten")
  assert.equal(first.byId["mac-custom"]?.name, "Reviewer", "distinct kernel alias stays")
  assert.equal(first.byId["mac-custom"]?.machineName, "Mac", "sibling kernel machineName stays")

  const second = applyKernelRenamed(first, kernelId("mac-1"), "Lab")
  assert.equal(second.byId["mac-1"]?.name, "Lab")
  assert.equal(second.byId["mac-2"]?.name, "Mac-2")

  // Stale directory reporting either the original name OR the intermediate first rename must not revert the second rename.
  const staleOriginal = applyDirectory(second, [entry("mac-1", { displayName: "Mac", machineId: "m-mac", machineName: "Mac" })])
  assert.equal(staleOriginal.byId["mac-1"]?.name, "Lab")

  const staleIntermediate = applyDirectory(staleOriginal, [entry("mac-1", { displayName: "Studio", machineId: "m-mac", machineName: "Studio" })])
  assert.equal(staleIntermediate.byId["mac-1"]?.name, "Lab")

  // Renaming back to an earlier name works cleanly.
  const backToOriginal = applyKernelRenamed(staleIntermediate, kernelId("mac-1"), "Mac", { reset: true })
  assert.equal(backToOriginal.byId["mac-1"]?.name, "Mac")
  // After a reset, a Cloud directory returning an ordinal name (e.g. Mac-2) is accepted without reload.
  const directoryOrdinal = applyDirectory(backToOriginal, [entry("mac-1", { displayName: "Mac", machineId: "m-mac", machineName: "Mac" })])
  assert.equal(directoryOrdinal.byId["mac-1"]?.name, "Mac")
  assert.equal(directoryOrdinal.byId["mac-1"]?.renamed, undefined)
})

test("row 1625: live Navigator propagates machine renames without polling across same machine, another machine, offline-during-rename, and two renames in a row", async () => {
  const directory = new FakeDirectory()
  directory.entries = [
    entry("host", { displayName: "Host", machineId: "m-host", machineName: "Host" }),
    entry("peer", { displayName: "Peer", machineId: "m-peer", machineName: "Peer" }),
  ]
  const links = new Map<string, FakeLink>()
  const timers = manualTimers()
  const data = createDataStore({ principal: "owner", persistence: null })
  const navigator = startNavigator({
    directory,
    data,
    schedule: timers.schedule,
    openKernelLink(id) {
      const link = new FakeLink(id)
      link.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
      links.set(id, link)
      return link
    },
  })
  try {
    await settle()
    const host = links.get("host")!
    const peer = links.get("peer")!
    host.setStatus({ state: "ready", protocol: 1051 })
    peer.setStatus({ state: "ready", protocol: 1051 })
    await settle()

    // 1. Page open on the same machine: relay_status_changed renames host and updates remembered kernelsResource.
    host.emit({
      event: "relay_status_changed",
      status: { daemon_id: "host", machine_id: "m-host", machine_alias: "Desk Mac", os_machine_name: "host-os", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["host"]?.name, "Desk Mac")
    assert.equal(navigator.kernels.get().byId["host"]?.machineName, "Desk Mac")
    const remembered = data.view(kernelsResource, null, undefined)
    assert.equal(remembered.state, "data")
    assert.equal(remembered.data.find(item => item.kernelId === "host")?.displayName, "Desk Mac")

    // 2. Two renames in a row: Desk Mac -> Studio Mac, then stale directory carrying Host or Desk Mac must not revert.
    host.emit({
      event: "relay_status_changed",
      status: { daemon_id: "host", machine_id: "m-host", machine_alias: "Studio Mac", os_machine_name: "host-os", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["host"]?.name, "Studio Mac")
    directory.entries = [
      entry("host", { displayName: "Desk Mac", machineId: "m-host", machineName: "Desk Mac" }),
      entry("peer", { displayName: "Peer", machineId: "m-peer", machineName: "Peer" }),
    ]
    directory.changed()
    await settle()
    assert.equal(navigator.kernels.get().byId["host"]?.name, "Studio Mac", "stale intermediate directory name does not revert second rename")

    // 3. Page open on another machine: remote_machines_changed from host renames peer even without peer emitting relay_status_changed.
    host.emit({
      event: "remote_machines_changed",
      machines: [{ machine_id: "m-peer", machine_alias: "Build Box", display_name: "Build Box", presence: "online", kernels: [{ kernel_id: "peer", local_protocol: 1051 }] }],
      offline_machines: [],
    } as never)
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Build Box")
    assert.equal(navigator.kernels.get().byId["peer"]?.machineName, "Build Box")

    // 4. Machine offline during the rename: peer drops offline, gets renamed while offline, and returns online with the new name.
    peer.setStatus({ state: "unreachable", reason: "offline" })
    host.emit({
      event: "remote_machines_changed",
      machines: [],
      offline_machines: [{ machine_id: "m-peer", display_name: "Build Box 2", last_seen_ms: 500 }],
    } as never)
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Build Box 2")
    assert.equal(navigator.kernels.get().byId["peer"]?.machineName, "Build Box 2")

    // When peer reconnects and its ready link reports an even newer machineName from RelayStatus discovery, it updates at once.
    peer.setStatus({ state: "ready", protocol: 1051, machineName: "Build Box 3" } as never)
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Build Box 3")
    assert.equal(navigator.kernels.get().byId["peer"]?.machineName, "Build Box 3")
  } finally {
    await navigator.close()
  }
})

test("row 1625: consecutive remote_machines_changed events accept A -> B -> A with no intervening directory acknowledgement", async () => {
  const directory = new FakeDirectory()
  directory.entries = [
    entry("host", { displayName: "Host", machineId: "m-host", machineName: "Host" }),
    entry("peer", { displayName: "Alpha", machineId: "m-peer", machineName: "Alpha" }),
  ]
  const links = new Map<string, FakeLink>()
  const timers = manualTimers()
  const data = createDataStore({ principal: "owner", persistence: null })
  const navigator = startNavigator({
    directory,
    data,
    schedule: timers.schedule,
    openKernelLink(id) {
      const link = new FakeLink(id)
      link.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
      links.set(id, link)
      return link
    },
  })
  try {
    await settle()
    const host = links.get("host")!
    const peer = links.get("peer")!
    host.setStatus({ state: "ready", protocol: 1051 })
    peer.setStatus({ state: "unreachable", reason: "offline" })
    await settle()

    // Inventory 1 establishes A, inventory 2 transitions A -> B.
    host.emit({
      event: "remote_machines_changed",
      machines: [{ machine_id: "m-peer", machine_alias: "Alpha", display_name: "Alpha", presence: "online", kernels: [{ kernel_id: "peer", local_protocol: 1051 }] }],
      offline_machines: [],
    } as never)
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Alpha")

    host.emit({
      event: "remote_machines_changed",
      machines: [{ machine_id: "m-peer", machine_alias: "Beta", display_name: "Beta", presence: "online", kernels: [{ kernel_id: "peer", local_protocol: 1051 }] }],
      offline_machines: [],
    } as never)
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Beta")
    assert.equal(navigator.kernels.get().byId["peer"]?.machineName, "Beta")

    // Stale directory still reporting Alpha must not revert Beta while inventory stays Beta.
    directory.changed()
    await settle()
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Beta")

    // Inventory 3 transitions B -> A with no intervening directory acknowledgement of Beta.
    host.emit({
      event: "remote_machines_changed",
      machines: [{ machine_id: "m-peer", machine_alias: "Alpha", display_name: "Alpha", presence: "online", kernels: [{ kernel_id: "peer", local_protocol: 1051 }] }],
      offline_machines: [],
    } as never)
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Alpha", "fresh inventory transition B -> A must take effect")
    assert.equal(navigator.kernels.get().byId["peer"]?.machineName, "Alpha")

    // Afterward, a stale directory reporting Beta must not revert Alpha, while Alpha agrees cleanly.
    directory.entries = [
      entry("host", { displayName: "A-Host", machineId: "m-host", machineName: "A-Host" }),
      entry("peer", { displayName: "Beta", machineId: "m-peer", machineName: "Beta" }),
    ]
    directory.changed()
    await settle()
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Alpha")
  } finally {
    await navigator.close()
  }
})

test("row 1625: cached inventory transition Alpha -> Beta does not overwrite a newer direct relay_status_changed rename back to Alpha", async () => {
  const directory = new FakeDirectory()
  directory.entries = [
    entry("host", { displayName: "A-Host", machineId: "m-host", machineName: "A-Host" }),
    entry("peer", { displayName: "Alpha", machineId: "m-peer", machineName: "Alpha" }),
  ]
  const links = new Map<string, FakeLink>()
  const timers = manualTimers()
  const data = createDataStore({ principal: "owner", persistence: null })
  const navigator = startNavigator({
    directory,
    data,
    schedule: timers.schedule,
    openKernelLink(id) {
      const link = new FakeLink(id)
      link.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
      links.set(id, link)
      return link
    },
  })
  try {
    await settle()
    const host = links.get("host")!
    const peer = links.get("peer")!
    host.setStatus({ state: "ready", protocol: 1051 })
    peer.setStatus({ state: "ready", protocol: 1051 })
    await settle()

    // Inventories establish Alpha then transition Alpha -> Beta (caching transitionedFrom = Alpha).
    host.emit({
      event: "remote_machines_changed",
      machines: [{ machine_id: "m-peer", machine_alias: "Alpha", display_name: "Alpha", presence: "online", kernels: [{ kernel_id: "peer", local_protocol: 1051 }] }],
      offline_machines: [],
    } as never)
    host.emit({
      event: "remote_machines_changed",
      machines: [{ machine_id: "m-peer", machine_alias: "Beta", display_name: "Beta", presence: "online", kernels: [{ kernel_id: "peer", local_protocol: 1051 }] }],
      offline_machines: [],
    } as never)
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Beta")

    // Peer directly reports a newer rename back to Alpha with no intervening inventory update.
    peer.emit({
      event: "relay_status_changed",
      status: { daemon_id: "peer", machine_id: "m-peer", machine_alias: "Alpha", os_machine_name: "peer-os", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Alpha", "cached inventory transition must not overwrite direct peer rename")
    assert.equal(navigator.kernels.get().byId["peer"]?.machineName, "Alpha")

    // A repeated direct Alpha report and a stale Beta directory read must both keep Alpha.
    peer.emit({
      event: "relay_status_changed",
      status: { daemon_id: "peer", machine_id: "m-peer", machine_alias: "Alpha", os_machine_name: "peer-os", machine_name_chosen: true },
    } as never)
    directory.entries = [
      entry("host", { displayName: "A-Host", machineId: "m-host", machineName: "A-Host" }),
      entry("peer", { displayName: "Beta", machineId: "m-peer", machineName: "Beta" }),
    ]
    directory.changed()
    await settle()
    assert.equal(navigator.kernels.get().byId["peer"]?.name, "Alpha")
    assert.equal(navigator.kernels.get().byId["peer"]?.machineName, "Alpha")
  } finally {
    await navigator.close()
  }
})

test("row 2256: offline_machines raw hostnames do not overwrite Cloud's disambiguated offline machine names", () => {
  const seen = Date.now() - 86_400_000
  const dir = applyDirectory(noKernels, [
    entry("k1", { displayName: "studio", issuer: "cloud", presence: "online", machineId: "machine-studio", machineName: "studio" }),
    entry("a-1", { displayName: "a-1", issuer: "cloud", presence: "offline", machineId: "machine-a", machineName: "mac (A1B2)", lastSeenAt: seen }),
    entry("b-1", { displayName: "b-1", issuer: "cloud", presence: "offline", machineId: "machine-b", machineName: "mac (C3D4)", lastSeenAt: seen }),
  ])
  const machines = applyMachines(kernelId("k1"), {
    machines: [],
    offline_machines: [
      { machine_id: "machine-a", display_name: "mac", last_seen_ms: seen },
      { machine_id: "machine-b", display_name: "mac", last_seen_ms: seen },
    ],
  })
  const after = applyMachineNames(dir, machines, true)
  assert.equal(after.byId["a-1"]?.machineName, "mac (A1B2)")
  assert.equal(after.byId["b-1"]?.machineName, "mac (C3D4)")
})

test("row 2436: single live kernel rename in ListRemoteMachines does not rename a stopped sibling on the same computer across directory refresh", () => {
  const kA = kernelId("k-a")
  const kB = kernelId("k-b")
  const dirEntries = [
    entry("k-a", { displayName: "ns3042610", machineId: "m-shared", machineName: "ns3042610", presence: "online" }),
    entry("k-b", { displayName: "ns3042610", machineId: "m-shared", machineName: "ns3042610", presence: "offline" }),
  ]
  const initial = applyDirectory(noKernels, dirEntries, 1000)

  // Live inventory only sees running sibling k-a after k-a was renamed to Studio; k-b is stopped.
  const firstInventory = applyMachines(kernelId("observer"), {
    machines: [{
      machine_id: "m-shared",
      display_name: "ns3042610",
      machine_alias: "ns3042610",
      presence: "online",
      kernels: [{ kernel_id: "k-a", local_protocol: 1103 }],
    }],
    offline_machines: [],
  })
  const renamedInventory = applyMachines(kernelId("observer"), {
    machines: [{
      machine_id: "m-shared",
      display_name: "Studio",
      machine_alias: "Studio",
      presence: "online",
      kernels: [{ kernel_id: "k-a", local_protocol: 1103 }],
    }],
    offline_machines: [],
  }, firstInventory)

  const afterInventory = applyMachineNames(applyMachineNames(initial, firstInventory, true), renamedInventory, true)
  assert.equal(afterInventory.byId[kA]?.name, "Studio")
  assert.equal(afterInventory.byId[kA]?.machineName, "ns3042610", "shared computer machineName stays untouched when a sibling exists")
  assert.equal(afterInventory.byId[kB]?.name, "ns3042610", "stopped sibling k-b must not take live sibling k-a's new name")
  assert.equal(afterInventory.byId[kB]?.machineName, "ns3042610")

  // A fresh directory reading followed by reapplying the inventory (as updateKernels does) must keep k-a = Studio and k-b = ns3042610.
  const refreshedDir = applyDirectory(afterInventory, [
    entry("k-a", { displayName: "Studio", machineId: "m-shared", machineName: "ns3042610", presence: "online" }),
    entry("k-b", { displayName: "ns3042610", machineId: "m-shared", machineName: "ns3042610", presence: "offline" }),
  ], 2000)
  const afterRefresh = applyMachineNames(refreshedDir, renamedInventory, false)
  assert.equal(afterRefresh.byId[kA]?.name, "Studio")
  assert.equal(afterRefresh.byId[kB]?.name, "ns3042610", "directory refresh + updateKernels must keep stopped sibling k-b unchanged")
  assert.equal(afterRefresh.byId[kB]?.machineName, "ns3042610")
})

test("row 2436: live Navigator keeps sibling kernels on one computer independent across rename and reset without reload", async () => {
  const directory = new FakeDirectory()
  directory.entries = [
    entry("kernel-aaaa1111", { displayName: "ns3042610", machineId: "m-b3", machineName: "ns3042610" }),
    entry("kernel-bbbb2222", { displayName: "ns3042610-2", machineId: "m-b3", machineName: "ns3042610-2" }),
  ]
  const links = new Map<string, FakeLink>()
  const timers = manualTimers()
  const data = createDataStore({ principal: "owner", persistence: null })
  const navigator = startNavigator({
    directory,
    data,
    schedule: timers.schedule,
    openKernelLink(id) {
      const link = new FakeLink(id)
      link.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
      links.set(id, link)
      return link
    },
  })
  try {
    await settle()
    const a = links.get("kernel-aaaa1111")!
    const b = links.get("kernel-bbbb2222")!
    a.setStatus({ state: "ready", protocol: 1103 })
    b.setStatus({ state: "ready", protocol: 1103 })
    await settle()

    // Initial unchosen relay_status_changed on b must not clobber Cloud's -2 ordinal.
    b.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-bbbb2222", machine_id: "m-b3", machine_alias: "ns3042610", os_machine_name: "ns3042610", machine_name_chosen: false },
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-bbbb2222"]?.name, "ns3042610-2")

    // Renaming kernel A updates ONLY kernel A; kernel B keeps ns3042610-2.
    a.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-aaaa1111", machine_id: "m-b3", machine_alias: "asst-test-r2-kernel", os_machine_name: "ns3042610", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-aaaa1111"]?.name, "asst-test-r2-kernel")
    assert.equal(navigator.kernels.get().byId["kernel-bbbb2222"]?.name, "ns3042610-2")

    // Peer remote_machines_changed listing 2 kernels on m-b3 must not stamp one alias across both siblings.
    a.emit({
      event: "remote_machines_changed",
      machines: [{ machine_id: "m-b3", machine_alias: "asst-test-r2-kernel", display_name: "asst-test-r2-kernel", presence: "online", kernels: [{ kernel_id: "kernel-aaaa1111", local_protocol: 1103 }, { kernel_id: "kernel-bbbb2222", local_protocol: 1103 }] }],
      offline_machines: [],
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-aaaa1111"]?.name, "asst-test-r2-kernel")
    assert.equal(navigator.kernels.get().byId["kernel-bbbb2222"]?.name, "ns3042610-2")

    // Resetting kernel A updates kernel A back to ns3042610 immediately without reload and accepts Cloud directory updates.
    a.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-aaaa1111", machine_id: "m-b3", machine_alias: "ns3042610", os_machine_name: "ns3042610", machine_name_chosen: false },
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-aaaa1111"]?.name, "ns3042610")
    assert.equal(navigator.kernels.get().byId["kernel-bbbb2222"]?.name, "ns3042610-2")

    directory.entries = [
      entry("kernel-aaaa1111", { displayName: "ns3042610", machineId: "m-b3", machineName: "ns3042610" }),
      entry("kernel-bbbb2222", { displayName: "ns3042610-2", machineId: "m-b3", machineName: "ns3042610-2" }),
    ]
    directory.changed()
    await settle()
    assert.equal(navigator.kernels.get().byId["kernel-aaaa1111"]?.name, "ns3042610")
    assert.equal(navigator.kernels.get().byId["kernel-bbbb2222"]?.name, "ns3042610-2")
  } finally {
    await navigator.close()
  }
})
