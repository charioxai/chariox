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
import { runMachinesUiAction, type MachinesUiContext } from "../ui-actions/machines-ui-actions.js"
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

async function mountRemoved(
  initial: readonly PendingKernelRemoval[],
  t: { after(fn: () => Promise<void> | void): void },
  options: { readonly undoWindowMs?: number; readonly active?: boolean; readonly passContainerRef?: boolean } = {},
) {
  const undone: string[] = []
  let list = [...initial]
  const data = createDataStore({ principal: "person-1", persistence: null })
  data.put(pendingKernelRemovalsResource, null, undefined, list)
  const navigator = {
    watchKernelRemovals: () => () => {},
    listPendingKernelRemovals: async () => [...list],
    undoKernelRemoval: async (entry: PendingKernelRemoval) => {
      undone.push(entry.targetId)
      list = list.filter(item => item.targetId !== entry.targetId)
      data.put(pendingKernelRemovalsResource, null, undefined, list)
    },
  } as unknown as Navigator
  const host = document.createElement("div")
  host.className = "terminal-os"
  const view = document.createElement("div")
  view.className = "machines-view"
  host.append(view)
  document.body.append(host)
  const root = createRoot(view)
  const containerRef = options.passContainerRef === false ? undefined : { current: view }
  const render = async (active = options.active ?? true) => {
    await act(async () => root.render(
      <DataProvider store={data}>
        <RemovedKernels navigator={navigator} notify={() => {}} active={active} containerRef={containerRef} undoWindowMs={options.undoWindowMs} />
      </DataProvider>,
    ))
  }
  const unmount = async () => {
    await act(async () => root.unmount())
    host.remove()
  }
  t.after(unmount)
  await render()
  const addRemoval = async (entry: PendingKernelRemoval) => {
    list = [...list, entry]
    await act(async () => { data.put(pendingKernelRemovalsResource, null, undefined, list) })
  }
  return { host, view, data, navigator, undone, addRemoval, render, unmount }
}

test("Row 2388: opening Machines with 0, 1, or 7 previously removed machines renders no bar, no popup, and no toast", async t => {
  for (const count of [0, 1, 7]) {
    const initial = Array.from({ length: count }, (_, index) => removal(index + 1))
    const { host, view, unmount } = await mountRemoved(initial, t)
    assert.equal(view.querySelector(".machines-removed"), null, `${count} removed machines must render no bottom bar`)
    assert.equal(host.querySelector("[data-removed-kernels]"), null)
    assert.equal(host.querySelector("[data-removed-kernels-summary]"), null)
    assert.equal(host.querySelector(".ds-toast[data-undo-delete]"), null, `${count} previously removed machines must not pop a toast on open`)
    assert.equal(document.querySelector("[role='dialog'][aria-label='Removed machines']"), null)
    await unmount()
  }
})

test("Row 2388: removing a machine shows one floating Undo ds-toast, Undo restores it, and a second removal replaces the single toast", async t => {
  const { host, view, undone, addRemoval } = await mountRemoved([removal(1), removal(2)], t, { undoWindowMs: 5_000 })
  assert.equal(host.querySelector(".ds-toast[data-undo-delete]"), null)

  // Removing a machine while Machines is open shows a floating ds-toast without adding any bar inside .machines-view.
  await addRemoval(removal(3))
  assert.equal(view.querySelector(".machines-removed"), null)
  const toast1 = host.querySelector<HTMLElement>(".ds-toast-region > .ds-toast[data-undo-delete='k-3']")
  assert.ok(toast1, "fresh removal renders in the shared floating .ds-toast-region")
  assert.match(toast1.textContent ?? "", /Removed u23/)

  // A back-to-back removal replaces the single floating toast rather than stacking multiple rows.
  await addRemoval(removal(4))
  const toasts = host.querySelectorAll<HTMLElement>(".ds-toast[data-undo-delete]")
  assert.equal(toasts.length, 1, "only one floating Undo toast is shown at a time")
  assert.equal(toasts[0]!.getAttribute("data-undo-delete"), "k-4")
  assert.match(toasts[0]!.textContent ?? "", /Removed u24/)

  // Clicking Undo restores the machine and clears the floating toast.
  await act(async () => { toasts[0]!.querySelector<HTMLButtonElement>("[data-action='undo-remove-kernel']")!.click() })
  assert.deepEqual(undone, ["k-4"])
  assert.equal(host.querySelector(".ds-toast[data-undo-delete]"), null)
})

