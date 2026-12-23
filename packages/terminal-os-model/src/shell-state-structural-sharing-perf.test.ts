// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { setFilesLocation } from "./files-location.js"
import { setFilesSplit } from "./files-split.js"
import { retitleWindowTab, selectWindowPromptTarget } from "./prompt-context.js"
import { openRoomView, removeRoomView, requestRoomBrowserPage, selectRoomSubAgent, selectRoomView, selectRoomWorkflow, setRoomSubAgents, setWorkflowSurface, showWorkflowRun, takeRoomBrowserPage } from "./room-view-state.js"
import { activateWindowTab, addDesk, addWindowTab, closeWindow, focusWindow, initialShellState, openWindow, selectWindowTab, switchDesk, updatedActiveDesk } from "./shell-state.js"
import { arrangeWindowTabs } from "./tab-arrangement.js"
import { bringTabForward, closeWindowTab, detachWindowTab, floatWindow, focusAdjacentWindow, minimizeWindow, moveWindowTab, resizeSplit, revealWindow, selectAdjacentWindowTab, setFloatRect, swapWindows, tileWindow, toggleWindowMaximized } from "./window-arrangement.js"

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

test("1394 Wave 120: focusWindow, selectWindowTab, revealWindow, and bringTabForward share untouched frames and inactive Desks with 0 structuredClone calls", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "t-1", kind: "room", kernel: "k-1", roomId: "room-a", title: "Room A" })
  const win1 = state.desks[0]!.windows[0]!.id
  state = addWindowTab(state, win1, { id: "t-2", kind: "settings", kernel: "k-1", title: "Settings" })
  state = openWindow(state, { id: "t-3", kind: "files", kernel: "k-1", title: "Files" })
  const win2 = state.desks[0]!.windows[1]!.id
  state = addDesk(state)
  state = openWindow(state, { id: "t-4", kind: "room", kernel: "k-1", roomId: "room-b", title: "Room B" })
  state = switchDesk(state, state.desks[0]!.id)

  const desk1Before = state.desks[1]!
  const win2Before = state.desks[0]!.windows[1]!
  const firstTabId = state.desks[0]!.windows[0]!.tabs![0]!.id
  const secondTabId = state.desks[0]!.windows[0]!.tabs![1]!.id

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((...args: Parameters<typeof structuredClone>) => {
    clones += 1
    return realClone(...args)
  }) as typeof structuredClone

  try {
    const focused = focusWindow(state, win1)
    assert.equal(clones, 0, `expected 0 structuredClone calls in focusWindow, got ${clones}`)
    assert.equal(focused.desks[1] === desk1Before, true, "focusWindow must preserve inactive Desk reference")
    assert.equal(focused.desks[0]!.windows[1] === win2Before, true, "focusWindow must preserve sibling WindowFrame reference")
    assert.equal(focused.desks[0]!.focusedWindowId, win1)

    const selected = selectWindowTab(focused, win1, firstTabId)
    assert.equal(clones, 0, `expected 0 structuredClone calls in selectWindowTab, got ${clones}`)
    assert.equal(selected.desks[1] === desk1Before, true, "selectWindowTab must preserve inactive Desk reference")
    assert.equal(selected.desks[0]!.windows[1] === win2Before, true, "selectWindowTab must preserve sibling WindowFrame reference")
    assert.equal(selected.desks[0]!.windows[0]!.activeTabId, firstTabId)

    const revealed = revealWindow(selected, win2)
    assert.equal(clones, 0, `expected 0 structuredClone calls in already-visible revealWindow, got ${clones}`)
    assert.equal(revealed.desks[1] === desk1Before, true, "revealWindow fast path must preserve inactive Desk reference")
    assert.equal(revealed.desks[0]!.windows[0] === selected.desks[0]!.windows[0], true, "revealWindow fast path must preserve sibling WindowFrame reference")
    assert.equal(revealed.desks[0]!.focusedWindowId, win2)

    const brought = bringTabForward(revealed, win1, secondTabId)
    assert.equal(clones, 0, `expected 0 structuredClone calls in already-visible bringTabForward, got ${clones}`)
    assert.equal(brought.desks[1] === desk1Before, true, "bringTabForward must preserve inactive Desk reference")
    assert.equal(brought.desks[0]!.windows[1] === revealed.desks[0]!.windows[1], true, "bringTabForward must preserve sibling WindowFrame reference")
    assert.equal(brought.desks[0]!.focusedWindowId, win1)
    assert.equal(brought.desks[0]!.windows[0]!.activeTabId, secondTabId)

    // Verify focusing another window still clears maximization on the previously maximized sibling.
    const maxed = toggleWindowMaximized(brought, win1)
    clones = 0
    const unmaxed = focusWindow(maxed, win2)
    assert.equal(clones, 0, `expected 0 structuredClone calls when clearing sibling maximized, got ${clones}`)
    assert.equal(unmaxed.desks[0]!.windows[0]!.maximized, false)
    assert.equal(unmaxed.desks[0]!.focusedWindowId, win2)
  } finally {
    globalThis.structuredClone = realClone
  }
})

