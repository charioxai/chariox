// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1617: the kiosk phone keeps its dark cover up until the page's title says that the lock or call screen is drawn.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, type ReactNode } from "react"
import { createRoot } from "react-dom/client"
import { glassAliveMark, glassMarks, glassReportMark, reportGlassIn, useOnGlass, type GlassSurface } from "./glass-mark.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const Surface = ({ of }: { readonly of: GlassSurface }) => { useOnGlass(of); return null }

/** Draws frames by hand, one at a time. */
function frames(t: { after(run: () => void): void }) {
  const real = { request: globalThis.requestAnimationFrame, cancel: globalThis.cancelAnimationFrame }
  let waiting = new Map<number, FrameRequestCallback>()
  let last = 0
  globalThis.requestAnimationFrame = run => { waiting.set(++last, run); return last }
  globalThis.cancelAnimationFrame = frame => { waiting.delete(frame) }
  t.after(() => { globalThis.requestAnimationFrame = real.request; globalThis.cancelAnimationFrame = real.cancel })
  return () => { const now = waiting; waiting = new Map(); for (const run of now.values()) run(0) }
}

test("row 1617: a surface is marked only after a frame with it is out, and unmarked before the page draws without it", async t => {
  document.title = "Chariox"
  const root = createRoot(document.createElement("div"))
  const show = (what: ReactNode) => act(async () => root.render(what))
  const stop = reportGlassIn(document)
  t.after(async () => { await act(async () => root.unmount()); stop() })
  const frame = frames(t)
  assert.equal(document.title, `Chariox${glassReportMark}`)

  await show(<Surface of="lock" />)
  assert.equal(document.title, `Chariox${glassReportMark}`, "mounted is not drawn")
  frame()
  assert.equal(document.title, `Chariox${glassReportMark}`, "the frame with it is only being drawn")
  frame()
  assert.equal(document.title, `Chariox${glassReportMark}${glassMarks.lock}`)

  await show([<Surface key="l" of="lock" />, <Surface key="c" of="call" />])
  frame(); frame()
  assert.ok(document.title.includes(glassMarks.call))

  await show(null)
  assert.equal(document.title, `Chariox${glassReportMark}`)

  await show(<Surface of="call" />)
  frame()
  await show(null)
  frame()
  assert.equal(document.title, `Chariox${glassReportMark}`, "a surface that went before it was drawn is never marked")
})

test("row 1617: the in-app keyboard's mark stays, and a page that is no kiosk keeps its plain title", async t => {
  document.title = "Chariox\u2060"
  const root = createRoot(document.createElement("div"))
  t.after(async () => { await act(async () => root.unmount()) })
  const frame = frames(t)
  await act(async () => root.render(<Surface of="lock" />))
  frame(); frame()
  assert.equal(document.title, "Chariox\u2060")
  const stop = reportGlassIn(document)
  assert.equal(document.title, `Chariox\u2060${glassReportMark}${glassMarks.lock}`)
  stop()
  assert.equal(document.title, "Chariox\u2060")
})

for (const kiosk of [true, false]) test(`row 1617: the ${kiosk ? "kiosk phone's page reports" : "page in a browser does not report"} what it has drawn`, async t => {
  const phone = new FakeKernel(id("phone-1"))
  const { doc } = await mount(t, {
    compact: true,
    url: `http://127.0.0.1:44123/terminal?local_ui=1${kiosk ? "&kiosk=1&top_inset=32" : ""}`,
    localKernelId: id("phone-1"),
    principal: "local-ui:phone-1",
    kernels: [phone],
    entries: [{ kernelId: id("phone-1"), machineId: "oneplus-6", displayName: "This phone", issuer: "kernel" as const, presence: "online" as const }],
  })
  assert.equal(doc.title.includes(glassReportMark), kiosk)
})

test("row 1626: kiosk page toggles the invisible alive mark on frames, pauses while hidden, and cleans up", async t => {
  document.title = "Chariox\u2060"
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { configurable: true, value: false })
  t.after(() => {
    if (prevHidden) Object.defineProperty(document, "hidden", prevHidden)
    else delete (document as { hidden?: boolean }).hidden
  })
  const frame = frames(t)
  const stop = reportGlassIn(document, 15)
  t.after(stop)
  assert.equal(document.title, `Chariox\u2060${glassReportMark}`)

  // Interval fires, but until the frame loop runs (renderer not hung) the alive mark must not flip.
  await new Promise(resolve => setTimeout(resolve, 35))
  assert.equal(document.title, `Chariox\u2060${glassReportMark}`, "a hung frame loop must not pulse alive")

  frame()
  assert.equal(document.title, `Chariox\u2060${glassReportMark}${glassAliveMark}`)

  await new Promise(resolve => setTimeout(resolve, 35))
  frame()
  assert.equal(document.title, `Chariox\u2060${glassReportMark}`)

  // While hidden, pulsing pauses; returning to visible triggers a fresh pulse on the next frame.
  Object.defineProperty(document, "hidden", { configurable: true, value: true })
  await new Promise(resolve => setTimeout(resolve, 35))
  frame()
  assert.equal(document.title, `Chariox\u2060${glassReportMark}`)

  Object.defineProperty(document, "hidden", { configurable: true, value: false })
  const ViewEvent = document.defaultView?.Event ?? Event
  document.dispatchEvent(new ViewEvent("visibilitychange"))
  frame()
  assert.equal(document.title, `Chariox\u2060${glassReportMark}${glassAliveMark}`)

  stop()
  assert.equal(document.title, "Chariox\u2060")
})
