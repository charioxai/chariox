// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import { useWindowPreviews } from "./use-window-previews.js"

/** Shows the miniature of one window with a canvas for 60 frames and counts how often the canvas is copied. */
async function copiesWhileShown(t: TestContext, defer: boolean) {
  let copies = 0
  const canvasPrototype = window.HTMLCanvasElement.prototype, { getContext } = canvasPrototype
  const { requestAnimationFrame, cancelAnimationFrame } = window
  const previousAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  const frames = new Map<number, FrameRequestCallback>()
  let nextFrame = 0
  Object.defineProperty(document, "hidden", { configurable: true, value: false })
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  window.requestAnimationFrame = callback => { frames.set(++nextFrame, callback); return nextFrame }
  window.cancelAnimationFrame = id => { frames.delete(id) }
  canvasPrototype.getContext = (() => ({ drawImage() { copies++ } })) as unknown as typeof getContext
  const desktop = document.body.appendChild(document.createElement("div")), mount = document.body.appendChild(document.createElement("div"))
  desktop.className = "desktop"
  desktop.innerHTML = '<div data-window-id="w1"><div class="window-body"><canvas width="40" height="30"></canvas></div></div>'
  const root = createRoot(mount)
  t.after(async () => {
    await act(async () => root.unmount())
    desktop.remove(); mount.remove()
    canvasPrototype.getContext = getContext
    Object.assign(window, { requestAnimationFrame, cancelAnimationFrame })
    delete (document as { hidden?: boolean }).hidden
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = previousAct
  })
  function Miniatures() {
    const grid = useRef<HTMLDivElement>(null)
    useWindowPreviews(grid, "one state", { defer })
    return <div ref={grid}><article className="phone-card-preview"><div data-preview-window="w1" /></article></div>
  }
  await act(async () => root.render(<Miniatures />))
  for (let frame = 0; frame < 60; frame++) await act(async () => {
    const due = [...frames.values()]; frames.clear()
    for (const callback of due) callback(frame * 16)
    await new Promise(done => setTimeout(done, 1))
  })
  assert.ok(mount.querySelector("[data-preview-window] canvas"), "the miniature shows the window")
  return { copies, waiting: frames.size }
}

test("the phone's window switcher copies a canvas once and asks for no further frame", async t => {
  assert.deepEqual(await copiesWhileShown(t, true), { copies: 1, waiting: 0 })
})

test("a desktop miniature follows its window", async t => {
  const { copies, waiting } = await copiesWhileShown(t, false)
  assert.ok(copies > 50, `${copies} copies in 60 frames`)
  assert.equal(waiting, 1)
})