test("1394 Wave 123: room-view-state and prompt-context updaters preserve sibling frames and inactive Desks with 0 structuredClone calls", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "t-1", kind: "room", kernel: "k-1", roomId: "room-a", title: "Room A" })
  const winRoom = state.desks[0]!.windows[0]!.id
  state = openWindow(state, { id: "t-2", kind: "files", kernel: "k-1", title: "Files" })
  state = addDesk(state)
  state = openWindow(state, { id: "t-3", kind: "room", kernel: "k-1", roomId: "room-b", title: "Room B" })
  state = switchDesk(state, state.desks[0]!.id)

  const desk1Before = state.desks[1]!
  const siblingFilesBefore = state.desks[0]!.windows[1]!

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((...args: Parameters<typeof structuredClone>) => {
    clones += 1
    return realClone(...args)
  }) as typeof structuredClone

  try {
    let next = selectRoomView(state, winRoom, winRoom, "workflows")
    next = openRoomView(next, winRoom, winRoom, "files")
    next = removeRoomView(next, winRoom, winRoom, "files")
    next = setRoomSubAgents(next, winRoom, winRoom, [{ id: "sa-1", name: "Worker", word: "running" }])
    next = selectRoomSubAgent(next, winRoom, winRoom, "sa-1")
    next = selectWindowPromptTarget(next, winRoom, winRoom, "promptAgentId", "agent-7")
    next = retitleWindowTab(next, winRoom, winRoom, "Room A Renamed")
    next = selectRoomWorkflow(next, winRoom, winRoom, "wf-1")
    next = setWorkflowSurface(next, winRoom, winRoom, "live")
    next = showWorkflowRun(next, winRoom, winRoom, "wf-1", "run-9")
    next = requestRoomBrowserPage(next, "k-1", "room-a", { tabId: "bt-1", generation: 2 })
    next = takeRoomBrowserPage(next, winRoom, winRoom)

    assert.equal(clones, 0, `expected 0 structuredClone calls across Room/prompt updates, got ${clones}`)
    assert.equal(next.desks[1] === desk1Before, true, "inactive Desk reference must be preserved")
    assert.equal(next.desks[0]!.windows[1] === siblingFilesBefore, true, "sibling WindowFrame reference must be preserved")
    assert.equal(next.desks[0]!.windows[0]!.title, "Room A Renamed")
    assert.equal(next.desks[0]!.windows[0]!.promptAgentId, "agent-7")
    assert.equal(next.desks[0]!.windows[0]!.workflowRunId, "run-9")
    assert.equal(next.desks[0]!.windows[0]!.browserPage, undefined)
  } finally {
    globalThis.structuredClone = realClone
  }
})

