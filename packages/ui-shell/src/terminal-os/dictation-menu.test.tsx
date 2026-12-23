// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Through the steps of a voice menu the keyboard stays inside it, and the menu keeps its size.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { DictationMenu } from "./dictation-menu.js"

test("the keyboard stays in a voice menu when the pressed line is locked and then goes", async t => {
  const host = document.body.appendChild(document.createElement("div")), trigger = document.body.appendChild(document.createElement("button"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); trigger.remove() })
  const show = (step: "ask" | "checking" | "downloading") => act(async () => { root.render(<DictationMenu trigger={trigger} label="Dictation setup" close={() => {}}>
    {step === "downloading" ? <p>Downloading</p> : <><button type="button" id="download" disabled={step === "checking"}>On this machine</button><button type="button" id="services">Use a service</button></>}
    <button type="button" id="leave">{step === "downloading" ? "Hide" : "Not now"}</button>
  </DictationMenu>) })
  await show("ask")
  document.querySelector<HTMLElement>("#download")!.focus()
  await show("checking")
  assert.equal(document.activeElement?.id, "leave", "a locked line cannot hold the keyboard")
  await show("downloading")
  assert.equal(document.activeElement?.id, "leave")
})

test("a menu keeps its size and its last line through the steps a press leads to, and measures nothing when it opens", async t => {
  const host = document.body.appendChild(document.createElement("div")), trigger = document.body.appendChild(document.createElement("button"))
  const root = createRoot(host), before = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "offsetHeight")!
  let measured = 0
  // Every line is 30 px high; the margin that holds the last line counts too.
  Object.defineProperty(window.HTMLElement.prototype, "offsetHeight", { configurable: true, get(this: HTMLElement) { measured++; return [...this.querySelectorAll<HTMLElement>("[role=menuitem]")].reduce((sum, line) => sum + 30 + (parseFloat(line.style.marginTop) || 0), 0) } })
  t.after(async () => { await act(async () => root.unmount()); host.remove(); trigger.remove(); Object.defineProperty(window.HTMLElement.prototype, "offsetHeight", before) })
  const show = (lines: readonly string[]) => act(async () => { root.render(<DictationMenu trigger={trigger} label="Voice setup" close={() => {}}>{lines.map(line => <button key={line} type="button" role="menuitem" id={line}>{line}</button>)}</DictationMenu>) })
  const menu = () => document.querySelector<HTMLElement>('[role="menu"][aria-label="Voice setup"]')!, held = () => document.querySelector<HTMLElement>("#leave")!.style.marginTop
  const placing = () => { const from = measured; window.dispatchEvent(new window.Event("resize")); return measured - from }
  await show(["local", "service", "leave"])
  assert.equal(measured, placing(), "only the placing at the control measured, which a phone sheet does not do")
  await show(["service", "leave"])
  assert.equal(held(), "", "a line that goes without a press leaves no gap")
  await show(["local", "service", "leave"])
  await act(async () => { document.querySelector<HTMLElement>("#local")!.click() })
  await show(["leave"])
  assert.equal(menu().offsetHeight, 90); assert.equal(held(), "60px")
  await show(["service", "leave"])
  assert.equal(menu().offsetHeight, 90); assert.equal(held(), "30px")
})
