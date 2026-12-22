// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { tileLeaves } from "./desktop-tiling.js"
import { activeDesk, addDesk, focusWindow, addWindowTab, initialShellState, openWindow, selectWindowTab, switchDesk, type ShellState } from "./shell-state.js"
import {
  closeOtherMachineWindows,
  closeRoomWindows,
  closeWindowTab,
  desktopLayout,
  detachWindowTab,
  floatWindow,
  focusAdjacentWindow,
  minimumFloatSize,
  minimizeWindow,
  moveActiveTabToAdjacentWindow,
  moveWindowInTiling,
  moveWindowTab,
  nudgeFloatingWindow,
  openOrRevealRoomWindow,
  resizeSplit,
  revealWindow,
  selectAdjacentWindowTab,
  setFloatRect,
  swapWindows,
  tileWindow,
  toggleWindowFloat,
  toggleWindowMaximized,
  visibleWindowOrder,
} from "./window-arrangement.js"
import { switchShellMachine } from "./machine-windows.js"
import { activeTabForFrame, tabsForFrame } from "./window-tabs.js"

function withWindows(titles: string[], kernels: string[] = []): ShellState {
  let state = initialShellState()
  titles.forEach((title, index) => { state = openWindow(state, { id: "", title, kernelId: kernels[index] ?? "kernel-a" }) })
  return state
}
const ids = (state: ShellState) => activeDesk(state).windows.map(frame => frame.id)
const leaves = (state: ShellState) => tileLeaves(activeDesk(state).tiling).map(leaf => leaf.id)

test("a floating window leaves the tiling and the others fill its tile", () => {
  const state = withWindows(["a", "b", "c"])
  const [a, b, c] = ids(state) as [string, string, string]
  const floated = floatWindow(state, b)
  assert.deepEqual(leaves(floated).sort(), [a, c].sort())
  assert.ok(activeDesk(floated).windows.find(frame => frame.id === b)?.float)
  assert.equal(activeDesk(floated).focusedWindowId, b)
  assert.equal(tileLeaves(activeDesk(floated).tiling).reduce((area, leaf) => area + leaf.w * leaf.h, 0), 1)
})

test("tiling a floating window gives it a tile again", () => {
  const state = floatWindow(withWindows(["a", "b"]), "window-2")
  const tiled = tileWindow(state, "window-2")
  assert.equal(activeDesk(tiled).windows.find(frame => frame.id === "window-2")?.float, undefined)
  assert.equal(leaves(tiled).length, 2)
})

test("toggling float and tile twice returns to a tiling that holds every window", () => {
  const twice = toggleWindowFloat(toggleWindowFloat(withWindows(["a", "b", "c"]), "window-2"), "window-2")
  assert.deepEqual(leaves(twice).sort(), ids(twice).sort())
})

test("a window opened while another floats is tiled, not floating", () => {
  const state = openWindow(floatWindow(withWindows(["a"]), "window-1"), { id: "", title: "b" })
  assert.equal(leaves(state).length, 1)
  assert.equal(activeDesk(state).windows.at(-1)?.float, undefined)
})

test("floating windows cascade so none covers another exactly", () => {
  let state = withWindows(["a", "b", "c"])
  for (const id of ids(state)) state = floatWindow(state, id)
  const origins = activeDesk(state).windows.map(frame => `${frame.float!.x},${frame.float!.y}`)
  assert.equal(new Set(origins).size, 3)
})

test("a floating rectangle stays inside the Desktop and above the minimum size", () => {
  const state = floatWindow(withWindows(["a"]), "window-1")
  const moved = setFloatRect(state, "window-1", { x: 0.9, y: -0.3, w: 0.5, h: 0.01 })
  const rect = activeDesk(moved).windows[0]!.float!
  assert.ok(rect.x + rect.w <= 1 + 1e-9 && rect.x >= 0)
  assert.ok(rect.y >= 0 && rect.y + rect.h <= 1 + 1e-9)
  assert.equal(rect.h, minimumFloatSize)
})

