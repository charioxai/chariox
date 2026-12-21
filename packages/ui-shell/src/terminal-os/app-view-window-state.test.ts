// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { activeDesk, initialShellState, isFramePutAway, isTabPutAway, switchShellMachine } from "@chariox/terminal-os-model"
import type { KernelId } from "@chariox/terminal-domain"

import { openAppViewWindow } from "./app-view-window-state.js"

test("Row 1463: opening an App installed on another machine switches activeMachineId so the window is visible on desktop and active on phone", () => {
  const apps1 = "apps1" as KernelId
  const apps2 = "apps2" as KernelId
  const initial = switchShellMachine(initialShellState(), apps1)
  assert.equal(activeDesk(initial).activeMachineId, apps1)

  const opened = openAppViewWindow(initial, apps2, "inst-excalidraw", "Excalidraw")
  const desk = activeDesk(opened)
  assert.equal(desk.activeMachineId, apps2, "activeMachineId switches to the opened App's machine")
  const frame = desk.windows.find(w => w.kind === "app-view" && w.kernel === apps2 && w.installationId === "inst-excalidraw")
  assert.ok(frame, "app-view window is created for apps2")
  assert.equal(isFramePutAway(frame, desk.activeMachineId), false, "newly opened app-view window is visible on desktop (not put away)")
  assert.equal(isTabPutAway(frame, desk.activeMachineId), false, "newly opened app-view tab is active on phone (not blank title-only)")
  assert.equal(desk.focusedWindowId, frame.id, "newly opened app-view window is focused")

  // Re-opening the same App after switching back to apps1 brings it forward AND switches back to apps2.
  const backOnApps1 = switchShellMachine(opened, apps1)
  assert.equal(activeDesk(backOnApps1).activeMachineId, apps1)
  const reopened = openAppViewWindow(backOnApps1, apps2, "inst-excalidraw", "Excalidraw")
  const desk2 = activeDesk(reopened)
  assert.equal(desk2.activeMachineId, apps2, "re-opening an existing App on another machine switches activeMachineId back to it")
  const frame2 = desk2.windows.find(w => w.id === frame.id)!
  assert.equal(isFramePutAway(frame2, desk2.activeMachineId), false)
  assert.equal(desk2.focusedWindowId, frame2.id)
})
