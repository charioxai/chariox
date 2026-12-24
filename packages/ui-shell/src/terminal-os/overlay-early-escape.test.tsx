// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act, useState } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { outOfReach } from "./out-of-reach.js"
import { Overlay } from "./overlay.js"
import { loadPhoneSheetControls } from "./phone-sheet.js"

test("Row 1656: a phone sheet closes on Escape before it has taken the focus from the list below it", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"><div id="app"></div></div></div></body>`, { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  win.matchMedia = ((query: string) => ({ matches: query.includes("max-width: 700px"), media: query, addEventListener() {}, removeEventListener() {} })) as unknown as typeof win.matchMedia
  // No frame is drawn in this test: the sheet that opens never gets to take the focus.
  win.requestAnimationFrame = () => 1
  const names = ["window", "document", "HTMLElement", "IS_REACT_ACT_ENVIRONMENT"] as const
  const before = names.map(name => (globalThis as Record<string, unknown>)[name])
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(doc.querySelector("#app")!)
  t.after(async () => {
    await act(async () => root.unmount())
    Object.assign(globalThis, Object.fromEntries(names.map((name, index) => [name, before[index]])))
    win.close()
  })
  await loadPhoneSheetControls()

  let listClosed = 0
  // As in "Select by name": the inspector is kept after its first visit, so it stands before the list it opens from.
  function Page() {
    const [inspecting, setInspecting] = useState(true), [picking, setPicking] = useState(false)
    return <>
      <button type="button" id="pick" onClick={() => setPicking(true)}>Select by name</button>
      <Overlay className="service-inspector" label="Node inspector" open={inspecting} deferFocus="after-transition" onClose={() => setInspecting(false)}><button type="button">Close inspector</button></Overlay>
      {picking && <Overlay className="phone-workflow-picker" label="Select by name" deferFocus="after-transition" onClose={() => { listClosed++ }}><button type="button" id="row" onClick={event => { event.currentTarget.focus(); setInspecting(true) }}>Reviewer</button></Overlay>}
    </>
  }
  const press = async (selector: string) => { await act(async () => doc.querySelector<HTMLElement>(selector)!.click()) }
  const escape = async () => { await act(async () => { (doc.activeElement ?? doc.body).dispatchEvent(new win.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })) }) }
  const inspector = () => doc.querySelector<HTMLElement>("[aria-label='Node inspector'][aria-modal=true]")

  await act(async () => root.render(<Page />))
  await escape()
  assert.ok(!inspector(), "the first visit is over")
  await press("#pick")
  await press("#row")
  assert.ok(inspector(), "the inspector is open again")
  assert.equal(doc.activeElement?.id, "row", "the focus is still in the list below")
  assert.ok(doc.activeElement?.closest(".shell-overlay")?.matches(outOfReach), "which takes no input any more")
  await escape()
  assert.ok(!inspector(), "the very first Escape closes the inspector")
  assert.equal(listClosed, 0, "and only the inspector")
  await escape()
  assert.equal(listClosed, 1, "the next Escape closes the list")
})
