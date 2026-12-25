// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import PhonePromptLayout from "./phone-prompt-layout.js"

function define(t: TestContext, name: string, value: unknown) {
  const before = Object.getOwnPropertyDescriptor(window, name)
  Object.defineProperty(window, name, { configurable: true, writable: true, value })
  t.after(() => { if (before) Object.defineProperty(window, name, before); else Reflect.deleteProperty(window, name) })
}

test("the Desk is told the phone prompt's height at rest, measured with the phone styles in place", async t => {
  const styled = () => document.querySelector("style[data-chariox-sheet='phone-prompt']") !== null
  let report = (_height: number) => {}, styledWhenMeasured = false
  const frames: Array<() => void> = [], show = () => { for (const run of frames.splice(0)) run() }
  define(t, "requestAnimationFrame", (run: () => void) => frames.push(run))
  define(t, "cancelAnimationFrame", (id: number) => { if (id) frames[id - 1] = () => {} })
  define(t, "ResizeObserver", class {
    constructor(run: (entries: unknown[]) => void) { report = height => run([{ borderBoxSize: [{ blockSize: height }] }]) }
    observe() { styledWhenMeasured = styled() }
    disconnect() {}
  })
  function Shell({ typing, phone }: { readonly typing: boolean; readonly phone: boolean }) {
    const bar = useRef<HTMLDivElement>(null)
    return <div className="shell"><main className="desktop" /><div ref={bar} data-phone-typing={typing}>{phone ? <PhonePromptLayout bar={bar} /> : null}</div></div>
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const draw = (typing: boolean, phone = true) => act(async () => root.render(<Shell typing={typing} phone={phone} />))
  const told = () => host.querySelector<HTMLElement>(".desktop")!.style.getPropertyValue("--phone-prompt-height")

  await draw(false)
  assert.equal(styledWhenMeasured, true)
  report(60)
  report(52)
  show()
  assert.equal(told(), "52px")
  await draw(true)
  report(91)
  show()
  assert.equal(told(), "52px", "typing leaves it alone")
  assert.equal(host.querySelector<HTMLElement>(".shell")!.style.length, 0)
  await draw(false, false)
  assert.equal(told(), "", "no phone, no reserve")
})
