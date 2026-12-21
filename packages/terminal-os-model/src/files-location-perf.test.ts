// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "@chariox/terminal-domain"
import { filesLocationOf, setFilesLocation } from "./files-location.js"
import { activeDesk, initialShellState, openWindow } from "./shell-state.js"
import { activeTabForFrame } from "./window-tabs.js"

test("filesLocationOf and setFilesLocation avoid every/find chains", () => {
  const state = openWindow(initialShellState(), { id: "", title: "Files", kind: "files", kernel: "k1" })
  const frame = activeDesk(state).windows.at(-1)!
  const tabId = activeTabForFrame(frame).id
  const place = {
    kernel: "k1" as KernelId,
    folder: "/work",
    view: "finder" as const,
    mode: "columns" as const,
    treeRoot: "/work",
    expanded: ["/work/a", "/work/b"],
    active: "/work/a",
    tabs: ["/work/a"],
  }

  const origEvery = Array.prototype.every
  const origFind = Array.prototype.find
  let everyCalls = 0
  let findCalls = 0
  Array.prototype.every = function (this: unknown, ...args: Parameters<typeof origEvery>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("files-location.js:")) everyCalls++
    return origEvery.apply(this, args)
  } as typeof origEvery
  Array.prototype.find = function (this: unknown, ...args: Parameters<typeof origFind>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("files-location.js:")) findCalls++
    return origFind.apply(this, args)
  } as typeof origFind

  try {
    const next = setFilesLocation(state, frame.id, tabId, place)
    const updatedTab = activeTabForFrame(activeDesk(next).windows.at(-1)!)
    assert.deepEqual(filesLocationOf(updatedTab), place)
    assert.equal(everyCalls, 0, "filesLocationOf should validate path lists without Array.prototype.every")
    assert.equal(findCalls, 0, "setFilesLocation should locate window and tab without Array.prototype.find")
  } finally {
    Array.prototype.every = origEvery
    Array.prototype.find = origFind
  }
})
