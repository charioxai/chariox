// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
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

/** A mounted bar with one picture painted, and hands on its frames, its connection and the replies to its input. */
async function mountBand(t: TestContext) {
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
  let failNextClick: Error | null = null

  const attachDisplay = (async () => ({
    viewport,
    next: () => new Promise<boolean>(resolve => { resolveNextFrame = resolve }),
    input: (input: KernelBrowserInput) => {
      delivered.push(input)
      if (input.kind === "click" && failNextClick) {
        const error = failNextClick
        failNextClick = null
        return Promise.reject(error)
      }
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

  const frame = () => act(async () => { resolveNextFrame!(true); for (let i = 0; i < 8; i += 1) await Promise.resolve() })
  assert.ok(resolveNextFrame, "display loop must wait for first frame")
  await frame()
  return {
    frame,
    lose: () => act(async () => { eventListener?.({ event: "display_transport_lost" }) }),
    click: () => act(async () => { fireTrusted(canvas, "click", { clientX: 520, clientY: 63 }) }),
    type: (text: string) => act(async () => { for (const data of text) fireTrusted(sink, "beforeinput", { inputType: "insertText", data }) }),
    wait: (ms: number) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) }),
    got: () => delivered.map(item => item.kind === "text" ? item.text : item.kind),
    deferClick: () => { deferNextClick = true },
    answerClick: () => act(async () => { assert.ok(resolveDeferredClick, "deferred click promise must be pending"); resolveDeferredClick(); for (let i = 0; i < 8; i += 1) await Promise.resolve() }),
    failClick: () => { failNextClick = new Error("transport closed") },
  }
}

test("MP-08/MP-10 Row 1549: ChromeBand keeps fresh input behind an in-flight drained click batch", async t => {
  const band = await mountBand(t)
  await band.lose()
  await band.click()
  await band.type("abc")
  assert.deepEqual(band.got(), [], "input while disconnected waits in the outbox")
  band.deferClick()
  await band.wait(260)
  await band.frame()
  assert.deepEqual(band.got(), ["click"], "only the queued click should be in flight")
  await band.type("d")
  assert.deepEqual(band.got(), ["click"], "fresh key 'd' must wait behind the draining batch")
  await band.answerClick()
  assert.deepEqual(band.got(), ["click", "a", "b", "c", "d"], "fresh input typed during an in-flight click drain must stay behind the entire drained batch")
})

test("MP-08/MP-10 Row 1549: a click taken while the keys of a dropped one are ignored needs no further frame of a bar that stands still", async t => {
  const band = await mountBand(t)
  await band.lose()
  await band.click()
  await band.type("q")
  await band.wait(2100)
  await band.frame()
  await band.type("q")
  assert.deepEqual(band.got(), [], "the old click is too old and its keys are gone with it")
  await band.click()
  await band.type("hello")
  await band.wait(300)
  assert.deepEqual(band.got(), ["click", ..."hello"])
  await band.type("!")
  assert.equal(band.got().at(-1), "!", "the bar goes on taking input")
})

test("MP-08/MP-10 Row 1549: keys behind a click that failed never reach the field that had the focus before", async t => {
  const band = await mountBand(t)
  await band.lose()
  await band.click()
  await band.type("ab")
  band.failClick()
  await band.wait(260)
  await band.frame()
  await band.type("c")
  await band.wait(300)
  assert.deepEqual(band.got(), ["click"])
  await band.click()
  await band.type("d")
  await band.wait(300)
  assert.deepEqual(band.got(), ["click", "click", "d"])
})

test("MP-08/MP-10 Row 1549: a display that outlives a lost connection takes input again without a frame", async t => {
  const band = await mountBand(t)
  await band.lose()
  await band.wait(2000)
  await band.click()
  await band.type("x")
  assert.deepEqual(band.got(), [])
  await band.wait(1300)
  assert.deepEqual(band.got(), ["click", "x"])
})
