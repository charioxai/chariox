// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { initialShellState, openWindow } from "./shell-state.js"
import {
  floatWindow,
  minimizeWindow,
  revealWindow,
  selectAdjacentWindowTab,
  setFloatRect,
  swapWindows,
  tileWindow,
  toggleWindowMaximized,
} from "./window-arrangement.js"

test("window arrangement helpers return the original ShellState reference on no-ops without cloning", () => {
  let state = openWindow(initialShellState(), { id: "", kind: "room", title: "Tiled", kernel: "k1", roomId: "r1" })
  const tiledId = state.desks[0]!.windows[0]!.id
  state = openWindow(state, { id: "", kind: "room", title: "Floating", kernel: "k1", roomId: "r2" })
  const floatingId = state.desks[0]!.windows[1]!.id
  state = floatWindow(state, floatingId)

  assert.equal(tileWindow(state, tiledId), state, "tileWindow on already-tiled window is a no-op")
  assert.equal(floatWindow(state, floatingId), state, "floatWindow on already-floating window is a no-op")
  assert.equal(setFloatRect(state, tiledId, { x: 0.1, y: 0.1, w: 0.5, h: 0.5 }), state, "setFloatRect on tiled window is a no-op")
  assert.equal(selectAdjacentWindowTab(state, 1), state, "selectAdjacentWindowTab on single-tab window is a no-op")
  assert.equal(revealWindow(state, "missing-window"), state, "revealWindow on missing window is a no-op")
  assert.equal(swapWindows(state, tiledId, "missing-window"), state, "swapWindows with non-tiled window is a no-op")

  const minimized = minimizeWindow(state, tiledId)
  assert.equal(minimizeWindow(minimized, tiledId), minimized, "minimizeWindow on already-minimized window is a no-op")
  assert.equal(toggleWindowMaximized(minimized, tiledId), minimized, "toggleWindowMaximized on minimized window is a no-op")
})