test("setting or nudging the rectangle of a tiled window changes nothing", () => {
  const state = withWindows(["a"])
  assert.equal(setFloatRect(state, "window-1", { x: 0, y: 0, w: 0.5, h: 0.5 }).desks[0]!.windows[0]!.float, undefined)
  assert.equal(nudgeFloatingWindow(state, "window-1", { x: 0.1 }), state)
})

test("focusing a floating window raises it above the others", () => {
  let state = withWindows(["a", "b"])
  state = floatWindow(floatWindow(state, "window-1"), "window-2")
  assert.deepEqual(desktopLayout(activeDesk(state), { compact: false }).floats.map(item => item.id), ["window-1", "window-2"])
  state = focusAdjacentWindow(state, -1)
  assert.equal(activeDesk(state).focusedWindowId, "window-1")
  assert.deepEqual(desktopLayout(activeDesk(state), { compact: false }).floats.map(item => item.id), ["window-2", "window-1"])
})

test("keyboard focus walks the tiles in order, then the floating windows, and stops at the ends", () => {
  let state = withWindows(["a", "b", "c"])
  state = floatWindow(state, "window-1")
  const order = visibleWindowOrder(activeDesk(state))
  assert.deepEqual(order, [...leaves(state), "window-1"])
  state = focusAdjacentWindow(state, 1)
  assert.equal(activeDesk(state).focusedWindowId, "window-1", "focus is already on the last window")
  state = focusAdjacentWindow(state, -1)
  assert.equal(activeDesk(state).focusedWindowId, order[1])
})

test("a minimized window has no tile and no focus; revealing it returns both", () => {
  let state = withWindows(["a", "b"])
  state = minimizeWindow(state, "window-2")
  assert.deepEqual(leaves(state), ["window-1"])
  assert.equal(activeDesk(state).focusedWindowId, "window-1")
  assert.deepEqual(visibleWindowOrder(activeDesk(state)), ["window-1"])
  state = revealWindow(state, "window-2")
  assert.equal(leaves(state).length, 2)
  assert.equal(activeDesk(state).focusedWindowId, "window-2")
})

test("window tabs move between windows whatever kernel they show", () => {
  let state = withWindows(["a", "b"], ["kernel-a", "kernel-b"])
  state = moveWindowTab(state, "window-2", "window-2", "window-1")
  const [target] = activeDesk(state).windows
  assert.deepEqual(tabsForFrame(target!).map(tab => tab.kernelId), ["kernel-a", "kernel-b"])
  assert.equal(activeDesk(state).windows.length, 1, "the emptied window closed")
  assert.deepEqual(leaves(state), ["window-1"])
  assert.equal(activeDesk(state).focusedWindowId, "window-1")
})

test("moving one of several tabs leaves the source window open", () => {
  let state = withWindows(["a", "b"])
  state = addWindowTab(state, "window-1", { id: "", title: "a2" })
  const second = activeDesk(state).windows[0]!.tabs![1]!.id
  state = moveWindowTab(state, "window-1", second, "window-2")
  assert.equal(activeDesk(state).windows.length, 2)
  assert.equal(tabsForFrame(activeDesk(state).windows[0]!).length, 1)
  assert.equal(tabsForFrame(activeDesk(state).windows[1]!).length, 2)
  assert.equal(activeDesk(state).windows[1]!.activeTabId, second)
})

test("moving a tab into its own window changes nothing", () => {
  const state = withWindows(["a"])
  assert.equal(moveWindowTab(state, "window-1", "window-1", "window-1"), state)
})

test("the keyboard moves the active tab to the next window and back", () => {
  let state = withWindows(["a", "b"])
  state = addWindowTab(state, "window-1", { id: "", title: "a2" })
  state = moveActiveTabToAdjacentWindow(state, 1)
  assert.equal(tabsForFrame(activeDesk(state).windows[1]!).length, 2)
  state = moveActiveTabToAdjacentWindow(state, -1)
  assert.equal(tabsForFrame(activeDesk(state).windows[0]!).length, 2)
})