test("1394 Wave 129: openWindow, minimizeWindow, revealWindow, closeWindow, and Files updaters preserve sibling frames and inactive Desks without Desk structuredClone", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "t-1", kind: "room", kernel: "k-1", roomId: "room-a", title: "Room A" })
  const winRoom = state.desks[0]!.windows[0]!.id
  state = openWindow(state, { id: "t-2", kind: "files", kernel: "k-1", title: "Files" })
  const winFiles = state.desks[0]!.windows[1]!.id
  state = addDesk(state)
  state = openWindow(state, { id: "t-3", kind: "settings", kernel: "k-1", title: "Settings" })
  state = switchDesk(state, state.desks[0]!.id)

  const desk1Before = state.desks[1]!
  const roomFrameBefore = state.desks[0]!.windows[0]!
  const filesFrameBefore = state.desks[0]!.windows[1]!

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((...args: Parameters<typeof structuredClone>) => {
    clones += 1
    return realClone(...args)
  }) as typeof structuredClone

  try {
    const split = setFilesSplit(state, winFiles, winFiles, 0.42)
    const located = setFilesLocation(split, winFiles, winFiles, {
      kernel: "k-1" as never,
      folder: "/tmp",
      view: "finder",
      mode: "list",
      treeRoot: "/",
      expanded: ["/"],
      active: null,
      tabs: [],
    })
    assert.equal(clones, 0, `expected 0 structuredClone calls in Files updaters, got ${clones}`)
    assert.equal(located.desks[1] === desk1Before, true)
    assert.equal(located.desks[0]!.windows[0] === roomFrameBefore, true)
    assert.equal(located.desks[0]!.windows[1]!.filesSplit, 0.42)

    const opened = openWindow(located, { id: "t-4", kind: "contacts", kernel: "k-1", title: "Contacts" })
    const winContacts = opened.desks[0]!.windows[2]!.id
    assert.equal(clones, 1, `openWindow may clone only the incoming tab, got ${clones}`)
    assert.equal(opened.desks[1] === desk1Before, true)
    assert.equal(opened.desks[0]!.windows[0] === roomFrameBefore, true, "openWindow must preserve existing sibling WindowFrame references")
    assert.equal(opened.desks[0]!.windows[1] === located.desks[0]!.windows[1], true)

    clones = 0
    const minimized = minimizeWindow(opened, winContacts)
    assert.equal(clones, 0, `minimizeWindow must run 0 structuredClone calls, got ${clones}`)
    assert.equal(minimized.desks[1] === desk1Before, true)
    assert.equal(minimized.desks[0]!.windows[0] === roomFrameBefore, true)
    assert.equal(minimized.desks[0]!.windows[2]!.minimized, true)

    const revealed = revealWindow(minimized, winContacts)
    assert.equal(clones, 0, `revealWindow from minimized must run 0 structuredClone calls, got ${clones}`)
    assert.equal(revealed.desks[1] === desk1Before, true)
    assert.equal(revealed.desks[0]!.windows[0] === roomFrameBefore, true)
    assert.equal(revealed.desks[0]!.windows[2]!.minimized, undefined)
    assert.equal(revealed.desks[0]!.focusedWindowId, winContacts)

    const closed = closeWindow(revealed, winContacts)
    assert.equal(clones, 0, `closeWindow must run 0 structuredClone calls, got ${clones}`)
    assert.equal(closed.desks[1] === desk1Before, true)
    assert.equal(closed.desks[0]!.windows[0] === roomFrameBefore, true)
    assert.equal(closed.desks[0]!.windows.length, 2)
    assert.equal(filesFrameBefore.filesSplit, undefined, "previous state must remain unmutated")
    assert.equal(winRoom, closed.desks[0]!.windows[0]!.id)
  } finally {
    globalThis.structuredClone = realClone
  }
})

