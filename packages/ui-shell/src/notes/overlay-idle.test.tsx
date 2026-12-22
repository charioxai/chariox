// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mountNotesOverlay } from "./overlay.js"
import { registerNoteSurface } from "./registry.js"
import { JSDOM } from "jsdom"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("notes overlay draws zero rAF frames and zero idle polls when no note surface or selection is active", async t => {
  const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://app.test/terminal", pretendToBeVisual: true })
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    Element: globalThis.Element,
    HTMLElement: globalThis.HTMLElement,
    HTMLDialogElement: globalThis.HTMLDialogElement,
    HTMLInputElement: globalThis.HTMLInputElement,
    HTMLTextAreaElement: globalThis.HTMLTextAreaElement,
    MutationObserver: globalThis.MutationObserver,
    getComputedStyle: globalThis.getComputedStyle,
    innerWidth: (globalThis as { innerWidth?: number }).innerWidth,
    innerHeight: (globalThis as { innerHeight?: number }).innerHeight,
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

test("notes overlay keeps a single 1 Hz poll chain when refresh notifies subscribers on error and clears on hidden", async t => {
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
    getComputedStyle: globalThis.getComputedStyle,
    innerWidth: (globalThis as { innerWidth?: number }).innerWidth,
    innerHeight: (globalThis as { innerHeight?: number }).innerHeight,
    requestAnimationFrame: globalThis.requestAnimationFrame,
    cancelAnimationFrame: globalThis.cancelAnimationFrame,
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
  }

  let nextTimerId = 1
  const pendingTimers = new Map<number, { fn: () => void; ms: number }>()
  const fakeSetTimeout = ((fn: () => void, ms = 0) => {
    const id = nextTimerId++
    pendingTimers.set(id, { fn, ms })
    return id as unknown as ReturnType<typeof setTimeout>
  }) as typeof setTimeout
  const fakeClearTimeout = ((id: ReturnType<typeof setTimeout>) => {
    pendingTimers.delete(id as unknown as number)
  }) as typeof clearTimeout

  const win = dom.window as unknown as Window & typeof globalThis
  win.requestAnimationFrame = () => 1
  win.cancelAnimationFrame = () => {}
  Object.assign(globalThis, {
    window: win,
    document: win.document,
    Element: win.Element,
    HTMLElement: win.HTMLElement,
    HTMLDialogElement: win.HTMLDialogElement ?? win.HTMLElement,
    HTMLInputElement: win.HTMLInputElement,
    HTMLTextAreaElement: win.HTMLTextAreaElement,
    MutationObserver: win.MutationObserver,
    getComputedStyle: win.getComputedStyle,
    innerWidth: 432,
    innerHeight: 912,
    requestAnimationFrame: win.requestAnimationFrame,
    cancelAnimationFrame: win.cancelAnimationFrame,
    setTimeout: fakeSetTimeout,
    clearTimeout: fakeClearTimeout,
  })
  win.HTMLElement.prototype.showPopover = function () { this.setAttribute("data-popover-open", "1") }
  win.HTMLElement.prototype.hidePopover = function () { this.removeAttribute("data-popover-open") }

  const surfaceEl = win.document.createElement("div")
  surfaceEl.getBoundingClientRect = () => ({ left: 0, top: 0, right: 400, bottom: 400, width: 400, height: 400, x: 0, y: 0, toJSON() {} })
  win.document.body.append(surfaceEl)
  win.document.elementFromPoint = () => surfaceEl
  let hidden = false
  Object.defineProperty(win.document, "hidden", { configurable: true, get: () => hidden })

  let requestCount = 0
  const failingClient = {
    localDaemonProtocolVersion: 1041,
    send: async () => {
      requestCount++
      throw new Error(`network failure ${requestCount}`)
    },
  }
  const unregister = registerNoteSurface(surfaceEl, () => ({
    client: failingClient as never,
    window: { kind: "panel", window_id: "w1" },
    page: { width: 400, height: 400 },
    rendered: { x: 0, y: 0, width: 400, height: 400 },
  }))

  let dispose: (() => void) | undefined
  await act(async () => {
    dispose = mountNotesOverlay({
      client: () => failingClient as never,
      binding: () => "test",
      attach: async () => {},
    })
  })
  t.after(async () => {
    await act(async () => { dispose?.() })
    unregister()
    surfaceEl.remove()
    Object.assign(globalThis, prev)
    dom.window.close()
  })

  // Flush microtasks for initial poll started on mount when a surface is already registered.
  await act(async () => { await Promise.resolve(); await Promise.resolve() })
  assert.equal(requestCount, 1)
  const pollTimers = () => [...pendingTimers.entries()].filter(([, entry]) => entry.ms === 1000)
  assert.equal(pollTimers().length, 1, "expected exactly 1 successor poll timer after initial notifying error")

  // Drive three consecutive 1 Hz poll intervals where every refresh rejects and notifies subscribers.
  for (let round = 2; round <= 4; round++) {
    const timers = pollTimers()
    assert.equal(timers.length, 1, `expected exactly 1 pending 1 Hz timer before round ${round}, got ${timers.length}`)
    const [[id, entry]] = timers
    pendingTimers.delete(id)
    await act(async () => {
      entry.fn()
      await Promise.resolve()
      await Promise.resolve()
    })
    assert.equal(requestCount, round)
    assert.equal(pollTimers().length, 1, `expected exactly 1 successor timer after round ${round}, got ${pollTimers().length}`)
  }

  // Hiding the document must cancel the single active poll timer cleanly, leaving zero untracked timers.
  hidden = true
  await act(async () => { win.document.dispatchEvent(new win.Event("visibilitychange")) })
  assert.equal(pollTimers().length, 0, "expected visibilitychange hidden to cancel all pending poll timers")
})
