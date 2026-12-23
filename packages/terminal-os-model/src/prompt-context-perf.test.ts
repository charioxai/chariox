// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { retitleWindowTab, selectWindowPromptTarget, shellCreatingRoom, shellPromptContext } from "./prompt-context.js"
import { activeDesk, initialShellState, openWindow } from "./shell-state.js"

test("prompt-context skips desk cloning on no-op retitles/target updates and avoids Array.find scans", () => {
  const state = openWindow(initialShellState(), {
    id: "room-1",
    title: "Room 1",
    kind: "room",
    kernel: "k1",
    roomId: "sess-1",
    agentId: "agent-1",
  })
  const windowId = activeDesk(state).focusedWindowId!

  const windows = activeDesk(state).windows
  const originalFind = Array.prototype.find
  let windowFindCalls = 0
  Array.prototype.find = function (this: unknown[], ...args: Parameters<typeof originalFind>) {
    if (this === windows) windowFindCalls += 1
    return originalFind.apply(this, args)
  } as typeof Array.prototype.find

  try {
    assert.equal(shellCreatingRoom(state), null)
    const context = shellPromptContext(state)
    assert.deepEqual(context.window, {
      kind: "room",
      room: { kernelId: "k1", sessionId: "sess-1" },
      activeAgentId: "agent-1",
    })

    // No-op retitle and missing window/tab target updates must return the exact same state without cloning.
    assert.equal(retitleWindowTab(state, windowId, windowId, "Room 1"), state)
    assert.equal(retitleWindowTab(state, "missing", "missing", "Other"), state)
    assert.equal(selectWindowPromptTarget(state, "missing", "missing", "promptAgentId", "agent-2"), state)

    const updated = selectWindowPromptTarget(state, windowId, windowId, "promptAgentId", "agent-2")
    assert.notEqual(updated, state)
    assert.equal(selectWindowPromptTarget(updated, windowId, windowId, "promptAgentId", "agent-2"), updated)

    const retitled = retitleWindowTab(updated, windowId, windowId, "Room Renamed")
    assert.notEqual(retitled, updated)
    assert.equal(activeDesk(retitled).windows[0]?.title, "Room Renamed")

    assert.equal(windowFindCalls, 0)
  } finally {
    Array.prototype.find = originalFind
  }
})
