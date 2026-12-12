import assert from "node:assert/strict"
import test from "node:test"

import { formatDrillValidationGateSummary } from "./drill-validation-gate-summary-format.mjs"

test("validates reports before formatting", () => {
  assert.throws(
    () => formatDrillValidationGateSummary({ schema: "wrong" }),
    /unsupported schema/,
  )
})
