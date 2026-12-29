// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { renderMarkdownHtml } from "../markdown/markdown-renderer.js"
import {
  terminalRuntimeNoticeEffect,
  terminalRuntimeNoticeEntryRole,
  terminalRuntimeNoticeMessageHash,
  terminalRuntimeNoticeShouldRenderInAgentPane,
} from "../terminal-runtime-notice.js"
import { terminalTurnActivitySummary } from "./activity-group-projection.js"
import type { TerminalOutputEntry } from "./runtime-state.js"

test("terminalTurnActivitySummary ignores non-object JSON payloads and guards invalid edited file counts", () => {
  const entries: TerminalOutputEntry[] = [
    { key: "t-null", role: "tool", agentId: "a", text: "null" },
    { key: "t-arr", role: "tool", agentId: "a", text: '["id"]' },
    {
      key: "t-edit",
      role: "tool",
      agentId: "a",
      text: JSON.stringify({ id: "c1", tool: "apply_patch", status: "completed", title: "Edited 0 files" }),
    },
  ]
  const summary = terminalTurnActivitySummary(entries)
  assert.match(summary, /Edited 1 file/)
})

test("terminalRuntimeNoticeEffect follows kernel notice_kind and hashes astral code points distinctly", () => {
  assert.equal(terminalRuntimeNoticeEffect("status"), "info")
  assert.equal(terminalRuntimeNoticeEffect("internal"), "info")
  assert.equal(terminalRuntimeNoticeEffect("error"), "failure")
  assert.notEqual(terminalRuntimeNoticeMessageHash("🚀"), terminalRuntimeNoticeMessageHash("🔥"))
})

test("row 2175 / row 2950: transcript-view shows error notices and suppresses status, internal, and missing kinds", () => {
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Could not send your message.", "error"), true)
  assert.equal(terminalRuntimeNoticeEntryRole("error"), "error")
  assert.equal(terminalRuntimeNoticeEntryRole("status"), "status")
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Agent worker's time limit ends in about 5 minutes."), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Agent worker's time limit ends in about 5 minutes.", "status"), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Attachment `att-1` queued prompt `p1` for agent `a1`.", "internal"), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("Agent inbox: event 7 from parent (message)", "internal"), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(42 as unknown as string), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(42 as unknown as string, "error"), false)
})

test("renderMarkdownHtml ignores non-object visualize payloads without throwing", () => {
  const html = renderMarkdownHtml('visualize{"path":"/tmp/ok.html"}\n\nvisualize{not-json}\n\nvisualize{"other":1}')
  assert.match(html, /▣ visual: ok\.html/)
  assert.match(html, /visualize\{not-json\}/)
})