test("with one window there is nowhere to move a tab", () => {
  const state = addWindowTab(withWindows(["a"]), "window-1", { id: "", title: "a2" })
  assert.equal(moveActiveTabToAdjacentWindow(state, 1), state)
})

test("detaching a tab makes a tiled window of its own, and a lone tab stays", () => {
  let state = addWindowTab(withWindows(["a"]), "window-1", { id: "", title: "a2" })
  const second = activeDesk(state).windows[0]!.tabs![1]!.id
  state = detachWindowTab(state, "window-1", second)
  assert.equal(activeDesk(state).windows.length, 2)
  assert.equal(leaves(state).length, 2)
  assert.equal(activeDesk(state).focusedWindowId, second)
  assert.equal(detachWindowTab(state, second, second), state)
})

test("closing one tab keeps the window; closing the last tab closes it", () => {
  let state = addWindowTab(withWindows(["a"]), "window-1", { id: "", title: "a2" })
  const [first, second] = activeDesk(state).windows[0]!.tabs!.map(tab => tab.id) as [string, string]
  state = closeWindowTab(state, "window-1", second)
  assert.equal(activeDesk(state).windows[0]!.activeTabId, first)
  state = closeWindowTab(state, "window-1", first)
  assert.equal(activeDesk(state).windows.length, 0)
  assert.deepEqual(leaves(state), [])
})

test("closing a Room's windows takes its tabs from every Desk and leaves the other Rooms and the active Desk alone", () => {
  const room = (roomId: string, kind = "room") => ({ id: "", title: roomId, kind, kernel: "k1", roomId })
  let state = openWindow(initialShellState(), room("a"))
  state = addWindowTab(state, "window-1", room("b"))
  state = addWindowTab(state, "window-1", room("a", "workflow"))
  state = openWindow(state, room("c"))
  const first = state.activeDeskId
  state = switchDesk(addDesk(state), addDesk(state).desks.at(-1)!.id)
  state = openWindow(state, room("a"))
  const second = state.activeDeskId
  state = switchDesk(state, first)
  const closed = closeRoomWindows(state, "k1", "a")
  assert.equal(closed.activeDeskId, first, "the Desk in front stays in front")
  const titles = (deskId: string) => closed.desks.find(desk => desk.id === deskId)!.windows.flatMap(frame => tabsForFrame(frame).map(tab => tab.title))
  assert.deepEqual(titles(first), ["b", "c"])
  assert.deepEqual(titles(second), [])
  assert.equal(closeRoomWindows(closed, "k1", "a").desks.length, closed.desks.length)
  assert.deepEqual(closeRoomWindows(state, "k2", "a"), state, "another kernel's Room of the same id is not touched")
})

test("closing the other machines' windows takes them from every Desk, put away or maximized, and leaves this machine's", () => {
  const room = (kernel: string, roomId: string) => ({ id: "", title: `${kernel} ${roomId}`, kind: "room", kernel, roomId })
  let state = openWindow(initialShellState(), room("k1", "a"))
  state = addWindowTab(state, "window-1", room("k2", "a"))
  state = openWindow(state, { id: "", title: "Settings", kind: "feature", feature: { id: "settings" } })
  state = switchShellMachine(state, "k2")
  state = openWindow(state, { id: "", title: "k2 Files", kind: "feature", feature: { id: "files" }, kernel: "k2" })
  const first = state.activeDeskId
  state = switchDesk(addDesk(state), addDesk(state).desks.at(-1)!.id)
  state = openWindow(state, room("k2", "b"))
  state = toggleWindowMaximized(state, activeDesk(state).windows[0]!.id)
  const second = state.activeDeskId
  const closed = closeOtherMachineWindows(switchDesk(state, first), "k1")
  const titles = (deskId: string) => closed.desks.find(desk => desk.id === deskId)!.windows.flatMap(frame => tabsForFrame(frame).map(tab => tab.title))
  assert.equal(closed.activeDeskId, first)
  assert.deepEqual(titles(first), ["k1 a", "Settings"])
  assert.deepEqual(titles(second), [])
  assert.deepEqual(closed.desks.map(desk => desk.activeMachineId), closed.desks.map(() => "k1"))
  assert.equal(JSON.stringify(closed).includes("k2"), false, "nothing of the other machine stays saved")
  assert.equal(closeOtherMachineWindows(closed, "k1"), closed)
})

