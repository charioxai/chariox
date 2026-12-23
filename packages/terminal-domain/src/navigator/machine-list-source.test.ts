// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where the page's machine list comes from, and what a change of source does to it (follow-up A of the machines-live drill):
// pages with the same links read the same kernel, a machine the old source listed does not vanish when the source changes,
// and a machine Remove unlinked in the account does not come back from a kernel that still remembers it.
import assert from "node:assert/strict"
import test from "node:test"
import { kernelAvailability, shownKernelIds } from "./kernels-store.js"
import { offlineMachines } from "./machines-store.js"
import { KernelNeedsUpdate, requireWebKernelProtocol, webMinimumKernelProtocol } from "@chariox/kernel-transport/kernel-protocol-minimum"
import { startNavigator } from "./navigator.js"
import { entry, FakeDirectory, FakeLink, kernelId, manualTimers, settle } from "./test-support.js"

/** A listed machine runs the kernel of the same name (machine `m-a` runs kernel `a`) at the web's protocol. */
const listed = (id: string, presence: "online" | "reconnecting" = "online") => ({ machine_id: id, display_name: `${id} name`, presence, kernels: [{ kernel_id: id.replace(/^m-/, ""), local_protocol: webMinimumKernelProtocol }] })
const cloud = "https://cloud.test/account/realm"
const offline = (id: string, directory: string | null = cloud) => ({ machine_id: id, display_name: `${id} name`, last_seen_ms: 7, ...directory ? { directory } : {} })
const answer = (machines: unknown[], offlineMachines: unknown[] = []) => () => ({ RemoteMachinesListed: { directory: cloud, machines, offline_machines: offlineMachines } })
// What the page's link does with the protocol a kernel reports (browser-kernel-link.ts).
const connect = (protocol: number) => {
  try { requireWebKernelProtocol(protocol); return { state: "ready" as const, protocol } } catch (error) {
    if (error instanceof KernelNeedsUpdate) return { state: "needs-update" as const, protocol: error.protocol }
    throw error
  }
}

function page(ids: readonly string[], options: { now?: () => number; machineIds?: Readonly<Record<string, string>> } = {}) {
  const directory = new FakeDirectory()
  directory.entries = ids.map(id => entry(id, { machineId: options.machineIds?.[id] ?? `m-${id}` }))
  const links = new Map(ids.map(id => [id, new FakeLink(kernelId(id))]))
  const timers = manualTimers()
  const forgotten: string[] = []
  const navigator = startNavigator({
    directory: { list: () => directory.list(), onChanged: listener => directory.onChanged(listener), forget: async id => { forgotten.push(id); directory.entries = directory.entries.filter(item => item.kernelId !== id) } },
    openKernelLink: id => links.get(id)!, schedule: timers.schedule, ...options.now ? { now: options.now } : {},
  })
  return { navigator, links, directory, timers, forgotten }
}

test("two pages with the same kernels connected read the machine list from the same kernel, whichever connected first", async () => {
  const lists = { a: answer([listed("m-b")], [offline("m-c")]), b: answer([listed("m-a")], []) }
  const one = page(["a", "b"]), two = page(["a", "b"])
  try {
    for (const p of [one, two]) for (const [id, link] of p.links) link.machinesAnswer = lists[id as "a" | "b"]
    await settle()
    one.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    one.links.get("b")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    two.links.get("b")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    two.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    const from = (p: typeof one) => { const state = p.navigator.machines.get(); return state.phase === "known" ? state.from : null }
    assert.equal(from(one), "a")
    assert.equal(from(two), "a", "the first kernel of the directory, not the first that connected")
    assert.deepEqual(offlineMachines(two.navigator.machines.get(), two.navigator.kernels.get()), offlineMachines(one.navigator.machines.get(), one.navigator.kernels.get()))
  } finally { await one.navigator.close(); await two.navigator.close() }
})

