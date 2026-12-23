// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"

import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { ChromeBand } from "./ChromeBand.js"

class StubResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}

test("MP-08/MP-10 Row 1549: ChromeBand keeps fresh input behind an in-flight drained click batch", async t => {
  const dom = new JSDOM("<!doctype html><body></body>")
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    Element: dom.window.Element,
    HTMLElement: dom.window.HTMLElement,
    ResizeObserver: globalThis.ResizeObserver ?? StubResizeObserver,
  })
  const { createRoot } = await import("react-dom/client")

  const captured = new Map<EventTarget, Map<string, Set<EventListener>>>()
  const origAdd = window.EventTarget.prototype.addEventListener
  const origRemove = window.EventTarget.prototype.removeEventListener
  window.EventTarget.prototype.addEventListener = function (type: string, listener: EventListenerOrEventListenerObject | null, options?: boolean | AddEventListenerOptions) {
    if (typeof listener === "function") {
      let byType = captured.get(this)
      if (!byType) { byType = new Map(); captured.set(this, byType) }
      let set = byType.get(type)
      if (!set) { set = new Set(); byType.set(type, set) }
      set.add(listener)
    }
    return origAdd.call(this, type, listener, options)
  }
  window.EventTarget.prototype.removeEventListener = function (type: string, listener: EventListenerOrEventListenerObject | null, options?: boolean | EventListenerOptions) {
    if (typeof listener === "function") captured.get(this)?.get(type)?.delete(listener)
    return origRemove.call(this, type, listener, options)
  }

  const fireTrusted = (target: EventTarget, type: string, init: Record<string, unknown>) => {
    const event = {
      type,
      target,
      currentTarget: target,
      isTrusted: true,
      altKey: false,
      ctrlKey: false,
      metaKey: false,
      shiftKey: false,
      isComposing: false,
      keyCode: 0,
      button: 0,
      buttons: 0,
      getModifierState: () => false,
      preventDefault() {},
      stopPropagation() {},
      ...init,
    } as unknown as Event
    for (const listener of captured.get(target)?.get(type) ?? []) listener.call(target, event)
  }

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.EventTarget.prototype.addEventListener = origAdd
    window.EventTarget.prototype.removeEventListener = origRemove
  })

  const viewport = { width: 1280, height: 87 }
  let eventListener: ((event: { event: string }) => void) | null = null
  const client = {
    localDaemonProtocolVersion: 1051,
    onKernelEvent(listener: (event: { event: string }) => void) {
      eventListener = listener
      return () => { if (eventListener === listener) eventListener = null }
    },
  } as unknown as UserAppKernelClient

  const delivered: KernelBrowserInput[] = []
  let resolveNextFrame: ((painted: boolean) => void) | null = null
  let resolveDeferredClick: (() => void) | null = null
  let deferNextClick = false

  const attachDisplay = (async () => ({
    viewport,
    next: () => new Promise<boolean>(resolve => { resolveNextFrame = resolve }),
    input: (input: KernelBrowserInput) => {
      delivered.push(input)
      if (input.kind === "click" && deferNextClick) {
        deferNextClick = false
        return new Promise<Record<string, never>>(resolve => {
          resolveDeferredClick = () => resolve({})
        })
      }
      return Promise.resolve({})
    },
    close: async () => {},
  })) as unknown as Parameters<typeof ChromeBand>[0]["attachDisplay"]

  await act(async () => {
    root.render(
      <ChromeBand
        client={client}
        tabId="tab-1"
        generation={1}
        deviceScaleFactor={1}
        windowGeneration={1}
        onViewport={() => {}}
        onUnavailable={() => {}}
        onInputError={() => {}}
        attachDisplay={attachDisplay}
      />,
    )
  })

  const canvas = host.querySelector("canvas")!
  const sink = host.querySelector("textarea")!
  assert.ok(canvas, "ChromeBand must render its canvas")
  assert.ok(sink, "ChromeBand must attach its text input sink")
  canvas.getBoundingClientRect = () => ({
    left: 0, top: 0, right: 1280, bottom: 87, width: 1280, height: 87, x: 0, y: 0, toJSON() { return {} },
  })
  sink.focus()

  // Paint initial frame so lastViewport is known, then drop transport so subsequent input queues in outbox.
  assert.ok(resolveNextFrame, "display loop must wait for first frame")
  await act(async () => { resolveNextFrame!(true); await Promise.resolve() })
  await act(async () => { eventListener?.({ event: "display_transport_lost" }) })

  // Queue an omnibox click followed by text "abc" while disconnected.
  await act(async () => {
    fireTrusted(canvas, "click", { clientX: 520, clientY: 63 })
    for (const ch of ["a", "b", "c"]) {
      fireTrusted(sink, "beforeinput", { inputType: "insertText", data: ch })
    }
  })
  assert.equal(delivered.length, 0, "input while disconnected waits in the outbox")

  // Reconnect: next frame triggers batch drain with the click reply held pending.
  deferNextClick = true
  await new Promise(resolve => setTimeout(resolve, 260))
  await act(async () => { resolveNextFrame!(true); await Promise.resolve() })
  assert.equal(delivered.length, 1, "only the queued click should be in flight")
  assert.equal(delivered[0]?.kind, "click")
  assert.ok(resolveDeferredClick, "deferred click promise must be pending")

  // Type "d" while the replayed click reply is still pending: it must NOT overtake "a", "b", "c".
  await act(async () => {
    fireTrusted(sink, "beforeinput", { inputType: "insertText", data: "d" })
  })
  assert.equal(delivered.length, 1, "fresh key 'd' must wait behind the draining batch")

  // Release the deferred click and flush microtasks.
  await act(async () => {
    resolveDeferredClick!()
    for (let i = 0; i < 8; i += 1) await Promise.resolve()
  })

  assert.deepEqual(
    delivered.map(item => (item.kind === "text" ? item.text : item.kind)),
    ["click", "a", "b", "c", "d"],
    "fresh input typed during an in-flight click drain must stay behind the entire drained batch",
  )
})
