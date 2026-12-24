// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { terminalRuntimeNoticeEntryRole, terminalRuntimeNoticeShouldRenderInAgentPane } from "./terminal-runtime-notice.js"

test("row 1809: the agent's pane shows that a failed account was removed", () => {
  for (const change of [
    "writer now uses the default Codex account.",
    "The change planned for writer no longer uses it.",
    "A substitute of writer now uses the default Codex account.",
  ]) {
    const notice = `Account "Work" could not sign in and was removed. ${change}`
    assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(notice), true, notice)
    assert.equal(terminalRuntimeNoticeEntryRole(notice), "status")
  }
})
