// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createDataStore, type KernelId, type Navigator, type SliceRecord } from "@chariox/terminal-domain"

import { ActionNoticeProvider, DataProvider } from "../data/data-context.js"
import { sliceStartFailure, sliceStartSentence } from "./slice-start-progress.js"
import { SlicesWindow } from "./slices-window.js"

const slice = (change: Partial<SliceRecord> = {}): SliceRecord =>
  ({ id: "slice-1", name: "qa", backend: "local_docker", os: "linux", status: "stopped", worker_kernel_ref: "", ...change })
const building = { slice_id: "slice-1", step: "building_image", running_ms: 4_330_000, activity: "Compiling chrono v0.4.45" }

test("a start says how long it has run, and a failed one says why", () => {
  const start = { step: "starting", sinceMs: 1_000, activity: null } as const
  assert.equal(sliceStartSentence({ ...start, step: "loading", activity: "Verifying the runtime image 40 MB of 1500 MB (2%)" }, 41_000), "The machine is loading the slice’s system first. 40s so far. Now: Verifying the runtime image 40 MB of 1500 MB (2%)")
  assert.equal(sliceStartSentence(start, 41_000), "The machine is starting it. 40s so far.")
  assert.equal(sliceStartSentence({ ...start, step: "building", activity: "Compiling chrono v0.4.45" }, 4_321_000), "The machine is building the slice’s system first. This can take hours. 1h 12m so far. Now: Compiling chrono v0.4.45")
  assert.equal(sliceStartSentence(undefined, 41_000), "The machine is starting it.", "no time before the machine has named one")
  assert.equal(sliceStartFailure(slice({ status: "unhealthy", last_operation: "start", last_error: "local transport `slice.start` failed: the disk is full" })), "The last start failed: The disk is full.")
  assert.equal(sliceStartFailure(slice({ status: "unhealthy", last_operation: "start", last_error: "write /var/lib/docker/tmp: no space left on device" }), "builder"), "The last start failed: the disk of builder is full.")
  assert.equal(sliceStartFailure(slice({ status: "unhealthy", last_operation: "start", last_error: "exit status 1" })), "The last start failed. Open the slice to read its log.")
  assert.equal(sliceStartFailure(slice({ status: "unhealthy", last_operation: "restart_reconcile", last_error: "x y" })), null)
})

async function openWindow(
  t: TestContext,
  machine: {
    slice: SliceRecord
    starts?: readonly unknown[]
    slow?: number
    start: () => Promise<unknown>
    stop?: () => Promise<unknown>
    remove?: () => Promise<unknown>
  },
) {
  const dom = new JSDOM(`<!doctype html><div id="root"></div>`, { url: "https://chariox.test/" })
  const globals = { window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Element: dom.window.Element, Node: dom.window.Node, IS_REACT_ACT_ENVIRONMENT: true }
  const before = Object.fromEntries(Object.keys(globals).map(key => [key, (globalThis as Record<string, unknown>)[key]]))
  Object.assign(globalThis, globals)
  t.mock.method(console, "error", () => {})
  t.mock.method(console, "debug", () => {})
  const root = createRoot(dom.window.document.getElementById("root")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close(); Object.assign(globalThis, before) })
  const notices: string[] = []
  let removed = false
  const navigator = {
    requestKernel: async (_kernel: KernelId, request: Record<string, unknown>) => {
      if ("ListSlices" in request) return { SlicesListed: { slices: removed ? [] : [machine.slice], starts: removed ? [] : (machine.starts ?? []) } }
      if ("GetSliceLogs" in request) return { SliceLogs: { entries: [] } }
      if ("StartSlice" in request) return machine.start()
      if ("StopSlice" in request) return machine.stop ? machine.stop() : { SliceStopped: { slice: machine.slice } }
      if ("DeleteSlice" in request) {
        if (machine.remove) {
          const reply = await machine.remove()
          if (typeof reply === "object" && reply !== null && "SliceDeleted" in reply) removed = true
          return reply
        }
        removed = true
        return { SliceDeleted: { slice: machine.slice } }
      }
      if (machine.slow) await new Promise(resolve => setTimeout(resolve, machine.slow))
      return { Slice: { slice: machine.slice } }
    },
  } as unknown as Navigator
  await act(async () => {
    root.render(
      <DataProvider store={createDataStore({ principal: "person-1", persistence: null })}>
        <ActionNoticeProvider notify={notice => { notices.push(notice) }}>
          <SlicesWindow navigator={navigator} kernelId={"kernel-1" as KernelId} title="Slices" current />
        </ActionNoticeProvider>
      </DataProvider>,
    )
  })
  const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
  await settle()
  const row = () => dom.window.document.querySelector<HTMLElement>("[data-slice-row='slice-1']")!
  return {
    dom, notices, settle, row,
    start: async () => { await act(async () => { row().querySelector<HTMLButtonElement>("[data-slice-action='start']")!.click() }); await settle() },
    stop: async () => { await act(async () => { row().querySelector<HTMLButtonElement>("[data-slice-action='stop']")!.click() }); await settle() },
    remove: async () => { await act(async () => { row().querySelector<HTMLButtonElement>("[data-slice-action='remove']")!.click() }); await settle() },
  }
}