test("when the source of the list drops, a machine it listed that the next source does not know is Reconnecting, then Offline on the usual clock", async () => {
  let now = 1_000_000
  const p = page(["a", "b", "c"], { now: () => now })
  try {
    p.links.get("a")!.machinesAnswer = answer([listed("m-b"), listed("m-c")])
    p.links.get("b")!.machinesAnswer = answer([listed("m-a", "reconnecting")])
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    p.links.get("b")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    assert.deepEqual(shownKernelIds(p.navigator.kernels.get()), ["a", "b", "c"])
    p.links.get("a")!.setStatus({ state: "reconnecting", reason: "relay dropped" }); await settle()
    const state = p.navigator.machines.get()
    assert.ok(state.phase === "known" && state.from === "b", "the list now comes from b")
    const c = () => p.navigator.kernels.get().byId.c!
    assert.equal(c().machinePresence, "reconnecting", "c's machine, which b does not know, did not vanish")
    assert.equal(kernelAvailability(c()).machineUp, true)
    now += 10 * 60_000; p.timers.fire(); await settle()
    assert.equal(c().machinePresence, "unlisted", "never confirmed, it is Offline after the reconnecting window")
    assert.deepEqual(offlineMachines(p.navigator.machines.get(), p.navigator.kernels.get()).map(machine => machine.machineId), ["m-c"])
  } finally { await p.navigator.close() }
})

test("a machine Remove unlinked does not come back when the list fails over to a kernel that still remembers it", async () => {
  const p = page(["a", "b", "gone"])
  try {
    for (const id of ["a", "b"]) p.links.get(id)!.machinesAnswer = answer([listed(id === "a" ? "m-b" : "m-a")], [offline("m-gone")])
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    p.links.get("b")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    p.links.get("a")!.machinesAnswer = request => "ForgetRemoteMachine" in request ? { RemoteMachineForgotten: { machine_id: "m-gone", display_name: "m-gone name" } } : { RemoteMachinesListed: { directory: cloud, machines: [listed("m-b")], offline_machines: [] } }
    assert.deepEqual(await p.navigator.forgetMachine("m-gone"), { changed: true })
    await settle()
    assert.deepEqual(p.forgotten, ["gone"], "Remove unlinks the machine's kernel in the account")
    p.links.get("a")!.setStatus({ state: "reconnecting", reason: "relay dropped" }); await settle()
    const state = p.navigator.machines.get()
    assert.ok(state.phase === "known" && state.from === "b")
    assert.deepEqual(offlineMachines(state, p.navigator.kernels.get()), [], "b still remembers it, but the account no longer has it")
  } finally { await p.navigator.close() }
})

for (const rejectFirst of [false, true]) test(`Remove forgets both independent registries ${rejectFirst ? "after a retried failure" : "before failover"}`, async () => {
  const p = page(["a", "b"])
  const machineId = "m-private"
  const registries = new Map(["a", "b"].map(id => [id, new Set([machineId])]))
  let fail = rejectFirst
  try {
    for (const [id, registry] of registries) {
      p.links.get(id)!.machinesAnswer = request => {
        if ("ForgetRemoteMachine" in request) {
          assert.deepEqual(request.ForgetRemoteMachine, { machine_ref: machineId })
          if (id === "b" && fail) return new Error("Second registry is temporarily unavailable")
          assert.ok(registry.delete(machineId))
          return { RemoteMachineForgotten: { machine_id: machineId, display_name: "Private machine" } }
        }
        return { RemoteMachinesListed: { machines: [], offline_machines: [...registry].map(id => offline(id, null)) } }
      }
    }
    await settle()
    for (const link of p.links.values()) link.setStatus({ state: "ready", protocol: 1012 })
    await settle()
    const shown = () => offlineMachines(p.navigator.machines.get(), p.navigator.kernels.get()).map(machine => machine.machineId)
    assert.deepEqual(shown(), [machineId])
    if (rejectFirst) {
      assert.deepEqual(await p.navigator.forgetMachine(machineId), { changed: false, reason: "Second registry is temporarily unavailable" })
      assert.deepEqual(shown(), [machineId], "the source keeps the row for a retry")
      assert.deepEqual([...registries.values()].map(registry => registry.size), [1, 1])
      fail = false
    }
    assert.deepEqual(await p.navigator.forgetMachine(machineId), { changed: true })
    assert.deepEqual(shown(), [])
    p.links.get("a")!.setStatus({ state: "reconnecting", reason: "relay dropped" }); await settle()
    const state = p.navigator.machines.get()
    assert.ok(state.phase === "known" && state.from === "b")
    assert.deepEqual(shown(), [], "the second registry does not bring the machine back")
    assert.deepEqual([...registries.values()].map(registry => registry.size), [0, 0])
  } finally { await p.navigator.close() }
})

