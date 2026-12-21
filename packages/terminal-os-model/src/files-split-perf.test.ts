// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { filesSplitOf, setFilesSplit } from "./files-split.js"
import { activeDesk, initialShellState, openWindow } from "./shell-state.js"
import { activeTabForFrame } from "./window-tabs.js"

test("setFilesSplit avoids find/some chains on splitter drag", () => {
  const state = openWindow(initialShellState(), { id: "", title: "Files", kind: "files", kernel: "k1" })
  const frame = activeDesk(state).windows.at(-1)!
  const tabId = activeTabForFrame(frame).id

  const origFind = Array.prototype.find
  const origSome = Array.prototype.some
  let findCalls = 0
  let someCalls = 0
  Array.prototype.find = function (this: unknown, ...args: Parameters<typeof origFind>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("files-split.js:")) findCalls++
    return origFind.apply(this, args)
  } as typeof origFind
  Array.prototype.some = function (this: unknown, ...args: Parameters<typeof origSome>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("files-split.js:")) someCalls++
    return origSome.apply(this, args)
  } as typeof origSome

  try {
    const next = setFilesSplit(state, frame.id, tabId, 0.42)
    assert.equal(filesSplitOf(activeTabForFrame(activeDesk(next).windows.at(-1)!)), 0.42)
    assert.equal(findCalls, 0, "setFilesSplit should locate desk, window, and tab without Array.prototype.find")
    assert.equal(someCalls, 0, "setFilesSplit should verify tab membership without Array.prototype.some")
  } finally {
    Array.prototype.find = origFind
    Array.prototype.some = origSome
  }
})
