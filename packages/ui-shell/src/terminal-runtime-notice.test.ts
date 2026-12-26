// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  terminalRuntimeNoticeEntryRole,
  terminalRuntimeNoticeShouldRenderInAgentPane,
  terminalRuntimeNoticeText,
} from "./terminal-runtime-notice.js"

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

test("a permission change is said in the words of the menu", () => {
  assert.equal(terminalRuntimeNoticeText("Permission changed to yolo by you."), "Permission changed to Full access.")
  assert.equal(
    terminalRuntimeNoticeText("Mode changed to plan, permission changes to required by you when this turn ends."),
    "Mode changed to plan, permission changes to Ask first when this turn ends.",
  )
  assert.equal(terminalRuntimeNoticeText("Model changed to yolo by you."), "Model changed to Yolo.")
})

test("row 2589: model switch notice uses display name in plain prose and omits redundant 'by you'", () => {
  assert.equal(
    terminalRuntimeNoticeText("Model changes to opencode/mimo-v2.6-flash-free by you when this turn ends."),
    "Model changes to MiMo V2.6 Flash Free when this turn ends.",
  )
  assert.equal(
    terminalRuntimeNoticeText("Model changed to opencode/mimo-v2.6-flash-free by you, continuing."),
    "Model changed to MiMo V2.6 Flash Free, continuing.",
  )
  assert.equal(
    terminalRuntimeNoticeText("Model changes to opencode/mimo-v2.6-flash-free by worker-1 when this turn ends."),
    "Model changes to MiMo V2.6 Flash Free by worker-1 when this turn ends.",
  )
  assert.equal(
    terminalRuntimeNoticeText("Model changes to opencode/mimo-v2.6-flash-free by an outside agent, for you when this turn ends."),
    "Model changes to MiMo V2.6 Flash Free by an outside agent, for you when this turn ends.",
  )
  assert.equal(
    terminalRuntimeNoticeText(
      "Model changes to opencode/customx-v1 by you when this turn ends.",
      { connected: ["opencode"], default: {}, all: [{ id: "opencode", name: "OpenCode Zen", models: { "customx-v1": { id: "customx-v1", name: "CustomX V1", status: "active", variants: {} } } }] },
    ),
    "Model changes to CustomX V1 when this turn ends.",
  )
})
