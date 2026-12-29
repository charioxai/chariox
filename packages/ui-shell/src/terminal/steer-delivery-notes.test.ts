// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { projectTerminalHistoryEntry } from "./history-output-records.js"
import { terminalOutputEntryShouldRenderInTurn } from "./terminal-output-render-policy.js"

// The kernel keeps every sentence about an unconfirmed message in this one file.
const source = readFileSync(new URL("../../../../apps/kernel/state/src/runtime/state/steer_delivery_notes.rs", import.meta.url), "utf8")
const sentences = [...source.matchAll(/^pub(?:\(super\))? const \w+: &str =\s*"([^"]+)";/gm)].map(match => match[1]!)

const project = (
  text: string,
  entryIndex: number,
  extra: { notice_kind?: "error" | "status" | "internal"; notice_reason?: "steer_unconfirmed" } = {},
) =>
  projectTerminalHistoryEntry(
    { entry_index: entryIndex, entry: { kind: "notice", session_id: "r", provider_run_id: "run", agent_id: "a", text, ...extra } },
    { fallbackAgentId: "a", mergeScope: "turn" },
  )

test("every sentence about a message nobody confirmed is drawn in its turn, each time it is said", () => {
  assert.equal(sentences.length, source.match(/\bconst \w+/g)?.length, "each constant of the file is read here")
  assert.ok(sentences.length >= 3)
  for (const text of sentences) {
    const [first, second] = [
      project(text, 4, { notice_kind: "error", notice_reason: "steer_unconfirmed" }),
      project(text, 9, { notice_kind: "error", notice_reason: "steer_unconfirmed" }),
    ]
    assert.ok(first.state === "projected" && second.state === "projected", `the page does not know: ${text}`)
    assert.equal(first.entry.role, "error")
    assert.equal(second.entry.role, "error")
    assert.equal(project(text, 11, { notice_kind: "status", notice_reason: "steer_unconfirmed" }).state, "ignored")
    assert.equal(first.entry.noticeReason, "steer_unconfirmed")
    assert.equal(first.entry.text, text)
    assert.ok(terminalOutputEntryShouldRenderInTurn(first.entry), `the page does not draw: ${text}`)
    assert.notEqual(first.key, second.key, "a second unconfirmed message has its own note")
  }
})

test("a notice between machines about a steered message stays out of the conversation", () => {
  assert.equal(
    project("Attachment `x` steered queued prompt `q` to agent `a`.", 1, { notice_kind: "internal" }).state,
    "ignored",
  )
})
