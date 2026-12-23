// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { filesSplitOf, setFilesSplit } from "./files-split.js"
import { activeDesk, initialShellState, openWindow } from "./shell-state.js"
import { decodeShellState, encodeShellState } from "./shell-state-storage.js"
import { activeTabForFrame } from "./window-tabs.js"

const opened = () => {
  const state = openWindow(initialShellState(), { id: "", title: "Files", kind: "files", kernel: "k1" })
  const frame = activeDesk(state).windows.at(-1)!
  return { state, windowId: frame.id, tabId: activeTabForFrame(frame).id }
}
const tabOf = (state: ReturnType<typeof opened>["state"], tabId: string) => activeDesk(state).windows.flatMap(frame => frame.tabs ?? [frame]).find(tab => tab.id === tabId)!

test("a Files window remembers where its list ends, and a reload brings it back", () => {
  const { state, windowId, tabId } = opened()
  assert.equal(filesSplitOf(tabOf(state, tabId)), null)
  const moved = setFilesSplit(state, windowId, tabId, 0.4)
  assert.equal(filesSplitOf(tabOf(moved, tabId)), 0.4)
  const restored = decodeShellState(encodeShellState(moved, "person"), "person")
  assert.ok(restored.kind === "restored", "the stored state is read back")
  assert.equal(filesSplitOf(tabOf(restored.state, tabId)), 0.4)
})

test("a share outside the width, or a window that is not there, changes nothing", () => {
  const { state, windowId, tabId } = opened()
  assert.equal(setFilesSplit(state, windowId, tabId, 0), state)
  assert.equal(setFilesSplit(state, windowId, tabId, 1), state)
  assert.equal(setFilesSplit(state, "none", tabId, 0.5), state)
  assert.equal(filesSplitOf({ id: "t", filesSplit: "wide" }), null)
})
