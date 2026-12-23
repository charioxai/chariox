// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { flushPromises, manualTime } from "../data/test-support.js"
import { registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { FakeLink, kernelId } from "../navigator/test-support.js"
import type { KernelEventRecord, KernelId, KernelRequest } from "../platform/kernel-link.js"
import { componentUpdatesView, kernelForInstall, matchingUpdatesAcrossMachines } from "./component-update-rows.js"
import { componentUpdatesResource, readComponentUpdates, readComponentUpdatesChanged, supportsComponentUpdates, type ComponentUpdateEntry } from "./component-updates.js"
import { startComponentUpdatesReader } from "./component-updates-reader.js"

const wire = (installId: string, extra: Record<string, unknown> = {}) => ({
  install_id: installId, machine_id: "mac", component_id: "codex", serving_kernel_ids: ["k1"], installed_version: "0.131.0", available_version: "0.133.0",
  install_method: "npm", status: "available", manual_instruction: null, failure: null, last_checked_at_ms: 5_000, revision: 1, ...extra,
})
const read = (entries: readonly unknown[]) => readComponentUpdates({ ComponentUpdates: { entries } })!

test("row 989 an early list survives until the catalog identifies the supported providers", () => {
  const early = read([wire("a"), wire("b", { component_id: "vim" })])
  assert.deepEqual(early.map(entry => entry.installId), ["a", "b"])
  registerRecordedKernelProviders()
  const view = componentUpdatesView(new Map([[kernelId("k1"), early]]), kernels)
  assert.deepEqual(view.lines.map(line => line.entry.installId), ["a"])
})

test("row 989 an answer and a push read as entries, Chariox, applying and failed included, and an entry no client can show is left out", () => {
  registerRecordedKernelProviders()
  assert.deepEqual(read([wire("a", { status: "manual", install_method: "homebrew", manual_instruction: "brew upgrade codex" })])[0], {
    installId: "a", machineId: "mac", componentId: "codex", servingKernelIds: ["k1"], installedVersion: "0.131.0", availableVersion: "0.133.0",
    status: "manual", manualInstruction: "brew upgrade codex", failure: null, revision: 1,
  })
  const entries = read([
    wire("kernel", { component_id: "chariox", status: "manual", install_method: "managed" }), wire("busy", { status: "applying" }),
    wire("broken", { status: "failed", failure: "The disk is full." }),
    wire("vim", { component_id: "vim" }), wire("text-revision", { revision: "2" }), wire("skipped", { status: "skipped" }), wire("no-failure", { failure: undefined }), { install_id: "d" },
  ])
  assert.deepEqual(entries.map(entry => [entry.installId, entry.componentId, entry.status, entry.failure]), [
    ["kernel", "chariox", "manual", null], ["busy", "codex", "applying", null], ["broken", "codex", "failed", "The disk is full."],
  ])
  assert.equal(readComponentUpdates({ Error: { message: "no" } }), null)
  assert.deepEqual(readComponentUpdatesChanged({ event: "component_updates_changed", entries: [wire("a")] } as KernelEventRecord)?.map(entry => entry.installId), ["a"])
  assert.equal(readComponentUpdatesChanged({ event: "client_catalog_changed" }), null)
  const remembered = componentUpdatesResource.sanitize(read([wire("a")]))
  assert.deepEqual(remembered, read([wire("a")]), "what this client stored reads back as it was")
})

test("row 989 only a kernel at local protocol 1040 or newer is asked", () => {
  assert.deepEqual([1039, 1040, null, undefined].map(supportsComponentUpdates), [false, true, false, false])
})

const kernels = [
  { id: kernelId("k1"), name: "PR reviewer", machineName: "Owners-MacBook-Pro" },
  { id: kernelId("k2"), name: "Docs", machineName: "Owners-MacBook-Pro" },
  { id: kernelId("k3"), name: "Staging kernel", machineName: null },
]

test("row 989 one line per install with its newest report, machine by machine in a stable order; the count is what can be updated", () => {
  registerRecordedKernelProviders()
  const lists = new Map<KernelId, readonly ComponentUpdateEntry[]>([
    [kernelId("k3"), read([wire("box-opencode", { machine_id: "box", component_id: "opencode", serving_kernel_ids: ["k3"] }), wire("box-claude", { machine_id: "box", component_id: "claude", serving_kernel_ids: ["k3"], status: "current", available_version: null })])],
    [kernelId("k1"), read([
      wire("mac-chariox", { component_id: "chariox", status: "manual" }), wire("mac-claude", { component_id: "claude", serving_kernel_ids: ["k1", "k2"], revision: 4 }),
      wire("mac-codex", { status: "failed", failure: "The disk is full." }), wire("mac-opencode", { component_id: "opencode", status: "current", available_version: null }),
      wire("mac-antigravity", { component_id: "antigravity", status: "applying" }),
    ])],
    [kernelId("k2"), read([wire("mac-claude", { component_id: "claude", serving_kernel_ids: ["k1", "k2"], installed_version: "2.2.9", revision: 3 })])],
    [kernelId("k4"), read([wire("elsewhere", { machine_id: "other" })])],
  ])
  const view = componentUpdatesView(lists, kernels)
  assert.deepEqual(view.machines, [{ machineId: "mac", name: "Owners-MacBook-Pro" }, { machineId: "box", name: "Staging kernel" }])
  assert.deepEqual(view.lines.map(line => [line.entry.installId, line.reportedBy, line.machineName]), [
    ["mac-antigravity", "k1", "Owners-MacBook-Pro"], ["mac-claude", "k1", "Owners-MacBook-Pro"], ["mac-codex", "k1", "Owners-MacBook-Pro"], ["mac-chariox", "k1", "Owners-MacBook-Pro"],
    ["box-opencode", "k3", "Staging kernel"],
  ])
  assert.equal(view.count, 4, "available, manual and failed lines wait for the person; applying does not")
  // The other kernel's newer report of the shared install says it is current: the line goes for every client.
  lists.set(kernelId("k2"), read([wire("mac-claude", { component_id: "claude", serving_kernel_ids: ["k1", "k2"], status: "current", available_version: null, revision: 5 })]))
  const after = componentUpdatesView(lists, kernels)
  assert.deepEqual(after.lines.map(line => line.entry.installId), ["mac-antigravity", "mac-codex", "mac-chariox", "box-opencode"])
  assert.equal(after.count, 3)
  const line = view.lines[1]!
  assert.equal(kernelForInstall(line, new Set([kernelId("k2")])), "k2")
  assert.equal(kernelForInstall(line, new Set()), null)
})

function reader(link: FakeLink, time = manualTime()) {
  const applied: string[][] = [], failures: unknown[] = []
  const started = startComponentUpdatesReader({ link, schedule: time.schedule, retryDelaysMs: [1_000, 5_000], apply: entries => applied.push(entries.map(entry => `${entry.installId}@${entry.revision}`)), failed: error => failures.push(error) })
  return { started, applied, failures, time }
}
const lists = (link: FakeLink) => link.requests.filter((request: KernelRequest) => "ListComponentUpdates" in request).map(request => (request.ListComponentUpdates as { check_now: boolean }).check_now)

test("row 989 the reader reads once ready, follows pushes and coalesces a check already on its way", async () => {
  const link = new FakeLink(kernelId("k1"))
  let release = () => {}
  link.answer = request => "ListComponentUpdates" in request ? { ComponentUpdates: { entries: [wire("a")] } } : undefined
  const { started, applied } = reader(link)
  assert.deepEqual(lists(link), [], "nothing is asked before the link is ready")
  link.setStatus({ state: "ready", protocol: 1040 })
  await flushPromises()
  assert.deepEqual(applied, [["a@1"]])
  link.answer = request => "ListComponentUpdates" in request ? new Promise(resolve => { release = () => resolve({ ComponentUpdates: { entries: [wire("a", { revision: 2 })] } }) }) : undefined
  started.check(); started.check()
  assert.deepEqual(lists(link), [false, true])
  // A push that arrives while the check is out is newer than its answer.
  link.emit({ event: "component_updates_changed", entries: [wire("a", { revision: 3 })] } as KernelEventRecord)
  release(); await flushPromises()
  assert.deepEqual(applied, [["a@1"], ["a@3"]])
  started.check()
  assert.deepEqual(lists(link), [false, true, true], "a check after the answer is asked again")
  started.stop()
})

test("row 989 a failed read keeps what is shown and is read again after a pause; Apply sends the install and applies the kernel's answer", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.setStatus({ state: "ready", protocol: 1040 })
  link.answer = () => new Error("kernel request timed out")
  const { started, applied, failures, time } = reader(link)
  await flushPromises()
  assert.equal(failures.length, 1)
  assert.deepEqual(applied, [])
  link.answer = request => "ApplyComponentUpdate" in request ? { ComponentUpdates: { entries: [wire("a", { status: "applying", revision: 2 })] } } : { ComponentUpdates: { entries: [wire("a")] } }
  time.advance(1_000); await flushPromises()
  assert.deepEqual(applied, [["a@1"]])
  await started.apply("a", "0.133.0")
  assert.deepEqual(link.requests.at(-1), { ApplyComponentUpdate: { install_id: "a", expected_available_version: "0.133.0" } })
  assert.deepEqual(applied.at(-1), ["a@2"])
  link.answer = () => ({ Unexpected: {} })
  await assert.rejects(started.apply("a", "0.133.0"), /unknown shape/)
  started.stop()
})

