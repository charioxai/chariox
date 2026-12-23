// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { kernelRemovalActivity } from "./kernel-management.js"
import type { OutlineKernel } from "./outline.js"

test("kernelRemovalActivity counts workflows, endpoints, and recent rooms without flatMap/reduce/filter allocations", () => {
  const now = 10 * 24 * 60 * 60 * 1000
  const kernel = {
    id: "k1",
    name: "k1",
    connectivity: { state: "connected", protocol: 1015 },
    projects: [
      {
        id: "p1",
        name: "p1",
        pinned: false,
        rooms: [
          {
            room: { id: "r1", lastActiveMs: now - 1000 },
            workflows: [{ id: "w1", endpointCount: 2 }, { id: "w2" }],
          },
          {
            room: { id: "r2", lastActiveMs: now - 48 * 60 * 60 * 1000 },
            workflows: [{ id: "w3", endpointCount: 3 }],
          },
        ],
      },
      {
        id: "p2",
        name: "p2",
        pinned: false,
        rooms: [
          {
            room: { id: "r3", lastActiveMs: now - 60_000 },
            workflows: [],
          },
        ],
      },
    ],
  } as unknown as OutlineKernel

  const origFlatMap = Array.prototype.flatMap
  const origReduce = Array.prototype.reduce
  const origFilter = Array.prototype.filter
  let allocCalls = 0
  Array.prototype.flatMap = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origFlatMap as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.flatMap
  Array.prototype.reduce = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origReduce as (...a: unknown[]) => unknown).apply(this, args)
  } as typeof Array.prototype.reduce
  Array.prototype.filter = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origFilter as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.filter
  let summary: ReturnType<typeof kernelRemovalActivity>
  try {
    summary = kernelRemovalActivity(kernel, now)
  } finally {
    Array.prototype.flatMap = origFlatMap
    Array.prototype.reduce = origReduce
    Array.prototype.filter = origFilter
  }
  assert.deepEqual(summary, { workflows: 3, endpoints: 5, recentRooms: 2 })
  assert.equal(allocCalls, 0)
})
