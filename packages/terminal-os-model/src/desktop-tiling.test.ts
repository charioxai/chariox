// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import type { WindowFrame } from "./window-tabs.js"
import { openTiledWindow, placeDetachedTile, reconcileDesktopTiles, resizeDesktopSplit, swapDesktopTiles, tileDropAction, tileLeaves, tileSplits, type TilingDesk } from "./desktop-tiling.js"
const frame = (id: string): WindowFrame => ({ id, kind: "feature", title: id })
const desk = (): TilingDesk => ({ windows: [], viewport: { width: 1200, height: 800 } })

test("opening splits the focused tile into equal halves with a three-level limit", () => {
  const d = desk()
  for (const id of ["a", "b", "c", "d"]) openTiledWindow(d, frame(id), d.windows.at(-1)?.id)
  assert.deepEqual(tileLeaves(d.tiling).map(l => l.depth), [1, 2, 3, 3])
  assert.equal(tileLeaves(d.tiling).reduce((a, l) => a + l.w * l.h, 0), 1)
  const target = openTiledWindow(d, frame("e"), "d")
  assert.equal(target, "d")
  assert.equal(d.windows.length, 4)
  assert.deepEqual(d.windows.find(w => w.id === "d")?.tabs?.map(t => t.id), ["d", "e"])
})
test("swaps exchange areas, headers bundle, detached tabs split unless at one eighth", () => {
  const d = desk()
  for (const id of ["a", "b", "c", "d"]) openTiledWindow(d, frame(id), d.windows.at(-1)?.id)
  assert.equal(tileDropAction(d, "a", "d", false, false), "swap")
  assert.equal(tileDropAction(d, "a", "d", false, true), "bundle")
  assert.equal(tileDropAction(d, "c", "a", false, true), "split")
  assert.equal(tileDropAction(d, "c", "a", true, true), "bundle")
  const original = tileLeaves(d.tiling).find(l => l.id === "a")
  swapDesktopTiles(d, "a", "d")
  assert.deepEqual(tileLeaves(d.tiling).find(l => l.id === "d"), { ...original, id: "d" })
})
test("closing or minimizing promotes the sibling; restoration fills a tile", () => {
  const d = desk()
  openTiledWindow(d, frame("a")); openTiledWindow(d, frame("b"), "a")
  d.windows[1]!.minimized = true
  reconcileDesktopTiles(d)
  assert.equal(tileLeaves(d.tiling)[0]?.depth, 0)
  d.windows[1]!.minimized = false
  reconcileDesktopTiles(d)
  assert.equal(tileLeaves(d.tiling).length, 2)
})
test("saved layouts migrate without empty tiles and overflow is bundled at eight", () => {
  const d = desk(); d.windows = Array.from({ length: 10 }, (_, i) => frame(String(i)))
  reconcileDesktopTiles(d)
  assert.equal(tileLeaves(d.tiling).length, 8)
  assert.equal(d.windows.flatMap(w => w.tabs || [w]).length, 10)
  assert.ok(tileLeaves(d.tiling).every(l => l.depth <= 3))
  const saved = JSON.parse(JSON.stringify(d))
  reconcileDesktopTiles(d)
  assert.deepEqual(d, saved)
})
test("a detached original tab receives a new tile beside the body-drop target", () => {
  const d = desk()
  openTiledWindow(d, frame("a")); openTiledWindow(d, frame("b"), "a")
  d.windows.push(frame("detached"))
  placeDetachedTile(d, "detached", "b")
  assert.deepEqual(tileLeaves(d.tiling).map(l => [l.id, l.depth]), [["a", 1], ["b", 2], ["detached", 2]])
})

test("resizing a separator changes adjacent areas and clamps both sides to one eighth", () => {
  const d = desk(); openTiledWindow(d, frame("a")); openTiledWindow(d, frame("b"), "a")
  assert.equal(resizeDesktopSplit(d, "", .65), .65)
  assert.deepEqual(tileLeaves(d.tiling).map(l => l.w), [.65, .35])
  assert.equal(resizeDesktopSplit(d, "", -1), .125)
  assert.equal(resizeDesktopSplit(d, "", 2), .875)
  assert.equal(tileLeaves(d.tiling).reduce((area, l) => area + l.w * l.h, 0), 1)
  const saved = JSON.parse(JSON.stringify(d))
  reconcileDesktopTiles(d)
  assert.deepEqual(d, saved)
})

test("ancestor separators protect the smallest nested descendant, not just their immediate children", () => {
  const d = desk()
  for (const id of ["a", "b", "c", "d"]) openTiledWindow(d, frame(id), d.windows.at(-1)?.id)
  assert.equal(resizeDesktopSplit(d, "", .9), .5)
  resizeDesktopSplit(d, "", .2)
  resizeDesktopSplit(d, "1", .9)
  resizeDesktopSplit(d, "11", .1)
  assert.ok(tileLeaves(d.tiling).every(leaf => leaf.w * leaf.h >= .125 - 1e-9))
  assert.equal(tileSplits(d.tiling).length, 3)
  assert.equal(resizeDesktopSplit(d, "invalid", .5), null)
})

test("a resized small tile bundles new windows even when its split depth is below three", () => {
  const d = desk(); openTiledWindow(d, frame("a")); openTiledWindow(d, frame("b"), "a")
  resizeDesktopSplit(d, "", .2)
  assert.equal(tileDropAction(d, "b", "a", false, true), "bundle")
  assert.equal(openTiledWindow(d, frame("c"), "a"), "a")
  assert.equal(tileLeaves(d.tiling).length, 2)
  assert.deepEqual(d.windows[0]?.tabs?.map(tab => tab.id), ["a", "c"])
})

test("eight minimum-size tiles lock all separators without producing smaller windows", () => {
  const d = desk(); d.windows = Array.from({ length: 8 }, (_, i) => frame(String(i)))
  reconcileDesktopTiles(d)
  for (const split of tileSplits(d.tiling)) {
    assert.ok(Math.abs(split.max - split.min) < 1e-9)
    resizeDesktopSplit(d, split.path, .9)
  }
  assert.ok(tileLeaves(d.tiling).every(leaf => Math.abs(leaf.w * leaf.h - .125) < 1e-9))
})
