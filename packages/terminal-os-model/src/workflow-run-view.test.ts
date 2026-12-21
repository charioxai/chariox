// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { activeDesk, initialShellState, openWindow } from "./shell-state.js"
import { tabsForFrame } from "./window-tabs.js"
import { showWorkflowRun } from "./room-view-state.js"

test("needsui opening a run brings its workflow forward on the Runs surface with the run marked", () => {
  const opened = openWindow(initialShellState(), { id: "", kind: "room", title: "Review", kernel: "k", roomId: "r" })
  const frame = activeDesk(opened).windows[0]!
  const tab = tabsForFrame(frame)[0]!
  const shown = showWorkflowRun(opened, frame.id, tab.id, "w1", "run-7")
  const after = tabsForFrame(activeDesk(shown).windows[0]!)[0]!
  assert.deepEqual([after.workflowId, after.workflowSurface, after.workflowRunId], ["w1", "runs", "run-7"])
})
