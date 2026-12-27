// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1617: the kiosk phone keeps its dark cover up until the page's title says that the lock or call screen is drawn.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, type ReactNode } from "react"
import { createRoot } from "react-dom/client"
import { fakeElementTiming } from "./fake-element-timing.js"
import { glassDarkMark, glassMarks, glassReportMark, OnGlass, reportGlassIn } from "./glass-mark.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

test("row 1617: a surface is marked only once the browser has shown it, and unmarked before the page draws without it", async t => {
  document.title = "Chariox"
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  const show = (what: ReactNode) => act(async () => root.render(what))
  const { paint } = fakeElementTiming(t, window)
  const stop = reportGlassIn(document)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); stop() })
  assert.equal(document.title, `Chariox${glassReportMark}`)

  await show(<OnGlass surface="lock" />)
  for (let frame = 0; frame < 3; frame++) await new Promise(done => setTimeout(done, 20))
  assert.equal(document.title, `Chariox${glassReportMark}`, "row 2353: a page in the dark hands over frames that nobody sees")
  paint()
  assert.equal(document.title, `Chariox${glassReportMark}${glassMarks.lock}`)

  await show([<OnGlass key="l" surface="lock" />, <OnGlass key="c" surface="call" />])
  paint()
  assert.ok(document.title.includes(glassMarks.call))

  await show(null)
  assert.equal(document.title, `Chariox${glassReportMark}`)

  await show(<OnGlass key="again" surface="lock" />)
  await new Promise(done => setTimeout(done, 0))
  assert.equal(document.title, `Chariox${glassReportMark}`, "the lock screen of before does not count for this one")
  await show(null)
  paint()
  assert.equal(document.title, `Chariox${glassReportMark}`, "a surface that went before it was shown is never marked")
})

test("row 1617: the in-app keyboard's mark stays, and a page that is no kiosk keeps its plain title", async t => {
  document.title = "Chariox\u2060"
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const { paint } = fakeElementTiming(t, window)
  await act(async () => root.render(<OnGlass surface="lock" />))
  paint()
  assert.equal(document.title, "Chariox\u2060")
  const stop = reportGlassIn(document)
  assert.equal(document.title, `Chariox\u2060${glassReportMark}${glassMarks.lock}`)
  stop()
  assert.equal(document.title, "Chariox\u2060")
})

test("row 2352: the phone knows whether the page wears a dark look, also when that changes", async t => {
  document.title = "Chariox"
  document.documentElement.dataset.theme = "dark"
  const stop = reportGlassIn(document)
  t.after(() => { stop(); delete document.documentElement.dataset.theme })
  assert.equal(document.title, `Chariox${glassReportMark}${glassDarkMark}`)
  document.documentElement.dataset.theme = "light"
  await new Promise(done => setTimeout(done, 0))
  assert.equal(document.title, `Chariox${glassReportMark}`)
  document.documentElement.dataset.theme = "dark"
  await new Promise(done => setTimeout(done, 0))
  assert.equal(document.title, `Chariox${glassReportMark}${glassDarkMark}`)
  stop()
  assert.equal(document.title, "Chariox")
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