test("row 989 a delayed Apply answer arriving after a completion push does not regress the install back to applying", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.setStatus({ state: "ready", protocol: 1040 })
  let releaseApply: () => void = () => {}
  link.answer = request => {
    if ("ListComponentUpdates" in request) return { ComponentUpdates: { entries: [wire("a", { revision: 1 })] } }
    if ("ApplyComponentUpdate" in request) {
      return new Promise(resolve => {
        releaseApply = () => resolve({ ComponentUpdates: { entries: [wire("a", { status: "applying", revision: 2 })] } })
      })
    }
    return undefined
  }
  const snapshots: Array<readonly ComponentUpdateEntry[]> = []
  const started = startComponentUpdatesReader({
    link,
    schedule: manualTime().schedule,
    retryDelaysMs: [1_000],
    apply: entries => snapshots.push(entries),
    failed: () => {},
  })
  await flushPromises()
  assert.equal(snapshots.at(-1)?.[0]?.status, "available")

  const applyPromise = started.apply("a", "0.133.0")
  // Kernel pushes applying (rev 2) and then fast completion current (rev 3) before Apply response arrives.
  link.emit({ event: "component_updates_changed", entries: [wire("a", { status: "applying", revision: 2 })] } as KernelEventRecord)
  link.emit({ event: "component_updates_changed", entries: [wire("a", { status: "current", available_version: null, revision: 3 })] } as KernelEventRecord)
  assert.equal(snapshots.at(-1)?.[0]?.status, "current")
  assert.equal(snapshots.at(-1)?.[0]?.revision, 3)

  releaseApply()
  await applyPromise
  assert.equal(snapshots.at(-1)?.[0]?.status, "current", "stale Apply response must not regress completed install to applying")
  assert.equal(snapshots.at(-1)?.[0]?.revision, 3)
  started.stop()
})