test("keyboard tab selection walks the window's tabs", () => {
  let state = addWindowTab(withWindows(["a"]), "window-1", { id: "", title: "a2" })
  const [first, second] = activeDesk(state).windows[0]!.tabs!.map(tab => tab.id) as [string, string]
  state = selectAdjacentWindowTab(state, -1)
  assert.equal(activeDesk(state).windows[0]!.activeTabId, first)
  state = selectAdjacentWindowTab(state, 1)
  assert.equal(activeDesk(state).windows[0]!.activeTabId, second)
})

test("a split resizes within the limits that keep every tile usable", () => {
  const state = withWindows(["a", "b"])
  const wider = resizeSplit(state, "", 0.7)
  assert.equal(tileLeaves(activeDesk(wider).tiling)[0]!.w, 0.7)
  const extreme = resizeSplit(state, "", 0.99)
  assert.ok(tileLeaves(activeDesk(extreme).tiling)[1]!.w * 1 >= 1 / 8 - 1e-9)
})

test("tiles swap places, and a floating window does not take part", () => {
  const state = withWindows(["a", "b", "c"])
  const before = leaves(state)
  const swapped = swapWindows(state, before[0]!, before[2]!)
  assert.deepEqual(leaves(swapped), [before[2], before[1], before[0]])
  const floated = floatWindow(state, before[2]!)
  assert.equal(JSON.stringify(swapWindows(floated, before[0]!, before[2]!).desks), JSON.stringify(floated.desks))
})

test("the keyboard moves the focused tile one place", () => {
  let state = withWindows(["a", "b", "c"])
  state = focusAdjacentWindow(focusAdjacentWindow(state, -1), -1)
  const first = activeDesk(state).focusedWindowId!
  assert.equal(leaves(state)[0], first)
  const moved = moveWindowInTiling(state, 1)
  assert.equal(leaves(moved)[1], first)
})

test("a compact screen shows one window, the focused one, whole", () => {
  const state = withWindows(["a", "b", "c"])
  const layout = desktopLayout(activeDesk(state), { compact: true })
  assert.deepEqual(layout.tiles.map(item => item.id), ["window-3"])
  assert.deepEqual(layout.tiles[0]!.rect, { x: 0, y: 0, w: 1, h: 1 })
  assert.equal(layout.splits.length, 0)
  const second = focusAdjacentWindow(state, -1)
  assert.deepEqual(desktopLayout(activeDesk(second), { compact: true }).tiles.map(item => item.id), [activeDesk(second).focusedWindowId])
})

test("a compact screen falls back to the latest window when none is focused", () => {
  const state = minimizeWindow(withWindows(["a", "b"]), "window-2")
  assert.deepEqual(desktopLayout(activeDesk(state), { compact: true }).tiles.map(item => item.id), ["window-1"])
  assert.deepEqual(desktopLayout(activeDesk(initialShellState()), { compact: true }).tiles, [])
})

