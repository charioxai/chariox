// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "@chariox/terminal-domain"
import type { PersonDocPreview } from "@chariox/kernel-client/person-doc"
import { personDocPreviews } from "./person-doc-preview.js"

const kernelA = "kernel-a" as KernelId

function makePreview(seconds: number, bg: string, endsAtMs: number): PersonDocPreview {
  return {
    by: "agent-1",
    seconds,
    ends_at_ms: endsAtMs,
    tokens: { "--bg": bg },
  } as unknown as PersonDocPreview
}

test("personDocPreviews ignores non-positive or non-finite preview durations and ends prior preview", () => {
  let changes = 0
  const scheduled: Array<{ run: () => void; delayMs: number }> = []
  const previews = personDocPreviews({
    changed: () => { changes += 1 },
    schedule: (run, delayMs) => {
      scheduled.push({ run, delayMs })
      return () => {}
    },
  })

  previews.heard(kernelA, makePreview(0, "#111", 1000))
  previews.heard(kernelA, makePreview(-5, "#111", 1000))
  previews.heard(kernelA, makePreview(Number.NaN, "#111", 1000))
  previews.heard(kernelA, makePreview(Number.POSITIVE_INFINITY, "#111", 1000))
  assert.equal(scheduled.length, 0)
  assert.equal(previews.current(), null)
  assert.equal(changes, 0)

  previews.heard(kernelA, makePreview(10, "#222", 2000))
  assert.deepEqual(previews.current(), { "--bg": "#222" })
  assert.equal(scheduled.length, 1)
  assert.equal(changes, 1)

  // Expired/zero replacement clears the active preview without scheduling a 0 ms timer
  previews.heard(kernelA, makePreview(0, "#333", 2500))
  assert.equal(previews.current(), null)
  assert.equal(scheduled.length, 1)
  assert.equal(changes, 2)
})

test("personDocPreviews stale expiry callback cannot evict a newer replacement preview", () => {
  let changes = 0
  const timers: Array<() => void> = []
  const previews = personDocPreviews({
    changed: () => { changes += 1 },
    schedule: (run) => {
      timers.push(run)
      return () => {}
    },
  })

  previews.heard(kernelA, makePreview(10, "#111", 1000))
  previews.heard(kernelA, makePreview(20, "#222", 2000))
  assert.deepEqual(previews.current(), { "--bg": "#222" })
  const changesBefore = changes

  // Late firing of first timer must not remove the second preview
  timers[0]!()
  assert.deepEqual(previews.current(), { "--bg": "#222" })
  assert.equal(changes, changesBefore)

  // Firing of current timer expires it cleanly
  timers[1]!()
  assert.equal(previews.current(), null)
  assert.equal(changes, changesBefore + 1)
})
