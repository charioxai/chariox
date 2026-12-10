import assert from "node:assert/strict"
import test from "node:test"

import {
  parseValidationGateRequirementArg,
  validationGateRequirementOptionDefaults,
} from "./drill-validation-gate-args.mjs"

test("rejects secret-looking generated path requirements", () => {
  for (const flag of [
    "--require-artifact-generated-matrix-artifact-index",
    "--require-artifact-generated-validation-suite-artifact-index",
    "--require-artifact-planned-owner",
    "--require-artifact-planned-classification",
    "--require-generated-matrix-artifact-index",
    "--require-generated-validation-suite-artifact-index",
    "--require-generated-validation-suite-failure-root",
  ]) {
    const options = validationGateRequirementOptionDefaults()
    assert.throws(
      () => parseValidationGateRequirementArg([flag, "/tmp/generated/Bearer abcdefghijklmnop"], 0, options),
      new RegExp(`${flag} includes secret-looking diagnostic text`),
    )
  }
})

test("rejects unknown generated matrix name requirements", () => {
  const options = validationGateRequirementOptionDefaults()
  assert.throws(
    () => parseValidationGateRequirementArg(
      ["--require-artifact-generated-matrix-name", "workspace-live-synch-matrix"],
      0,
      options,
    ),
    /--require-artifact-generated-matrix-name has unknown generated matrix name: workspace-live-synch-matrix/,
  )
})
