// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { MirrorTypingHold } from "./mirror-typing-hold.js"

const make = (lost: number[] = [], more: Partial<ConstructorParameters<typeof MirrorTypingHold>[0]> = {}) => new MirrorTypingHold({ now: () => 0, maxAgeMs: 60_000, max: 256, retryMs: 60_000, ready: () => false, prepare: () => async () => ({}), lost: count => lost.push(count), ...more })
const text = (value: string) => ({ kind: "text" as const, text: value })

test("row 1666 plain typing that waits is handed to the video once and in order", () => {
  const lost: number[] = [], hold = make(lost)
  assert.deepEqual(hold.toVideo(), []); hold.keep()
  hold.hold(text("a")); hold.hold({ kind: "key", key: "Backspace" }); hold.hold(text("b"))
  assert.deepEqual(hold.toVideo(), [text("a"), { kind: "key", key: "Backspace" }, text("b")])
  assert.equal(hold.waiting, 0); assert.deepEqual(hold.toVideo(), []); assert.deepEqual(lost, []); hold.close()
})

test("row 1666 typing that cannot go to the video is reported, never kept for later", () => {
  for (const [block, count] of [
    [(h: MirrorTypingHold) => h.hold({ kind: "click", node_id: "n", x: 1, y: 1 }), 1],
    [(h: MirrorTypingHold) => h.hold(text("p"), () => null), 2],
    [(h: MirrorTypingHold) => h.hold({ kind: "key", key: "Ctrl+Z" }), 2],
  ] as const) {
    const lost: number[] = [], hold = make(lost)
    hold.hold(text("first")); block(hold); hold.hold(text("a"))
    assert.deepEqual(hold.toVideo(), [text("first")])
    assert.equal(hold.waiting, 0); assert.deepEqual(lost, [count]); hold.close()
  }
})

test("row 1666 a key the link gives back while the video shows is reported at once; with the copy live it waits again", async () => {
  const lost: number[] = [], hold = make(lost)
  let fail!: (error: Error) => void
  const sent = hold.send(text("a"), () => new Promise((_, reject) => { fail = reject }), "held")
  assert.equal(hold.open, true, "its answer is still open"); hold.hold(text("b"))
  assert.deepEqual(hold.toVideo(), [], "b must not overtake a"); assert.deepEqual(lost, [1])
  fail(Error("kernel request timed out")); assert.equal(await sent, "held")
  assert.equal(hold.open, false); assert.equal(hold.waiting, 0); assert.deepEqual(lost, [1, 1])
  hold.keep(); hold.hold(text("c")); assert.equal(hold.waiting, 1); assert.deepEqual(lost, [1, 1]); hold.close()
})

test("row 1666 typing that waited too long, or beyond the limit, is reported", async () => {
  const lost: number[] = []
  let now = 0
  const hold = make(lost, { now: () => now, max: 2, retryMs: 1 })
  hold.hold(text("a")); hold.hold(text("b")); hold.hold(text("c")); assert.deepEqual(lost, [1])
  now = 60_001; hold.poke(); await new Promise(resolve => setTimeout(resolve, 5))
  assert.equal(hold.waiting, 0); assert.deepEqual(lost, [1, 2]); hold.close()
})
