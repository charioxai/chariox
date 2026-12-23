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

const nameOf = (input: KernelBrowserInput) => input.kind === "text" ? input.text : input.kind === "click" && input.button || input.kind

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
  const accepted: string[] = [] // what the Browser took, in its order, with the Tab it was sent to
  let answers: ("hold" | Error)[] = [] // for the next inputs, in order; anything else is accepted at once
  const held: { settle(error?: Error): void }[] = [], errors: string[] = []

  const attachDisplay = (async (_client: unknown, target: { tab_id: string }) => ({
    viewport,
    next: () => new Promise<boolean>(resolve => { resolveNextFrame = resolve }),
    input: (input: KernelBrowserInput) => {
      delivered.push(input)
      const take = () => { accepted.push(`${target.tab_id}:${nameOf(input)}`); return {} }
      const answer = answers.shift()
      if (answer === "hold") return new Promise((resolve, reject) => { held.push({ settle: error => error ? reject(error) : resolve(take()) }) })
      return answer ? Promise.reject(answer) : Promise.resolve(take())
    },
    close: async () => {},
  })) as unknown as Parameters<typeof ChromeBand>[0]["attachDisplay"]

  const show = (tabId: string) => act(async () => {
    root.render(
      <ChromeBand
        client={client}
        tabId={tabId}
        generation={1}
        deviceScaleFactor={1}
        windowGeneration={1}
        onViewport={() => {}}
        onUnavailable={() => {}}
        onInputError={message => { if (message) errors.push(message) }}
        attachDisplay={attachDisplay}
      />,
    )
  })
  await show("tab-1")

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
    middleClick: () => act(async () => { fireTrusted(canvas, "auxclick", { clientX: 300, clientY: 20, button: 1 }) }),
    rightClick: () => act(async () => { fireTrusted(canvas, "contextmenu", { clientX: 300, clientY: 20, button: 2 }) }),
    drag: () => act(async () => {
      fireTrusted(canvas, "pointerdown", { clientX: 300, clientY: 20, pointerId: 1 })
      fireTrusted(canvas, "pointerup", { clientX: 500, clientY: 20, pointerId: 1 })
    }),
    errors,
    type: (text: string) => act(async () => { for (const data of text) fireTrusted(host.querySelector("textarea")!, "beforeinput", { inputType: "insertText", data }) }),
    wait: (ms: number) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) }),
    got: () => delivered.map(nameOf),
    accepted,
    answer: (...next: ("hold" | Error)[]) => { answers = next },
    /** The oldest held input is accepted, or refused with `error`. */
    settle: (error?: Error) => act(async () => { assert.ok(held.length, "an input must be waiting for its answer"); held.shift()!.settle(error); for (let i = 0; i < 12; i += 1) await Promise.resolve() }),
    show,
  }
}

