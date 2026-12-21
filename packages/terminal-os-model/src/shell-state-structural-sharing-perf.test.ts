// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { openRoomView, selectRoomView } from "./room-view-state.js"
import { activateWindowTab, addDesk, addWindowTab, initialShellState, openWindow, switchDesk, updatedActiveDesk } from "./shell-state.js"

test("updatedActiveDesk preserves exact object references for inactive Desks", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "t-1", kind: "room", kernel: "k-1", roomId: "room-a", title: "Room A" })
  state = addDesk(state)
  state = openWindow(state, { id: "t-2", kind: "room", kernel: "k-1", roomId: "room-b", title: "Room B" })
  state = switchDesk(state, state.desks[0]!.id)

  const inactiveDeskBefore = state.desks[1]!
  const next = updatedActiveDesk(state, desk => {
    desk.focusedWindowId = desk.windows[0]!.id
  })
  assert.equal(next.desks[1] === inactiveDeskBefore, true, "inactive Desk reference must be preserved")
  assert.notEqual(next.desks[0], state.desks[0], "active Desk is copied cleanly")
})

test("activateWindowTab shares inactive Desks and sibling WindowFrames without structuredClone", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "t-1", kind: "room", kernel: "k-1", roomId: "room-a", title: "Room A" })
  const win1 = state.desks[0]!.windows[0]!.id
  state = addWindowTab(state, win1, { id: "t-2", kind: "settings", kernel: "k-1", title: "Settings" })
  state = openWindow(state, { id: "t-3", kind: "files", kernel: "k-1", title: "Files" })
  state = addDesk(state)
  state = openWindow(state, { id: "t-4", kind: "room", kernel: "k-1", roomId: "room-b", title: "Room B" })

  const desk0 = state.desks[0]!
  const desk1 = state.desks[1]!
  const siblingFrame = desk0.windows[1]!
  const firstTabId = desk0.windows[0]!.tabs![0]!.id

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((...args: Parameters<typeof structuredClone>) => {
    clones += 1
    return realClone(...args)
  }) as typeof structuredClone

  try {
    const next = activateWindowTab(state, desk0.id, win1, firstTabId)
    assert.equal(clones, 0, `expected 0 structuredClone calls in activateWindowTab, got ${clones}`)
    assert.equal(next.desks[1] === desk1, true, "inactive Desk reference must be preserved")
    assert.equal(next.desks[0]!.windows[1] === siblingFrame, true, "sibling WindowFrame reference must be preserved")
    assert.equal(next.desks[0]!.windows[0]!.activeTabId, firstTabId)
  } finally {
    globalThis.structuredClone = realClone
  }
})

test("selectRoomView and openRoomView preserve references of unrelated Desks", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "t-1", kind: "room", kernel: "k-1", roomId: "room-a", title: "Room A" })
  const desk0Id = state.desks[0]!.id
  const winA = state.desks[0]!.windows[0]!.id
  state = addDesk(state)
  state = openWindow(state, { id: "t-2", kind: "room", kernel: "k-1", roomId: "room-b", title: "Room B" })
  state = switchDesk(state, desk0Id)

  const unrelatedDesk = state.desks[1]!
  const afterSelect = selectRoomView(state, winA, winA, "workflows")
  assert.equal(afterSelect.desks[1] === unrelatedDesk, true, "selectRoomView must preserve inactive Desk reference")

  const afterOpen = openRoomView(afterSelect, winA, winA, "files")
  assert.equal(afterOpen.desks[1] === unrelatedDesk, true, "openRoomView must preserve unrelated Desk reference")
  assert.deepEqual(afterOpen.desks[0]!.windows[0]!.openViews, ["files"])
})
