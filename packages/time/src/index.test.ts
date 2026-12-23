// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  canonicalUtcInstant,
  formatCompactLocalInstant,
  formatLocalInstant,
  instantMilliseconds,
  parseInstant,
} from "./index.js"

const clockFormat = {
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  hourCycle: "h23",
} as const

test("instant parsing accepts absolute values and rejects timezone-free wall clock values", () => {
  assert.equal(parseInstant("2026-01-15T12:00:00Z")?.toISOString(), "2026-01-15T12:00:00.000Z")
  assert.equal(parseInstant("2026-01-15T14:00:00+02:00")?.toISOString(), "2026-01-15T12:00:00.000Z")
  assert.equal(parseInstant(Date.UTC(2026, 0, 15, 12))?.toISOString(), "2026-01-15T12:00:00.000Z")
  assert.equal(parseInstant("2026-01-15T12:00:00"), null)
  assert.equal(parseInstant("2026-01-15"), null)
  assert.equal(parseInstant("not-a-date"), null)
  assert.equal(instantMilliseconds("2026-01-15T12:00:00Z"), 1_768_478_400_000)
  assert.equal(instantMilliseconds("2026-01-15T12:00:00"), null)
})

test("transport canonicalization always emits UTC", () => {
  assert.equal(canonicalUtcInstant("2026-01-15T14:00:00+02:00"), "2026-01-15T12:00:00.000Z")
})

test("one UTC instant renders through the requested IANA timezone", () => {
  const instant = "2026-01-15T12:00:00Z"
  assert.equal(formatLocalInstant(instant, { ...clockFormat, timeZone: "UTC" }, "en-CA"), "2026-01-15, 12:00")
  assert.equal(formatLocalInstant(instant, { ...clockFormat, timeZone: "Europe/Helsinki" }, "en-CA"), "2026-01-15, 14:00")
  assert.equal(formatLocalInstant(instant, { ...clockFormat, timeZone: "America/New_York" }, "en-CA"), "2026-01-15, 07:00")
  assert.equal(formatLocalInstant(instant, { ...clockFormat, timeZone: "Asia/Tokyo" }, "en-CA"), "2026-01-15, 21:00")
})

test("IANA timezone formatting follows daylight-saving transitions without fixed offsets", () => {
  assert.equal(
    formatLocalInstant("2026-03-08T06:30:00Z", { ...clockFormat, timeZone: "America/New_York" }, "en-CA"),
    "2026-03-08, 01:30",
  )
  assert.equal(
    formatLocalInstant("2026-03-08T07:30:00Z", { ...clockFormat, timeZone: "America/New_York" }, "en-CA"),
    "2026-03-08, 03:30",
  )
  assert.equal(
    formatLocalInstant("2026-03-29T00:30:00Z", { ...clockFormat, timeZone: "Europe/Helsinki" }, "en-CA"),
    "2026-03-29, 02:30",
  )
  assert.equal(
    formatLocalInstant("2026-03-29T01:30:00Z", { ...clockFormat, timeZone: "Europe/Helsinki" }, "en-CA"),
    "2026-03-29, 04:30",
  )
})

test("compact presentation labels remain stable while following the selected IANA zone", () => {
  const instant = "2026-01-15T12:00:00Z"
  assert.equal(formatCompactLocalInstant(instant, "UTC"), "2026-01-15 12:00")
  assert.equal(formatCompactLocalInstant(instant, "Europe/Helsinki"), "2026-01-15 14:00")
})

test("parseInstant rejects invalid RFC 3339 calendar dates, offsets, and non-string runtime values", () => {
  assert.equal(parseInstant("2024-02-29T23:59:59.123456789Z")?.toISOString(), "2024-02-29T23:59:59.123Z")
  assert.equal(parseInstant("2026-01-15t00:00:00-00:00")?.toISOString(), "2026-01-15T00:00:00.000Z")

  for (const invalid of [
    "2026-02-29T00:00:00Z",
    "2026-02-30T12:00:00Z",
    "2026-04-31T00:00:00Z",
    "2026-13-01T00:00:00Z",
    "2026-00-10T00:00:00Z",
    "2026-06-01T24:00:00Z",
    "2026-06-01T12:60:00Z",
    "2026-06-01T12:00:60Z",
    "2026-06-01T12:00:00+25:00",
    "2026-06-01T12:00:00-00:60",
  ]) {
    assert.equal(parseInstant(invalid), null, invalid)
  }

  assert.equal(parseInstant(null as unknown as string), null)
  assert.equal(parseInstant(undefined as unknown as string), null)
})
