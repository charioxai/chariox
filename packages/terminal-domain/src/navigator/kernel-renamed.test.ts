// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { applyDirectory, applyKernelRenamed, noKernels } from "./kernels-store.js"
import { entry, kernelId } from "./test-support.js"

test("row 1032: a renamed machine shows its new name at once; the directory's older name does not bring the old one back, and its new name ends the override", () => {
  const first = applyDirectory(noKernels, [entry("mac", { displayName: "Mac" })])
  const renamed = applyKernelRenamed(first, kernelId("mac"), "Studio Mac")
  assert.equal(renamed.byId["mac"]?.name, "Studio Mac")
  const staleDirectory = applyDirectory(renamed, [entry("mac", { displayName: "Mac" })])
  assert.equal(staleDirectory.byId["mac"]?.name, "Studio Mac", "the directory has not heard of the rename yet")
  const caughtUp = applyDirectory(staleDirectory, [entry("mac", { displayName: "Studio Mac" })])
  assert.equal(caughtUp.byId["mac"]?.name, "Studio Mac")
  assert.ok(caughtUp.byId["mac"]?.renamed === undefined, "once the directory agrees the override is gone")
  const elsewhere = applyDirectory(caughtUp, [entry("mac", { displayName: "Renamed elsewhere" })])
  assert.equal(elsewhere.byId["mac"]?.name, "Renamed elsewhere", "a later change by someone else shows")
})
