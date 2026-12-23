// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act, useState } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { Overlay } from "./overlay.js"
import { loadPhoneSheetControls } from "./phone-sheet.js"

test("Row 1691: when focus is returning to the control that opened an inner phone sheet, the list's late 180 ms focus yields to it", async t => {
  const dom = new JSDOM(`<!doctype html><body><div class="terminal-os"><div class="shell"><div id="app"></div></div></div></body>`, { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  win.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px") || query.includes("prefers-reduced-motion: no-preference"),
    media: query,
    addEventListener() {},
    removeEventListener() {},
  })) as unknown as typeof win.matchMedia
  const frames: FrameRequestCallback[] = []
  let nextFrame = 1
  win.requestAnimationFrame = (cb: FrameRequestCallback) => { frames.push(cb); return nextFrame++ }
  win.cancelAnimationFrame = () => {}
  const flushFrames = () => {
    const batch = frames.splice(0, frames.length)
    for (const cb of batch) cb(0)
  }

  const realSetTimeout = globalThis.setTimeout
  const realClearTimeout = globalThis.clearTimeout
  const held180: (() => void)[] = []
  globalThis.setTimeout = ((fn: (...args: unknown[]) => void, ms?: number, ...args: unknown[]) => {
    if (ms === 180) {
      held180.push(() => fn(...args))
      return (9000 + held180.length) as unknown as ReturnType<typeof setTimeout>
    }
    return realSetTimeout(fn, ms, ...args)
  }) as typeof setTimeout
  globalThis.clearTimeout = ((id: ReturnType<typeof setTimeout>) => {
    if (typeof id === "number" && id > 9000) return
    realClearTimeout(id)
  }) as typeof clearTimeout

  const names = ["window", "document", "HTMLElement", "IS_REACT_ACT_ENVIRONMENT"] as const
  const before = names.map(name => (globalThis as Record<string, unknown>)[name])
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(doc.querySelector("#app")!)
  t.after(async () => {
    globalThis.setTimeout = realSetTimeout
    globalThis.clearTimeout = realClearTimeout
    await act(async () => root.unmount())
    Object.assign(globalThis, Object.fromEntries(names.map((name, index) => [name, before[index]])))
    win.close()
  })
  await loadPhoneSheetControls()

  function Page() {
    const [picking, setPicking] = useState(false)
    const [member, setMember] = useState(false)
    return <>
      <button type="button" id="pick" onClick={() => setPicking(true)}>Members</button>
      {picking && <Overlay className="phone-workflow-picker" label="Members" deferFocus="after-transition" onClose={() => setPicking(false)}>
        <button type="button" id="row" onClick={event => { event.currentTarget.focus(); setMember(true) }}>Reviewer</button>
      </Overlay>}
      {member && <Overlay className="service-inspector" label="Member" deferFocus="after-transition" onClose={() => setMember(false)}>
        <button type="button" id="inner-action">Details</button>
      </Overlay>}
    </>
  }

  const press = async (selector: string) => { await act(async () => doc.querySelector<HTMLElement>(selector)!.click()) }
  const escape = async () => { await act(async () => { (doc.activeElement ?? doc.body).dispatchEvent(new win.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })) }) }

  await act(async () => root.render(<Page />))
  await press("#pick")
  assert.equal(held180.length, 1, "list arms its 180 ms delayed-focus timer")
  const listTimer = held180[0]!

  // Open the member sheet before the list's 180 ms timer fires, and let the member sheet take focus.
  await press("#row")
  assert.ok(doc.querySelector("[aria-label='Member'][aria-modal=true]"), "inner member sheet is open")
  flushFrames()
  assert.equal(doc.activeElement?.closest("[aria-label='Member']") !== null, true, "inner member sheet holds focus")

  // Hold the list's 180 ms timer until just after the inner sheet closes:
  // the inner sheet queues its deferred focus return to #row, and the list's late applyFocus races with it.
  await escape()
  assert.equal(doc.querySelector("[aria-label='Member'][aria-modal=true]"), null, "inner member sheet closed")
  assert.equal(frames.length, 1, "inner sheet queued deferred focus return to #row")
  const returnFocusFrame = frames.shift()!
  listTimer()
  assert.equal(frames.length, 1, "held 180 ms timer queued list's applyFocus")
  const listFocusFrame = frames.shift()!

  listFocusFrame(0)
  returnFocusFrame(0)
  assert.equal(doc.activeElement?.id, "row", "focus returns to the member control instead of the list's Back button")
})
