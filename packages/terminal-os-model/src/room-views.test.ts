// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { arrangeRoomViews, type RoomWindow, closeRoomView, dropRoomView, mainRoomView, roomViewDropIntent, resizeRoomViewPair, roomViewLayout, roomViewSize, toggleSecondaryViewsFullScreen, viewGroup } from "./room-views.js"

const views = ["agents", "workflow", "workflows", "collaborators", "browser", "workspace", "history", "vault"].map(id => ({ id }))
function grouped(kind = "room"): RoomWindow {
  return { kind, panelSection: "browser", secondaryViewGroups: [{ ids: ["browser", "workspace", "history"], active: "browser" }] }
}
const ids = (win: RoomWindow) => (win.secondaryViewGroups ?? []).flatMap(group => group.ids)

for (const kind of ["room", "workflow"]) {
  test(kind + ": secondary full screen toggles without changing tabs or tiles", () => {
    const win = grouped(kind)
    arrangeRoomViews(win)
    win.panelSection = mainRoomView(win)
    const before = structuredClone(win.secondaryViewGroups)
    toggleSecondaryViewsFullScreen(win)
    roomViewLayout(win, views)
    assert.equal(win.secondaryViewsFullScreen, true)
    assert.deepEqual(win.secondaryViewGroups, before)
    toggleSecondaryViewsFullScreen(win)
    assert.equal(win.secondaryViewsFullScreen, false)
    assert.deepEqual(win.secondaryViewGroups, before)
  })

  test(kind + ": choosing main or closing all secondary views exits full screen", () => {
    const win = grouped(kind)
    toggleSecondaryViewsFullScreen(win)
    win.panelSection = mainRoomView(win)
    roomViewLayout(win, views)
    assert.equal(win.secondaryViewsFullScreen, false)
    toggleSecondaryViewsFullScreen(win)
    for (const id of [...ids(win)]) closeRoomView(win, id)
    roomViewLayout(win, views)
    assert.equal(win.secondaryViewsFullScreen, false)
    toggleSecondaryViewsFullScreen(win)
    assert.equal(win.secondaryViewsFullScreen, false)
  })

  test(kind + ": opening secondary views makes tabs; selecting main never hides them", () => {
    const win: RoomWindow = { kind, panelSection: mainRoomView({ kind }) }
    assert.equal(roomViewLayout(win, views), null)
    for (const id of ["browser", "collaborators", "vault"]) {
      win.panelSection = id
      roomViewLayout(win, views)
      assert.equal(win.secondaryViewGroups?.length, 1)
      assert.equal(win.secondaryViewGroups![0]!.active, id)
    }
    win.panelSection = mainRoomView(win)
    assert.equal(roomViewLayout(win, views)?.length, 1)
    assert.deepEqual(ids(win), ["browser", "collaborators", "vault"])
  })

  test(kind + ": arrange tiles only secondary views; newly opened views join the active tile", () => {
    const win = grouped(kind)
    roomViewLayout(win, views)
    arrangeRoomViews(win)
    assert.deepEqual(win.secondaryViewGroups!.map(group => group.ids), [["browser"], ["workspace"], ["history"]])
    win.panelSection = "workspace"
    roomViewLayout(win, views)
    win.panelSection = "vault"
    roomViewLayout(win, views)
    assert.deepEqual(viewGroup(win, "vault")?.ids, ["workspace", "vault"])
    assert.equal(win.secondaryViewGroups?.length, 3)
    assert.ok(!ids(win).includes(mainRoomView(win)))
  })

  test(kind + ": combining tiles removes the source tile without leaving a hole", () => {
    const win = grouped(kind)
    arrangeRoomViews(win)
    assert.equal(dropRoomView(win, "browser", 2), true)
    assert.deepEqual(win.secondaryViewGroups!.map(group => group.ids), [["workspace"], ["history", "browser"]])
    assert.equal(dropRoomView(win, "history", 0, { wholeGroup: true }), true)
    assert.deepEqual(ids(win), ["workspace", "history", "browser"])
    assert.equal(win.secondaryViewGroups?.length, 1)
    roomViewLayout(win, views)
    assert.equal(viewGroup(win, "history")?.active, "history")
  })

  test(kind + ": tabs can be detached and combined repeatedly without losing or duplicating views", () => {
    const win = grouped(kind)
    for (let i = 0; i < 20; i++) {
      const source = ["browser", "workspace", "history"][i % 3]
      assert.equal(dropRoomView(win, source, 0, { split: true }), true)
      assert.equal(win.secondaryViewGroups?.length, 2)
      assert.equal(dropRoomView(win, source, 0), true)
      assert.equal(win.secondaryViewGroups?.length, 1)
      assert.deepEqual(ids(win).sort(), ["browser", "history", "workspace"])
    }
  })

  test(kind + ": main view cannot be closed or grouped, and invalid drops do nothing", () => {
    const win = grouped(kind)
    const before = JSON.stringify(win)
    assert.equal(closeRoomView(win, mainRoomView(win)), false)
    assert.equal(dropRoomView(win, mainRoomView(win), 0), false)
    for (const tile of [-1, 0, 4, NaN]) assert.equal(dropRoomView(win, "browser", tile), false)
    assert.equal(roomViewDropIntent(win, "browser", -1, { split: true }), null)
    assert.equal(JSON.stringify(win), before)
  })

  test(kind + ": closing the last secondary view returns to main, and it stays closed", () => {
    const win = grouped(kind)
    arrangeRoomViews(win)
    for (const id of ["browser", "workspace", "history"]) {
      closeRoomView(win, id)
      roomViewLayout(win, views)
      assert.ok(!ids(win).includes(id))
      assert.ok(win.secondaryViewGroups?.every(group => group.ids.length))
    }
    assert.equal(win.panelSection, mainRoomView(win))
    assert.equal(roomViewLayout(win, views), null)
  })
}

test("removing a shared catalog entry removes it from every window layout", () => {
  const win = grouped()
  win.secondaryViewGroups?.push({ ids: ["vault"], active: "vault" })
  win.panelSection = "vault"
  roomViewLayout(win, views.filter((view) => view.id !== "vault"))
  assert.deepEqual(ids(win), ["browser", "workspace", "history"])
  assert.equal(win.panelSection, "agents")
})

test("resizing a pair keeps their total, stays within 12.5%..87.5% and starts from equal sizes", () => {
  const win: RoomWindow = { kind: "room" }
  assert.equal(roomViewSize(win, "main"), 1)
  assert.equal(resizeRoomViewPair(win, "main", "secondary", 0.3), 0.3)
  assert.equal(roomViewSize(win, "main") + roomViewSize(win, "secondary"), 2)
  assert.equal(resizeRoomViewPair(win, "main", "secondary", 0), 0.125)
  assert.equal(resizeRoomViewPair(win, "main", "secondary", 2), 0.875)
  win.viewSplitSizes = { main: Number.NaN, secondary: -1 }
  assert.equal(roomViewSize(win, "main"), 1)
  assert.equal(roomViewSize(win, "secondary"), 1)
})
