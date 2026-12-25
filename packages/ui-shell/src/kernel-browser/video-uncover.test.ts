// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { uncoveringVideo, uncoverVideo } from "./video-uncover.js"

function surface(withFrames = true) {
  const frames: (() => void)[] = []
  const ownerDocument = { hidden: false, defaultView: withFrames ? { requestAnimationFrame: (run: () => void) => frames.push(run) } : {} }
  const canvas = { hidden: true, ownerDocument } as unknown as HTMLCanvasElement
  const container = { style: { opacity: "" }, inert: false } as unknown as HTMLElement
  return { canvas, container, ownerDocument, frame: () => frames.splice(0).forEach(run => run()), opacity: () => container.style.opacity }
}

test("row 1448 the page copy covers the video canvas until its new picture is on the screen", () => {
  const { canvas, container, frame, opacity } = surface()
  let released = 0
  uncoverVideo(canvas, container, () => released++)
  assert.equal(canvas.hidden, false)
  assert.equal(container.inert, true, "input goes to the video at once")
  assert.equal(opacity(), "", "the canvas still shows its last picture from before")
  uncoverVideo(canvas, container)
  assert.equal(opacity(), "", "the next picture does not uncover it early")
  assert.equal(uncoveringVideo(canvas), true)
  frame()
  assert.equal(opacity(), "")
  assert.equal(released, 0)
  frame()
  assert.equal(opacity(), "0")
  assert.equal(released, 1)
  assert.equal(uncoveringVideo(canvas), false)
})

test("row 1448 a page copy that is back meanwhile stays, and the next switch waits its own two frames", () => {
  const { canvas, container, frame, opacity } = surface()
  uncoverVideo(canvas, container)
  frame()
  canvas.hidden = true
  container.inert = false
  frame()
  assert.equal(opacity(), "", "the page copy is the one to see")
  uncoverVideo(canvas, container)
  frame()
  canvas.hidden = true
  uncoverVideo(canvas, container)
  frame()
  assert.equal(opacity(), "", "the switch before does not decide for this one")
  frame()
  assert.equal(opacity(), "0")
})

test("row 1448 without frames (hidden window) or with the video already shown, the page copy goes at once", () => {
  const background = surface()
  background.ownerDocument.hidden = true
  uncoverVideo(background.canvas, background.container)
  assert.equal(background.opacity(), "0")
  const none = surface(false)
  uncoverVideo(none.canvas, none.container)
  assert.equal(none.opacity(), "0")
  const shown = surface()
  shown.canvas.hidden = false
  uncoverVideo(shown.canvas, shown.container)
  assert.equal(shown.opacity(), "0")
})
