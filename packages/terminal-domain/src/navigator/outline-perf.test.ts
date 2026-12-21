// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { applyDirectory, applyLinkStatus, noKernels } from "./kernels-store.js"
import { navigatorOutline } from "./outline.js"
import { applySnapshot, noRooms, type RoomsState } from "./rooms-store.js"
import { entry, kernelId, snapshot } from "./test-support.js"

test("navigatorOutline buckets rooms by project in O(P + R) instead of scanning all rooms per project", () => {
  const k = kernelId("studio")
  let kernels = applyDirectory(noKernels, [entry("studio", { displayName: "Studio", presence: "online" })], 1_000)
  kernels = applyLinkStatus(kernels, k, { state: "ready", protocol: 1016 }, 1_000)

  const projects = Array.from({ length: 40 }, (_, i) => ({ id: `p-${i}`, name: `Project ${i}` }))
  const rawRooms = Array.from({ length: 200 }, (_, i) => ({
    id: `r-${i}`,
    alias: `Room ${i}`,
    project: i < 180 ? `p-${i % 40}` : "unlisted",
    lastActive: 10_000 - i,
    agents: [{ id: `a-${i}`, alias: `agent-${i}` }],
  }))
  const baseRooms = applySnapshot(noRooms, k, snapshot(rawRooms, projects))

  let projectIdReads = 0
  const instrumentedRooms: RoomsState = {
    [k]: {
      ...baseRooms[k]!,
      rooms: baseRooms[k]!.rooms.map(room => {
        const value = room.projectId
        const copy = { ...room }
        Object.defineProperty(copy, "projectId", {
          enumerable: true,
          get() { projectIdReads += 1; return value },
        })
        return copy
      }),
    },
  }

  const outline = navigatorOutline(kernels, instrumentedRooms, {})
  assert.equal(outline.length, 1)
  assert.equal(outline[0]!.projects.length, 41) // 40 projects + "No Project" loose bucket
  const loose = outline[0]!.projects.find(p => p.id === null)
  assert.equal(loose?.rooms.length, 20)
  assert.ok(
    projectIdReads <= rawRooms.length,
    `expected <= ${rawRooms.length} projectId reads (O(P + R)), got ${projectIdReads}`,
  )
})
