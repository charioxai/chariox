// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { answerWithin } from "./visible-poll.js"

test("a machine that never answers fails the read after its limit, and an answer in time counts", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const silent = answerWithin(15_000, new Promise<never>(() => {}))
  const state = () => Promise.race([silent.then(() => "answered", () => "failed"), new Promise(resolve => setImmediate(() => resolve("waiting")))])
  t.mock.timers.tick(14_999)
  assert.equal(await state(), "waiting")
  t.mock.timers.tick(1)
  assert.equal(await state(), "failed")
  assert.equal(await answerWithin(15_000, Promise.resolve("stopped")), "stopped")
})
