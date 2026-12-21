// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { FakeLink, kernelId } from "../navigator/test-support.js"
import { prepareRoomSlice, readRoomSlices } from "./new-room-slices.js"

test("new-room-slices avoids Array.map, Array.find, and Array.filter allocations", async () => {
  const originalMap = Array.prototype.map
  const originalFind = Array.prototype.find
  const originalFilter = Array.prototype.filter

  let mapCalls = 0
  let findCalls = 0
  let filterCalls = 0

  Array.prototype.map = function (this: unknown[], ...args: Parameters<typeof originalMap>) {
    mapCalls += 1
    return originalMap.apply(this, args)
  } as typeof Array.prototype.map
  Array.prototype.find = function (this: unknown[], ...args: Parameters<typeof originalFind>) {
    findCalls += 1
    return originalFind.apply(this, args)
  } as typeof Array.prototype.find
  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter

  try {
    const slices = readRoomSlices({
      SlicesListed: {
        slices: [
          { id: "sl-1", name: "Dev", status: "running", workspace_id: "ws-1", worktree_id: "/repo/app" },
        ],
      },
    })
    assert.equal(slices.length, 1)
    assert.equal(slices[0]?.id, "sl-1")

    const link = new FakeLink(kernelId("k1"))
    link.answer = request => {
      if ("ListSlices" in request) {
        return {
          SlicesListed: {
            slices: [
              { id: "sl-1", name: "Dev", status: "running", workspace_id: "ws-1", worktree_id: "/repo/app/" },
            ],
          },
        }
      }
      if ("CreateSlice" in request) {
        return {
          SliceCreated: {
            slice: { id: "sl-2", name: "New", status: "running", workspace_id: "ws-1", worktree_id: "/repo/app/" },
          },
        }
      }
      return {}
    }

    assert.equal(await prepareRoomSlice(link, { kind: "existing", id: "sl-1" }, "ws-1", "/repo/app/"), "sl-1")
    assert.equal(await prepareRoomSlice(link, { kind: "new", display: "headless" }, "ws-1", "/repo/app/"), "sl-2")

    assert.equal(mapCalls, 0)
    assert.equal(findCalls, 0)
    assert.equal(filterCalls, 0)
  } finally {
    Array.prototype.map = originalMap
    Array.prototype.find = originalFind
    Array.prototype.filter = originalFilter
  }
})