// Review P2 (c#755): independent registries start their absence clocks when each kernel first observes the loss, so the source can
// show a machine Offline while a sibling still remembers it as Reconnecting. Remove clears both, so failover cannot bring it back.
test("Remove clears a sibling registry that still remembers the machine as Reconnecting, so failover does not bring it back", async () => {
  let now = 1_000_000
  const p = page(["a", "b"], { now: () => now })
  const machineId = "m-private"
  const registry = { a: "offline" as "offline" | null, b: "reconnecting" as "reconnecting" | null }
  const forgot: string[] = []
  try {
    for (const id of ["a", "b"] as const) {
      p.links.get(id)!.machinesAnswer = request => {
        if ("ForgetRemoteMachine" in request) {
          forgot.push(id)
          if (registry[id] === null) return new Error(`no live remote machine found for \`${machineId}\``)
          registry[id] = null
          return { RemoteMachineForgotten: { machine_id: machineId, display_name: "Private machine" } }
        }
        return { RemoteMachinesListed: {
          machines: registry[id] === "reconnecting" ? [listed(machineId, "reconnecting")] : [],
          offline_machines: registry[id] === "offline" ? [offline(machineId, null)] : [],
        } }
      }
    }
    await settle()
    for (const link of p.links.values()) link.setStatus({ state: "ready", protocol: 1012 })
    await settle()
    const shown = () => offlineMachines(p.navigator.machines.get(), p.navigator.kernels.get()).map(machine => machine.machineId)
    assert.deepEqual(shown(), [machineId])
    assert.deepEqual(await p.navigator.forgetMachine(machineId), { changed: true })
    assert.deepEqual(forgot.sort(), ["a", "b"], "the sibling that remembers it as Reconnecting is cleared too")
    assert.deepEqual(registry, { a: null, b: null })
    p.links.get("a")!.setStatus({ state: "reconnecting", reason: "relay dropped" }); await settle()
    const state = p.navigator.machines.get()
    assert.ok(state.phase === "known" && state.from === "b")
    now += 10 * 60_000; p.timers.fire(); await settle()
    assert.ok(!shown().includes(machineId), "after failover and the absence clock the removed machine does not reappear Offline")
  } finally { await p.navigator.close() }
})

test("a sibling whose list is still renewing is asked to forget the machine instead of its absence counting as proof", async () => {
  const p = page(["a", "b"])
  const machineId = "m-private"
  const forgot: string[] = []
  try {
    p.links.get("a")!.machinesAnswer = request => "ForgetRemoteMachine" in request
      ? (forgot.push("a"), { RemoteMachineForgotten: { machine_id: machineId, display_name: "Private machine" } })
      : { RemoteMachinesListed: { machines: [], offline_machines: [offline(machineId, null)] } }
    p.links.get("b")!.machinesAnswer = request => "ForgetRemoteMachine" in request
      ? (forgot.push("b"), { RemoteMachineForgotten: { machine_id: machineId, display_name: "Private machine" } })
      : { RemoteMachinesListed: { renewing: true, machines: [], offline_machines: [] } }
    await settle()
    for (const link of p.links.values()) link.setStatus({ state: "ready", protocol: 1012 })
    await settle()
    assert.deepEqual(await p.navigator.forgetMachine(machineId), { changed: true })
    assert.deepEqual(forgot.sort(), ["a", "b"], "a list still renewing does not prove the sibling forgot it")
  } finally { await p.navigator.close() }
})

