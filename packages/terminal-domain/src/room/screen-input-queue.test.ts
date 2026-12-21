// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { RoomScreenInputQueue } from "./screen-input-queue.js"

test("a queued keystroke does not reach a screen selected after a navigation or restart", async () => {
  const queue = new RoomScreenInputQueue()
  let identity = "first-screen"
  let finish: () => void = () => {}
  const gate = new Promise<void>((resolve) => { finish = resolve })
  const applied: string[] = []
  const first = queue.enqueue(identity, () => identity, async () => { applied.push("click"); await gate })
  const stale = queue.enqueue(identity, () => identity, async () => { applied.push("old text") })
  await Promise.resolve()
  identity = "replacement-screen"
  finish()
  await Promise.all([first, stale])
  await queue.enqueue(identity, () => identity, async () => { applied.push("new text") })
  assert.deepEqual(applied, ["click", "new text"])
})

test("a failed screen request does not prevent later input from finishing", async () => {
  const queue = new RoomScreenInputQueue()
  await assert.rejects(queue.enqueue("screen", () => "screen", async () => { throw new Error("Disconnected") }))
  let applied = false
  await queue.enqueue("screen", () => "screen", async () => { applied = true })
  assert.equal(applied, true)
})
