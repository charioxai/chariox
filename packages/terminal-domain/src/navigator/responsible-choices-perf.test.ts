// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { applyDirectory, applyLinkStatus, noKernels } from "./kernels-store.js"
import { noResponsiblePaging, responsibleChoices } from "./responsible-choices.js"
import { applySnapshot, noRooms, type RoomsState } from "./rooms-store.js"
import { entry, kernelId, snapshot } from "./test-support.js"

test("responsibleChoices indexes projects once per kernel in O(P + R*A) instead of linear find per room/agent", () => {
  const k = kernelId("studio")
  let kernels = applyDirectory(noKernels, [entry("studio", { displayName: "Studio", presence: "online" })], 1_000)
  kernels = applyLinkStatus(kernels, k, { state: "ready", protocol: 1016 }, 1_000)

  const projects = Array.from({ length: 30 }, (_, i) => ({ id: `p-${i}`, name: `Project ${i}` }))
  const rawRooms = Array.from({ length: 120 }, (_, i) => ({
    id: `r-${i}`,
    alias: `Room ${i}`,
    project: `p-${i % 30}`,
    lastActive: 10_000_000 - i * 1_000,
    agents: [{ id: `a-${i}-1`, alias: "alpha" }, { id: `a-${i}-2`, alias: "beta" }, { id: `a-${i}-3`, alias: "gamma" }],
  }))
  const baseRooms = applySnapshot(noRooms, k, snapshot(rawRooms, projects))

  let projectIdReads = 0
  const instrumentedRooms: RoomsState = {
    [k]: {
      ...baseRooms[k]!,
      projects: baseRooms[k]!.projects.map(project => {
        const value = project.id
        const copy = { ...project }
        Object.defineProperty(copy, "id", {
          enumerable: true,
          get() { projectIdReads += 1; return value },
        })
        return copy
      }),
    },
  }

  const result = responsibleChoices(instrumentedRooms, kernels, k, "", noResponsiblePaging)
  assert.equal(result.you, true)
  assert.equal(result.machines.length, 1)
  assert.equal(result.machines[0]!.projects.length, 30)
  assert.ok(
    projectIdReads <= projects.length,
    `expected <= ${projects.length} project.id reads (O(P) Map build), got ${projectIdReads}`,
  )
})
