import assert from "node:assert/strict"
import test from "node:test"

import {
  validateDrillDurationMatchesTimestamps,
  validateDrillTimestampOrder,
} from "./drill-time.mjs"

test("validates drill timestamp ordering", () => {
  validateDrillTimestampOrder({
    startedAt: "2026-06-14T00:00:00.000Z",
    completedAt: "2026-06-14T00:00:01.000Z",
  }, "report")

  assert.throws(() => validateDrillTimestampOrder({
    startedAt: "2026-06-14T00:00:01.000Z",
    completedAt: "2026-06-14T00:00:00.000Z",
  }, "report"), /completedAt must not be before startedAt/)
})

test("validates drill duration against timestamps", () => {
  validateDrillDurationMatchesTimestamps({
    startedAt: "2026-06-14T00:00:00.000Z",
    completedAt: "2026-06-14T00:00:01.025Z",
    durationMs: 1025,
  }, "report")

  assert.throws(() => validateDrillDurationMatchesTimestamps({
    startedAt: "2026-06-14T00:00:00.000Z",
    completedAt: "2026-06-14T00:00:01.025Z",
    durationMs: 1000,
  }, "report"), /durationMs must match completedAt - startedAt/)
})