test("Row 2325: failed Undo notifies with the machine name and keeps the floating Undo toast so Undo can be pressed again", async t => {
  const notices: string[] = []
  let attempts = 0
  let list: PendingKernelRemoval[] = []
  const data = createDataStore({ principal: "person-1", persistence: null })
  data.put(pendingKernelRemovalsResource, null, undefined, list)
  const navigator = {
    watchKernelRemovals: () => () => {},
    listPendingKernelRemovals: async () => [...list],
    undoKernelRemoval: async (entry: PendingKernelRemoval) => {
      attempts += 1
      if (attempts === 1) throw new Error(`Could not restore ${entry.kernelName}. Device is locked.`)
      list = list.filter(item => item.targetId !== entry.targetId)
      data.put(pendingKernelRemovalsResource, null, undefined, list)
    },
  } as unknown as Navigator
  const host = document.createElement("div")
  host.className = "terminal-os"
  const view = document.createElement("div")
  view.className = "machines-view"
  host.append(view)
  document.body.append(host)
  const root = createRoot(view)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(
    <DataProvider store={data}>
      <RemovedKernels navigator={navigator} notify={msg => notices.push(msg)} active containerRef={{ current: view }} undoWindowMs={5_000} />
    </DataProvider>,
  ))

  const entry = removal(3)
  list = [entry]
  await act(async () => { data.put(pendingKernelRemovalsResource, null, undefined, list) })
  const btn1 = host.querySelector<HTMLButtonElement>(".ds-toast[data-undo-delete='k-3'] [data-action='undo-remove-kernel']")
  assert.ok(btn1, "floating Undo toast renders")
  await act(async () => { btn1.click() })
  assert.equal(attempts, 1)
  assert.equal(notices.length, 1)
  assert.match(notices[0]!, /u23/, "failure notice must name the machine")

  // Undo toast must remain available so Undo can be pressed again after the failure clears.
  const btn2 = host.querySelector<HTMLButtonElement>(".ds-toast[data-undo-delete='k-3'] [data-action='undo-remove-kernel']")
  assert.ok(btn2, "floating Undo toast must stay pressable after a failed restore")
  await act(async () => { btn2.click() })
  assert.equal(attempts, 2)
  assert.equal(host.querySelector(".ds-toast[data-undo-delete]"), null, "toast clears once Undo succeeds")
})

