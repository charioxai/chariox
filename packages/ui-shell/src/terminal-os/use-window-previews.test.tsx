// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import { setPageScreenBlanked } from "./page-screen-blank.js"
import { useWindowPreviews } from "./use-window-previews.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("row 2712: useWindowPreviews cancels its 60 fps canvas preview rAF loop when phone screen blanks and resumes on wake", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  const prevRaf = window.requestAnimationFrame
  const prevCancelRaf = window.cancelAnimationFrame
  const prevGetContext = window.HTMLCanvasElement.prototype.getContext

  Object.defineProperty(document, "hidden", { value: false, configurable: true })
  setPageScreenBlanked(false)

  const frames = new Map<number, FrameRequestCallback>()
  let nextFrame = 1
  let rafSchedules = 0
  let rafCancels = 0
  window.requestAnimationFrame = cb => {
    rafSchedules += 1
    const id = nextFrame++
    frames.set(id, cb)
    return id
  }
  window.cancelAnimationFrame = id => {
    if (frames.delete(id)) rafCancels += 1
  }
  window.HTMLCanvasElement.prototype.getContext = (() => ({
    clearRect() {},
    drawImage() {},
  })) as unknown as typeof window.HTMLCanvasElement.prototype.getContext

  // Build a source window containing a live <canvas> so windowPreview.needsFrameSync() === true.
  const desktop = document.body.appendChild(document.createElement("div"))
  desktop.className = "desktop"
  const frame = desktop.appendChild(document.createElement("div"))
  frame.dataset.windowId = "w1"
  const body = frame.appendChild(document.createElement("div"))
  body.className = "window-body"
  const canvas = body.appendChild(document.createElement("canvas"))
  canvas.width = 100
  canvas.height = 50
  body.getBoundingClientRect = () => ({ left: 0, top: 0, width: 320, height: 240, right: 320, bottom: 240, x: 0, y: 0, toJSON: () => ({}) })

  function Probe() {
    const grid = useRef<HTMLDivElement | null>(null)
    useWindowPreviews(grid, "open")
    return (
      <div ref={grid}>
        <div className="phone-card-preview">
          <div data-preview-window="w1" />
        </div>
      </div>
    )
  }

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    desktop.remove()
    setPageScreenBlanked(false)
    if (prevHidden) Object.defineProperty(document, "hidden", prevHidden)
    else delete (document as { hidden?: boolean }).hidden
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCancelRaf
    window.HTMLCanvasElement.prototype.getContext = prevGetContext
  })

  await act(async () => { root.render(<Probe />) })
  assert.equal(frames.size, 1, "visible canvas preview should start 60 fps rAF loop")

  // Blank the phone screen while document.hidden remains false: must cancel rAF and stop scheduling frames.
  await act(async () => { setPageScreenBlanked(true) })
  assert.equal(frames.size, 0, "blanked screen must cancel window preview rAF loop")
  assert.ok(rafCancels >= 1, "blanked screen must invoke cancelAnimationFrame")
  const scheduledWhileBlanked = rafSchedules

  // Wake the screen: rAF preview loop resumes cleanly.
  await act(async () => { setPageScreenBlanked(false) })
  assert.ok(rafSchedules > scheduledWhileBlanked, "unblanking the screen must resume window preview rAF loop")
  assert.equal(frames.size, 1, "resumed window preview loop should hold one active rAF frame")
})
