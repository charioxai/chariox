// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore, createStore, noKernels, pendingKernelRemovalsResource,
  type KernelId, type KernelsState, type MachinesState, type Navigator, type OutlineKernel, type PendingKernelRemoval,
} from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { kernelUndoUntilText } from "../../ui/kernel-removal-copy.js"
import { MachinesWindow } from "./machines-window.js"
import { RemovedKernels } from "./removed-kernels.js"

test("Row 2325: kernelUndoUntilText uses Chariox relative date + HH:MM without seconds", () => {
  const now = new Date(2026, 11, 25, 21, 59, 50).getTime()
  const sameDay = new Date(2026, 11, 25, 23, 15, 42).toISOString()
  const tomorrow = new Date(2026, 11, 26, 21, 59, 50).toISOString()
  const laterSameYear = new Date(2026, 11, 28, 8, 5, 33).toISOString()
  const nextYear = new Date(2027, 0, 2, 14, 30, 12).toISOString()

  assert.equal(kernelUndoUntilText(sameDay, now), "Undo until today, 23:15")
  assert.equal(kernelUndoUntilText(tomorrow, now), "Undo until tomorrow, 21:59")
  assert.match(kernelUndoUntilText(laterSameYear, now), /^Undo until .*08:05$/)
  assert.doesNotMatch(kernelUndoUntilText(laterSameYear, now), /08:05:33/)
  assert.match(kernelUndoUntilText(nextYear, now), /^Undo until .*2027.*14:30$/)
  assert.doesNotMatch(kernelUndoUntilText(nextYear, now), /14:30:12/)
})

const until = () => new Date(Date.now() + 24 * 3600_000).toISOString()

const removal = (n: number): PendingKernelRemoval => ({
  targetId: `k-${n}`,
  kernelName: `u${20 + n}`,
  removedAt: new Date().toISOString(),
  undoUntil: until(),
})

async function mountRemoved(initial: readonly PendingKernelRemoval[], t: { after(fn: () => Promise<void> | void): void }) {
  const undone: string[] = []
  let list = [...initial]
  const data = createDataStore({ principal: "person-1", persistence: null })
  data.put(pendingKernelRemovalsResource, null, undefined, list)
  const navigator = {
    watchKernelRemovals: () => () => {},
    undoKernelRemoval: async (entry: PendingKernelRemoval) => {
      undone.push(entry.targetId)
      list = list.filter(item => item.targetId !== entry.targetId)
      data.put(pendingKernelRemovalsResource, null, undefined, list)
    },
  } as unknown as Navigator
  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<DataProvider store={data}><RemovedKernels navigator={navigator} notify={() => {}} /></DataProvider>))
  return { host, undone }
}

test("Row 2325: 1 removed machine renders one direct Undo row without summary button", async t => {
  const { host, undone } = await mountRemoved([removal(1)], t)
  assert.equal(host.querySelector("[data-removed-kernels-summary]"), null)
  const rows = host.querySelectorAll("[data-removed-kernel]")
  assert.equal(rows.length, 1)
  assert.match(rows[0]!.textContent ?? "", /Removed u21/)
  await act(async () => { rows[0]!.querySelector("button")!.click() })
  assert.deepEqual(undone, ["k-1"])
  assert.equal(host.querySelector("[data-removed-kernels]"), null)
})

test("Row 2325: 2 removed machines collapse to one summary line, open a list with individual Undos, and return to one row after Undo", async t => {
  const { host, undone } = await mountRemoved([removal(1), removal(2)], t)
  const summary = host.querySelector("[data-removed-kernels-summary]")
  assert.ok(summary, "2 removals collapse into one summary row")
  assert.match(summary.textContent ?? "", /2 machines removed/)
  assert.equal(host.querySelectorAll("[data-removed-kernels] [data-removed-kernel]").length, 0, "individual rows stay out of the bottom bar")

  await act(async () => { summary.querySelector<HTMLButtonElement>("[data-action='show-removed-kernels']")!.click() })
  const dialog = document.querySelector("[role='dialog'][aria-label='Removed machines']")
  assert.ok(dialog, "Show opens the removed machines list")
  const items = dialog.querySelectorAll("[data-removed-kernel]")
  assert.equal(items.length, 2)

  // Undoing one machine restores it and returns the bottom bar to the single direct row for the remaining machine.
  await act(async () => { items[0]!.querySelector("button")!.click() })
  assert.deepEqual(undone, ["k-1"])
  assert.equal(document.querySelector("[role='dialog'][aria-label='Removed machines']"), null, "popup closes automatically once only 1 remains")
  assert.equal(host.querySelector("[data-removed-kernels-summary]"), null)
  assert.equal(host.querySelectorAll("[data-removed-kernel]").length, 1)
  assert.match(host.querySelector("[data-removed-kernel]")!.textContent ?? "", /Removed u22/)
})

test("Row 2325: 7 removed machines stay ONE summary line ('7 machines removed') and open a list with Undo for each", async t => {
  const seven = [1, 2, 3, 4, 5, 6, 7].map(removal)
  const { host, undone } = await mountRemoved(seven, t)
  const summary = host.querySelector("[data-removed-kernels-summary]")
  assert.ok(summary, "7 removals collapse into one summary line")
  assert.match(summary.textContent ?? "", /7 machines removed/)
  assert.equal(host.querySelectorAll(".machines-removed-row").length, 1, "only one line at the bottom of the Machines window")

  await act(async () => { summary.querySelector<HTMLButtonElement>("[data-action='show-removed-kernels']")!.click() })
  const dialog = document.querySelector("[role='dialog'][aria-label='Removed machines']")
  assert.ok(dialog, "clicking Show opens the list")
  const items = dialog.querySelectorAll("[data-removed-kernel]")
  assert.equal(items.length, 7, "all 7 removed machines have their own Undo")

  await act(async () => { items[3]!.querySelector("button")!.click() })
  assert.deepEqual(undone, ["k-4"])
  assert.equal(dialog.querySelectorAll("[data-removed-kernel]").length, 6)
  assert.match(host.querySelector("[data-removed-kernels-summary]")!.textContent ?? "", /6 machines removed/)
})