test("1394 Wave 130: addWindowTab, closeWindowTab, selectAdjacentWindowTab, focusAdjacentWindow, toggleWindowMaximized, swapWindows, and arrangeWindowTabs preserve sibling frames without Desk structuredClone", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "t-1", kind: "room", kernel: "k-1", roomId: "room-a", title: "Room A" })
  const winRoom = state.desks[0]!.windows[0]!.id
  state = openWindow(state, { id: "t-2", kind: "files", kernel: "k-1", title: "Files" })
  const winFiles = state.desks[0]!.windows[1]!.id
  state = addDesk(state)
  state = openWindow(state, { id: "t-3", kind: "settings", kernel: "k-1", title: "Settings" })
  state = switchDesk(state, state.desks[0]!.id)

  const desk1Before = state.desks[1]!
  const filesFrameBefore = state.desks[0]!.windows[1]!

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((...args: Parameters<typeof structuredClone>) => {
    clones += 1
    return realClone(...args)
  }) as typeof structuredClone

  try {
    const withTab = addWindowTab(state, winRoom, { id: "t-4", kind: "settings", kernel: "k-1", title: "Settings Tab" })
    assert.equal(clones, 1, `addWindowTab may clone only the incoming tab, got ${clones}`)
    assert.equal(withTab.desks[1] === desk1Before, true)
    assert.equal(withTab.desks[0]!.windows[1] === filesFrameBefore, true, "addWindowTab must preserve sibling WindowFrame")

    clones = 0
    const nextTab = selectAdjacentWindowTab(withTab, 1)
    const arranged = arrangeWindowTabs(nextTab, winRoom, {
      preset: "split-2",
      left: 1,
      right: 1,
      slots: [nextTab.desks[0]!.windows[0]!.tabs![0]!.id, nextTab.desks[0]!.windows[0]!.tabs![1]!.id],
    })
    const maxed = toggleWindowMaximized(arranged, winRoom)
    const unmaxed = toggleWindowMaximized(maxed, winRoom)
    const swapped = swapWindows(unmaxed, winRoom, winFiles)
    const focusedAdj = focusAdjacentWindow(swapped, 1)
    const addedTabId = focusedAdj.desks[0]!.windows[0]!.tabs![1]!.id
    const closedTab = closeWindowTab(focusedAdj, winRoom, addedTabId)

    assert.equal(clones, 0, `expected 0 structuredClone calls across tab/layout ops, got ${clones}`)
    assert.equal(closedTab.desks[1] === desk1Before, true)
    assert.equal(arranged.desks[0]!.windows[1] === filesFrameBefore, true, "arrangeWindowTabs must preserve sibling WindowFrame")
    assert.equal(maxed.desks[0]!.windows[1] === filesFrameBefore, true, "toggleWindowMaximized must preserve non-maximized sibling WindowFrame")
    assert.equal(swapped.desks[0]!.windows[1] === filesFrameBefore, true, "swapWindows must preserve all WindowFrame references")
    assert.equal(closedTab.desks[0]!.windows[0]!.tabs!.length, 1)
  } finally {
    globalThis.structuredClone = realClone
  }
})

test("1394 Wave 131: floatWindow, setFloatRect, tileWindow, and resizeSplit preserve sibling frames with 0 structuredClone calls", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "t-1", kind: "room", kernel: "k-1", roomId: "room-a", title: "Room A" })
  const winRoom = state.desks[0]!.windows[0]!.id
  state = openWindow(state, { id: "t-2", kind: "files", kernel: "k-1", title: "Files" })
  const winFiles = state.desks[0]!.windows[1]!.id
  state = addDesk(state)
  state = openWindow(state, { id: "t-3", kind: "settings", kernel: "k-1", title: "Settings" })
  state = switchDesk(state, state.desks[0]!.id)

  const desk1Before = state.desks[1]!
  const filesFrameBefore = state.desks[0]!.windows[1]!
  const roomFrameBefore = state.desks[0]!.windows[0]!

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((...args: Parameters<typeof structuredClone>) => {
    clones += 1
    return realClone(...args)
  }) as typeof structuredClone

  try {
    const resized = resizeSplit(state, "", 0.6)
    assert.equal(clones, 0, `resizeSplit must run 0 structuredClone calls, got ${clones}`)
    assert.equal(resized.desks[1] === desk1Before, true)
    assert.equal(resized.desks[0]!.windows[0] === roomFrameBefore, true, "resizeSplit must preserve all WindowFrame references")
    assert.equal(resized.desks[0]!.windows[1] === filesFrameBefore, true)
    assert.notEqual(resized.desks[0]!.tiling, state.desks[0]!.tiling, "resizeSplit must not mutate prior tiling tree")

    const floated = floatWindow(resized, winRoom)
    const moved = setFloatRect(floated, winRoom, { x: 0.2, y: 0.15, w: 0.5, h: 0.5 })
    const tiled = tileWindow(moved, winRoom)

    assert.equal(clones, 0, `expected 0 structuredClone calls across float/move/tile, got ${clones}`)
    assert.equal(tiled.desks[1] === desk1Before, true)
    assert.equal(floated.desks[0]!.windows[1] === filesFrameBefore, true, "floatWindow must preserve sibling WindowFrame")
    assert.equal(moved.desks[0]!.windows[1] === filesFrameBefore, true, "setFloatRect must preserve sibling WindowFrame")
    assert.equal(tiled.desks[0]!.windows[1] === filesFrameBefore, true, "tileWindow must preserve sibling WindowFrame")
    assert.equal(moved.desks[0]!.windows[0]!.float?.x, 0.2)
    assert.equal(tiled.desks[0]!.windows[0]!.float, undefined)
    assert.equal(winFiles, tiled.desks[0]!.windows[1]!.id)
  } finally {
    globalThis.structuredClone = realClone
  }
})