test("MP-08/MP-10 Row 1549: ChromeBand keeps fresh input behind an in-flight drained click batch", async t => {
  const band = await mountBand(t)
  await band.lose()
  await band.click()
  await band.type("abc")
  assert.deepEqual(band.got(), [], "input while disconnected waits in the outbox")
  band.answer("hold")
  await band.wait(260)
  await band.frame()
  assert.deepEqual(band.got(), ["click"], "only the queued click should be in flight")
  await band.type("d")
  assert.deepEqual(band.got(), ["click"], "fresh key 'd' must wait behind the draining batch")
  await band.settle()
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
  band.answer(new Error("transport closed"))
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

const refusal = () => new Error("user_domain_stale_epoch")

test("MP-08/MP-10 Row 1549: a refused click and the keys behind it reach the band that re-binds meanwhile, in order", async t => {
  const band = await mountBand(t)
  band.answer("hold", refusal())
  await band.click()
  await band.settle(refusal())
  await band.type("abc")
  await band.wait(400)
  assert.deepEqual(band.got(), ["click"], "not sent again to the band that just refused it")
  await band.show("tab-2")
  await band.frame()
  await band.wait(300)
  await band.frame()
  await band.wait(300)
  assert.deepEqual(band.accepted, ["tab-2:click", "tab-2:a", "tab-2:b", "tab-2:c"])
})

test("MP-08/MP-10 Row 1549: a click still unanswered when the band re-binds keeps its place before the keys typed after it", async t => {
  const band = await mountBand(t)
  band.answer("hold")
  await band.click()
  await band.show("tab-2")
  await band.frame()
  await band.type("abc")
  await band.wait(300)
  await band.frame()
  assert.deepEqual(band.accepted, [], "the new band waits for the answer")
  await band.settle(refusal())
  await band.wait(300)
  assert.deepEqual(band.accepted, ["tab-2:click", "tab-2:a", "tab-2:b", "tab-2:c"])
})

for (const [then, rebind] of [["the same band takes them later", false], ["the band re-binds", true]] as const)
  test(`MP-08/MP-10 Row 1549: refused letters keep their order when ${then}`, async t => {
    const band = await mountBand(t)
    band.answer("hold", "hold")
    await band.type("ab")
    await band.settle(refusal())
    await band.wait(300)
    await band.settle(refusal())
    assert.deepEqual(band.got(), ["a", "b"], "nothing is sent again while the refusal is fresh")
    if (rebind) await band.show("tab-2")
    await band.type("c")
    await band.frame()
    await band.wait(300)
    const tab = rebind ? "tab-2" : "tab-1"
    assert.deepEqual(band.accepted, [`${tab}:a`, `${tab}:b`, `${tab}:c`])
  })

test("MP-08/MP-10 Row 1549: keys typed after a click that was sent directly has failed are dropped too", async t => {
  const band = await mountBand(t)
  band.answer("hold")
  await band.click()
  await band.settle(new Error("transport closed"))
  await band.type("abc")
  await band.wait(300)
  assert.deepEqual(band.accepted, [])
  await band.click()
  await band.type("d")
  await band.wait(300)
  assert.deepEqual(band.accepted, ["tab-1:click", "tab-1:d"])
})

const gestures = async (band: Awaited<ReturnType<typeof mountBand>>) => { await band.middleClick(); await band.rightClick(); await band.drag() }

test("MP-08/MP-10 Row 1549: other gestures and keys go out at once while a click waits for its answer", async t => {
  const band = await mountBand(t)
  band.answer("hold")
  await band.click()
  await gestures(band)
  await band.type("a")
  assert.deepEqual(band.got(), ["click", "middle", "right", "drag", "a"])
  await band.settle()
  assert.deepEqual(band.errors, [])
})

test("MP-08/MP-10 Row 1549: other gestures made while a held click waits for its answer follow it, and nothing says they wait", async t => {
  const band = await mountBand(t)
  await band.lose()
  await band.click()
  await band.type("a")
  band.answer("hold")
  await band.frame()
  await gestures(band)
  await band.type("b")
  assert.deepEqual(band.got(), ["click"])
  await band.settle()
  await band.wait(50)
  assert.deepEqual(band.accepted, ["click", "a", "middle", "right", "drag", "b"].map(name => `tab-1:${name}`))
  assert.deepEqual(band.errors, [])
})

test("MP-08/MP-10 Row 1549: letters typed between refusals keep their place", async t => {
  const band = await mountBand(t)
  band.answer("hold", "hold")
  await band.type("ab")
  await band.settle(refusal())
  await band.type("c")
  await band.frame()
  await band.wait(300)
  await band.type("d")
  assert.deepEqual(band.got(), ["a", "b"], "the band still owes an answer")
  await band.settle(refusal())
  await band.frame()
  await band.wait(300)
  assert.deepEqual(band.accepted, ["a", "b", "c", "d"].map(name => `tab-1:${name}`))
})

test("MP-08/MP-10 Row 1549: a letter refused after the band re-bound is not lost", async t => {
  const band = await mountBand(t)
  band.answer("hold", "hold")
  await band.type("ab")
  await band.settle(refusal())
  await band.show("tab-2")
  await band.frame()
  await band.type("c")
  await band.settle(refusal())
  await band.wait(300)
  assert.deepEqual(band.accepted, ["a", "b", "c"].map(name => `tab-2:${name}`))
  assert.deepEqual(band.errors, [])
})
