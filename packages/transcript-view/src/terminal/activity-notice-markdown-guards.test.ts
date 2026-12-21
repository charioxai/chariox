import assert from "node:assert/strict"
import test from "node:test"
import { renderMarkdownHtml } from "../markdown/markdown-renderer.js"
import { terminalRuntimeNoticeEffect, terminalRuntimeNoticeMessageHash } from "../terminal-runtime-notice.js"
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

test("terminalRuntimeNoticeEffect requires finite 4xx-5xx JSON status and hashes astral code points distinctly", () => {
  assert.equal(terminalRuntimeNoticeEffect('{"status":1e999}'), "info")
  assert.equal(terminalRuntimeNoticeEffect('{"status":999}'), "info")
  assert.equal(terminalRuntimeNoticeEffect('{"status":503}'), "failure")
  assert.notEqual(terminalRuntimeNoticeMessageHash("🚀"), terminalRuntimeNoticeMessageHash("🔥"))
})

test("renderMarkdownHtml ignores non-object visualize payloads without throwing", () => {
  const html = renderMarkdownHtml('visualize{"path":"/tmp/ok.html"}\n\nvisualize{not-json}\n\nvisualize{"other":1}')
  assert.match(html, /▣ visual: ok\.html/)
  assert.match(html, /visualize\{not-json\}/)
})