test("a start that outlasts the wait for an answer keeps saying it runs", async t => {
  const machine = { slice: slice(), starts: [] as unknown[], start: async (): Promise<unknown> => {
    machine.slice = slice({ status: "starting", last_operation: "start" })
    machine.starts = [building]
    throw new Error("The machine did not answer in time.")
  } }
  const view = await openWindow(t, machine)
  await view.start()
  assert.deepEqual(view.notices, [], "the work goes on, so nothing failed")
  assert.equal(view.row().dataset.sliceStatus, "starting")
  assert.match(view.row().querySelector("[data-slice-progress]")!.textContent!, /building the slice’s system first.* 1h 12m so far\. Now: Compiling chrono/)
  assert.equal(view.row().querySelector<HTMLButtonElement>("[data-slice-action]")!.textContent, "Starting…")
})

test("a refused start says why and what the machine shows now", async t => {
  const machine = { slice: slice(), start: async (): Promise<unknown> => { throw new Error("The disk is full.") } }
  const view = await openWindow(t, machine)
  await view.start()
  assert.deepEqual(view.notices, ["Couldn’t start qa: The disk is full. It’s back to Stopped."])
  assert.equal(view.row().dataset.sliceStatus, "stopped")
})

test("a start without an answer that the machine does not show yet is not called back to Stopped", async t => {
  const view = await openWindow(t, { slice: slice(), start: async () => { throw new Error("The machine did not answer in time.") } })
  await view.start()
  assert.deepEqual(view.notices, ["Couldn’t start qa: The machine did not answer in time."])
})

test("a machine busy with the build may take longer than a refusal's limit to say that the start goes on", async t => {
  const machine = { slice: slice(), starts: [] as unknown[], slow: 1_700, start: async (): Promise<unknown> => {
    machine.slice = slice({ status: "starting", last_operation: "start" })
    machine.starts = [building]
    throw new Error("The machine did not answer in time.")
  } }
  const view = await openWindow(t, machine)
  await view.start()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 1_800)) })
  assert.deepEqual(view.notices, [])
  assert.equal(view.row().dataset.sliceStatus, "starting")
})

test("a slice another client started shows its progress", async t => {
  const machine = { slice: slice({ status: "starting", last_operation: "start" }), starts: [{ slice_id: "slice-1", step: "starting", running_ms: 3_000 }], start: async (): Promise<unknown> => ({}) }
  const view = await openWindow(t, machine)
  assert.match(view.row().querySelector("[data-slice-progress]")!.textContent!, /^The machine is starting it\. \ds so far\.$/)
})

test("the reason of a failed start stays on the row", async t => {
  const view = await openWindow(t, { slice: slice({ status: "unhealthy", last_operation: "start", last_error: "the disk is full" }), start: async () => ({}) })
  assert.match(view.row().querySelector("[data-slice-start-failure]")!.textContent!, /the disk is full/)
})