test("row 989 concurrent Update all Apply answers arriving out of order keep the highest revision per install", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.setStatus({ state: "ready", protocol: 1040 })
  const resolvers = new Map<string, () => void>()
  link.answer = request => {
    if ("ListComponentUpdates" in request) {
      return { ComponentUpdates: { entries: [wire("a", { revision: 1 }), wire("b", { component_id: "claude", revision: 1 })] } }
    }
    if ("ApplyComponentUpdate" in request) {
      const id = (request.ApplyComponentUpdate as { install_id: string }).install_id
      return new Promise(resolve => {
        if (id === "a") {
          // Earlier snapshot where only `a` is applying and `b` is still available@1
          resolvers.set("a", () => resolve({
            ComponentUpdates: {
              entries: [
                wire("a", { status: "applying", revision: 2 }),
                wire("b", { component_id: "claude", status: "available", revision: 1 }),
              ],
            },
          }))
        } else {
          // Later snapshot where both `a` and `b` are applying@2
          resolvers.set("b", () => resolve({
            ComponentUpdates: {
              entries: [
                wire("a", { status: "applying", revision: 2 }),
                wire("b", { component_id: "claude", status: "applying", revision: 2 }),
              ],
            },
          }))
        }
      })
    }
    return undefined
  }
  const snapshots: Array<readonly ComponentUpdateEntry[]> = []
  const started = startComponentUpdatesReader({
    link,
    schedule: manualTime().schedule,
    retryDelaysMs: [1_000],
    apply: entries => snapshots.push(entries),
    failed: () => {},
  })
  await flushPromises()

  const applyA = started.apply("a", "0.133.0")
  const applyB = started.apply("b", "0.133.0")
  // `b` resolves first (both applying@2), then `a` resolves late with stale `b` available@1.
  resolvers.get("b")!()
  await applyB
  resolvers.get("a")!()
  await applyA

  const finalEntries = snapshots.at(-1)!
  assert.deepEqual(
    finalEntries.map(entry => [entry.installId, entry.status, entry.revision]),
    [["a", "applying", 2], ["b", "applying", 2]],
    "out-of-order Update all response must keep highest revision for every install",
  )
  started.stop()
})

test("row 989 matchingUpdatesAcrossMachines applies the selected machine's waiting components across every machine and skips machines without them silently", () => {
  const k1 = kernelId("k1"), k2 = kernelId("k2"), k3 = kernelId("k3")
  const view = componentUpdatesView(
    new Map([
      [k1, read([
        wire("mac-codex", { machine_id: "mac", component_id: "codex", serving_kernel_ids: ["k1"] }),
        wire("mac-opencode", { machine_id: "mac", component_id: "opencode", serving_kernel_ids: ["k1"], status: "manual", manual_instruction: "brew upgrade opencode" }),
      ])],
      [k2, read([
        wire("box-codex", { machine_id: "box", component_id: "codex", serving_kernel_ids: ["k2"], status: "failed", failure: "disk full" }),
        wire("box-claude", { machine_id: "box", component_id: "claude", serving_kernel_ids: ["k2"] }),
      ])],
      // phone has neither codex nor claude (only antigravity): must be skipped silently
      [k3, read([
        wire("phone-ag", { machine_id: "phone", component_id: "antigravity", serving_kernel_ids: ["k3"] }),
      ])],
    ]),
    [
      { id: k1, name: "Mac", machineName: "Mac" },
      { id: k2, name: "Box", machineName: "Box" },
      { id: k3, name: "Phone", machineName: "Phone" },
    ],
  )
  const macLines = view.lines.filter(line => line.entry.machineId === "mac")
  const matched = matchingUpdatesAcrossMachines(view.lines, macLines, line => line.entry.status === "applying")
  assert.deepEqual(
    matched.map(line => line.entry.installId),
    ["mac-codex", "box-codex"],
    "only matching auto-updatable components across all machines are selected; machines without them are skipped silently",
  )
})
