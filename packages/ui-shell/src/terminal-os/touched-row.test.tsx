// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import { paneStripStyles } from "./pane-strip-styles.js"
import { markPressed, useFastTouchTap } from "./use-fast-touch-tap.js"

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