// Review 5968660183 P2-2: a machine belongs to its directory or transport. The account's membership decides only for a machine
// of the account's Cloud directory; a self-hosted (private relay) machine has no directory, and its Offline row stays.
test("an Offline machine of a private relay is shown: the account's membership decides only for its own directory's machines", async () => {
  const p = page(["a"])
  try {
    p.links.get("a")!.machinesAnswer = answer([], [offline("m-selfhosted", null), offline("m-unlinked")])
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    assert.deepEqual(offlineMachines(p.navigator.machines.get(), p.navigator.kernels.get()).map(machine => machine.machineId), ["m-selfhosted"])
  } finally { await p.navigator.close() }
})

// Review 5968660183 P2-1: a carried machine that went Offline stays Offline across later lists until its own directory drops it.
test("a carried machine that went Offline stays in the Offline group across the next list updates", async () => {
  let now = 1_000_000
  const p = page(["a", "b", "c"], { now: () => now })
  try {
    p.links.get("a")!.machinesAnswer = answer([listed("m-b"), { ...listed("m-c"), directory: cloud }])
    p.links.get("b")!.machinesAnswer = answer([listed("m-a", "reconnecting")])
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    p.links.get("b")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    p.links.get("a")!.setStatus({ state: "reconnecting", reason: "relay dropped" }); await settle()
    now += 10 * 60_000; p.timers.fire(); await settle()
    const shown = () => offlineMachines(p.navigator.machines.get(), p.navigator.kernels.get()).map(machine => machine.machineId)
    assert.deepEqual(shown(), ["m-c"])
    for (let update = 0; update < 2; update++) {
      p.links.get("b")!.emit({ event: "remote_machines_changed", directory: cloud, machines: [listed("m-a", "reconnecting")], offline_machines: [] } as never); await settle()
      assert.deepEqual(shown(), ["m-c"], `still Offline after list update ${update + 1}`)
    }
    p.directory.entries = p.directory.entries.filter(item => item.kernelId !== "c"); p.directory.changed(); await settle()
    assert.deepEqual(shown(), [], "its directory dropped it")
  } finally { await p.navigator.close() }
})

// Review 5969590282 P2-1: the account's membership decides only for the directory the answering kernel reads. An Offline machine
// another directory's kernel recorded in the shared registry stays, with its Remove action; on a self-hosted directory (no Cloud
// membership, no machine ids) every Offline machine the kernel reports stays.
test("an Offline machine of another directory, or any on a self-hosted directory, is shown: membership is the answering directory's", async () => {
  const other = "https://cloud.test/account-2/realm"
  const p = page(["a"])
  try {
    p.links.get("a")!.machinesAnswer = () => ({ RemoteMachinesListed: { directory: cloud, machines: [], offline_machines: [offline("m-other", other), offline("m-unlinked")] } })
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    assert.deepEqual(offlineMachines(p.navigator.machines.get(), p.navigator.kernels.get()).map(machine => machine.machineId), ["m-other"])
  } finally { await p.navigator.close() }
  const selfHosted = page(["a"])
  try {
    selfHosted.directory.entries = [entry("a", { issuer: "kernel" })]; selfHosted.directory.changed()
    selfHosted.links.get("a")!.machinesAnswer = () => ({ RemoteMachinesListed: { directory: cloud, machines: [], offline_machines: [offline("m-remembered")] } })
    await settle()
    selfHosted.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    assert.deepEqual(offlineMachines(selfHosted.navigator.machines.get(), selfHosted.navigator.kernels.get()).map(machine => machine.machineId), ["m-remembered"])
  } finally { await selfHosted.navigator.close() }
})

