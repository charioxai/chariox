// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { dropRoomView, roomViewLayout, type RoomWindow } from "./room-views.js"

test("dropRoomView and roomViewLayout avoid quadratic Array.prototype.includes scans", () => {
  const fromIds = Array.from({ length: 100 }, (_, i) => `v-${i}`)
  const win: RoomWindow = {
    panelSection: "v-0",
    secondaryFocusedView: "v-0",
    secondaryViewGroups: [
      { ids: [...fromIds], active: "v-0" },
      { ids: ["target-0"], active: "target-0" },
    ],
  }

  let includesCalls = 0
  const nativeIncludes = Array.prototype.includes
  Array.prototype.includes = function <T>(this: T[], searchElement: T, fromIndex?: number): boolean {
    if (this.length >= 50 || (this.length >= 2 && typeof this[0] === "string" && (this[0].startsWith("v-") || this[0].startsWith("g-")))) {
      includesCalls += 1
    }
    return nativeIncludes.call(this, searchElement, fromIndex)
  }

  try {
    const moved = dropRoomView(win, "v-0", 1, { wholeGroup: true })
    assert.equal(moved, true)
    assert.equal(win.secondaryViewGroups?.length, 1)
    assert.equal(win.secondaryViewGroups?.[0]?.ids.length, 101)
    assert.equal(win.secondaryViewGroups?.[0]?.active, "v-0")
    assert.equal(win.panelSection, "v-0")
    assert.ok(includesCalls <= 1, `dropRoomView should not scan moving.includes, got ${includesCalls} calls`)

    const layoutWin: RoomWindow = {
      panelSection: "g-11-4",
      secondaryFocusedView: "g-10-2",
      secondaryViewGroups: Array.from({ length: 12 }, (_, g) => ({
        ids: Array.from({ length: 5 }, (_, i) => `g-${g}-${i}`),
        active: `g-${g}-2`,
      })),
    }
    const views = [
      { id: "agents" },
      ...Array.from({ length: 12 }, (_, g) =>
        Array.from({ length: 5 }, (_, i) => ({ id: `g-${g}-${i}` }))).flat(),
    ]

    includesCalls = 0
    const groups = roomViewLayout(layoutWin, views)
    assert.equal(groups?.length, 12)
    assert.equal(groups?.[11]?.active, "g-11-4")
    assert.equal(layoutWin.secondaryFocusedView, "g-11-4")
    assert.equal(includesCalls, 0, `roomViewLayout should not call ids.includes per group, got ${includesCalls} calls`)
  } finally {
    Array.prototype.includes = nativeIncludes
  }
})
