// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { pressSender, type PressInput } from "./held-press.js"
import { bindPageGestures } from "./page-gestures.js"

const at = (phase: PressInput["phase"], x = 10, y = 20, press = 1): PressInput => ({ kind: "press", phase, press, x, y })
const settled = () => new Promise(resolve => setImmediate(resolve))
const retired = Object.assign(Error("retired"), { retired: true })
function sender(answer: (input: PressInput) => Promise<unknown> = async () => {}) {
  const sent: string[] = [], whole: KernelBrowserInput[] = [], failed: unknown[] = [], view = { target: "video-a" as string | undefined, page: "page-a", elsewhere: 0 }
  const presses = pressSender<string>({ target: () => view.target, page: () => view.page, elsewhere: () => { view.elsewhere++ }, send: (target, input) => { sent.push(`${target} ${input.phase} ${input.x},${input.y}`); return answer(input) },
    refusedUnsent: error => error === retired, whole: input => { whole.push(input) }, failed: error => { failed.push(error) } })
  return { presses, sent, whole, failed, view }
}

test("a press goes to its video as it happens", async () => {
  const { presses, sent, whole } = sender()
  presses.input(at("down")); presses.input(at("move", 12, 22)); presses.input(at("up", 14, 24)); presses.input(at("up", 14, 24))
  await settled()
  assert.deepEqual(sent, ["video-a down 10,20", "video-a move 12,22", "video-a up 14,24"])
  assert.deepEqual(whole, [])
})

test("a refused down had no effect: the press goes out whole after its release, before or after the answer", async () => {
  for (const early of [true, false]) {
    const { presses, sent, whole } = sender(input => input.phase === "down" ? Promise.reject(retired) : Promise.resolve())
    presses.input(at("down"))
    if (!early) await settled()
    presses.input(at("up", 11, 20)); await settled()
    assert.deepEqual(whole, [{ kind: "click", x: 10, y: 20 }], String(early))
    assert.equal(sent.filter(line => line.includes("move")).length, 0)
  }
  const { presses, whole } = sender(input => input.phase === "down" ? Promise.reject(retired) : Promise.resolve())
  presses.input(at("down")); await settled(); presses.input(at("move", 60, 20)); presses.input(at("up", 10, 21)); await settled()
  assert.deepEqual(whole, [{ kind: "drag", x: 10, y: 20, to_x: 10, to_y: 21 }], "a way there and back is no click")
})

test("a given-up press never comes back as a click, and an uncertain down is never repeated", async () => {
  const refused = sender(input => input.phase === "down" ? Promise.reject(retired) : Promise.resolve())
  refused.presses.input(at("down")); refused.presses.input(at("cancel")); refused.presses.input(at("up")); await settled()
  assert.deepEqual(refused.whole, [])
  const lost = sender(input => input.phase === "down" ? Promise.reject(Error("timeout")) : Promise.resolve())
  lost.presses.input(at("down")); await settled(); lost.presses.input(at("up")); await settled()
  assert.deepEqual(lost.whole, []); assert.equal(lost.failed.length, 1)
})

test("a release that fails is told, one for a video that went away is not", async () => {
  for (const [error, told] of [[Error("busy"), 1], [retired, 0]] as const) {
    const { presses, whole, failed } = sender(input => input.phase === "up" ? Promise.reject(error) : Promise.resolve())
    presses.input(at("down")); await settled(); presses.input(at("up")); await settled()
    assert.deepEqual(whole, []); assert.equal(failed.length, told, error.message)
  }
})

test("no video takes the way down: the press goes out whole after its way up, but never on another page", () => {
  const { presses, sent, whole, view } = sender()
  view.target = undefined
  presses.input(at("down")); presses.input(at("up")); assert.deepEqual(whole, [{ kind: "click", x: 10, y: 20 }])
  view.target = "video-a"; presses.input(at("down", 10, 20, 2), false); presses.input(at("cancel", 10, 20, 2)); presses.input(at("up", 10, 20, 2)); assert.equal(whole.length, 1, "given up")
  presses.input(at("down", 10, 20, 3), false); view.page = "page-b"; presses.input(at("up", 10, 20, 3))
  assert.equal(whole.length, 1); assert.equal(view.elsewhere, 1); assert.deepEqual(sent, [])
})

test("a second down cancels the first press", async () => {
  const { presses, sent } = sender()
  presses.input(at("down")); presses.input(at("down", 30, 30, 2)); presses.input(at("up", 10, 20, 1)); presses.input(at("up", 30, 30, 2))
  await settled()
  assert.deepEqual(sent, ["video-a down 10,20", "video-a cancel 10,20", "video-a down 30,30", "video-a up 30,30"])
})

test("a finger that rests keeps telling the kernel so, and stops with the release", context => {
  context.mock.timers.enable({ apis: ["setInterval"] })
  const { presses, sent } = sender()
  presses.input(at("down")); context.mock.timers.tick(2500); presses.input(at("up")); context.mock.timers.tick(5000)
  assert.deepEqual(sent, ["video-a down 10,20", "video-a hold 10,20", "video-a hold 10,20", "video-a up 10,20"])
})