// Review 5969590282 P2-2: Remove clears what the page kept of the machine. A private-relay machine carried Offline from an earlier
// source is gone once the kernel confirms its removal, and later lists that omit it do not bring it back.
test("a removed private-relay machine that was carried Offline leaves the Offline group and stays gone", async () => {
  let now = 1_000_000
  const p = page(["a", "b"], { now: () => now })
  try {
    p.links.get("a")!.machinesAnswer = answer([listed("m-b"), listed("m-relay")])
    p.links.get("b")!.machinesAnswer = request => "ForgetRemoteMachine" in request ? { RemoteMachineForgotten: { machine_id: "m-relay", display_name: "m-relay name" } } : { RemoteMachinesListed: { machines: [listed("m-a", "reconnecting")], offline_machines: [] } }
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    p.links.get("b")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    p.links.get("a")!.setStatus({ state: "reconnecting", reason: "relay dropped" }); await settle()
    now += 10 * 60_000; p.timers.fire(); await settle()
    const shown = () => offlineMachines(p.navigator.machines.get(), p.navigator.kernels.get()).map(machine => machine.machineId)
    assert.deepEqual(shown(), ["m-relay"], "carried, then Offline")
    assert.deepEqual(await p.navigator.forgetMachine("m-relay"), { changed: true })
    await settle()
    assert.deepEqual(shown(), [], "the kernel removed it")
    p.links.get("b")!.emit({ event: "remote_machines_changed", directory: cloud, machines: [listed("m-a", "reconnecting")], offline_machines: [] } as never); await settle()
    assert.deepEqual(shown(), [], "a later list that omits it does not bring it back")
  } finally { await p.navigator.close() }
})

// Review 5969590282 P2-3: a kernel below 1013 lists machines without their directory, so the page cannot tell a Cloud machine
// from a private-relay one. Such a kernel is Update needed and never the list's source: Remove's unlink at one source holds when
// the list fails over, whatever an older kernel still remembers.
test("a kernel that cannot say which directory a machine belongs to is Update needed, so failover never brings a removed machine back", async () => {
  const p = page(["a", "b", "gone"])
  const oldB = { ...listed("m-b"), kernels: [{ kernel_id: "b", local_protocol: 1011 }] }
  try {
    p.links.get("a")!.machinesAnswer = () => ({ RemoteMachinesListed: { directory: cloud, machines: [oldB], offline_machines: [offline("m-gone")] } })
    // The wire shape of a 1011 kernel: no directory anywhere.
    p.links.get("b")!.machinesAnswer = () => ({ RemoteMachinesListed: { machines: [listed("m-a")], offline_machines: [{ machine_id: "m-gone", display_name: "m-gone name", last_seen_ms: 7 }] } })
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    p.links.get("b")!.setStatus(connect(1011)); await settle()
    p.links.get("a")!.machinesAnswer = request => "ForgetRemoteMachine" in request ? { RemoteMachineForgotten: { machine_id: "m-gone", display_name: "m-gone name" } } : { RemoteMachinesListed: { directory: cloud, machines: [oldB], offline_machines: [] } }
    assert.deepEqual(await p.navigator.forgetMachine("m-gone"), { changed: true })
    await settle()
    p.links.get("a")!.setStatus({ state: "reconnecting", reason: "relay dropped" }); await settle()
    assert.equal(p.navigator.kernels.get().byId.b!.connectivity.state, "needs-update")
    assert.deepEqual(offlineMachines(p.navigator.machines.get(), p.navigator.kernels.get()).map(machine => machine.machineId), [], "the 1011 kernel still remembers it, but is not a source")
  } finally { await p.navigator.close() }
})

