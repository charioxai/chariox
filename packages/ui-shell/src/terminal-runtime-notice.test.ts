// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { terminalRuntimeNoticeText } from "./terminal-runtime-notice.js"

test("a permission change is said in the words of the menu", () => {
  assert.equal(terminalRuntimeNoticeText("Permission changed to yolo by you."), "Permission changed to Full access by you.")
  assert.equal(terminalRuntimeNoticeText("Mode changed to plan, permission changes to required by you when this turn ends."), "Mode changed to plan, permission changes to Ask first by you when this turn ends.")
  assert.equal(terminalRuntimeNoticeText("Model changed to yolo by you."), "Model changed to yolo by you.")
})