test("a failed-start slice can be stopped and removed from the Slices window without a confirmation card", async t => {
  let deleteCalls = 0
  const machine = {
    slice: slice({ status: "unhealthy", last_operation: "start", last_error: "slice Docker provisioner not found at /missing" }),
    start: async (): Promise<unknown> => ({}),
    stop: async (): Promise<unknown> => {
      machine.slice = slice({ status: "stopped", last_operation: "stop" })
      return { SliceStopped: { slice: machine.slice } }
    },
    remove: async (): Promise<unknown> => {
      deleteCalls += 1
      return { SliceDeleted: { slice: machine.slice } }
    },
  }
  const view = await openWindow(t, machine)
  await act(async () => { view.row().querySelector<HTMLButtonElement>("[data-slice-inspect='slice-1']")!.click() })
  await view.settle()
  assert.ok(view.dom.window.document.querySelector("[data-slice-detail='slice-1']"), "detail opens before removal")

  await view.stop()
  assert.equal(view.row().dataset.sliceStatus, "stopped")

  await view.remove()
  assert.equal(deleteCalls, 1, "Remove sends DeleteSlice immediately with no confirmation card")
  assert.deepEqual(view.notices, [])
  assert.ok(view.dom.window.document.querySelector("[data-slice-row='slice-1']") === null, "removed slice row disappears")
  assert.ok(view.dom.window.document.querySelector("[data-slice-detail='slice-1']") === null, "removed slice detail closes")
  assert.ok(view.dom.window.document.querySelector("[data-slices-empty]") !== null, "empty placeholder renders after last slice is removed")
})

test("a refused slice removal keeps the row and explains why", async t => {
  const machine = {
    slice: slice({ status: "running" }),
    start: async (): Promise<unknown> => ({}),
    remove: async (): Promise<unknown> => ({ Error: { message: "slice `qa` still has 1 active agent(s)" } }),
  }
  const view = await openWindow(t, machine)
  await view.remove()
  assert.equal(view.notices.length, 1)
  assert.match(view.notices[0]!, /^Couldn’t remove qa:.*1 active agent/)
  assert.doesNotMatch(view.notices[0]!, /It’s back to/)
  assert.ok(view.dom.window.document.querySelector("[data-slice-row='slice-1']"))
})

test("row 2648: empty Slices toolbar does not repeat 'No slices yet' above the empty placeholder", async t => {
  const dom = new JSDOM(`<!doctype html><div id="root"></div>`, { url: "https://chariox.test/" })
  const globals = { window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Element: dom.window.Element, Node: dom.window.Node, IS_REACT_ACT_ENVIRONMENT: true }
  const before = Object.fromEntries(Object.keys(globals).map(key => [key, (globalThis as Record<string, unknown>)[key]]))
  Object.assign(globalThis, globals)
  t.mock.method(console, "error", () => {})
  t.mock.method(console, "debug", () => {})
  const root = createRoot(dom.window.document.getElementById("root")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close(); Object.assign(globalThis, before) })
  const navigator = {
    requestKernel: async (_kernel: KernelId, request: Record<string, unknown>) => {
      if ("ListSlices" in request) return { SlicesListed: { slices: [], starts: [] } }
      return {}
    },
  } as unknown as Navigator
  await act(async () => {
    root.render(
      <DataProvider store={createDataStore({ principal: "person-1", persistence: null })}>
        <ActionNoticeProvider notify={() => {}}>
          <SlicesWindow navigator={navigator} kernelId={"kernel-1" as KernelId} title="Slices" current cachedKind="settings" />
        </ActionNoticeProvider>
      </DataProvider>,
    )
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
  const toolbar = dom.window.document.querySelector(".slices-toolbar")
  const heading = toolbar?.querySelector("h3.settings-window-section")
  const refreshBtn = toolbar?.querySelector("[data-slices-refresh]")
  const summary = dom.window.document.querySelector(".slices-summary")
  const placeholder = dom.window.document.querySelector("[data-slices-empty]")
  assert.ok(heading, "Settings > Slices renders the section heading inside the toolbar row")
  assert.equal(heading.textContent, "Slices")
  assert.ok(refreshBtn, "Refresh button sits in the same toolbar row as the Slices heading")
  assert.ok(placeholder, "empty placeholder renders when there are no slices")
  assert.match(placeholder.textContent ?? "", /No slices yet/)
  assert.equal((summary?.textContent ?? "").trim(), "", "toolbar summary does not repeat 'No slices yet' above PlaceholderView")
})
