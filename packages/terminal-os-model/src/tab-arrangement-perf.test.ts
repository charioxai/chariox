// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { makeArrangementDraft, selectArrangement } from "./desk-arrangement.js"
import { activeDesk, addWindowTab, initialShellState, openWindow } from "./shell-state.js"
import { arrangeWindowTabs, arrangementColumn, displayedTabArrangement, tabArrangementOf } from "./tab-arrangement.js"
import { tabsForFrame } from "./window-tabs.js"

test("tab-arrangement preserves valid tabArrangement by reference and avoids map/filter/slice/includes allocations", () => {
  let state = openWindow(initialShellState(), { id: "", title: "one" })
  const windowId = activeDesk(state).focusedWindowId!
  state = addWindowTab(state, windowId, { id: "", title: "two" })
  state = addWindowTab(state, windowId, { id: "", title: "three" })
  const tabIds = tabsForFrame(activeDesk(state).windows[0]!).map(tab => tab.id)
  const draft = selectArrangement(makeArrangementDraft(null, tabIds), "1-2", tabIds)

  const originalMap = Array.prototype.map
  const originalFilter = Array.prototype.filter
  const originalSlice = Array.prototype.slice
  const originalIncludes = Array.prototype.includes

  let mapCalls = 0
  let filterCalls = 0
  let sliceCalls = 0
  let includesCalls = 0

  Array.prototype.map = function (this: unknown[], ...args: Parameters<typeof originalMap>) {
    mapCalls += 1
    return originalMap.apply(this, args)
  } as typeof Array.prototype.map
  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter
  Array.prototype.slice = function (this: unknown[], ...args: Parameters<typeof originalSlice>) {
    sliceCalls += 1
    return originalSlice.apply(this, args)
  } as typeof Array.prototype.slice
  Array.prototype.includes = function (this: unknown[], ...args: Parameters<typeof originalIncludes>) {
    includesCalls += 1
    return originalIncludes.apply(this, args)
  } as typeof Array.prototype.includes

  let arranged!: ReturnType<typeof arrangeWindowTabs>
  let frame!: ReturnType<typeof activeDesk>["windows"][number]
  let arrangement!: ReturnType<typeof tabArrangementOf>
  let displayed!: ReturnType<typeof displayedTabArrangement>
  let leftColumn!: ReturnType<typeof arrangementColumn>
  let rightColumn!: ReturnType<typeof arrangementColumn>
  let staleSlots!: readonly (string | null)[] | undefined

  try {
    arranged = arrangeWindowTabs(state, windowId, draft)
    frame = activeDesk(arranged).windows[0]!
    arrangement = tabArrangementOf(frame)
    displayed = displayedTabArrangement(frame)
    leftColumn = arrangementColumn(arrangement!, "left")
    rightColumn = arrangementColumn(arrangement!, "right")

    // Stale slot IDs are still cleared cleanly.
    const staleFrame = {
      ...frame,
      tabArrangement: { ...frame.tabArrangement!, slots: [tabIds[0]!, "deleted-tab", tabIds[2]!] },
    }
    staleSlots = tabArrangementOf(staleFrame)?.slots
  } finally {
    Array.prototype.map = originalMap
    Array.prototype.filter = originalFilter
    Array.prototype.slice = originalSlice
    Array.prototype.includes = originalIncludes
  }

  assert.equal(arrangement, frame.tabArrangement)
  assert.equal(displayed, frame.tabArrangement)
  assert.deepEqual(leftColumn, [tabIds[0]])
  assert.deepEqual(rightColumn, [tabIds[1], tabIds[2]])
  assert.deepEqual(staleSlots, [tabIds[0], null, tabIds[2]])
  assert.equal(mapCalls, 0)
  assert.equal(filterCalls, 0)
  assert.equal(sliceCalls, 0)
  assert.equal(includesCalls, 0)
})
