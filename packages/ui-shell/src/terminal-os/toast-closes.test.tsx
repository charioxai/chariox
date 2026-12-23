// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A message closes by itself once a person had the time to read it.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { useDownloadQueue } from "./download-announcement.js"
import { Toast } from "./toast.js"

const words = "This Room could not be opened."

/** A page whose clock the test moves; `cover` is what lies over the message, `hidden` a page nobody looks at. */
async function page(t: TestContext, what: React.ReactNode) {
  t.mock.timers.enable({ apis: ["setInterval", "setTimeout"] })
  const screen: { cover: Element | null; hidden: boolean } = { cover: null, hidden: false }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  host.className = "shell"
  const toast = () => host.querySelector<HTMLElement>(".toast")
  Object.defineProperty(document, "elementFromPoint", { configurable: true, value: () => screen.cover ?? toast()?.firstElementChild ?? null })
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => screen.hidden ? "hidden" : "visible" })
  t.after(async () => { await act(async () => root.unmount()); host.remove(); Reflect.deleteProperty(document, "elementFromPoint"); Reflect.deleteProperty(document, "visibilityState") })
  await act(async () => root.render(what))
  return { screen, toast, pass: (ms: number) => act(async () => { t.mock.timers.tick(ms) }) }
}

test("a message closes by itself after its reading time", async t => {
  let closed = 0
  const at = await page(t, <Toast message={words} onDismiss={() => { closed++ }} />)
  await at.pass(7000); assert.ok(at.toast())
  await at.pass(1000); assert.equal(at.toast(), null); assert.equal(closed, 1)
})

test("a message behind a panel or on a hidden page waits until it can be seen", async t => {
  const at = await page(t, <Toast message={words} />)
  at.screen.cover = document.createElement("dialog")
  await at.pass(60_000); assert.ok(at.toast(), "behind Quick settings nobody has read it")
  at.screen.cover = null; at.screen.hidden = true
  await at.pass(60_000); assert.ok(at.toast(), "nor on a hidden page")
  at.screen.hidden = false
  await at.pass(7000); assert.ok(at.toast(), "its whole reading time is left")
  await at.pass(1000); assert.equal(at.toast(), null)
})

test("the keyboard on a download's message holds it open, and the next one comes when it closes", async t => {
  const Downloads = () => {
    const { current, dismiss, api } = useDownloadQueue()
    return <><button type="button" id="two" onClick={() => { for (const name of ["one.pdf", "two.pdf"]) api.announce({ key: name, name, reveal: () => {} }) }} />
      <Toast key={current?.key} message={current?.name ?? null} download={current} onDismiss={() => { if (current) dismiss(current.key) }} /></>
  }
  const at = await page(t, <Downloads />)
  await act(async () => { document.querySelector<HTMLElement>("#two")!.click() })
  assert.match(at.toast()!.textContent!, /one\.pdf/)
  await act(async () => { at.toast()!.querySelector("button")!.focus() })
  await at.pass(60_000); assert.match(at.toast()!.textContent!, /one\.pdf/)
  await act(async () => { (document.activeElement as HTMLElement).blur() })
  await at.pass(7000); assert.match(at.toast()!.textContent!, /two\.pdf/)
  await at.pass(7000); assert.equal(at.toast(), null)
})
