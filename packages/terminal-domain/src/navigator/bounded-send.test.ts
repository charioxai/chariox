// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelLink } from "../platform/kernel-link.js"
import { answerWaitMs, boundedSend } from "./bounded-send.js"

test("a machine that never answers fails the read after its limit, and an answer in time counts", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const schedule = (run: () => void, delayMs: number) => {
    const timer = setTimeout(run, delayMs)
    return () => clearTimeout(timer)
  }
  const limits: unknown[] = []
  const answering = (answer: Promise<unknown>) =>
    boundedSend({ send: ((_, options) => { limits.push(options?.timeoutMs); return answer }) as KernelLink["send"] }, schedule)
  const silent = answering(new Promise<never>(() => {}))({ Ping: {} })
  const state = () => Promise.race([silent.then(() => "answered", () => "failed"), new Promise(resolve => setImmediate(() => resolve("waiting")))])
  t.mock.timers.tick(answerWaitMs - 1)
  assert.equal(await state(), "waiting")
  t.mock.timers.tick(1)
  assert.equal(await state(), "failed")
  assert.equal(await answering(Promise.resolve("stopped"))({ Ping: {} }), "stopped")
  assert.deepEqual(limits, [answerWaitMs, answerWaitMs], "the connection gives the request up as well")
})
