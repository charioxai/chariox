// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A message that came while the page was still taking its shape goes to a free place once the shape is there.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import { useMessagePlace } from "./message-place.js"

test("a message leaves a button that arrives under it, and comes back onto a screen that got narrower", async t => {
  let width = 1000
  const host = document.body.appendChild(document.createElement("div"))
  host.className = "shell"
  const box = (left: number, top: number, wide: number, high: number) => ({ left, top, width: wide, height: high, right: left + wide, bottom: top + high }) as DOMRect
  const rect = window.Element.prototype.getBoundingClientRect
  window.Element.prototype.getBoundingClientRect = function (this: HTMLElement) {
    if (this.classList.contains("toast")) return box(parseFloat(this.style.left) || 0, parseFloat(this.style.top) || 0, 300, 44)
    if (this.tagName === "BUTTON") return box(0, 0, width, 60)
    return box(0, 0, width, 700)
  }
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); window.Element.prototype.getBoundingClientRect = rect })
  const Message = () => { const ref = useRef<HTMLDivElement>(null); useMessagePlace(ref, true); return <div ref={ref} className="toast" /> }
  const show = (bar: boolean) => act(async () => { root.render(<><div className="desktop">{bar ? <button type="button">Copy</button> : null}</div><Message /></>) })
  const settled = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 360)) })
  const at = () => { const { left, top } = host.querySelector<HTMLElement>(".toast")!.style; return [parseFloat(left), parseFloat(top)] }
  await show(false)
  assert.deepEqual(at(), [350, 8])
  await show(true); await settled()
  assert.equal(at()[0], 350); assert.ok(at()[1]! > 60, "the button that arrived is free again")
  width = 390
  window.dispatchEvent(new window.Event("resize")); await settled()
  assert.deepEqual([at()[0]! >= 0, at()[0]! + 300 <= 390], [true, true])
})

test("Row 2580: a toast avoids covering a Store detail header on 390x844 when free space exists below", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  host.className = "shell"
  const box = (left: number, top: number, wide: number, high: number) => ({ left, top, width: wide, height: high, right: left + wide, bottom: top + high }) as DOMRect
  const rect = window.Element.prototype.getBoundingClientRect
  window.Element.prototype.getBoundingClientRect = function (this: HTMLElement) {
    if (this.classList.contains("toast")) return box(parseFloat(this.style.left) || 0, parseFloat(this.style.top) || 0, 320, 48)
    if (this.classList.contains("store-header")) return box(0, 0, 390, 44)
    if (this.classList.contains("store-detail-top")) return box(16, 48, 358, 92)
    if (this.tagName === "H2") return box(84, 56, 120, 28)
    if (this.classList.contains("prompt-bar")) return box(0, 720, 390, 124)
    return box(0, 0, 390, 844)
  }
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); window.Element.prototype.getBoundingClientRect = rect })
  const Message = () => { const ref = useRef<HTMLDivElement>(null); useMessagePlace(ref, true); return <div ref={ref} className="toast" /> }
  await act(async () => {
    root.render(<>
      <div className="desktop">
        <header className="store-header" />
        <div className="store-detail-top"><h2>Todo</h2></div>
        <div className="prompt-bar" />
      </div>
      <Message />
    </>)
  })
  const top = parseFloat(host.querySelector<HTMLElement>(".toast")!.style.top)
  assert.ok(top >= 140, `toast placed at top=${top} must sit clear of the Store detail header (bottom=140)`)
  assert.ok(top + 48 <= 720, `toast placed at top=${top} must stay above the prompt bar`)
})
