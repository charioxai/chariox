// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { projectTerminalHistoryEntry } from "./history-output-records.js"
import { terminalOutputEntryShouldRenderInTurn } from "./terminal-output-render-policy.js"

test("the kernel's note about a long first OpenCode start is drawn in the agent's pane", () => {
  const source = readFileSync(new URL("../../../../apps/kernel/state/src/runtime/state/runtime_notice_owned_state.rs", import.meta.url), "utf8")
  const text = source.match(/"(OpenCode is being prepared: [^"]+)"/)?.[1]
  assert.ok(text, "the kernel's sentence is read here")
  const shown = projectTerminalHistoryEntry({ entry_index: 1, entry: { kind: "notice", session_id: "r", provider_run_id: "run", agent_id: "a", text } }, { fallbackAgentId: "a", mergeScope: "turn" })
  assert.ok(shown.state === "projected")
  assert.equal(shown.entry.role, "status")
  assert.equal(shown.entry.text, text)
  assert.ok(terminalOutputEntryShouldRenderInTurn(shown.entry))
})