for (const placement of ["float", "minimized"] as const) {
  test(`restoring a ${placement} window at tile capacity focuses its surviving frame`, () => {
    let state = initialShellState()
    const full = activeDesk(state)
    full.windows = Array.from({ length: 9 }, (_, i) => ({ id: `window-${i + 1}`, title: `tile-${i}` }))
    full.tiling = { axis: "x", first: { axis: "y", first: { axis: "x", first: { id: "window-1" }, second: { id: "window-2" } }, second: { axis: "x", first: { id: "window-3" }, second: { id: "window-4" } } }, second: { axis: "y", first: { axis: "x", first: { id: "window-5" }, second: { id: "window-6" } }, second: { axis: "x", first: { id: "window-7" }, second: { id: "window-8" } } } }
    const ninth = full.windows[8]!
    if (placement === "float") ninth.float = { x: 0, y: 0, w: 0.5, h: 0.5 }
    else ninth.minimized = true
    full.focusedWindowId = ninth.id
    state = placement === "float" ? tileWindow(state, ninth.id) : revealWindow(state, ninth.id)
    const desk = activeDesk(state)
    const survivor = desk.windows.find(frame => tabsForFrame(frame).some(tab => tab.title === "tile-8"))!
    assert.ok(survivor)
    assert.equal(desk.focusedWindowId, survivor.id)
    assert.equal(tabsForFrame(survivor).find(tab => tab.id === survivor.activeTabId)?.title, "tile-8")
    assert.equal(desk.windows.length, 8)
  })
}

test("moving the sole tab into a minimized window reveals and focuses the destination", () => {
  let state = minimizeWindow(withWindows(["source", "destination"]), "window-2")
  state = moveWindowTab(state, "window-1", "window-1", "window-2")
  const desk = activeDesk(state)
  assert.equal(desk.windows.length, 1)
  assert.ok(!desk.windows[0]!.minimized)
  assert.equal(desk.focusedWindowId, "window-2")
  assert.deepEqual(leaves(state), ["window-2"])
  assert.equal(tabsForFrame(desk.windows[0]!).find(tab => tab.id === desk.windows[0]!.activeTabId)?.title, "source")
})

test("a floating tab moved and detached opens tiled without its old frame rectangle", () => {
  let state = floatWindow(withWindows(["a", "b"]), "window-2")
  state = moveWindowTab(state, "window-2", "window-2", "window-1")
  state = detachWindowTab(state, "window-1", "window-2")
  const frame = activeDesk(state).windows.find(candidate => candidate.title === "b")!
  assert.ok(frame)
  assert.equal(frame.float, undefined)
  assert.ok(leaves(state).includes(frame.id))
})

test("a tab dragged within its own window's header takes its new place in the strip", () => {
  let state = withWindows(["a"])
  state = addWindowTab(state, "window-1", { id: "", title: "a2" })
  state = addWindowTab(state, "window-1", { id: "", title: "a3" })
  const [first, second, third] = activeDesk(state).windows[0]!.tabs!.map(tab => tab.id) as [string, string, string]
  const reordered = moveWindowTab(state, "window-1", third, "window-1", first)
  assert.deepEqual(activeDesk(reordered).windows[0]!.tabs!.map(tab => tab.id), [third, first, second])
  assert.equal(activeDesk(reordered).windows[0]!.activeTabId, third)
  assert.equal(moveWindowTab(state, "window-1", third, "window-1", null), state, "dropped back at the end where it was: nothing changes")
  assert.equal(moveWindowTab(state, "window-1", first, "window-1", second), state, "dropped before its own neighbour: nothing changes")
})

test("a tab dropped on another window's body leaves its window and takes a tile beside that window", () => {
  let state = withWindows(["a", "b", "c"])
  state = addWindowTab(state, "window-1", { id: "", title: "a2" })
  const moved = activeDesk(state).windows[0]!.tabs![1]!.id
  const beside = detachWindowTab(state, "window-1", moved, "window-3")
  const desk = activeDesk(beside)
  assert.equal(desk.windows.length, 4)
  assert.equal(tabsForFrame(desk.windows.find(frame => frame.id === "window-1")!).length, 1, "the source keeps its other tab")
  const detached = desk.windows.find(frame => tabsForFrame(frame).some(tab => tab.id === moved) && frame.id !== "window-1")!
  assert.equal(desk.focusedWindowId, detached.id)
  const order = leaves(beside)
  assert.equal(order.length, 4)
  assert.equal(Math.abs(order.indexOf(detached.id) - order.indexOf("window-3")), 1, "the new tile sits next to the one it was dropped on")
})

