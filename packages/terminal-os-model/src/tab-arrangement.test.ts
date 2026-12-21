// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { makeArrangementDraft, selectArrangement } from "./desk-arrangement.js"
import { activeDesk, addWindowTab, initialShellState, openWindow, selectWindowTab, type ShellState } from "./shell-state.js"
import { arrangeWindowTabs, arrangementColumn, displayedTabArrangement, tabArrangementOf } from "./tab-arrangement.js"
import { closeWindowTab } from "./window-arrangement.js"
import { tabsForFrame } from "./window-tabs.js"

function threeTabs(): { state: ShellState; windowId: string; tabIds: string[] } {
  let state = openWindow(initialShellState(), { id: "", title: "one" })
  const windowId = activeDesk(state).focusedWindowId!
  for (const title of ["two", "three"]) state = addWindowTab(state, windowId, { id: "", title })
  return { state, windowId, tabIds: tabsForFrame(activeDesk(state).windows[0]!).map(tab => tab.id) }
}
const frameOf = (state: ShellState, id: string) => activeDesk(state).windows.find(frame => frame.id === id)!
const draftOf = (preset: string, tabIds: string[]) => selectArrangement(makeArrangementDraft(null, tabIds), preset, tabIds)

test("a window shows the tabs its arrangement places side by side, and the selected tab joins them", () => {
  const { state, windowId, tabIds } = threeTabs()
  const arranged = arrangeWindowTabs(state, windowId, draftOf("1-2", tabIds))
  const layout = displayedTabArrangement(frameOf(arranged, windowId))
  assert.deepEqual(layout && arrangementColumn(layout, "left"), [tabIds[0]])
  assert.deepEqual(layout && arrangementColumn(layout, "right"), [tabIds[1], tabIds[2]])
})

test("the selected tab moves into the first sub-window when the arrangement does not place it", () => {
  const { state, windowId, tabIds } = threeTabs()
  assert.equal(frameOf(state, windowId).activeTabId, tabIds[2])
  const arranged = arrangeWindowTabs(state, windowId, draftOf("1-1", tabIds))
  assert.equal(frameOf(arranged, windowId).activeTabId, tabIds[0])
  assert.ok(displayedTabArrangement(frameOf(arranged, windowId)))
})

test("a tab the arrangement leaves out shows alone, and the arrangement returns when a placed tab is selected", () => {
  const { state, windowId, tabIds } = threeTabs()
  const arranged = arrangeWindowTabs(state, windowId, draftOf("1-1", tabIds))
  const alone = selectWindowTab(arranged, windowId, tabIds[2]!)
  assert.equal(displayedTabArrangement(frameOf(alone, windowId)), null)
  assert.ok(tabArrangementOf(frameOf(alone, windowId)), "it stays saved")
  assert.ok(displayedTabArrangement(frameOf(selectWindowTab(alone, windowId, tabIds[1]!), windowId)))
})

test("closing a placed tab empties its slot, and one tab left has no arrangement", () => {
  const { state, windowId, tabIds } = threeTabs()
  const arranged = arrangeWindowTabs(state, windowId, draftOf("1-1", tabIds))
  const closed = closeWindowTab(arranged, windowId, tabIds[1]!)
  assert.deepEqual(tabArrangementOf(frameOf(closed, windowId))?.slots, [tabIds[0], null])
  assert.equal(tabArrangementOf(frameOf(closeWindowTab(closed, windowId, tabIds[2]!), windowId)), null)
})

test("Freeform returns the window to one tab at a time, and a draft with no choice changes nothing", () => {
  const { state, windowId, tabIds } = threeTabs()
  const arranged = arrangeWindowTabs(state, windowId, draftOf("2-1", tabIds))
  assert.equal(arrangeWindowTabs(arranged, windowId, makeArrangementDraft(null, tabIds)), arranged)
  const freed = arrangeWindowTabs(arranged, windowId, draftOf("freeform", tabIds))
  assert.equal(tabArrangementOf(frameOf(freed, windowId)), null)
  assert.equal("tabArrangement" in frameOf(freed, windowId), false)
})

test("a window with one tab cannot be arranged", () => {
  const state = openWindow(initialShellState(), { id: "", title: "alone" })
  const windowId = activeDesk(state).focusedWindowId!
  const tabIds = [windowId]
  assert.deepEqual(arrangeWindowTabs(state, windowId, draftOf("1-1", tabIds)), state)
})
