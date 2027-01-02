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
  desktop.innerHTML = '<div data-window-id="w1"><div class="window-body"><canvas width="40" height="30"></canvas><p>before</p></div></div>'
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
  // Mutating the source DOM after a still preview is built must not trigger follow-up refreshes or frames.
  desktop.querySelector("p")!.textContent = "after"
  await new Promise(done => setTimeout(done, 10))
  return {
    copies,
    waiting: frames.size,
    text: mount.querySelector("[data-preview-window] p")?.textContent ?? "",
  }
}

test("Row 2298: the phone's window switcher copies a canvas once, stops observing mutations, and asks for no further frame", async t => {
  assert.deepEqual(await copiesWhileShown(t, true), { copies: 1, waiting: 0, text: "before" })
})

test("Row 2298: the phone's window switcher holds a ready video frame as a still poster without binding srcObject", async t => {
  const canvasPrototype = window.HTMLCanvasElement.prototype, { getContext, toDataURL } = canvasPrototype
  const { requestAnimationFrame, cancelAnimationFrame } = window
  const previousAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  const frames = new Map<number, FrameRequestCallback>()
  let nextFrame = 0
  let drawnVideo: unknown = null
  Object.defineProperty(document, "hidden", { configurable: true, value: false })
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  window.requestAnimationFrame = callback => { frames.set(++nextFrame, callback); return nextFrame }
  window.cancelAnimationFrame = id => { frames.delete(id) }
  canvasPrototype.getContext = (() => ({ drawImage(src: unknown) { drawnVideo = src } })) as unknown as typeof getContext
  canvasPrototype.toDataURL = (() => "data:image/webp;base64,UklGRh4AAABXRUJQVlA4TBEAAAAvAAAAAAfQ//73v/+BiOh/AAA=") as typeof toDataURL
  const desktop = document.body.appendChild(document.createElement("div")), mount = document.body.appendChild(document.createElement("div"))
  desktop.className = "desktop"
  desktop.innerHTML = '<div data-window-id="w2"><div class="window-body"><video></video></div></div>'
  const sourceVideo = desktop.querySelector("video")!
  const fakeStream = { id: "live-stream" } as unknown as MediaStream
  Object.defineProperty(sourceVideo, "srcObject", { configurable: true, writable: true, value: fakeStream })
  Object.defineProperty(sourceVideo, "readyState", { configurable: true, value: 2 })
  Object.defineProperty(sourceVideo, "videoWidth", { configurable: true, value: 320 })
  Object.defineProperty(sourceVideo, "videoHeight", { configurable: true, value: 180 })
  const root = createRoot(mount)
  t.after(async () => {
    await act(async () => root.unmount())
    desktop.remove(); mount.remove()
    canvasPrototype.getContext = getContext
    canvasPrototype.toDataURL = toDataURL
    Object.assign(window, { requestAnimationFrame, cancelAnimationFrame })
    delete (document as { hidden?: boolean }).hidden
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = previousAct
  })
  function Miniatures() {
    const grid = useRef<HTMLDivElement>(null)
    useWindowPreviews(grid, "video state", { defer: true })
    return <div ref={grid}><article className="phone-card-preview"><div data-preview-window="w2" /></article></div>
  }
  await act(async () => root.render(<Miniatures />))
  for (let frame = 0; frame < 10; frame++) await act(async () => {
    const due = [...frames.values()]; frames.clear()
    for (const callback of due) callback(frame * 16)
    await new Promise(done => setTimeout(done, 1))
  })
  const clonedVideo = mount.querySelector<HTMLVideoElement>("[data-preview-window] video")
  assert.ok(clonedVideo, "cloned video element must be preserved")
  assert.equal(clonedVideo.srcObject ?? null, null, "still preview must never bind live video.srcObject")
  assert.equal(drawnVideo, sourceVideo, "still preview must capture the source video frame")
  assert.match(clonedVideo.poster, /^data:image\/webp;base64,/, "still preview must hold the captured frame as poster")
  assert.equal(frames.size, 0, "still video preview must schedule no further animation frames")
})

test("Row 2298: a desktop miniature keeps following its window", async t => {
  const { copies, waiting, text } = await copiesWhileShown(t, false)
  assert.ok(copies > 50, `${copies} copies in 60 frames`)
  assert.equal(waiting, 1)
  assert.equal(text, "after")
})
