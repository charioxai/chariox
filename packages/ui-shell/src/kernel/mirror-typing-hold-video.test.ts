// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { MirrorTypingHold, type VideoAction } from "./mirror-typing-hold.js"
import { notePageSite } from "./mirror-input-page.js"

const make = (lost: number[] = [], more: Partial<ConstructorParameters<typeof MirrorTypingHold>[0]> = {}) => new MirrorTypingHold({ now: () => 0, maxAgeMs: 60_000, max: 256, retryMs: 60_000, ready: () => false, page: () => "d1", prepare: () => async () => ({}), lost: count => lost.push(count), ...more })
const text = (value: string) => ({ kind: "text" as const, text: value })
const soon = () => new Promise(resolve => setTimeout(resolve, 5))

test("row 1666 plain typing that waits is handed to the video once and in order", async () => {
  const lost: number[] = [], sent: [VideoAction, string | undefined][] = []
  let video = false
  const hold = make(lost, { video: () => video ? (action, page) => sent.push([action, page]) : undefined })
  hold.hold(text("a"), "d1"); hold.hold({ kind: "key", key: "Backspace" }, "d1"); hold.hold(text("b"), "d1"); await soon()
  assert.equal(hold.waiting, 3, "no video yet")
  video = true; hold.poke(); await soon()
  assert.deepEqual(sent, [[text("a"), "d1"], [{ kind: "key", key: "Backspace" }, "d1"], [text("b"), "d1"]])
  hold.poke(); await soon(); assert.equal(sent.length, 3); assert.equal(hold.waiting, 0); assert.deepEqual(lost, []); hold.close()
})

test("row 1666 typing for a place in the copy that is gone is reported, never typed elsewhere or kept for later", async () => {
  for (const [block, count] of [
    [(h: MirrorTypingHold) => h.hold({ kind: "click", node_id: "n", x: 1, y: 1 }, "d1"), 1],
    [(h: MirrorTypingHold) => h.hold(text("p"), "d1", () => null), 2],
  ] as const) {
    const lost: number[] = [], sent: VideoAction[] = []
    let video = false
    const hold = make(lost, { video: () => video ? action => sent.push(action) : undefined })
    hold.hold(text("first"), "d1"); block(hold); hold.hold(text("a"), "d1")
    video = true; hold.poke(); await soon()
    assert.deepEqual(sent, [text("first")]); assert.equal(hold.waiting, 0); assert.deepEqual(lost, [count]); hold.close()
  }
})

test("row 1666 a key the link gives back while the video shows keeps its place until its own receipt settles it", async () => {
  const lost: number[] = [], sent: VideoAction[] = []
  let fail!: (error: Error) => void, asked = 0
  const hold = make(lost, { video: () => action => sent.push(action) })
  const first = Object.assign(() => ++asked === 1 ? new Promise((_, reject) => { fail = reject }) : Promise.resolve({}), { written: () => true })
  const answer = hold.send(text("a"), first, "held", "d1")
  hold.hold(text("b"), "d1"); await soon(); assert.deepEqual(sent, [], "b must not overtake a")
  fail(Error("kernel request timed out")); assert.equal(await answer, "held")
  hold.poke(); await soon()
  assert.equal(asked, 2, "the same request asks again"); assert.deepEqual(sent, [text("b")], "a was taken by the copy: it is not typed twice")
  assert.equal(hold.waiting, 0); assert.deepEqual(lost, []); hold.close()
})

test("row 1666 typing that waited too long, or beyond the limit, is reported", async () => {
  const lost: number[] = []
  let now = 0
  const hold = make(lost, { now: () => now, max: 2, retryMs: 1 })
  hold.hold(text("a"), "d1"); hold.hold(text("b"), "d1"); hold.hold(text("c"), "d1"); assert.deepEqual(lost, [1])
  now = 60_001; hold.poke(); await new Promise(resolve => setTimeout(resolve, 5))
  assert.equal(hold.waiting, 0); assert.deepEqual(lost, [1, 2]); hold.close()
})

test("rows 1666, 1667 typing that waits for a copy of another site is reported, not typed there", async () => {
  notePageSite("shop", "https://shop.example/a"); notePageSite("bank", "https://bank.example/")
  const lost: number[] = [], copy = make(lost, { ready: () => true, page: () => "bank", prepare: () => assert.fail("nothing goes to the other site") })
  copy.hold(text("a"), "shop"); copy.poke(); await soon()
  assert.equal(copy.waiting, 0); assert.deepEqual(lost, [1]); copy.close()
})