test("Row 2325: Remove on an offline machine or reconnecting kernel removes at once without a confirmation dialog", async t => {
  const forgottenMachines: string[] = []
  const forgottenKernels: string[] = []
  const now = Date.now()
  const k1 = "k-live" as KernelId
  const k2 = "k-flaky" as KernelId
  const machines: MachinesState = {
    phase: "known", from: k1, at: now, directory: null,
    listed: {
      "m-live": "online",
      "m-flaky": "reconnecting",
    },
    offline: [{ machineId: "m-u22", name: "u22", lastSeenMs: now - 3600_000, directory: null }],
    directories: {}, protocols: new Map(), names: {}, renamedFrom: {}, transitionedFrom: {},
    kernelNames: new Map(), kernelTransitionedFrom: new Map(), inventoried: new Set(),
    carried: {}, carriedOffline: [], renewing: false,
  }
  const kernels: KernelsState = {
    order: [k1, k2],
    byId: {
      [k1]: { id: k1, name: "studio", machineId: "m-live", machineName: "studio", presence: "online", lastSeenAt: now, heartbeatAt: now, link: { state: "ready", protocol: 1051 }, connectivity: { state: "connected", protocol: 1051 }, machinePresence: "online", failedSince: null },
      [k2]: { id: k2, name: "flaky-box", machineId: "m-flaky", machineName: "flaky-box", presence: "offline", lastSeenAt: now - 3600_000, heartbeatAt: null, link: { state: "connecting" }, connectivity: { state: "reconnecting", reason: "Reconnecting" }, machinePresence: "reconnecting", failedSince: null },
    } as unknown as KernelsState["byId"],
  }
  const outline: OutlineKernel[] = [
    { id: k1, name: "studio", machineName: "studio", connectivity: { state: "connected", protocol: 1051 }, connectivityLabel: "Connected", availability: { machineUp: true, shown: true, listed: true }, projects: [], rooms: [], roomList: { state: "ready" }, heartbeatAt: now, lastSeenAt: now } as unknown as OutlineKernel,
    { id: k2, name: "flaky-box", machineName: "flaky-box", connectivity: { state: "reconnecting", reason: "Reconnecting" }, connectivityLabel: "Reconnecting", availability: { machineUp: true, shown: true, listed: true }, projects: [], rooms: [], roomList: { state: "loading" }, heartbeatAt: null, lastSeenAt: now - 3600_000 } as unknown as OutlineKernel,
  ]
  const navigator = {
    machines: createStore(machines),
    kernels: createStore(kernels),
    watchResource: () => () => {},
    readResource: () => ({ phase: "known", value: null, renewing: false, error: null }),
    watchKernelRemovals: () => () => {},
    forgetMachine: async (machineId: string) => { forgottenMachines.push(machineId); return { changed: true } },
    forgetKernel: async (kernelId: KernelId) => { forgottenKernels.push(kernelId); return { changed: true } },
  } as unknown as Navigator
  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  host.className = "terminal-os"
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<DataProvider store={data}><MachinesWindow navigator={navigator} outline={outline} notify={() => {}} active /></DataProvider>))

  // 1) Offline group -> Remove u22 must act immediately without opening a Confirm action dialog.
  const offlineGroupBtn = host.querySelector<HTMLButtonElement>("[data-machine-node='offline-group'] .machines-disclosure")
  if (offlineGroupBtn && offlineGroupBtn.getAttribute("aria-expanded") !== "true") {
    await act(async () => { offlineGroupBtn.click() })
  }
  const u22Menu = host.querySelector<HTMLButtonElement>("[data-offline-machine='m-u22'] [data-row-actions]")
  assert.ok(u22Menu, "offline machine u22 has an actions menu")
  await act(async () => { u22Menu.click() })
  const u22Remove = document.querySelector<HTMLButtonElement>("[data-machine-action='remove']")
  assert.ok(u22Remove, "Remove item renders for offline machine")
  await act(async () => { u22Remove.click() })
  assert.equal(document.querySelector("[role='dialog'][aria-label='Confirm action']"), null, "offline Remove must not ask confirmation")
  assert.deepEqual(forgottenMachines, ["m-u22"])

  // 2) Reconnecting machine -> Remove flaky-box must also act immediately without confirmation.
  const flakyRow = [...host.querySelectorAll("tbody tr[data-machine-id]")].find(row => row.textContent?.includes("flaky-box"))!
  assert.ok(flakyRow, "reconnecting machine row renders")
  await act(async () => { flakyRow.querySelector<HTMLButtonElement>("[data-row-actions]")!.click() })
  const flakyRemove = document.querySelector<HTMLButtonElement>("[data-machine-action='remove']")
  assert.ok(flakyRemove, "Remove item renders for reconnecting machine")
  await act(async () => { flakyRemove.click() })
  assert.equal(document.querySelector("[role='dialog'][aria-label='Confirm action']"), null, "reconnecting Remove must not ask confirmation")
  assert.deepEqual(forgottenKernels, ["k-flaky"])
})
