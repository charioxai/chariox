// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { LinkProbe } from "./link-probe.js"

const wait = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

test("the probe reports the link back at the first answer after it failed to answer", async () => {
  const answers = [false, false, true]
  let asked = 0, resumed = 0
  const probe = new LinkProbe({ intervalMs: 5, ask: () => ++asked && answers.shift() ? Promise.resolve({}) : Promise.reject(new Error("kernel request timed out")), resumed: () => { resumed++ } })
  probe.start()
  await wait(80)
  assert.equal(resumed, 1)
  assert.equal(asked, 3)
  assert.equal(probe.active, false, "it stops itself once the link is back")
})

test("answers that never failed are not a lost link", async () => {
  let resumed = 0
  const probe = new LinkProbe({ intervalMs: 5, ask: () => Promise.resolve({}), resumed: () => { resumed++ } })
  probe.start()
  await wait(40)
  assert.equal(resumed, 0)
  assert.equal(probe.active, true)
  probe.stop()
  const asked = probe.active
  await wait(20)
  assert.equal(asked, false)
})

test("a stopped probe asks nothing more and a restarted one forgets the old failure", async () => {
  let asked = 0, resumed = 0, ok = false
  const probe = new LinkProbe({ intervalMs: 5, ask: () => { asked++; return ok ? Promise.resolve({}) : Promise.reject(new Error("down")) }, resumed: () => { resumed++ } })
  probe.start()
  await wait(30)
  probe.stop()
  const after = asked
  await wait(30)
  assert.equal(asked, after)
  ok = true
  probe.start()
  await wait(30)
  assert.equal(resumed, 0, "an answer is only news after a failure of this watch")
  probe.stop()
})

test("the probe says whether the kernel answered the latest ask", async () => {
  let ok = false
  const probe = new LinkProbe({ intervalMs: 5, ask: () => ok ? Promise.resolve({}) : Promise.reject(new Error("down")), resumed: () => {} })
  assert.equal(probe.answering, false)
  probe.start()
  await wait(30)
  assert.equal(probe.answering, false, "nothing sent into a link that does not answer")
  ok = true
  await wait(30)
  assert.equal(probe.answering, true)
  probe.stop()
})

test("a link that is already back at the first probe ends a failure the caller observed", async () => {
  let resumed = 0
  const probe = new LinkProbe({ intervalMs: 5, ask: () => Promise.resolve({}), resumed: () => { resumed++ } })
  probe.start(true)
  await wait(40)
  assert.equal(resumed, 1)
  assert.equal(probe.active, false)
})

test("a failure observed while the probe already runs is recorded; only successful asks follow", async () => {
  let resumed = 0
  const probe = new LinkProbe({ intervalMs: 5, ask: () => Promise.resolve({}), resumed: () => { resumed++ } })
  probe.start()
  probe.start(true)
  await wait(40)
  assert.equal(resumed, 1, "the first answer after the observed failure ends it")
  assert.equal(probe.active, false)
})

test("an observed failure makes the earlier answer stale for replay gating", async () => {
  const probe = new LinkProbe({ intervalMs: 5, ask: () => Promise.resolve({}), resumed: () => {} })
  probe.start()
  await wait(20)
  assert.equal(probe.answering, true)
  probe.start(true)
  assert.equal(probe.answering, false, "typing waits for an answer newer than the failure")
  probe.stop()
})

test("Row 486: answered callback runs after answering becomes true, and noteAnswer records a live reply", async () => {
  const seen: boolean[] = []
  let resumed = 0
  const probe = new LinkProbe({ intervalMs: 5, ask: () => Promise.resolve({}), resumed: () => { resumed++ }, answered: () => { seen.push(probe.answering) } })
  probe.start()
  await wait(25)
  assert.ok(seen.length >= 1 && seen.every(Boolean), "answered runs with probe.answering already true")
  probe.stop()

  // noteAnswer marks the link answering immediately and clears an observed failure without waiting for the timer.
  const quiet = new LinkProbe({ intervalMs: 500, ask: () => assert.fail("timer must not need to fire"), resumed: () => { resumed++ } })
  quiet.start(true)
  assert.equal(quiet.answering, false)
  quiet.noteAnswer()
  assert.equal(quiet.answering, true)
  quiet.stop()
  assert.equal(resumed, 0)
})

test("Row 486: failed callback fires on probe failure while running and stays quiet after stop", async () => {
  let failures = 0
  let rejectAsk!: (error: Error) => void
  const probe = new LinkProbe({
    intervalMs: 5,
    ask: () => new Promise((_, reject) => { rejectAsk = reject }),
    resumed: () => {},
    failed: () => { failures++ },
  })
  probe.start()
  await wait(15)
  rejectAsk(new Error("blackholed"))
  await wait(15)
  assert.equal(failures, 1)
  // Stopping before an in-flight ask rejects must not invoke failed.
  probe.stop()
  rejectAsk(new Error("late failure"))
  await wait(15)
  assert.equal(failures, 1)
})

test("an in-flight ask from before stop()/start() cannot poison or duplicate the restarted watch", async () => {
  let failures = 0, resumed = 0, asks = 0
  let rejectFirst!: (error: Error) => void
  const probe = new LinkProbe({
    intervalMs: 10,
    ask: () => {
      asks += 1
      if (asks === 1) return new Promise((_, reject) => { rejectFirst = reject })
      return Promise.resolve({})
    },
    resumed: () => { resumed += 1 },
    failed: () => { failures += 1 },
  })

  probe.start()
  await wait(20)
  assert.equal(asks, 1)

  // Stop and immediately start a fresh watch while ask #1 is still in flight.
  probe.stop()
  probe.start()
  rejectFirst(new Error("stale_watch_timeout"))
  await wait(30)

  assert.equal(failures, 0, "stale ask rejection must not notify failed() of the restarted watch")
  assert.equal(resumed, 0, "stale ask rejection must not mark the restarted watch failed/resumed")
  assert.equal(probe.answering, true)
  probe.stop()
})

test("a stale in-flight ask resolving after stop() does not flip answering true", async () => {
  let resolveAsk!: (value: unknown) => void
  const probe = new LinkProbe({
    intervalMs: 5,
    ask: () => new Promise(resolve => { resolveAsk = resolve }),
    resumed: () => {},
  })
  probe.start()
  await wait(15)
  probe.stop()
  assert.equal(probe.answering, false)
  resolveAsk({})
  await wait(10)
  assert.equal(probe.answering, false, "stopped probe ignores stale ask completion")
})
