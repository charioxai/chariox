// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { terminalRuntimeNoticeShouldRenderInAgentPane } from "../terminal-runtime-notice.js"
import type { RuntimeNoticeKind } from "../terminal-runtime-notice.js"

test("row 2950: transcript-view follows the one shared rule (error only; status, internal, unknown and missing hidden)", () => {
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Could not send your message: timed out.", "error"), true)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Usage limit reached on Work.", "error"), true)

  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Agent inbox: event 42 delivery uncertain; reconcile before any retry", "status"), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Wake 'build-check' fired (due 2026-12-28T12:51:00Z)", "status"), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Wake alert: watched process is lost/unsettled after bounded retries", "status"), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Chariox trusted /work/repo for Claude Code.", "status"), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Old stored notice with missing kind"), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Future kind notice", "telemetry" as RuntimeNoticeKind), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Internal plumbing", "internal"), false)
})
