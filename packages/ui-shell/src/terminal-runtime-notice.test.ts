// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  terminalRuntimeNoticeEntryRole,
  terminalRuntimeNoticeShouldRenderInAgentPane,
  terminalRuntimeNoticeText,
} from "./terminal-runtime-notice.js"
import { projectTerminalHistoryEntry } from "./terminal/history-output-records.js"
import { terminalOutputEntryShouldRenderInTurn } from "./terminal/terminal-output-render-policy.js"

test("row 2174: the page renders notices by the kernel's notice_kind field, not text patterns", () => {
  for (const notice of [
    "Queued prompt `p1` for agent `a` ended without running: Vault locked. Send it again once the Vault is unlocked.",
    "Deferred prompt for agent a: it is running sudo-bound work for its owner.",
    "Waiting for worker capacity on b3.",
    "A message from agent-1 is waiting for worker, which you stopped. It is delivered after your next prompt to worker, or once worker gets a new parent.",
    "Stopping the provider is taking longer than usual.",
    "Agent `a` lost its worker lease: revoked.",
    "No substitute is left for this turn.",
    'Account "Work" could not sign in and was removed. writer now uses the default Codex account.',
  ]) {
    assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(notice, "status"), true, notice)
    assert.equal(terminalRuntimeNoticeEntryRole("status"), "status")
    const projected = projectTerminalHistoryEntry(
      { entry_index: 7, entry: { kind: "notice", notice_kind: "status", session_id: "r", provider_run_id: "run", agent_id: "a", text: notice } },
      { fallbackAgentId: "a", mergeScope: "turn" },
    )
    assert.equal(projected.state, "projected", notice)
    if (projected.state === "projected") {
      assert.equal(projected.entry.role, "status")
      assert.equal(projected.entry.noticeKind, "status")
      assert.equal(terminalOutputEntryShouldRenderInTurn(projected.entry), true)
    }
  }

  const errorNotice = projectTerminalHistoryEntry(
    { entry_index: 8, entry: { kind: "notice", notice_kind: "error", session_id: "r", provider_run_id: "run", agent_id: "a", text: "Owner action failed for agent a: timeout." } },
    { fallbackAgentId: "a", mergeScope: "turn" },
  )
  assert.equal(errorNotice.state, "projected")
  if (errorNotice.state === "projected") {
    assert.equal(errorNotice.entry.role, "error")
    assert.equal(terminalOutputEntryShouldRenderInTurn(errorNotice.entry), true)
  }

  const internalNotice = projectTerminalHistoryEntry(
    { entry_index: 9, entry: { kind: "notice", notice_kind: "internal", session_id: "r", provider_run_id: "run", agent_id: "a", text: "Attachment `x` queued prompt `p` for agent `a`." } },
    { fallbackAgentId: "a", mergeScope: "turn" },
  )
  assert.equal(internalNotice.state, "ignored")
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("any wording", "internal"), false)
})

test("a permission change is said in the words of the menu", () => {
  assert.equal(terminalRuntimeNoticeText("Permission changed to yolo by you."), "Permission changed to Full access by you.")
  assert.equal(
    terminalRuntimeNoticeText("Mode changed to plan, permission changes to required by you when this turn ends."),
    "Mode changed to plan, permission changes to Ask first by you when this turn ends.",
  )
  assert.equal(terminalRuntimeNoticeText("Model changed to yolo by you."), "Model changed to yolo by you.")
})
