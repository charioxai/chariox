// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { runDeskShortcut } from "./desk-shortcuts.js"
import { openRoomView } from "./room-view-state.js"
import { initialShellState, openWindow } from "./shell-state.js"
import { activeTabForFrame } from "./window-tabs.js"

test("runDeskShortcut skips desk/window find scans for shell shortcuts and avoids flatMap/includes in desk-shortcuts", () => {
  let state = openWindow(initialShellState(), { id: "room-1", title: "Room 1", kind: "room" })
  state = openRoomView(state, "room-1", "room-1", "files")
  state = openRoomView(state, "room-1", "room-1", "terminal")
  const nonRoom = openWindow(initialShellState(), { id: "settings-1", title: "Settings", kind: "settings" })

  const originalFind = Array.prototype.find
  const originalIncludes = Array.prototype.includes
  const originalFlatMap = Array.prototype.flatMap

  let findCalls = 0
  let includesCalls = 0
  let flatMapCalls = 0

  Array.prototype.find = function (this: unknown[], ...args: Parameters<typeof originalFind>) {
    findCalls += 1
    return originalFind.apply(this, args)
  } as typeof Array.prototype.find
  Array.prototype.includes = function (this: unknown[], ...args: Parameters<typeof originalIncludes>) {
    includesCalls += 1
    return originalIncludes.apply(this, args)
  } as typeof Array.prototype.includes
  Array.prototype.flatMap = function (this: unknown[], ...args: Parameters<typeof originalFlatMap>) {
    flatMapCalls += 1
    return originalFlatMap.apply(this, args)
  } as typeof Array.prototype.flatMap

  try {
    // Shell shortcuts should return null immediately without scanning desks or windows.
    assert.equal(runDeskShortcut(state, "focusPrompt"), null)
    assert.equal(runDeskShortcut(state, "commandCenter"), null)
    assert.equal(findCalls, 0)

    // Non-room focused window should check tab.kind without Array.prototype.includes.
    assert.equal(runDeskShortcut(nonRoom, "nextView"), nonRoom)
    assert.equal(runDeskShortcut(nonRoom, "closeView"), nonRoom)
    assert.equal(includesCalls, 0)

    // Cycling room views must not allocate arrays via flatMap.
    const next1 = runDeskShortcut(state, "nextView")
    assert.ok(next1)
    const next2 = runDeskShortcut(next1, "nextView")
    assert.ok(next2)
    const prev = runDeskShortcut(next2, "previousView")
    assert.ok(prev)
    assert.equal(flatMapCalls, 0)

    const desk = prev.desks[0]!
    const roomTab = activeTabForFrame(desk.windows[0]!)
    assert.equal(roomTab.panelSection, activeTabForFrame(next1.desks[0]!.windows[0]!).panelSection)
  } finally {
    Array.prototype.find = originalFind
    Array.prototype.includes = originalIncludes
    Array.prototype.flatMap = originalFlatMap
  }
})
