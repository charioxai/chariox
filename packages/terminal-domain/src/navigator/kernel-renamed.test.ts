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

test("row 1625: applyKernelRenamed updates machineName and siblings, and survives two renames in a row against stale directory reads", () => {
  const initial = applyDirectory(noKernels, [
    entry("mac-1", { displayName: "Mac", machineId: "m-mac", machineName: "Mac" }),
    entry("mac-2", { displayName: "Mac", machineId: "m-mac", machineName: "Mac" }),
    entry("mac-custom", { displayName: "Reviewer", machineId: "m-mac", machineName: "Mac" }),
  ])
  const first = applyKernelRenamed(initial, kernelId("mac-1"), "Studio")
  assert.equal(first.byId["mac-1"]?.name, "Studio")
  assert.equal(first.byId["mac-1"]?.machineName, "Studio")
  assert.equal(first.byId["mac-2"]?.name, "Studio")
  assert.equal(first.byId["mac-2"]?.machineName, "Studio")
  assert.equal(first.byId["mac-custom"]?.name, "Reviewer", "distinct kernel alias stays")
  assert.equal(first.byId["mac-custom"]?.machineName, "Studio", "shared physical machine name updates")

  const second = applyKernelRenamed(first, kernelId("mac-1"), "Lab")
  assert.equal(second.byId["mac-1"]?.name, "Lab")
  assert.equal(second.byId["mac-1"]?.machineName, "Lab")

  // Stale directory reporting either the original name OR the intermediate first rename must not revert the second rename.
  const staleOriginal = applyDirectory(second, [entry("mac-1", { displayName: "Mac", machineId: "m-mac", machineName: "Mac" })])
  assert.equal(staleOriginal.byId["mac-1"]?.name, "Lab")
  assert.equal(staleOriginal.byId["mac-1"]?.machineName, "Lab")

  const staleIntermediate = applyDirectory(staleOriginal, [entry("mac-1", { displayName: "Studio", machineId: "m-mac", machineName: "Studio" })])
  assert.equal(staleIntermediate.byId["mac-1"]?.name, "Lab")
  assert.equal(staleIntermediate.byId["mac-1"]?.machineName, "Lab")

  // Renaming back to an earlier name works cleanly.
  const backToOriginal = applyKernelRenamed(staleIntermediate, kernelId("mac-1"), "Mac")
  assert.equal(backToOriginal.byId["mac-1"]?.name, "Mac")
  assert.equal(backToOriginal.byId["mac-1"]?.machineName, "Mac")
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
