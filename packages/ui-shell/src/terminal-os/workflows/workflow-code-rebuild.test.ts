// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"

import { workflowCodeRebuildReason } from "./workflow-surfaces.js"

test("row 2177: Rebuild from source shows the kernel's own sentence when the compiler stopped", () => {
  const sentence = "the workflow script went over its memory limit of 256 MB; make it smaller, or raise workflow.code.script_memory_bytes in the settings and restart the kernel"
  assert.equal(workflowCodeRebuildReason(Object.assign(new Error(sentence), { code: "workflow_code_compiler_stopped" })), sentence)
  assert.equal(workflowCodeRebuildReason(Object.assign(new Error("raw"), { code: "workflow_code_cpu_limit_exceeded" })), "the workflow script used up its CPU time")
  assert.equal(workflowCodeRebuildReason(Object.assign(new Error("raw"), { code: "local_transport_error" })), null)
})