test("moveWindowTab and detachWindowTab avoid Desk structuredClone and preserve untouched frames/desks", () => {
  let state = initialShellState()
  state = openWindow(state, { id: "t-a", kind: "room", kernel: "k-1", roomId: "room-a", title: "Room A" })
  const winA = state.desks[0]!.windows[0]!.id
  state = addWindowTab(state, winA, { id: "t-a2", kind: "room", kernel: "k-1", roomId: "room-a2", title: "Room A2" })
  state = openWindow(state, { id: "t-b", kind: "files", kernel: "k-1", title: "Files" })
  const winB = state.desks[0]!.windows[1]!.id
  state = openWindow(state, { id: "t-c", kind: "settings", kernel: "k-1", title: "Settings" })
  const winC = state.desks[0]!.windows[2]!.id
  state = addDesk(state)
  state = openWindow(state, { id: "t-d", kind: "room", kernel: "k-1", roomId: "room-d", title: "Room D" })
  state = switchDesk(state, state.desks[0]!.id)

  const desk1Before = state.desks[1]!
  const winABefore = state.desks[0]!.windows[0]!
  const winBBefore = state.desks[0]!.windows[1]!
  const winCBefore = state.desks[0]!.windows[2]!
  const tabA1Id = winABefore.tabs![0]!.id
  const tabA2Before = winABefore.tabs![1]!
  const tabA2Id = tabA2Before.id

  const realClone = globalThis.structuredClone
  let clones = 0
  globalThis.structuredClone = ((...args: Parameters<typeof structuredClone>) => {
    clones += 1
    return realClone(...args)
  }) as typeof structuredClone

  try {
    const moved = moveWindowTab(state, winA, tabA2Id, winB)
    assert.equal(clones, 0, `moveWindowTab must run 0 structuredClone calls, got ${clones}`)
    assert.equal(moved.desks[1] === desk1Before, true, "moveWindowTab must preserve inactive Desk reference")
    assert.equal(moved.desks[0]!.windows.find(w => w.id === winC) === winCBefore, true, "moveWindowTab must preserve untouched sibling WindowFrame")
    assert.equal(winABefore.tabs?.length, 2, "moveWindowTab must not mutate prior source tabs")
    assert.equal(winBBefore.tabs, undefined, "moveWindowTab must not mutate prior target frame")
    assert.equal(moved.desks[0]!.windows.find(w => w.id === winB)!.tabs?.length, 2, "moveWindowTab must move tab into target frame")

    const detached = detachWindowTab(moved, winB, tabA2Id, winC)
    assert.equal(clones, 0, `detachWindowTab must run 0 structuredClone calls, got ${clones}`)
    assert.equal(detached.desks[1] === desk1Before, true, "detachWindowTab must preserve inactive Desk reference")
    assert.equal(detached.desks[0]!.windows.find(w => w.id === winC) === winCBefore, true, "detachWindowTab must preserve untouched sibling WindowFrame")
    assert.equal(moved.desks[0]!.windows.find(w => w.id === winB)!.tabs?.length, 2, "detachWindowTab must not mutate prior frame tabs")
    assert.equal(tabA2Before.id, tabA2Id)
    const reordered = detachWindowTab(detached, winA, tabA1Id, winC)
    assert.equal(clones, 0, `single-tab detachWindowTab beside must run 0 structuredClone calls, got ${clones}`)
    assert.equal(reordered.desks[1] === desk1Before, true)
  } finally {
    globalThis.structuredClone = realClone
  }
})
