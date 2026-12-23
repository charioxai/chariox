import assert from "node:assert/strict"
import test from "node:test"

import {
  canonicalUtcInstant,
  parseAbsoluteInstantMs,
  parseAbsoluteInstantMsOrNull,
} from "./time.js"

test("absolute instants accept UTC and numeric offsets", () => {
  assert.equal(parseAbsoluteInstantMs("2026-01-15T12:00:00.000Z"), 1_768_478_400_000)
  assert.equal(parseAbsoluteInstantMs("2026-01-15T14:00:00+02:00"), 1_768_478_400_000)
  assert.equal(canonicalUtcInstant("2026-01-15T07:00:00-05:00"), "2026-01-15T12:00:00.000Z")
})

test("absolute instants reject timezone-free and invalid values", () => {
  assert.throws(() => parseAbsoluteInstantMs("2026-01-15T12:00:00"), /explicit timezone/)
  assert.throws(() => parseAbsoluteInstantMs("2026-01-15"), /explicit timezone/)
  assert.throws(() => parseAbsoluteInstantMs("not-a-date"), /explicit timezone/)
  assert.throws(() => parseAbsoluteInstantMs("2026-02-30T12:00:00Z"), /valid RFC 3339 instant/)
  assert.throws(() => parseAbsoluteInstantMs("2026-04-31T00:00:00Z"), /valid RFC 3339 instant/)
  assert.throws(() => parseAbsoluteInstantMs("2026-01-15T12:00:00+25:00"), /valid RFC 3339 instant/)
  assert.throws(() => parseAbsoluteInstantMs("2026-01-15T12:00:00+02:60"), /valid RFC 3339 instant/)
  assert.equal(parseAbsoluteInstantMs("2024-02-29T23:59:59Z"), Date.UTC(2024, 1, 29, 23, 59, 59))
  assert.equal(parseAbsoluteInstantMsOrNull("2026-01-15T12:00:00"), null)
  assert.equal(parseAbsoluteInstantMsOrNull("2026-02-30T12:00:00Z"), null)
})
