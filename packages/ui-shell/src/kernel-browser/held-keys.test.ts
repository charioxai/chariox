// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { strokeAsWhole, strokeKeys, strokeSender, type KeyStroke } from "./held-keys.js"

const down = (press: number, key = "a", more = {}): Extract<KeyStroke, { phase: "down" }> => ({ kind: "keystroke", phase: "down", press, key, code: `Key${key.toUpperCase()}`, key_code: 65, modifiers: 0, ...more })
const up = (press: number): KeyStroke => ({ kind: "keystroke", phase: "up", press, modifiers: 0 })
const settled = () => new Promise(resolve => setImmediate(resolve))
const retired = Object.assign(Error("retired"), { retired: true })
function sender(answer: (input: KeyStroke) => Promise<unknown> = async () => {}) {
  const sent: string[] = [], refused: string[] = [], failed: unknown[] = [], view = { target: "video-a" as string | undefined }
  const strokes = strokeSender<string>({ target: () => view.target, page: target => `page of ${target}`, refusedUnsent: error => error === retired, failed: error => { failed.push(error) },
    send: (target, input) => { sent.push(`${target} ${input.phase}${input.phase === "down" && input.repeat ? " again" : ""} ${input.press}`); return answer(input) },
    refused: (target, input, page) => { refused.push(`${target} ${input.key} ${page}`) } })
  return { strokes, sent, refused, failed, view }
}

test("each key goes to its video as it goes down, repeats and goes up; two at once stay two", async () => {
  const { strokes, sent } = sender()
  strokes.input(down(1)); strokes.input(down(1, "a", { repeat: true })); strokes.input(down(2, "d")); strokes.input(up(1)); strokes.input(up(2)); strokes.input(up(2)); strokes.input(down(2, "d", { repeat: true }))
  await settled()
  assert.deepEqual(sent, ["video-a down 1", "video-a down again 1", "video-a down 2", "video-a up 1", "video-a up 2"])
})

test("a refused way down had no effect and is handed over once with its page; an uncertain one is never repeated", async () => {
  const refused = sender(input => input.phase === "down" ? Promise.reject(retired) : Promise.resolve())
  refused.strokes.input(down(1)); await settled(); refused.strokes.input(down(1, "a", { repeat: true })); refused.strokes.input(up(1)); await settled()
  assert.deepEqual(refused.refused, ["video-a a page of video-a"]); assert.deepEqual(refused.sent, ["video-a down 1"]); assert.deepEqual(refused.failed, [])
  const lost = sender(input => input.phase === "down" ? Promise.reject(Error("timeout")) : Promise.resolve())
  lost.strokes.input(down(1)); await settled()
  assert.deepEqual(lost.refused, []); assert.equal(lost.failed.length, 1)
})

test("keys that rest keep telling the kernel so; the last way up ends it", context => {
  context.mock.timers.enable({ apis: ["setInterval"] })
  const { strokes, sent } = sender()
  strokes.input(down(1)); strokes.input(down(2, "d")); context.mock.timers.tick(2500); strokes.input(up(2)); context.mock.timers.tick(1000); strokes.input(up(1)); context.mock.timers.tick(5000)
  assert.deepEqual(sent, ["video-a down 1", "video-a down 2", "video-a hold 2", "video-a hold 2", "video-a up 2", "video-a hold 1", "video-a up 1"])
})

test("another video takes over: a key that is down there types nothing on the new one", context => {
  context.mock.timers.enable({ apis: ["setInterval"] })
  const { strokes, sent, view } = sender()
  strokes.input(down(1)); view.target = "video-b"; strokes.input(down(1, "a", { repeat: true })); context.mock.timers.tick(3000); strokes.input(up(1))
  assert.deepEqual(sent, ["video-a down 1"])
  strokes.input(down(2)); view.target = undefined; context.mock.timers.tick(1000); strokes.input(up(2)); strokes.input(down(3))
  assert.deepEqual(sent, ["video-a down 1", "video-b down 2"])
})

test("cancel lets every key go, once", () => {
  const { strokes, sent } = sender()
  strokes.input(down(1)); strokes.input(down(2)); strokes.cancel(); strokes.cancel(); strokes.input(up(1))
  assert.deepEqual(sent, ["video-a down 1", "video-a down 2", "video-a cancel 1", "video-a cancel 2"])
})

test("a key that waits goes out whole: letters without the person's Shift, others as text, Shift alone not at all", () => {
  assert.deepEqual(["A", "/", "Space", "ñ"].map(key => strokeAsWhole(down(1, key, { modifiers: 8 }))), [{ kind: "key", key: "A" }, { kind: "key", key: "/" }, { kind: "key", key: "Space", modifiers: 8 }, { kind: "text", text: "ñ" }])
  assert.deepEqual([down(1, "Enter"), down(1, "Tab", { modifiers: 8 }), down(1, "c", { modifiers: 2 })].map(strokeAsWhole), [{ kind: "key", key: "Enter" }, { kind: "key", key: "Tab", modifiers: 8 }, { kind: "key", key: "c", modifiers: 2 }])
  for (const key of ["Shift", "Control", "Alt", "Meta"]) assert.equal(strokeAsWhole(down(1, key)), null)
})

test("macOS reports no way up of a letter under Command: with Command they all go up, Shift does not", () => {
  const sent: KeyStroke[] = [], keys = strokeKeys(input => sent.push(input))
  const event = (key: string, code: string, more = {}) => ({ key, code, keyCode: 65, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, repeat: false, ...more }) as KeyboardEvent
  keys.down(event("Meta", "MetaLeft", { metaKey: true }), "Meta"); keys.down(event("Shift", "ShiftLeft", { metaKey: true, shiftKey: true }), "Shift"); keys.down(event("z", "KeyZ", { metaKey: true, shiftKey: true }), "z"); keys.down(event("z", "KeyZ", { metaKey: true, shiftKey: true }), "z")
  keys.up(event("Meta", "MetaLeft", { shiftKey: true })); keys.up(event("Shift", "ShiftLeft"))
  assert.deepEqual(sent.map(input => `${input.phase} ${input.press}`), ["down 1", "down 2", "down 3", "cancel 3", "down 4", "up 1", "up 4", "up 2"])
  assert.equal(keys.down(event("a", ""), "a"), false, "a key without a code goes out whole")
})