// A canvas with only what the gestures use: 400 x 300 on the screen for a page of 800 x 600.
function surface(holds: boolean, drags = true) {
  const listeners = new Map<string, Array<(event: unknown) => void>>(), windowListeners = new Map<string, () => void>(), sent: KernelBrowserInput[] = []
  const ownerDocument = { defaultView: { addEventListener: (type: string, run: () => void) => windowListeners.set(type, run), removeEventListener: (type: string) => windowListeners.delete(type) } }
  const canvas = { ownerDocument, getBoundingClientRect: () => ({ x: 0, y: 0, left: 0, top: 0, width: 400, height: 300, right: 400, bottom: 300 }), focus() {}, setPointerCapture() {}, releasePointerCapture() {},
    addEventListener: (type: string, run: (event: unknown) => void) => { listeners.set(type, [...listeners.get(type) ?? [], run]) }, removeEventListener() {} }
  const release = bindPageGestures(canvas as unknown as HTMLCanvasElement, input => { sent.push(input) }, () => ({ width: 800, height: 600 }), drags, undefined, holds)
  const fire = (type: string, clientX = 100, clientY = 50, more: object = {}) => { for (const run of listeners.get(type) ?? []) run({ type, isTrusted: true, button: 0, buttons: type === "pointerup" ? 0 : 1, pointerId: 7, pointerType: "mouse", clientX, clientY, preventDefault() {}, ...more }) }
  return { sent, fire, release, blur: () => windowListeners.get("blur")?.() }
}
const phases = (sent: readonly KernelBrowserInput[]) => sent.map(input => input.kind === "press" ? `${input.phase} ${input.x},${input.y}` : input.kind)

test("mouse and pen: down at the finger's down, up at its up, and the browser's own click is not a second one", () => {
  for (const pointerType of ["mouse", "pen"]) {
    const { sent, fire } = surface(true)
    fire("pointerdown", 100, 50, { pointerType })
    assert.deepEqual(phases(sent), ["down 200,100"])
    fire("pointermove", 120, 50, { pointerType }); fire("pointerup", 130, 60, { pointerType }); fire("click", 130, 60)
    assert.equal(phases(sent).at(-1), "up 260,120", pointerType)
    assert.equal(sent.filter(input => input.kind !== "press").length, 0)
  }
})

test("two quick presses are two presses, in order: the page makes its own double click", () => {
  const { sent, fire } = surface(true)
  for (let i = 0; i < 2; i++) { fire("pointerdown"); fire("pointerup"); fire("click") }
  assert.deepEqual(phases(sent), ["down 200,100", "up 200,100", "down 200,100", "up 200,100"])
  assert.deepEqual(sent.map(input => input.kind === "press" ? input.press : 0), [1, 1, 2, 2])
})

test("a finger that leaves the picture stays on its edge", () => {
  const { sent, fire } = surface(true)
  fire("pointerdown"); fire("pointerup", 5000, -90)
  assert.deepEqual(phases(sent), ["down 200,100", "up 798,0"])
})

test("everything that takes the pointer away lets go without a click: once", () => {
  for (const [name, away] of [["cancel", "pointercancel"], ["capture", "lostpointercapture"], ["blur", null], ["closed", undefined]] as const) {
    const view = surface(true)
    view.fire("pointerdown")
    if (away) view.fire(away); else if (away === null) view.blur(); else view.release()
    view.fire("pointerup"); view.fire("lostpointercapture")
    assert.deepEqual(phases(view.sent), ["down 200,100", "cancel 200,100"], name)
  }
})

test("touch, middle and right button and a Mac's control click stay as they were", () => {
  const { sent, fire } = surface(true)
  fire("pointerdown", 100, 50, { pointerType: "touch" }); fire("pointerup", 100, 50, { pointerType: "touch" })
  assert.equal(sent.length, 0, "a finger that comes down may be about to scroll")
  fire("click"); assert.deepEqual(sent.splice(0), [{ kind: "click", x: 200, y: 100 }])
  fire("pointerdown", 100, 50, { button: 1 }); fire("auxclick", 100, 50, { button: 1 })
  assert.deepEqual(sent.splice(0), [{ kind: "click", x: 200, y: 100, button: "middle" }])
  fire("pointerdown", 100, 50, { button: 2 }); fire("contextmenu", 100, 50, { button: 2 }); assert.equal(sent.length, 0)
  fire("pointerdown", 100, 50, { ctrlKey: true }); fire("pointerup", 100, 50, { ctrlKey: true })
  assert.equal(sent.filter(input => input.kind === "press").length, 0)
})

test("an older kernel gets the whole click and the whole drag", () => {
  const { sent, fire } = surface(false)
  fire("pointerdown"); fire("pointerup"); fire("click")
  assert.deepEqual(sent.splice(0), [{ kind: "click", x: 200, y: 100 }])
  fire("pointerdown"); fire("pointerup", 150, 50); fire("click", 150, 50)
  assert.deepEqual(sent, [{ kind: "drag", x: 200, y: 100, to_x: 300, to_y: 100 }])
})