test("Row 2388: floating Undo toast disappears after its timeout or when Machines closes and does not return on reopen", async t => {
  // 1) Auto-dismisses after its timeout.
  const first = await mountRemoved([], t, { undoWindowMs: 40 })
  await first.addRemoval(removal(1))
  assert.ok(first.host.querySelector(".ds-toast[data-undo-delete='k-1']"))
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 75)) })
  assert.equal(first.host.querySelector(".ds-toast[data-undo-delete]"), null, "floating Undo toast disappears after its time")
  await first.unmount()

  // 2) Disappears immediately when Machines closes (unmounts) or becomes inactive.
  const second = await mountRemoved([], t, { undoWindowMs: 5_000 })
  await second.addRemoval(removal(2))
  assert.ok(second.host.querySelector(".ds-toast[data-undo-delete='k-2']"))
  await second.render(false)
  assert.equal(second.host.querySelector(".ds-toast[data-undo-delete]"), null, "hiding/closing Machines clears the floating Undo toast")
  await second.unmount()

  // 3) Reopening Machines with k-2 still in the 24h server list does not show the toast again.
  const reopened = await mountRemoved([removal(2)], t, { undoWindowMs: 5_000, passContainerRef: false })
  assert.equal(reopened.host.querySelector(".ds-toast[data-undo-delete]"), null, "reopening Machines must not re-show an earlier removal's toast")
  await reopened.unmount()

  // 4) Cloud call signature without containerRef still portals the toast into .terminal-os and pauses dismissal on focus.
  const focused = await mountRemoved([], t, { undoWindowMs: 40, passContainerRef: false })
  await focused.addRemoval(removal(3))
  const undoBtn = focused.host.querySelector<HTMLButtonElement>(".ds-toast[data-undo-delete='k-3'] [data-action='undo-remove-kernel']")
  assert.ok(undoBtn, "toast renders into .terminal-os even when containerRef is omitted")
  await act(async () => { undoBtn.focus() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 75)) })
  assert.ok(focused.host.querySelector(".ds-toast[data-undo-delete='k-3']"), "focus holds the floating Undo toast open")
  await act(async () => { undoBtn.blur() })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 75)) })
  assert.equal(focused.host.querySelector(".ds-toast[data-undo-delete]"), null, "blur lets the floating Undo toast dismiss")

  // 5) Reopening Machines when DataStore still holds a stale [] cache while the server returns 7 older removals
  // must NOT falsely pop a toast, yet a fresh removal afterward still shows one.
  const staleData = createDataStore({ principal: "person-1", persistence: null })
  staleData.put(pendingKernelRemovalsResource, null, undefined, [])
  let serverList = Array.from({ length: 7 }, (_, i) => removal(i + 1))
  let resolveFetch: ((entries: readonly PendingKernelRemoval[]) => void) | null = null
  const staleNav = {
    watchKernelRemovals: () => () => {},
    listPendingKernelRemovals: () => new Promise<readonly PendingKernelRemoval[]>(resolve => {
      resolveFetch = entries => {
        staleData.put(pendingKernelRemovalsResource, null, undefined, entries)
        resolve(entries)
      }
    }),
    undoKernelRemoval: async () => {},
  } as unknown as Navigator
  const staleHost = document.createElement("div")
  staleHost.className = "terminal-os"
  const staleView = document.createElement("div")
  staleHost.append(staleView)
  document.body.append(staleHost)
  const staleRoot = createRoot(staleView)
  t.after(async () => { await act(async () => staleRoot.unmount()); staleHost.remove() })
  await act(async () => staleRoot.render(
    <DataProvider store={staleData}>
      <RemovedKernels navigator={staleNav} notify={() => {}} active containerRef={{ current: staleView }} undoWindowMs={5_000} />
    </DataProvider>,
  ))
  assert.equal(staleHost.querySelector(".ds-toast[data-undo-delete]"), null)
  await act(async () => { resolveFetch!(serverList) })
  assert.equal(staleHost.querySelector(".ds-toast[data-undo-delete]"), null, "refreshing 7 older removals over stale [] cache must not pop a toast")
  serverList = [...serverList, removal(8)]
  await act(async () => { staleData.put(pendingKernelRemovalsResource, null, undefined, serverList) })
  assert.ok(staleHost.querySelector(".ds-toast[data-undo-delete='k-8']"), "a fresh removal after baseline refresh still pops the Undo toast")
})

test("Row 2388: agent kernel.undo_remove works for the full 24 hours by name or id even when Machines is closed", async () => {
  let pending: PendingKernelRemoval[] = []
  const undone: string[] = []
  const context = {
    outline: [],
    navigator: {
      listPendingKernelRemovals: async () => [...pending],
      undoKernelRemoval: async (entry: PendingKernelRemoval) => {
        undone.push(entry.targetId)
        pending = pending.filter(each => each.targetId !== entry.targetId)
      },
    },
    // No Machines window mounted: machineCommand would return not_applicable if called.
    machineCommand: async () => ({ ok: false as const, code: "not_applicable", message: "Machines not open" }),
  } as unknown as MachinesUiContext

  // Empty list -> no_removed_kernel.
  await assert.rejects(
    () => Promise.resolve(runMachinesUiAction(context, "kernel.undo_remove", {})),
    (error: unknown) => (error as { code?: string }).code === "no_removed_kernel",
  )

  // Two pending removals without a name -> ambiguous_kernel.
  pending = [removal(1), removal(2)]
  await assert.rejects(
    () => Promise.resolve(runMachinesUiAction(context, "kernel.undo_remove", {})),
    (error: unknown) => (error as { code?: string }).code === "ambiguous_kernel",
  )

  // Unknown name -> kernel_not_found.
  await assert.rejects(
    () => Promise.resolve(runMachinesUiAction(context, "kernel.undo_remove", { machine: "missing-box" })),
    (error: unknown) => (error as { code?: string }).code === "kernel_not_found",
  )

  // By case-insensitive name with Machines closed -> succeeds and restores the machine.
  const res1 = await runMachinesUiAction(context, "kernel.undo_remove", { machine: "U22" })
  assert.deepEqual(res1, { undone: "u22", target_id: "k-2" })
  assert.deepEqual(undone, ["k-2"])

  // Single remaining removal without naming it -> succeeds.
  const res2 = await runMachinesUiAction(context, "kernel.undo_remove", {})
  assert.deepEqual(res2, { undone: "u21", target_id: "k-1" })
  assert.deepEqual(undone, ["k-2", "k-1"])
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
