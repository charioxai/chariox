// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mountNotesOverlay } from "./overlay.js"
import { registerNoteSurface } from "./registry.js"
import { JSDOM } from "jsdom"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("notes overlay draws zero rAF frames and zero idle polls when no note surface or selection is active", async t => {
  const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://app.test/terminal" })
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    Element: globalThis.Element,
    HTMLElement: globalThis.HTMLElement,
    HTMLDialogElement: globalThis.HTMLDialogElement,
    HTMLInputElement: globalThis.HTMLInputElement,
    HTMLTextAreaElement: globalThis.HTMLTextAreaElement,
    MutationObserver: globalThis.MutationObserver,
    requestAnimationFrame: globalThis.requestAnimationFrame,
    cancelAnimationFrame: globalThis.cancelAnimationFrame,
  }

  let rafCount = 0
  const fakeRaf = (_cb: FrameRequestCallback) => ++rafCount
  const fakeCancel = () => {}
  const win = dom.window as unknown as Window & typeof globalThis
  win.requestAnimationFrame = fakeRaf
  win.cancelAnimationFrame = fakeCancel
  Object.assign(globalThis, {
    window: win,
    document: win.document,
    Element: win.Element,
    HTMLElement: win.HTMLElement,
    HTMLDialogElement: win.HTMLDialogElement ?? win.HTMLElement,
    HTMLInputElement: win.HTMLInputElement,
    HTMLTextAreaElement: win.HTMLTextAreaElement,
    MutationObserver: win.MutationObserver,
    requestAnimationFrame: fakeRaf,
    cancelAnimationFrame: fakeCancel,
  })
  win.HTMLElement.prototype.showPopover = function () { this.setAttribute("data-popover-open", "1") }
  win.HTMLElement.prototype.hidePopover = function () { this.removeAttribute("data-popover-open") }

  let clientCalls = 0
  let dispose: (() => void) | undefined
  await act(async () => {
    dispose = mountNotesOverlay({
      client: () => { clientCalls++; return null },
      binding: () => "test",
      attach: async () => {},
    })
  })
  t.after(async () => {
    await act(async () => { dispose?.() })
    Object.assign(globalThis, prev)
    dom.window.close()
  })

  // Mounting with no active note surface or selection must not start a continuous rAF loop.
  assert.equal(rafCount, 0)
  const beforeInputCalls = clientCalls

  // Ordinary pointer, keyboard, scroll, and wheel inputs must not schedule per-frame tracking.
  for (const type of ["pointerdown", "pointermove", "keydown", "scroll", "wheel"]) {
    win.dispatchEvent(new win.Event(type, { bubbles: true }))
  }
  assert.equal(rafCount, 0)
  assert.equal(clientCalls, beforeInputCalls)

  // Registering a live note surface immediately wakes the overlay to track it.
  const surfaceEl = win.document.createElement("div")
  win.document.body.append(surfaceEl)
  const unregister = registerNoteSurface(surfaceEl, () => null)
  t.after(() => { unregister(); surfaceEl.remove() })
  assert.ok(rafCount >= 1, "expected rAF tracking to wake once a note surface registers")
})
