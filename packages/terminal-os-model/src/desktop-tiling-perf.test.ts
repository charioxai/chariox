// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  reconcileDesktopTiles,
  resizeDesktopSplit,
  tileSplits,
  type TileNode,
  type TilingDesk,
} from "./desktop-tiling.js"
import type { WindowFrame } from "./window-tabs.js"

function makeFrame(id: string): WindowFrame {
  return {
    id,
    tabs: [{ id: `tab-${id}`, title: id, program: "room" }],
    activeTabId: `tab-${id}`,
    minimized: false,
    maximized: false,
    x: 0,
    y: 0,
    width: 600,
    height: 400,
    zIndex: 1,
  } as unknown as WindowFrame
}

function balanced8Tree(): TileNode {
  return {
    axis: "x",
    ratio: 0.5,
    first: {
      axis: "y",
      ratio: 0.5,
      first: { axis: "x", ratio: 0.5, first: { id: "w1" }, second: { id: "w2" } },
      second: { axis: "x", ratio: 0.5, first: { id: "w3" }, second: { id: "w4" } },
    },
    second: {
      axis: "y",
      ratio: 0.5,
      first: { axis: "x", ratio: 0.5, first: { id: "w5" }, second: { id: "w6" } },
      second: { axis: "x", ratio: 0.5, first: { id: "w7" }, second: { id: "w8" } },
    },
  }
}

test("resizeDesktopSplit and tileSplits avoid O(N^2) tileLeaves().map() allocations, and reconcileDesktopTiles preserves unchanged trees", () => {
  const tree = balanced8Tree()
  const desk: TilingDesk = {
    windows: ["w1", "w2", "w3", "w4", "w5", "w6", "w7", "w8"].map(makeFrame),
    tiling: tree,
    viewport: { width: 1600, height: 1000 },
  }

  const origMap = Array.prototype.map
  let mapCalls = 0
  Array.prototype.map = function mapWrapper<T, U>(this: T[], cb: (v: T, i: number, a: T[]) => U, thisArg?: unknown): U[] {
    mapCalls += 1
    return origMap.call(this, cb, thisArg) as U[]
  } as typeof Array.prototype.map

  try {
    const splits = tileSplits(desk.tiling)
    assert.equal(splits.length, 7)
    assert.equal(mapCalls, 0, "tileSplits must compute min/max bounds without allocating leaf arrays via .map()")

    const updated = resizeDesktopSplit(desk, "0", 0.55)
    assert.equal(updated, 0.5)
    assert.equal(mapCalls, 0, "resizeDesktopSplit must walk the split path directly without .map() allocations")
  } finally {
    Array.prototype.map = origMap
  }

  const before = desk.tiling
  const after = reconcileDesktopTiles(desk)
  assert.strictEqual(after, before, "reconcileDesktopTiles must preserve the exact tiling tree reference when nothing changed")
})
