// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { tileLeaves } from "./desktop-tiling.js"
import { activeDesk, addDesk, addWindowTab, closeWindow, deskName, focusWindow, initialShellState, openWindow, removeDesk, selectWindowTab, switchDesk } from "./shell-state.js"

const tab = (title: string) => ({ id: "", title })

test("a fresh shell opens one empty Desk", () => {
  const state = initialShellState()
  assert.equal(state.version, 1)
  assert.equal(state.desks.length, 1)
  assert.equal(deskName(state, activeDesk(state)), "Desk 1")
  assert.equal(activeDesk(state).windows.length, 0)
})

test("a change returns a new state and leaves the old one as it was", () => {
  const before = initialShellState()
  const after = openWindow(before, tab("one"))
  assert.equal(activeDesk(before).windows.length, 0)
  assert.equal(activeDesk(after).windows.length, 1)
})

test("new Desks are numbered by position and the last Desk cannot be removed", () => {
  let state = addDesk(initialShellState())
  state = addDesk(state)
  assert.deepEqual(state.desks.map(desk => deskName(state, desk)), ["Desk 1", "Desk 2", "Desk 3"])
  assert.equal(state.activeDeskId, state.desks[2]!.id)
  const first = state.desks[0]!.id
  state = removeDesk(state, first)
  assert.deepEqual(state.desks.map(desk => deskName(state, desk)), ["Desk 1", "Desk 2"])
  assert.equal(removeDesk(removeDesk(state, state.desks[0]!.id), state.desks[1]!.id).desks.length, 1)
})

test("switching to a Desk that does not exist keeps the active Desk", () => {
  const state = addDesk(initialShellState())
  assert.equal(switchDesk(state, "desk-missing"), state)
  assert.equal(switchDesk(state, state.desks[0]!.id).activeDeskId, state.desks[0]!.id)
})

test("windows open tiled beside the focused window and take focus", () => {
  let state = initialShellState()
  for (const title of ["a", "b", "c"]) state = openWindow(state, tab(title))
  const desk = activeDesk(state)
  assert.equal(desk.windows.length, 3)
  assert.equal(tileLeaves(desk.tiling).length, 3)
  assert.equal(desk.focusedWindowId, desk.windows[2]!.id)
  assert.equal(new Set(desk.windows.map(frame => frame.id)).size, 3)
})

test("window tabs may mix kernels and the new tab becomes active", () => {
  let state = openWindow(initialShellState(), { id: "", kernelId: "kernel-a", title: "Room A" })
  const windowId = activeDesk(state).windows[0]!.id
  state = addWindowTab(state, windowId, { id: "", kernelId: "kernel-b", title: "Room B" })
  const frame = activeDesk(state).windows[0]!
  assert.deepEqual(frame.tabs?.map(item => item.kernelId), ["kernel-a", "kernel-b"])
  assert.equal(frame.activeTabId, frame.tabs?.[1]?.id)
  state = selectWindowTab(state, windowId, frame.tabs![0]!.id)
  assert.equal(activeDesk(state).windows[0]!.activeTabId, frame.tabs![0]!.id)
})

test("tab and window ids stay unique across Desks", () => {
  let state = openWindow(initialShellState(), tab("one"))
  state = addDesk(state)
  state = openWindow(state, tab("two"))
  const ids = state.desks.flatMap(desk => desk.windows.map(frame => frame.id))
  assert.equal(new Set(ids).size, 2)
})

test("closing the focused window focuses another and promotes its tile sibling", () => {
  let state = initialShellState()
  for (const title of ["a", "b"]) state = openWindow(state, tab(title))
  const [first, second] = activeDesk(state).windows
  state = closeWindow(state, second!.id)
  const desk = activeDesk(state)
  assert.equal(desk.focusedWindowId, first!.id)
  assert.deepEqual(tileLeaves(desk.tiling).map(leaf => [leaf.id, leaf.depth]), [[first!.id, 0]])
})

test("focusing a window that is not on the Desk changes nothing", () => {
  const state = openWindow(initialShellState(), tab("one"))
  assert.equal(activeDesk(focusWindow(state, "window-404")).focusedWindowId, activeDesk(state).focusedWindowId)
})

// FRAME GAP: a target selection that changes nothing returns the same state, so the shell neither re-renders nor saves it.
test("FRAME-GAP selecting the prompt target a tab already has returns the same state", async () => {
  const { selectWindowPromptTarget } = await import("./prompt-context.js")
  const { tabsForFrame } = await import("./window-tabs.js")
  const state = openWindow(initialShellState(), { id: "", title: "Release", kind: "room", kernel: "k1", roomId: "room-1" })
  const frame = activeDesk(state).windows[0]!
  const tabId = tabsForFrame(frame)[0]!.id
  const targeted = selectWindowPromptTarget(state, frame.id, tabId, "promptAgentId", "agent-2")
  assert.notEqual(targeted, state, "a new target is a new state")
  assert.equal(selectWindowPromptTarget(targeted, frame.id, tabId, "promptAgentId", "agent-2"), targeted, "the same target again is the same state")
})

// Review c#756 P2: for promptAgentId, unset and null differ. Unset falls back to the tab's agentId (shellPromptContext); null clears the
// selection. Clearing a tab whose promptAgentId was never set (a tab made with agentId, before its pane was focused) must store null.
test("FRAME-GAP clearing the prompt target of a tab that never had one stores null, so the fallback agent is not kept", async () => {
  const { selectWindowPromptTarget } = await import("./prompt-context.js")
  const { tabsForFrame } = await import("./window-tabs.js")
  const state = openWindow(initialShellState(), { id: "", title: "Release", kind: "room", kernel: "k1", roomId: "room-1", agentId: "agent-1" } as never)
  const frame = activeDesk(state).windows[0]!
  const tab = tabsForFrame(frame)[0]!
  assert.equal((tab as { promptAgentId?: string | null }).promptAgentId, undefined, "the fixture's tab has no prompt target yet")
  const cleared = selectWindowPromptTarget(state, frame.id, tab.id, "promptAgentId", null)
  assert.notEqual(cleared, state, "unset -> null is a change")
  assert.equal((tabsForFrame(activeDesk(cleared).windows[0]!)[0] as { promptAgentId?: string | null }).promptAgentId, null)
  assert.equal(selectWindowPromptTarget(cleared, frame.id, tab.id, "promptAgentId", null), cleared, "null -> null changes nothing")
})
