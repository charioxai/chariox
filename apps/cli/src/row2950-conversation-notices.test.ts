// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { runtimeNoticeShouldRenderInAgentPane } from "./runtime-notice-filter.js"

const FIVE_STATUS_LINES = [
  "Agent inbox: event 42 delivery uncertain; reconcile before any retry",
  "Wake 'build-check' fired (due 2026-12-28T12:51:00Z)",
  "Wake 'poll-status' fired (due 2026-12-28T12:52:00Z)",
  "Wake alert: watched process is lost/unsettled after bounded retries; survivors may still be running and require operator cleanup",
  "Wake alert: watched process 'cargo' is lost/unsettled; survivors may still be running and require operator cleanup",
] as const

test("row 2950: terminal client shares the one rule (error only; status, internal, unknown and missing kinds hidden)", () => {
  for (const line of FIVE_STATUS_LINES) {
    assert.equal(runtimeNoticeShouldRenderInAgentPane({ message: line, notice_kind: "status" }), false, `status hidden: ${line}`)
    assert.equal(runtimeNoticeShouldRenderInAgentPane({ message: line }), false, `missing kind hidden: ${line}`)
  }
  assert.equal(runtimeNoticeShouldRenderInAgentPane({ message: "Unknown kind notice", notice_kind: "future_kind" as never }), false)
  assert.equal(runtimeNoticeShouldRenderInAgentPane({ message: "Internal plumbing", notice_kind: "internal" }), false)
  assert.equal(runtimeNoticeShouldRenderInAgentPane({ message: "Could not send your message: timed out.", notice_kind: "error" }), true)
  assert.equal(runtimeNoticeShouldRenderInAgentPane({ message: "Usage limit reached on Work. Resumes at 12:51 UTC.", notice_kind: "error" }), true)
})
