// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { createDataStore } from "../data/store.js"
import { kernelsResource } from "../data/resources.js"
import { applyDirectory, applyKernelRenamed, applyLinkStatus, applyMachineNames, applyObservedMachineName, noKernels } from "./kernels-store.js"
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

test("row 2346: four machines of one name keep directory short endings across connect, remote inventory, live rename, and offline/back", async () => {
  const directory = new FakeDirectory()
  directory.entries = [
    entry("k-20a7", { displayName: "ns3042610 (20A7)", issuer: "cloud", presence: "online", machineId: "machine-000020a7", machineName: "ns3042610 (20A7)" }),
    entry("k-9afb", { displayName: "ns3042610 (9AFB)", issuer: "cloud", presence: "online", machineId: "machine-00009afb", machineName: "ns3042610 (9AFB)" }),
    entry("k-aee8", { displayName: "ns3042610 (AEE8)", issuer: "cloud", presence: "online", machineId: "machine-0000aee8", machineName: "ns3042610 (AEE8)" }),
    entry("k-rev1", { displayName: "ns3042610 (REV1)", issuer: "cloud", presence: "online", machineId: "machine-0000rev1", machineName: "ns3042610 (REV1)" }),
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
    const k20a7 = links.get("k-20a7")!
    const k9afb = links.get("k-9afb")!
    const kaee8 = links.get("k-aee8")!
    const krev1 = links.get("k-rev1")!

    // All four connect reporting their raw hostname "ns3042610" from RelayStatus.
    for (const link of [k20a7, k9afb, kaee8, krev1]) {
      link.setStatus({ state: "ready", protocol: 1100, machineName: "ns3042610" } as never)
    }
    await settle()
    assert.equal(navigator.kernels.get().byId["k-20a7"]?.name, "ns3042610 (20A7)")
    assert.equal(navigator.kernels.get().byId["k-9afb"]?.name, "ns3042610 (9AFB)")
    assert.equal(navigator.kernels.get().byId["k-aee8"]?.name, "ns3042610 (AEE8)")
    assert.equal(navigator.kernels.get().byId["k-rev1"]?.name, "ns3042610 (REV1)")

    // Remote machine inventory reports raw "ns3042610" for the peers: endings stay.
    k20a7.emit({
      event: "remote_machines_changed",
      machines: [
        { machine_id: "machine-00009afb", display_name: "ns3042610", presence: "online", kernels: [{ kernel_id: "k-9afb", local_protocol: 1100 }] },
        { machine_id: "machine-0000aee8", display_name: "ns3042610", presence: "online", kernels: [{ kernel_id: "k-aee8", local_protocol: 1100 }] },
        { machine_id: "machine-0000rev1", display_name: "ns3042610", presence: "online", kernels: [{ kernel_id: "k-rev1", local_protocol: 1100 }] },
      ],
      offline_machines: [],
    } as never)
    assert.equal(navigator.kernels.get().byId["k-20a7"]?.name, "ns3042610 (20A7)")
    assert.equal(navigator.kernels.get().byId["k-9afb"]?.name, "ns3042610 (9AFB)")
    assert.equal(navigator.kernels.get().byId["k-aee8"]?.name, "ns3042610 (AEE8)")
    assert.equal(navigator.kernels.get().byId["k-rev1"]?.name, "ns3042610 (REV1)")

    // Rename one machine live to a unique name: it stands alone while the other three keep their short endings.
    k20a7.emit({
      event: "relay_status_changed",
      status: { daemon_id: "k-20a7", machine_id: "machine-000020a7", machine_alias: "build-box", os_machine_name: "ns3042610", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["k-20a7"]?.name, "build-box")
    assert.equal(navigator.kernels.get().byId["k-20a7"]?.machineName, "build-box")
    assert.equal(navigator.kernels.get().byId["k-9afb"]?.name, "ns3042610 (9AFB)")
    assert.equal(navigator.kernels.get().byId["k-aee8"]?.name, "ns3042610 (AEE8)")
    assert.equal(navigator.kernels.get().byId["k-rev1"]?.name, "ns3042610 (REV1)")

    // Stale directory read before Cloud catches up must not revert the live rename.
    directory.changed()
    await settle()
    assert.equal(navigator.kernels.get().byId["k-20a7"]?.name, "build-box")
    assert.equal(navigator.kernels.get().byId["k-9afb"]?.name, "ns3042610 (9AFB)")

    // One of the colliding machines (AEE8) goes offline and comes back online: its short ending stays throughout.
    const seen = Date.now() - 10_000
    kaee8.setStatus({ state: "unreachable", reason: "offline" })
    k20a7.emit({
      event: "remote_machines_changed",
      machines: [
        { machine_id: "machine-00009afb", display_name: "ns3042610", presence: "online", kernels: [{ kernel_id: "k-9afb", local_protocol: 1100 }] },
        { machine_id: "machine-0000rev1", display_name: "ns3042610", presence: "online", kernels: [{ kernel_id: "k-rev1", local_protocol: 1100 }] },
      ],
      offline_machines: [
        { machine_id: "machine-0000aee8", display_name: "ns3042610", last_seen_ms: seen },
      ],
    } as never)
    directory.entries = [
      entry("k-20a7", { displayName: "build-box", issuer: "cloud", presence: "online", machineId: "machine-000020a7", machineName: "build-box" }),
      entry("k-9afb", { displayName: "ns3042610 (9AFB)", issuer: "cloud", presence: "online", machineId: "machine-00009afb", machineName: "ns3042610 (9AFB)" }),
      entry("k-aee8", { displayName: "ns3042610 (AEE8)", issuer: "cloud", presence: "offline", machineId: "machine-0000aee8", machineName: "ns3042610 (AEE8)", lastSeenAt: seen }),
      entry("k-rev1", { displayName: "ns3042610 (REV1)", issuer: "cloud", presence: "online", machineId: "machine-0000rev1", machineName: "ns3042610 (REV1)" }),
    ]
    directory.changed()
    await settle()
    assert.equal(navigator.kernels.get().byId["k-aee8"]?.name, "ns3042610 (AEE8)")
    assert.equal(navigator.kernels.get().byId["k-aee8"]?.machineName, "ns3042610 (AEE8)")

    // AEE8 returns online reporting raw "ns3042610": still keeps "(AEE8)".
    directory.entries = [
      entry("k-20a7", { displayName: "build-box", issuer: "cloud", presence: "online", machineId: "machine-000020a7", machineName: "build-box" }),
      entry("k-9afb", { displayName: "ns3042610 (9AFB)", issuer: "cloud", presence: "online", machineId: "machine-00009afb", machineName: "ns3042610 (9AFB)" }),
      entry("k-aee8", { displayName: "ns3042610 (AEE8)", issuer: "cloud", presence: "online", machineId: "machine-0000aee8", machineName: "ns3042610 (AEE8)", lastSeenAt: Date.now() }),
      entry("k-rev1", { displayName: "ns3042610 (REV1)", issuer: "cloud", presence: "online", machineId: "machine-0000rev1", machineName: "ns3042610 (REV1)" }),
    ]
    directory.changed()
    await settle()
    kaee8.setStatus({ state: "ready", protocol: 1100, machineName: "ns3042610" } as never)
    k20a7.emit({
      event: "remote_machines_changed",
      machines: [
        { machine_id: "machine-00009afb", display_name: "ns3042610", presence: "online", kernels: [{ kernel_id: "k-9afb", local_protocol: 1100 }] },
        { machine_id: "machine-0000aee8", display_name: "ns3042610", presence: "online", kernels: [{ kernel_id: "k-aee8", local_protocol: 1100 }] },
        { machine_id: "machine-0000rev1", display_name: "ns3042610", presence: "online", kernels: [{ kernel_id: "k-rev1", local_protocol: 1100 }] },
      ],
      offline_machines: [],
    } as never)
    assert.equal(navigator.kernels.get().byId["k-aee8"]?.name, "ns3042610 (AEE8)")
    assert.equal(navigator.kernels.get().byId["k-aee8"]?.machineName, "ns3042610 (AEE8)")

    // When the other two rename away so only AEE8 keeps "ns3042610", AEE8 stands alone without a short ending.
    k9afb.emit({
      event: "relay_status_changed",
      status: { daemon_id: "k-9afb", machine_id: "machine-00009afb", machine_alias: "studio", os_machine_name: "ns3042610", machine_name_chosen: true },
    } as never)
    krev1.emit({
      event: "relay_status_changed",
      status: { daemon_id: "k-rev1", machine_id: "machine-0000rev1", machine_alias: "reviewer", os_machine_name: "ns3042610", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["k-aee8"]?.name, "ns3042610")
    assert.equal(navigator.kernels.get().byId["k-aee8"]?.machineName, "ns3042610")
    assert.equal(navigator.kernels.get().byId["k-9afb"]?.name, "studio")
    assert.equal(navigator.kernels.get().byId["k-rev1"]?.name, "reviewer")

    // When build-box is renamed back to "ns3042610", both colliding machines immediately get their short endings again.
    k20a7.emit({
      event: "relay_status_changed",
      status: { daemon_id: "k-20a7", machine_id: "machine-000020a7", machine_alias: "ns3042610", os_machine_name: "ns3042610", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["k-20a7"]?.name, "ns3042610 (20A7)")
    assert.equal(navigator.kernels.get().byId["k-aee8"]?.name, "ns3042610 (AEE8)")
  } finally {
    await navigator.close()
  }
})

test("row 2346 review 1: non-colliding secondary kernel ordinal keeps ubuntu-2 without doubling or spurious rename", () => {
  const initial = applyDirectory(noKernels, [
    entry("k-1", { displayName: "ubuntu", machineId: "m-1", machineName: "ubuntu", presence: "online" }),
    entry("k-2", { displayName: "ubuntu-2", machineId: "m-1", machineName: "ubuntu-2", presence: "online" }),
  ])
  assert.equal(initial.byId["k-1"]?.name, "ubuntu")
  assert.equal(initial.byId["k-2"]?.name, "ubuntu-2")
  assert.equal(initial.byId["k-2"]?.machineName, "ubuntu-2")

  const connected = applyLinkStatus(initial, kernelId("k-2"), { state: "ready", protocol: 1100, machineName: "ubuntu" } as never)
  assert.equal(connected.byId["k-2"]?.name, "ubuntu-2")
  assert.equal(connected.byId["k-2"]?.machineName, "ubuntu-2")
  assert.equal(connected.byId["k-2"]?.renamed, undefined)
})

test("row 2346 review 2: live machine rename updates machineName without overwriting a distinct per-kernel displayName", async () => {
  const host = new FakeLink(kernelId("k-host"))
  const peer = new FakeLink(kernelId("k-peer"))
  host.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  peer.answer = request => "GetRoomListSnapshot" in request ? reply(snapshot([])) : {}
  const entries = [
    entry("k-host", { displayName: "Host", machineId: "m-host", machineName: "Host", presence: "online" }),
    entry("k-peer", { displayName: "Reviewer", machineId: "m-peer", machineName: "Mac", presence: "online" }),
  ]
  const navigator = startNavigator({
    directory: { list: async () => entries, onChanged: () => () => {} },
    openKernelLink(id) { return id === "k-host" ? host : peer },
  })
  try {
    await settle()
    host.setStatus({ state: "ready", protocol: 1100, machineName: "Host" } as never)
    peer.setStatus({ state: "ready", protocol: 1100, machineName: "Mac" } as never)
    await settle()
    // Rename via remote_machines_changed (populated machines.renamedFrom["m-peer"] = ["Mac"]).
    host.emit({
      event: "remote_machines_changed",
      machines: [{ machine_id: "m-peer", machine_alias: "Mac", display_name: "Mac", presence: "online", kernels: [{ kernel_id: "k-peer", local_protocol: 1100 }] }],
      offline_machines: [],
    } as never)
    host.emit({
      event: "remote_machines_changed",
      machines: [{ machine_id: "m-peer", machine_alias: "Studio", display_name: "Studio", presence: "online", kernels: [{ kernel_id: "k-peer", local_protocol: 1100 }] }],
      offline_machines: [],
    } as never)
    assert.equal(navigator.kernels.get().byId["k-peer"]?.name, "Reviewer", "distinct per-kernel display name must not be clobbered")
    assert.equal(navigator.kernels.get().byId["k-peer"]?.machineName, "Studio")

    // Rename again via direct relay_status_changed from the peer itself.
    peer.emit({
      event: "relay_status_changed",
      status: { daemon_id: "k-peer", machine_id: "m-peer", machine_alias: "Lab", os_machine_name: "Mac", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["k-peer"]?.name, "Reviewer", "direct relay_status_changed must keep distinct per-kernel display name")
    assert.equal(navigator.kernels.get().byId["k-peer"]?.machineName, "Lab")
  } finally {
    await navigator.close()
  }
})

test("row 2346: paired self-hosted kernels without machineId disambiguate when answering, survive offline/online, and update on live rename", async () => {
  const k1 = new FakeLink(kernelId("kernel-cbab2a6809dc3beb"))
  const k2 = new FakeLink(kernelId("kernel-7822330e7475bb43"))
  const entries = [
    entry("kernel-cbab2a6809dc3beb", { displayName: "box-node", issuer: "pasted", presence: "unknown" }),
    entry("kernel-7822330e7475bb43", { displayName: "box-node", issuer: "pasted", presence: "unknown" }),
  ]
  const navigator = startNavigator({
    directory: { list: async () => entries, onChanged: () => () => {} },
    openKernelLink(id) { return id === "kernel-cbab2a6809dc3beb" ? k1 : k2 },
  })
  try {
    await settle()
    k1.setStatus({ state: "ready", protocol: 1100, machineName: "box-node" } as never)
    k2.setStatus({ state: "ready", protocol: 1100, machineName: "box-node" } as never)
    await settle()
    assert.equal(navigator.kernels.get().byId["kernel-cbab2a6809dc3beb"]?.name, "box-node (3BEB)")
    assert.equal(navigator.kernels.get().byId["kernel-7822330e7475bb43"]?.name, "box-node (BB43)")

    // Taking k2 offline keeps both disambiguated.
    k2.setStatus({ state: "unreachable", reason: "offline" })
    await settle()
    assert.equal(navigator.kernels.get().byId["kernel-cbab2a6809dc3beb"]?.name, "box-node (3BEB)")
    assert.equal(navigator.kernels.get().byId["kernel-7822330e7475bb43"]?.name, "box-node (BB43)")

    // Bringing k2 back keeps both disambiguated.
    k2.setStatus({ state: "ready", protocol: 1100, machineName: "box-node" } as never)
    await settle()
    assert.equal(navigator.kernels.get().byId["kernel-cbab2a6809dc3beb"]?.name, "box-node (3BEB)")
    assert.equal(navigator.kernels.get().byId["kernel-7822330e7475bb43"]?.name, "box-node (BB43)")

    // Renaming k1 live makes k1 "build-box" and k2 stand alone as "box-node".
    k1.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-cbab2a6809dc3beb", machine_id: "m-shared", machine_alias: "build-box", os_machine_name: "box-node", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-cbab2a6809dc3beb"]?.name, "build-box")
    assert.equal(navigator.kernels.get().byId["kernel-7822330e7475bb43"]?.name, "box-node")

    // Resetting k1 back to OS name re-disambiguates both.
    k1.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-cbab2a6809dc3beb", machine_id: "m-shared", machine_alias: "box-node", os_machine_name: "box-node", machine_name_chosen: false },
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-cbab2a6809dc3beb"]?.name, "box-node (3BEB)")
    assert.equal(navigator.kernels.get().byId["kernel-7822330e7475bb43"]?.name, "box-node (BB43)")
  } finally {
    await navigator.close()
  }
})

test("row 2346 review 3: paired self-hosted kernel with existing custom alias follows live renames and never freezes stale (XXXX) endings", async () => {
  const k1 = new FakeLink(kernelId("kernel-cbab2a6809dc3beb"))
  const k2 = new FakeLink(kernelId("kernel-7822330e7475bb43"))
  const entries = [
    entry("kernel-cbab2a6809dc3beb", { displayName: "build-box", issuer: "pasted", presence: "unknown" }),
    entry("kernel-7822330e7475bb43", { displayName: "build-box", issuer: "pasted", presence: "unknown" }),
  ]
  const navigator = startNavigator({
    directory: { list: async () => entries, onChanged: () => () => {} },
    openKernelLink(id) { return id === "kernel-cbab2a6809dc3beb" ? k1 : k2 },
  })
  try {
    await settle()
    // Both paired kernels already have custom machine_alias "build-box" on OS host "ns3042610".
    k1.setStatus({ state: "ready", protocol: 1100, machineName: "build-box" } as never)
    k2.setStatus({ state: "ready", protocol: 1100, machineName: "build-box" } as never)
    await settle()
    assert.equal(navigator.kernels.get().byId["kernel-cbab2a6809dc3beb"]?.name, "build-box (3BEB)")
    assert.equal(navigator.kernels.get().byId["kernel-7822330e7475bb43"]?.name, "build-box (BB43)")

    // Live rename k1 from its existing custom alias "build-box" -> "prod-box".
    k1.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-cbab2a6809dc3beb", machine_id: "m-1", machine_alias: "prod-box", os_machine_name: "ns3042610", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-cbab2a6809dc3beb"]?.name, "prod-box")
    assert.equal(navigator.kernels.get().byId["kernel-7822330e7475bb43"]?.name, "build-box")

    // Clearing k2's custom alias back to its OS hostname "ns3042610" must also update k2 live.
    k2.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-7822330e7475bb43", machine_id: "m-2", machine_alias: null, os_machine_name: "ns3042610", machine_name_chosen: false },
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-7822330e7475bb43"]?.name, "ns3042610")
  } finally {
    await navigator.close()
  }

  // Direct store guard: a machineName: null paired kernel whose displayName does not track the machine name
  // must not populate rawMachineName or freeze a stale (XXXX) ending when relay_status_changed carries another alias.
  const paired = applyDirectory(noKernels, [
    entry("kernel-cbab2a6809dc3beb", { displayName: "custom-label", issuer: "pasted", presence: "online", lastSeenAt: 100 }),
    entry("kernel-7822330e7475bb43", { displayName: "custom-label", issuer: "pasted", presence: "online", lastSeenAt: 100 }),
  ])
  const afterUnrelated = applyObservedMachineName(paired, kernelId("kernel-cbab2a6809dc3beb"), "prod-box", ["ns3042610"])
  assert.equal(afterUnrelated.byId["kernel-cbab2a6809dc3beb"]?.name, "custom-label (3BEB)")
  assert.equal(afterUnrelated.byId["kernel-7822330e7475bb43"]?.name, "custom-label (BB43)")
  assert.equal(afterUnrelated.byId["kernel-cbab2a6809dc3beb"]?.machineName, null)
})

test("row 2346: two running machines on one computer given the same name are told apart across directory load, live rename, and stopped sibling while -2 and Cloud endings stay", async () => {
  // Real Cloud directory shape (machineDisplayNames + cloudKernelEntry):
  // when two kernels on one computer both have chosenName "round-m3", Cloud suppresses "-2",
  // sees only one machineId for "round-m3", and sends identical displayName/machineName "round-m3".
  const directory = new FakeDirectory()
  directory.entries = [
    entry("kernel-55667788", { displayName: "round-m3", issuer: "cloud", presence: "online", machineId: "m-workbox", machineName: "round-m3" }),
    entry("kernel-11223344", { displayName: "round-m3", issuer: "cloud", presence: "online", machineId: "m-workbox", machineName: "round-m3" }),
    entry("kernel-aaaa1111", { displayName: "workbox", issuer: "cloud", presence: "online", machineId: "m-workbox", machineName: "workbox" }),
    entry("kernel-bbbb2222", { displayName: "workbox-2", issuer: "cloud", presence: "online", machineId: "m-workbox", machineName: "workbox-2" }),
    entry("kernel-dead9999", { displayName: "workbox", issuer: "cloud", presence: "offline", machineId: "m-workbox", machineName: "workbox", lastSeenAt: 1000 }),
    entry("kernel-c10011a1", { displayName: "box (11A1)", issuer: "cloud", presence: "online", machineId: "machine-000011a1", machineName: "box (11A1)" }),
    entry("kernel-c2009afb", { displayName: "box (9AFB)", issuer: "cloud", presence: "online", machineId: "machine-00009afb", machineName: "box (9AFB)" }),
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
    const m3a = links.get("kernel-55667788")!
    const m3b = links.get("kernel-11223344")!
    m3a.setStatus({ state: "ready", protocol: 1100, machineName: "round-m3" } as never)
    m3b.setStatus({ state: "ready", protocol: 1100, machineName: "round-m3" } as never)
    links.get("kernel-aaaa1111")!.setStatus({ state: "ready", protocol: 1100, machineName: "workbox" } as never)
    links.get("kernel-bbbb2222")!.setStatus({ state: "ready", protocol: 1100, machineName: "workbox" } as never)
    links.get("kernel-c10011a1")!.setStatus({ state: "ready", protocol: 1100, machineName: "box" } as never)
    links.get("kernel-c2009afb")!.setStatus({ state: "ready", protocol: 1100, machineName: "box" } as never)
    await settle()

    // Two running kernels on one computer sharing "round-m3" get distinct short endings,
    // while their computer machineName stays unchanged.
    assert.equal(navigator.kernels.get().byId["kernel-55667788"]?.name, "round-m3 (7788)")
    assert.equal(navigator.kernels.get().byId["kernel-11223344"]?.name, "round-m3 (3344)")
    assert.equal(navigator.kernels.get().byId["kernel-55667788"]?.machineName, "round-m3")
    assert.equal(navigator.kernels.get().byId["kernel-11223344"]?.machineName, "round-m3")
    // A name that exists once among running machines stands alone (offline sibling does not trigger a suffix).
    assert.equal(navigator.kernels.get().byId["kernel-aaaa1111"]?.name, "workbox")
    // "-2" and Cloud directory endings stay untouched.
    assert.equal(navigator.kernels.get().byId["kernel-bbbb2222"]?.name, "workbox-2")
    assert.equal(navigator.kernels.get().byId["kernel-c10011a1"]?.name, "box (11A1)")
    assert.equal(navigator.kernels.get().byId["kernel-c2009afb"]?.name, "box (9AFB)")

    // Re-emitting the same chosen alias on reconnect must not freeze a spurious rename override.
    m3b.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-11223344", machine_id: "m-workbox", machine_alias: "round-m3", os_machine_name: "workbox", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-11223344"]?.name, "round-m3 (3344)")
    assert.equal(navigator.kernels.get().byId["kernel-11223344"]?.renamed, undefined)

    // Renaming one sibling live to a unique name makes both stand alone immediately; stale directory must not revert it.
    m3b.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-11223344", machine_id: "m-workbox", machine_alias: "round-m3-aux", os_machine_name: "workbox", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-55667788"]?.name, "round-m3")
    assert.equal(navigator.kernels.get().byId["kernel-11223344"]?.name, "round-m3-aux")
    directory.changed()
    await settle()
    assert.equal(navigator.kernels.get().byId["kernel-55667788"]?.name, "round-m3")
    assert.equal(navigator.kernels.get().byId["kernel-11223344"]?.name, "round-m3-aux")

    // Renaming it back to "round-m3" live disambiguates both immediately before Cloud catches up.
    directory.entries = directory.entries.map(item => item.kernelId === "kernel-11223344"
      ? { ...item, displayName: "round-m3-aux", machineName: "round-m3-aux" }
      : item)
    directory.changed()
    await settle()
    m3b.emit({
      event: "relay_status_changed",
      status: { daemon_id: "kernel-11223344", machine_id: "m-workbox", machine_alias: "round-m3", os_machine_name: "workbox", machine_name_chosen: true },
    } as never)
    assert.equal(navigator.kernels.get().byId["kernel-55667788"]?.name, "round-m3 (7788)")
    assert.equal(navigator.kernels.get().byId["kernel-11223344"]?.name, "round-m3 (3344)")
    // Stale directory still reporting round-m3-aux must keep both disambiguated.
    directory.changed()
    await settle()
    assert.equal(navigator.kernels.get().byId["kernel-55667788"]?.name, "round-m3 (7788)")
    assert.equal(navigator.kernels.get().byId["kernel-11223344"]?.name, "round-m3 (3344)")
  } finally {
    await navigator.close()
  }

  // Mixed clash: two running kernels on computer A + one on computer B, all named "box".
  // Cloud gives A "(AAAA)" on both kernels and B "(BBBB)": A's two kernels must not get double parentheses,
  // and B keeps Cloud's "(BBBB)".
  const mixed = applyDirectory(noKernels, [
    entry("kernel-00001111", { displayName: "box (AAAA)", issuer: "cloud", presence: "online", machineId: "machine-0000aaaa", machineName: "box (AAAA)" }),
    entry("kernel-00002222", { displayName: "box (AAAA)", issuer: "cloud", presence: "online", machineId: "machine-0000aaaa", machineName: "box (AAAA)" }),
    entry("kernel-00003333", { displayName: "box (BBBB)", issuer: "cloud", presence: "online", machineId: "machine-0000bbbb", machineName: "box (BBBB)" }),
  ])
  assert.equal(mixed.byId["kernel-00001111"]?.name, "box (1111)")
  assert.equal(mixed.byId["kernel-00002222"]?.name, "box (2222)")
  assert.equal(mixed.byId["kernel-00003333"]?.name, "box (BBBB)")
  assert.equal(mixed.byId["kernel-00001111"]?.machineName, "box (AAAA)")
  assert.equal(mixed.byId["kernel-00002222"]?.machineName, "box (AAAA)")

  // Two different computers sharing a name when a sibling on computer B is renamed to match
  // single-kernel computer A ("Cloud 10"): both running kernels get distinct suffixes.
  const twoComputers = applyDirectory(noKernels, [
    entry("kernel-aaaa1111", { displayName: "Cloud 10", issuer: "cloud", presence: "online", machineId: "machine-boat", machineName: "Cloud 10" }),
    entry("kernel-bbbb2222", { displayName: "workbox", issuer: "cloud", presence: "online", machineId: "machine-workbox", machineName: "workbox" }),
    entry("kernel-cccc3333", { displayName: "workbox-aux", issuer: "cloud", presence: "online", machineId: "machine-workbox", machineName: "workbox" }),
  ])
  const afterCrossComputerRename = applyKernelRenamed(twoComputers, "kernel-cccc3333" as never, "Cloud 10")
  assert.equal(afterCrossComputerRename.byId["kernel-aaaa1111"]?.name, "Cloud 10 (1111)")
  assert.equal(afterCrossComputerRename.byId["kernel-cccc3333"]?.name, "Cloud 10 (3333)")
  assert.equal(afterCrossComputerRename.byId["kernel-bbbb2222"]?.name, "workbox")
})
