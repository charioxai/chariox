// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { edgeLimit, planStrip, type StripColumn, type StripLayout } from "./pane-strip.js"

test("planStrip and edgeLimit run in linear time without O(N^2) weight re-reads or slice allocations", () => {
  const reads = new Array<number>(20).fill(0)
  const columns: StripColumn[] = Array.from({ length: 20 }, (_, i) => {
    const col: StripColumn = {
      panes: [`p-${i}`],
      get weight() {
        reads[i] = (reads[i] ?? 0) + 1
        return 1
      },
      full: false,
      heights: [1],
    }
    return col
  })
  const layout: StripLayout = { columns, first: 0, fullScreen: false, visible: null }
  const size = { width: 12_000, height: 800 }

  const plan = planStrip(layout, size)
  assert.equal(plan.count, 20)
  const maxPlanReads = Math.max(...reads)
  assert.ok(
    maxPlanReads <= 4,
    `planStrip must run in linear time per column (saw ${maxPlanReads} weight reads for 20 columns)`,
  )

  reads.fill(0)
  const origSlice = Array.prototype.slice
  let sliceCalls = 0
  Array.prototype.slice = function sliceWrapper<T>(this: T[], start?: number, end?: number): T[] {
    sliceCalls += 1
    return origSlice.call(this, start, end)
  } as typeof Array.prototype.slice

  try {
    const limit = edgeLimit(layout, "left", { first: 19, end: 20 }, size)
    assert.equal(limit, 20)
    assert.equal(sliceCalls, 0, "edgeLimit(left) must not allocate sliced column arrays per step")
    const maxEdgeReads = Math.max(...reads)
    assert.ok(
      maxEdgeReads <= 2,
      `edgeLimit(left) must scan each column at most once (saw ${maxEdgeReads} weight reads for 20 columns)`,
    )
  } finally {
    Array.prototype.slice = origSlice
  }
})
