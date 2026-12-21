// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { parseVaultUnlockDuration, parseVaultUnlockOptions, vaultLeaseLabel, vaultUnlockDurationKey, vaultUnlockDurationLabel } from "./unlock-duration.js"

test("durations read the kernel's wire shape and refuse anything else", () => {
  assert.deepEqual(parseVaultUnlockDuration({ kind: "once" }), { kind: "once" })
  assert.deepEqual(parseVaultUnlockDuration({ kind: "minutes", minutes: 30 }), { kind: "minutes", minutes: 30 })
  assert.deepEqual(parseVaultUnlockDuration({ kind: "until_kernel_stops" }), { kind: "until_kernel_stops" })
  assert.deepEqual(parseVaultUnlockDuration({ kind: "unlock_at_kernel_start" }), { kind: "unlock_at_kernel_start" })
  for (const bad of [null, "once", { kind: "minutes" }, { kind: "minutes", minutes: 0 }, { kind: "minutes", minutes: 1.5 }, { kind: "forever" }]) assert.equal(parseVaultUnlockDuration(bad), null, JSON.stringify(bad))
})

test("options need a non-empty list and a preselected duration", () => {
  const options = parseVaultUnlockOptions({ durations: [{ kind: "once" }, { kind: "until_kernel_stops" }], default: { kind: "once" } })
  assert.deepEqual(options?.durations.map(vaultUnlockDurationKey), ["once", "until_kernel_stops"])
  for (const bad of [null, {}, { durations: [], default: { kind: "once" } }, { durations: [{ kind: "once" }] }, { durations: [{ kind: "x" }], default: { kind: "once" } }]) assert.equal(parseVaultUnlockOptions(bad), null)
})

test("labels say what the person gets", () => {
  assert.deepEqual([{ kind: "once" }, { kind: "minutes", minutes: 1 }, { kind: "minutes", minutes: 30 }, { kind: "minutes", minutes: 60 }, { kind: "minutes", minutes: 120 }, { kind: "until_kernel_stops" }, { kind: "unlock_at_kernel_start" }].map(duration => vaultUnlockDurationLabel(duration as never)),
    ["Just this once", "1 minute", "30 minutes", "1 hour", "2 hours", "Until the machine stops", "Unlock at machine start"])
})

test("the lease line says what is left of an unlock, and the choice's own words when there is no expiry", () => {
  const now = 1_800_000_000_000
  assert.equal(vaultLeaseLabel(null, now), "Until the machine stops")
  assert.equal(vaultLeaseLabel(now + 47 * 60_000, now), "47 minutes left")
  assert.equal(vaultLeaseLabel(now + 46 * 60_000 + 1, now), "47 minutes left", "a started minute counts")
  assert.equal(vaultLeaseLabel(now + 60_000, now), "1 minute left")
  assert.equal(vaultLeaseLabel(now + 1, now), "1 minute left")
  assert.equal(vaultLeaseLabel(now - 5, now), "1 minute left", "an expiry just passed, not yet re-read, never reads zero or negative")
})

test("a single-use unlock says so instead of a countdown", () => {
  const now = 1_800_000_000_000
  assert.equal(vaultLeaseLabel(now + 30_000, now, true), "Just this once")
  assert.equal(vaultLeaseLabel(null, now, true), "Just this once")
  assert.equal(vaultLeaseLabel(now + 30_000, now, false), "1 minute left")
  assert.equal(vaultLeaseLabel(null, now, false, true), "Unlocks at machine start")
  assert.equal(vaultLeaseLabel(null, now, true, true), "Just this once")
})
