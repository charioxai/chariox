// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import {
  validateSliceOperationTarget,
  validateSliceResponseTarget,
} from "./slice-response-validation.js"

test("slice response validation rejects mismatched direct slice refs", () => {
  assert.throws(
    () => validateSliceResponseTarget({ slice_ref: "slice-2" }, "slice-1", "started"),
    /machine started slice slice-2, expected slice-1/,
  )
  assert.throws(
    () => validateSliceResponseTarget({ slice_id: "slice-2" }, "slice-1", "returned logs for"),
    /machine returned logs for slice slice-2, expected slice-1/,
  )
})

test("slice response validation accepts matching direct refs and legacy empty payloads", () => {
  assert.doesNotThrow(() => validateSliceResponseTarget({ slice_ref: "slice-1" }, "slice-1", "started"))
  assert.doesNotThrow(() => validateSliceResponseTarget({}, "slice-1", "started"))
})

test("slice operation validation accepts id or name matches", () => {
  assert.doesNotThrow(() => validateSliceOperationTarget({ id: "slice-1", name: "dev" }, "slice-1", "started"))
  assert.doesNotThrow(() => validateSliceOperationTarget({ id: "slice-1", name: "dev" }, "dev", "started"))
  assert.throws(
    () => validateSliceOperationTarget({ id: "slice-2", name: "other" }, "slice-1", "started"),
    /machine started slice other, expected slice-1/,
  )
})