test("a window's only tab dropped beside another window moves its tile there", () => {
  const state = withWindows(["a", "b", "c"])
  const before = leaves(state)
  const after = detachWindowTab(state, "window-1", "window-1", "window-3")
  assert.equal(activeDesk(after).windows.length, 3)
  assert.equal(Math.abs(leaves(after).indexOf("window-1") - leaves(after).indexOf("window-3")), 1)
  assert.notDeepEqual(leaves(after), before)
  assert.equal(detachWindowTab(state, "window-1", "window-1", "window-1"), state, "beside itself changes nothing")
})

const roomTab = (roomId: string, kernel = "kernel-a") => ({ id: "", title: roomId, kind: "room", kernel, roomId })

test("opening a Room that has a window on the Desk brings that window forward instead of adding a second", () => {
  let state = openWindow(initialShellState(), roomTab("alpha"))
  state = openWindow(state, roomTab("beta"))
  const alpha = activeDesk(state).windows[0]!.id
  state = minimizeWindow(state, alpha)
  state = openOrRevealRoomWindow(state, roomTab("alpha"))
  const desk = activeDesk(state)
  assert.equal(desk.windows.length, 2)
  assert.equal(desk.focusedWindowId, alpha)
  assert.equal(desk.windows.find(frame => frame.id === alpha)?.minimized, undefined)
})

test("a Room open in another tab is selected, and another kernel's Room of the same id is a different Room", () => {
  let state = openWindow(initialShellState(), roomTab("alpha"))
  const window = activeDesk(state).windows[0]!.id
  state = addWindowTab(state, window, roomTab("beta"))
  state = selectWindowTab(state, window, tabsForFrame(activeDesk(state).windows[0]!)[0]!.id)
  state = openOrRevealRoomWindow(state, roomTab("beta"))
  assert.equal(activeTabForFrame(activeDesk(state).windows[0]!).roomId, "beta")
  assert.equal(activeDesk(state).windows.length, 1)
  state = openOrRevealRoomWindow(state, roomTab("beta", "kernel-b"))
  assert.equal(activeDesk(state).windows.length, 2)
})


test("review: moving focus away clears maximization before the window is focused again", () => {
  const initial = withWindows(["a", "b"])
  const [a, b] = ids(initial) as [string, string]
  for (const move of [(s: ShellState) => focusWindow(s, b), (s: ShellState) => revealWindow(s, b), (s: ShellState) => focusAdjacentWindow(s, 1)]) {
    const maximized = toggleWindowMaximized(initial, a)
    const moved = move(maximized)
    assert.equal(activeDesk(moved).windows.find(window => window.id === a)?.maximized, false)
    const returned = focusWindow(moved, a)
    assert.equal(desktopLayout(activeDesk(returned), { compact: false }).tiles.length, 2)
  }
})


test("review: minimizing and revealing a maximized window restores its maximized layout", () => {
  const initial = withWindows(["a", "b"])
  const [a, b] = ids(initial) as [string, string]
  let state = minimizeWindow(toggleWindowMaximized(initial, a), a)
  assert.equal(activeDesk(state).focusedWindowId, b)
  assert.equal(activeDesk(state).windows.find(frame => frame.id === a)?.maximized, true)
  state = focusWindow(state, b)
  state = revealWindow(state, a)
  assert.equal(activeDesk(state).focusedWindowId, a)
  assert.equal(activeDesk(state).windows.find(frame => frame.id === a)?.maximized, true)
  assert.deepEqual(desktopLayout(activeDesk(state), { compact: false }).tiles.map(tile => tile.id), [a])
})
