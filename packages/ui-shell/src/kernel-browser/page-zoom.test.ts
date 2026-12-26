// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { JSDOM } from "jsdom"
import { bindPageZoom } from "./page-zoom.js"
import { screenshotStyles } from "../styles/screenshot.js"

type Finger = readonly [x: number, y: number]
const box = (x: number, y: number, width: number, height: number) => ({ x, y, left: x, top: y, right: x + width, bottom: y + height, width, height })

/** A phone screen of 400 px: the surface starts at y 100, and its page is a document of its own that fills it. */
function phone(t: TestContext, compact = true) {
  const dom = new JSDOM("<!doctype html><div id=surface><div class=kernel-browser-page-inputs><iframe></iframe></div></div>", { pretendToBeVisual: true }), owner = dom.window as unknown as Window & typeof globalThis
  t.after(() => dom.window.close())
  owner.matchMedia = (() => ({ matches: compact })) as unknown as typeof owner.matchMedia
  const observer = globalThis.ResizeObserver
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver
  t.after(() => { globalThis.ResizeObserver = observer })
  const surface = owner.document.getElementById("surface")!, layer = surface.firstElementChild as HTMLElement, frame = owner.document.querySelector("iframe")!, view = frame.contentWindow as Window & typeof globalThis
  Object.defineProperties(surface, { clientWidth: { value: 400 }, clientHeight: { value: 600 } })
  surface.getBoundingClientRect = () => box(0, 100, 400, 600) as DOMRect
  const state = () => { const [, x = "0", y = "0", scale = "1"] = /translate3d\((.+)px, (.+)px, 0\) scale\((.+)\)/.exec(layer.style.transform) ?? []; return { x: +x, y: +y, scale: +scale } }
  frame.getBoundingClientRect = () => { const { x, y, scale } = state(); return box(x, 100 + y, 400 * scale, 600 * scale) as DOMRect }
  Object.defineProperties(view, { innerWidth: { value: 400 }, innerHeight: { value: 600 } })
  view.document.body.innerHTML = "<p>A column of text</p><button>Press</button>"
  const text = view.document.querySelector("p")!, button = view.document.querySelector("button")!
  text.getBoundingClientRect = () => box(20, 200, 160, 300) as DOMRect
  const zoom = bindPageZoom(surface); zoom.attach()
  let at = 0
  /** Fingers in screen px, as the page's document hears them. */
  const touch = (type: string, fingers: readonly Finger[], target: Element = text, lifted: readonly Finger[] = []) => {
    const list = (points: readonly Finger[]) => points.map(([x, y], identifier) => { const { x: left, y: top, scale } = state(); return { identifier, screenX: x, screenY: y, clientX: (x - left) / scale, clientY: (y - 100 - top) / scale } })
    const event = new view.Event(type, { bubbles: true, cancelable: true, composed: true })
    Object.defineProperties(event, { view: { value: view }, touches: { value: list(fingers) }, changedTouches: { value: list(lifted) }, timeStamp: { value: at += 20 } })
    target.dispatchEvent(event)
    return event
  }
  const painted = () => new Promise<void>(resolve => owner.requestAnimationFrame(() => resolve()))
  const tap = (finger: Finger, target?: Element) => { touch("touchstart", [finger], target); return touch("touchend", [], target, [finger]) }
  const pinch = async (from: number, to: number) => { touch("touchstart", [[200 - from, 400]]); touch("touchstart", [[200 - from, 400], [200 + from, 400]]); const moved = touch("touchmove", [[200 - to, 400], [200 + to, 400]]); touch("touchend", [], text, [[200 - to, 400]]); await painted(); return moved }
  return { surface, layer, view, text, button, zoom, state, touch, tap, pinch, painted, wait: (ms: number) => { at += ms } }
}

test("tracker#401: a pinch zooms the page around the fingers, and back to its normal size", async t => {
  const { layer, pinch, state } = phone(t)
  assert.equal((await pinch(50, 100)).defaultPrevented, true, "the whole screen does not zoom as well")
  assert.deepEqual(state(), { x: -200, y: -300, scale: 2 })
  await pinch(100, 20)
  assert.equal(layer.style.transform, "")
  await pinch(10, 190)
  assert.equal(state().scale, 5, "the zoom has an end")
})

test("tracker#401: one finger moves a zoomed page to its edges and never past them; unzoomed it is the page's", async t => {
  const { view, touch, pinch, state, painted, text } = phone(t), cancelled: string[] = []
  view.document.addEventListener("pointercancel", event => cancelled.push((event.target as Element).tagName))
  touch("touchstart", [[200, 400]])
  assert.equal(touch("touchmove", [[200, 300]]).defaultPrevented, false)
  touch("touchend", [], text, [[200, 300]])
  await pinch(50, 100)
  touch("touchstart", [[200, 400]])
  if (view.PointerEvent) text.dispatchEvent(new view.PointerEvent("pointerdown", { pointerId: 7, pointerType: "touch", isPrimary: true, bubbles: true }))
  assert.equal(touch("touchmove", [[230, 420]]).defaultPrevented, true)
  await painted()
  assert.deepEqual(state(), { x: -170, y: -280, scale: 2 })
  if (view.PointerEvent) assert.deepEqual(cancelled, ["P"], "the page's press ends without a click")
  touch("touchmove", [[900, 900]]); await painted()
  assert.deepEqual(state(), { x: 0, y: 0, scale: 2 })
})

