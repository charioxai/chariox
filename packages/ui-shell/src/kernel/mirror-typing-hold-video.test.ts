// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { MirrorTypingHold } from "./mirror-typing-hold.js"

const make = () => new MirrorTypingHold({ now: () => 0, maxAgeMs: 60_000, max: 256, retryMs: 60_000, ready: () => false, prepare: () => async () => ({}) })

test("row 1448 plain typing that waits is handed to the video once and in order", () => {
  const hold = make()
  assert.deepEqual(hold.takePlain(), [])
  hold.hold({ kind: "text", text: "a" }); hold.hold({ kind: "key", key: "Backspace" }); hold.hold({ kind: "text", text: "b" })
  assert.deepEqual(hold.takePlain(), [{ kind: "text", text: "a" }, { kind: "key", key: "Backspace" }, { kind: "text", text: "b" }])
  assert.equal(hold.waiting, 0); assert.deepEqual(hold.takePlain(), []); hold.close()
})

test("row 1448 typing that belongs to a place, was sent before, or follows an open click stays in the queue", async () => {
  for (const block of [
    (h: MirrorTypingHold) => h.hold({ kind: "click", node_id: "n", x: 1, y: 1 }),
    (h: MirrorTypingHold) => h.hold({ kind: "text", text: "p" }, () => null),
    (h: MirrorTypingHold) => h.hold({ kind: "key", key: "Ctrl+Z" }),
    (h: MirrorTypingHold) => h.awaiting(new Promise(() => {})),
  ]) {
    const hold = make(); block(hold); hold.hold({ kind: "text", text: "a" }); const waiting = hold.waiting
    assert.equal(hold.takePlain(), null); assert.equal(hold.waiting, waiting); hold.close()
  }
})
