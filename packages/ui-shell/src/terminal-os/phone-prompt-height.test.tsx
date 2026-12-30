// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import PhonePromptLayout from "./phone-prompt-layout.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phonePromptStyles } from "./phone-prompt-styles.js"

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

test("row 3093: phone prompt updates height synchronously in ResizeObserver, tracks typing/keyboard on window-layer, and zeroes inner Room reserve", async t => {
  let report = (_height: number) => {}
  define(t, "ResizeObserver", class {
    constructor(run: (entries: unknown[]) => void) { report = height => run([{ borderBoxSize: [{ blockSize: height }] }]) }
    observe() {}
    disconnect() {}
  })
  function Shell({ typing, inapp = false }: { readonly typing: boolean; readonly inapp?: boolean }) {
    const bar = useRef<HTMLDivElement>(null)
    return (
      <div className="shell">
        <main className="desktop">
          <div className="window-layer" />
        </main>
        <div ref={bar} data-phone-typing={typing} data-inapp-keyboard={inapp || undefined}>
          <PhonePromptLayout bar={bar} />
        </div>
      </div>
    )
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const draw = (typing: boolean, inapp = false) => act(async () => root.render(<Shell typing={typing} inapp={inapp} />))
  const desk = () => host.querySelector<HTMLElement>(".desktop")!.style.getPropertyValue("--phone-prompt-height")
  const winHeight = () => host.querySelector<HTMLElement>(".window-layer")!.style.getPropertyValue("--phone-prompt-height")
  const winOffset = () => host.querySelector<HTMLElement>(".window-layer")!.style.getPropertyValue("--phone-keyboard-offset")

  await draw(false)
  report(54)
  // Synchronous update (no requestAnimationFrame wait): page area resizes in the same frame as the prompt.
  assert.equal(desk(), "54px")
  report(164)
  assert.equal(desk(), "164px", "note chip growth updates --phone-prompt-height synchronously")

  // Focusing prompt + opening keyboard updates .window-layer immediately while keeping .desktop at rest height.
  await draw(true, true)
  report(196)
  assert.equal(desk(), "164px", "Desk keeps rest height while typing")
  assert.equal(winHeight(), "196px", "open window tracks live typing prompt height")
  assert.match(winOffset(), /284/, "open window tracks in-app keyboard offset")

  // Blurring clears .window-layer overrides and syncs rest height back to .desktop.
  await draw(false, false)
  assert.equal(winHeight(), "")
  assert.equal(winOffset(), "")
  assert.equal(desk(), "196px")

  // CSS root-cause guard: Room inner workspace resets --phone-prompt-reserve to 0px so Room Browser never double-reserves.
  assert.match(
    phoneShellStyles,
    /\.room-shell\[data-room-window\]\s*>\s*:not\(\.room-window-footer\)\s*\{\s*--phone-prompt-reserve:\s*0px;/,
    "Room window children must zero --phone-prompt-reserve so Room Browser/App/Files/Terminal end right at the Room footer",
  )
  assert.match(
    phonePromptStyles,
    /\.shell\s*>\s*\.desktop\s*>\s*\.window-layer\s*\{\s*--phone-prompt-reserve:\s*calc\(max\(env\(safe-area-inset-bottom\),\s*var\(--phone-keyboard-offset,\s*0px\)\)/,
    "window-layer --phone-prompt-reserve must include --phone-keyboard-offset",
  )
})