// #1474 (protocol 1013): a kernel whose renewal outlasts its answer sends the last list marked `renewing`; the renewed list
// follows as `remote_machines_changed`, which ends it.
test("a list the kernel is still renewing is marked so until the renewed list arrives", async () => {
  const p = page(["a"])
  try {
    p.links.get("a")!.machinesAnswer = () => ({ RemoteMachinesListed: { machines: [], offline_machines: [], renewing: true } })
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: 1013 }); await settle()
    const renewing = () => { const state = p.navigator.machines.get(); return state.phase === "known" && state.renewing }
    assert.equal(renewing(), true)
    p.links.get("a")!.emit({ event: "remote_machines_changed", machines: [listed("m-b")], offline_machines: [] } as never); await settle()
    assert.equal(renewing(), false)
  } finally { await p.navigator.close() }
})

test("a ready kernel speaks for itself: the other kernels of its machine keep the directory's word, and their connectivity", async () => {
  const p = page(["a", "b", "c", "gone"], { machineIds: { b: "m-a", c: "m-a" } })
  try {
    p.links.get("a")!.machinesAnswer = answer([])
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol }); await settle()
    p.links.get("b")!.setStatus(connect(webMinimumKernelProtocol - 1)); await settle()
    const state = p.navigator.kernels.get()
    assert.equal(state.byId.a!.machinePresence, "online")
    assert.equal(state.byId.b!.machinePresence, "unknown", "the answering kernel's own machine is not in its list, so nothing names b")
    assert.equal(state.byId.c!.machinePresence, "unknown")
    assert.equal(kernelAvailability(state.byId.c!).shown, true, "the directory says c is online")
    assert.equal(kernelAvailability(state.byId.b!).shown, true, "Update needed stays visible on the online machine")
    assert.equal(kernelAvailability(state.byId.b!).listed, false, "the sibling's protocol still prevents choosing it")
    assert.equal(state.byId.b!.connectivity.state, "needs-update")
    assert.notEqual(state.byId.c!.connectivity.state, "connected", "a sibling's link is not made ready")
    assert.equal(kernelAvailability(state.byId.gone!).shown, false, "an unrelated unlisted machine stays hidden")
  } finally { await p.navigator.close() }
})

test("a renewing offline list cannot offer or remove a machine whose own kernel is ready", async () => {
  const p = page(["a", "b"])
  try {
    p.links.get("a")!.machinesAnswer = () => ({ RemoteMachinesListed: { directory: cloud, machines: [], offline_machines: [offline("m-b")], renewing: true } })
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol }); await settle()
    assert.deepEqual(offlineMachines(p.navigator.machines.get(), p.navigator.kernels.get()).map(machine => machine.machineId), ["m-b"], "Remove was eligible before the machine reconnected")
    p.links.get("b")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol }); await settle()
    assert.deepEqual(offlineMachines(p.navigator.machines.get(), p.navigator.kernels.get()), [], "direct online evidence overrides the stale list")
    assert.deepEqual(await p.navigator.forgetMachine("m-b"), { changed: false, reason: "This machine is no longer offline. Refresh the machine list and try again." }, "confirmation must recheck current eligibility")
    assert.deepEqual(p.forgotten, [], "no live registration is unlinked")
    assert.equal(p.links.get("a")!.requests.some(request => "ForgetRemoteMachine" in request), false)
  } finally { await p.navigator.close() }
})

test("a pending Remove confirmation cannot unlink registrations after the machine reconnects", async () => {
  const p = page(["a", "b"])
  try {
    p.links.get("a")!.machinesAnswer = answer([], [offline("m-b")])
    await settle()
    p.links.get("a")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol }); await settle()
    p.links.get("b")!.setStatus({ state: "ready", protocol: webMinimumKernelProtocol }); await settle()
    assert.deepEqual(await p.navigator.forgetMachine("m-b"), { changed: false, reason: "This machine is no longer offline. Refresh the machine list and try again." })
    assert.deepEqual(p.forgotten, [])
  } finally { await p.navigator.close() }
})
