// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import { materialSurfaces } from "./material-surface-styles.js"
import { paneStripStyles } from "./pane-strip-styles.js"
import { markPressed, markPressedAtRest, useFastTouchTap } from "./use-fast-touch-tap.js"

test("a touched row is marked from the touch to its tap, and not once the finger moves away", async t => {
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const markedAtTap: boolean[] = []
  function List() {
    const list = useRef<HTMLDivElement>(null)
    useFastTouchTap(list, true, "button", undefined, markPressed)
    return <div ref={list}><button type="button" onClick={event => markedAtTap.push(event.currentTarget.dataset.pressed === "true")}>writer</button></div>
  }
  await act(async () => root.render(<List />))
  const row = host.querySelector("button")!, marked = () => row.dataset.pressed === "true"
  const touch = (type: string, x: number) => act(async () => {
    const at = [{ identifier: 1, clientX: x, clientY: 50 }]
    row.dispatchEvent(Object.assign(new window.Event(type, { bubbles: true, cancelable: true }), { touches: type === "touchend" ? [] : at, changedTouches: at }))
  })
  await touch("touchstart", 50)
  assert.equal(marked(), true, "before the finger lifts")
  await touch("touchend", 50)
  assert.deepEqual([markedAtTap, marked()], [[true], false])
  await touch("touchstart", 50)
  await touch("touchmove", 90)
  assert.equal(marked(), false, "the list is moved, no row is tapped")
  await touch("touchend", 90)
  assert.equal(markedAtTap.length, 1)
})

test("a touched agent's row looks chosen without a transition, in the wide and in the narrow panel", () => {
  assert.match(paneStripStyles, /\n\.terminal-os \.room-agent-item > \.room-agent-row\[data-pressed\] \{ background: var\(--surface-selected\);[^}]*transition: none; \}/)
  assert.match(paneStripStyles, /\.inner-panel-collapsed \.room-agent-row:is\(\.active, \[data-pressed\]\) \{/)
})

test("a touched card is marked once the finger rests on it, before the tap, and never while the list is moved", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  // No timer runs here: the browser holds them back while a finger has just landed.
  let time = 0, asked = 0
  const waiting = new Map<number, FrameRequestCallback>()
  const { requestAnimationFrame, cancelAnimationFrame } = window
  Object.assign(window, { requestAnimationFrame: (draw: FrameRequestCallback) => { waiting.set(++asked, draw); return asked }, cancelAnimationFrame: (id: number) => { waiting.delete(id) } })
  t.after(() => Object.assign(window, { requestAnimationFrame, cancelAnimationFrame }))
  const pictures = (count: number) => { while (count--) { time += 1000 / 60; const due = [...waiting.values()]; waiting.clear(); for (const draw of due) draw(time) } }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  let taps = 0
  function List() {
    const list = useRef<HTMLDivElement>(null)
    useFastTouchTap(list, true, ".window-card", undefined, markPressedAtRest)
    return <div ref={list}><div className="window-card" onClick={() => { taps++ }}>main-room</div></div>
  }
  await act(async () => root.render(<List />))
  const card = host.querySelector<HTMLElement>(".window-card")!, marked = () => card.dataset.pressed === "true"
  const touch = (type: string, y: number) => act(async () => {
    const at = [{ identifier: 1, clientX: 50, clientY: y }]
    card.dispatchEvent(Object.assign(new window.Event(type, { bubbles: true, cancelable: true }), { touches: type === "touchend" ? [] : at, changedTouches: at }))
  })
  await touch("touchstart", 50); pictures(1); await touch("touchmove", 90); pictures(12)
  assert.equal(marked(), false, "the list is moved")
  await touch("touchend", 90)
  await touch("touchstart", 50); pictures(4)
  assert.equal(marked(), false)
  pictures(1)
  assert.equal(marked(), true, "the finger rests")
  assert.equal(waiting.size, 0, "nothing goes on while it rests")
  await touch("touchend", 50); pictures(12)
  assert.deepEqual([taps, marked()], [1, false])
  await touch("touchstart", 50); pictures(1); await touch("touchend", 50); pictures(12)
  assert.deepEqual([taps, marked()], [2, false], "a very short tap leaves no mark behind")
  assert.match(materialSurfaces, /\.window-card\[data-pressed\] \{\s*background: var\(--surface-selected\);[^}]*transition: none;/)
})