test("row 1931: a zoomed page refuses the finger's very first small move, or the browser takes the gesture and it goes up and down only", async t => {
  const { button, touch, pinch, state, painted } = phone(t)
  touch("touchstart", [[200, 400]])
  assert.equal(touch("touchmove", [[203, 400]]).defaultPrevented, false, "unzoomed the finger is the page's")
  touch("touchend", [])
  await pinch(50, 100)
  touch("touchstart", [[200, 400]])
  assert.equal(touch("touchmove", [[203, 400]]).defaultPrevented, true)
  await painted()
  assert.deepEqual(state(), { x: -200, y: -300, scale: 2 }, "a finger that only trembles moves nothing")
  touch("touchmove", [[230, 400]]); await painted()
  assert.deepEqual(state(), { x: -170, y: -300, scale: 2 })
  touch("touchend", [])
  button.setAttribute("draggable", "true")
  touch("touchstart", [[200, 400]], button)
  assert.equal(touch("touchmove", [[203, 400]], button).defaultPrevented, false, "a slider keeps its finger from the first move on")
})

test("tracker#401: a double tap zooms to the text column and back, and stays two presses on a button", async t => {
  const { tap, pinch, state, painted, button, wait } = phone(t)
  tap([100, 400]); assert.equal(tap([102, 400]).defaultPrevented, true); await painted()
  const { x, scale } = state()
  assert.ok(scale > 2.2 && Math.abs(x + 100 * scale - 200) < .01, "the column fills the width, in the middle")
  wait(1000); tap([200, 400]); tap([200, 400]); await painted()
  assert.equal(state().scale, 1)
  wait(1000); tap([100, 400], button); assert.equal(tap([100, 400], button).defaultPrevented, false); await painted()
  assert.equal(state().scale, 1)
  wait(1000); tap([100, 400]); wait(1000); tap([100, 400]); await painted()
  assert.equal(state().scale, 1, "two slow taps are no double tap")
  await pinch(50, 100)
  const zoomed = state()
  wait(1000); tap([100, 400], button); assert.equal(tap([100, 400], button).defaultPrevented, false); await painted()
  assert.deepEqual(state(), zoomed, "a button keeps both its presses on a zoomed page too")
})

test("tracker#401: a second finger outside the page makes no pinch", async t => {
  const { surface, layer, painted } = phone(t), doc = surface.ownerDocument, bar = doc.body.appendChild(doc.createElement("header"))
  for (const [type, spread] of [["touchstart", 40], ["touchmove", 200]] as const) {
    const event = new doc.defaultView!.Event(type, { bubbles: true, cancelable: true })
    Object.defineProperties(event, { view: { value: doc.defaultView }, touches: { value: [{ identifier: 0, target: bar, screenX: 100, screenY: 50 }, { identifier: 1, target: surface, screenX: 100, screenY: 100 + spread }] } })
    surface.dispatchEvent(event)
  }
  await painted()
  assert.equal(layer.style.transform, "")
})

test("tracker#401: a new page starts at its normal size, and a desktop never zooms here", async t => {
  const { zoom, pinch, layer, painted } = phone(t)
  await pinch(50, 100); zoom.reset(); await painted()
  assert.equal(layer.style.transform, "")
  const desktop = phone(t, false)
  assert.equal((await desktop.pinch(50, 100)).defaultPrevented, false)
  assert.equal(desktop.layer.style.transform, "")
})

test("row 1394: under two fingers the page is one picture the compositor scales, and is drawn sharp again once they lift", async t => {
  const { surface, touch, zoom, painted } = phone(t), held = () => surface.hasAttribute("data-page-zoom-held")
  touch("touchstart", [[150, 400]]); assert.equal(held(), false, "one finger is the page's")
  touch("touchstart", [[150, 400], [250, 400]]); assert.equal(held(), true)
  touch("touchmove", [[100, 400], [300, 400]]); await painted(); assert.equal(held(), true)
  touch("touchend", [[100, 400]], undefined, [[300, 400]]); assert.equal(held(), false)
  touch("touchend", [], undefined, [[100, 400]])
  touch("touchstart", [[150, 400], [250, 400]]); zoom.reset(); assert.equal(held(), false, "a new page lets go")
  assert.match(screenshotStyles, /\[data-page-zoom-held\][^{]*\{[^}]*will-change: transform/)
})

test("row 1394: the zoom is written on the layers it moves, so a picture of it styles nothing else; an agent's pointer that comes later has it too", async t => {
  const { surface, layer, pinch, painted, zoom } = phone(t), pointer = surface.ownerDocument.createElement("div"), note = surface.ownerDocument.createElement("p")
  await pinch(50, 100)
  assert.match(layer.style.transform, /scale\(2\)/); assert.equal(surface.getAttribute("style"), null, "a value on the surface is inherited by all that is in it")
  pointer.className = "kernel-browser-page-pointer"; surface.append(note, pointer); await Promise.resolve()
  assert.equal(pointer.style.transform, layer.style.transform); assert.equal(note.style.transform, "")
  zoom.reset(); await painted(); assert.equal(pointer.style.transform, "")
})

test("row 1394: a page replaced under two fingers ends the pinch, for nothing hears them lift", async t => {
  const { surface, layer, touch, zoom } = phone(t)
  touch("touchstart", [[150, 400]]); touch("touchstart", [[150, 400], [250, 400]]); touch("touchmove", [[100, 400], [300, 400]])
  assert.ok("pageZoomHeld" in surface.dataset)
  zoom.attach()
  assert.ok("pageZoomHeld" in surface.dataset, "the same page keeps its pinch")
  layer.replaceChildren(surface.ownerDocument.createElement("iframe")); zoom.attach()
  assert.ok(!("pageZoomHeld" in surface.dataset))
})
