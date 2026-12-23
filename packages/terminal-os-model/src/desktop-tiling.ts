// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Desktop tiling as a split tree: a leaf names a window frame, a branch splits
// its rectangle in two. Minimising, closing and opening reconcile the tree.

import { mergeFrames, type WindowFrame } from "./window-tabs.js"

export const maximumTileDepth = 3
export const minimumTileArea = 1 / 8

export interface TileRect {
  x: number
  y: number
  w: number
  h: number
}

export interface TileLeafNode {
  id: string
}

export interface TileSplitNode {
  axis: "x" | "y"
  ratio?: number
  first: TileNode
  second: TileNode
}

export type TileNode = TileLeafNode | TileSplitNode

export interface TileLeaf extends TileRect {
  id: string
  depth: number
}

export interface TileSplit extends TileRect {
  path: string
  axis: "x" | "y"
  ratio: number
  min: number
  max: number
}

export interface TilingDesk {
  windows: WindowFrame[]
  tiling?: TileNode | null
  viewport?: { width: number; height: number }
  arrangement?: unknown
}

export type TileDropAction = "swap" | "split" | "bundle"

const isLeaf = (node: TileNode): node is TileLeafNode => "id" in node
const unitRect: TileRect = { x: 0, y: 0, w: 1, h: 1 }

function splitRects(tree: TileSplitNode, rect: TileRect): [TileRect, TileRect] {
  const horizontal = tree.axis === "x"
  const size = horizontal ? "w" : "h"
  const position = horizontal ? "x" : "y"
  const ratio = tree.ratio ?? 0.5
  return [
    { ...rect, [size]: rect[size] * ratio },
    { ...rect, [position]: rect[position] + rect[size] * ratio, [size]: rect[size] * (1 - ratio) },
  ]
}

function collectLeaves(tree: TileNode, rect: TileRect, depth: number, out: TileLeaf[]): void {
  if (isLeaf(tree)) {
    out.push({ id: tree.id, ...rect, depth })
    return
  }
  const [first, second] = splitRects(tree, rect)
  collectLeaves(tree.first, first, depth + 1, out)
  collectLeaves(tree.second, second, depth + 1, out)
}

export function tileLeaves(tree: TileNode | null | undefined, rect: TileRect = unitRect, depth = 0): TileLeaf[] {
  if (!tree) return []
  const out: TileLeaf[] = []
  collectLeaves(tree, rect, depth, out)
  return out
}

function smallestRelativeArea(node: TileNode): number {
  if (isLeaf(node)) return 1
  const ratio = node.ratio ?? 0.5
  const firstMin = ratio * smallestRelativeArea(node.first)
  const secondMin = (1 - ratio) * smallestRelativeArea(node.second)
  return firstMin < secondMin ? firstMin : secondMin
}

function collectSplits(tree: TileNode, rect: TileRect, path: string, out: TileSplit[]): void {
  if (isLeaf(tree)) return
  const [first, second] = splitRects(tree, rect)
  const area = rect.w * rect.h
  const min = minimumTileArea / (area * smallestRelativeArea(tree.first))
  const max = 1 - minimumTileArea / (area * smallestRelativeArea(tree.second))
  out.push({ path, axis: tree.axis, ratio: tree.ratio ?? 0.5, min, max, ...rect })
  collectSplits(tree.first, first, `${path}0`, out)
  collectSplits(tree.second, second, `${path}1`, out)
}

export function tileSplits(tree: TileNode | null | undefined, rect: TileRect = unitRect, path = ""): TileSplit[] {
  if (!tree || isLeaf(tree)) return []
  const out: TileSplit[] = []
  collectSplits(tree, rect, path, out)
  return out
}

function replaceSplitRatio(node: TileNode, path: string, depth: number, nextRatio: number): TileNode {
  if (isLeaf(node)) return node
  if (depth === path.length) return { ...node, ratio: nextRatio }
  return path[depth] === "0"
    ? { ...node, first: replaceSplitRatio(node.first, path, depth + 1, nextRatio) }
    : { ...node, second: replaceSplitRatio(node.second, path, depth + 1, nextRatio) }
}

export function resizeDesktopSplit(desk: TilingDesk, path: string, ratio: number): number | null {
  if (!desk.tiling || !Number.isFinite(ratio)) return null
  let node: TileNode = desk.tiling
  let area = 1
  for (let i = 0; i < path.length; i += 1) {
    if (isLeaf(node)) return null
    const side = path[i]
    const nodeRatio = node.ratio ?? 0.5
    if (side === "0") {
      area *= nodeRatio
      node = node.first
    } else if (side === "1") {
      area *= 1 - nodeRatio
      node = node.second
    } else {
      return null
    }
  }
  if (isLeaf(node)) return null
  const min = minimumTileArea / (area * smallestRelativeArea(node.first))
  const max = 1 - minimumTileArea / (area * smallestRelativeArea(node.second))
  const clamped = Math.max(min, Math.min(max, ratio))
  if (clamped !== node.ratio) desk.tiling = replaceSplitRatio(desk.tiling, path, 0, clamped)
  return clamped
}

function canSplit(leaf: TileLeaf): boolean {
  return leaf.depth < maximumTileDepth && leaf.w * leaf.h >= minimumTileArea * 2 - 1e-9
}

function prune(tree: TileNode | null | undefined, ids: ReadonlySet<string>): TileNode | null {
  if (!tree) return null
  if (isLeaf(tree)) return ids.has(tree.id) ? tree : null
  const first = prune(tree.first, ids)
  const second = prune(tree.second, ids)
  if (first === tree.first && second === tree.second) return tree
  return first && second ? { ...tree, first, second } : first ?? second
}

function replace(tree: TileNode, id: string, next: TileNode): TileNode {
  if (isLeaf(tree)) return tree.id === id ? next : tree
  return { ...tree, first: replace(tree.first, id, next), second: replace(tree.second, id, next) }
}

const deskAspect = (desk: TilingDesk) => (desk.viewport?.width || 1200) / (desk.viewport?.height || 800)

function shallowestLeaf(leaves: readonly TileLeaf[]): TileLeaf {
  let best = leaves[0]!
  for (let i = 1; i < leaves.length; i += 1) {
    const candidate = leaves[i]!
    if (candidate.depth < best.depth) best = candidate
  }
  return best
}

function collectLeafIds(tree: TileNode | null | undefined, out: Set<string>): void {
  if (!tree) return
  if (isLeaf(tree)) {
    out.add(tree.id)
    return
  }
  collectLeafIds(tree.first, out)
  collectLeafIds(tree.second, out)
}

function allLeavesInSet(tree: TileNode | null | undefined, allowed: ReadonlySet<string>, seen: Set<string>): boolean {
  if (!tree) return true
  if (isLeaf(tree)) {
    if (!allowed.has(tree.id)) return false
    seen.add(tree.id)
    return true
  }
  return allLeavesInSet(tree.first, allowed, seen) && allLeavesInSet(tree.second, allowed, seen)
}

/** True when `reconcileDesktopTiles(desk, excluded)` is guaranteed to leave `desk` completely unchanged. */
export function desktopTilesReconciled(desk: TilingDesk, excluded: ReadonlySet<string> = new Set()): boolean {
  if ("arrangement" in desk) return false
  const visibleIds = new Set<string>()
  for (const frame of desk.windows) {
    if ("arranged" in frame) return false
    if (!frame.minimized && !excluded.has(frame.id)) visibleIds.add(frame.id)
  }
  const presentIds = new Set<string>()
  if (!allLeavesInSet(desk.tiling, visibleIds, presentIds)) return false
  return presentIds.size === visibleIds.size
}

function insert(desk: TilingDesk, frameId: string, targetId: string | null | undefined, aspect: number): string {
  if (!desk.tiling) {
    desk.tiling = { id: frameId }
    return frameId
  }
  const leaves = tileLeaves(desk.tiling)
  const target = (targetId ? leaves.find(leaf => leaf.id === targetId) : undefined) ?? shallowestLeaf(leaves)
  if (!canSplit(target)) {
    const idx = desk.windows.findIndex(frame => frame.id === target.id)
    const clonedWindows = idx >= 0
      ? desk.windows.map((frame, i) => i === idx ? { ...frame, ...(frame.tabs ? { tabs: [...frame.tabs] } : {}) } : frame)
      : desk.windows
    const result = mergeFrames(clonedWindows, frameId, target.id)
    if (result) desk.windows = result.windows
    return target.id
  }
  desk.tiling = replace(desk.tiling, target.id, {
    axis: target.w * aspect >= target.h ? "x" : "y",
    first: { id: target.id },
    second: { id: frameId },
  })
  return frameId
}

// Reconcile close/minimize/pop-out with the split tree. Promoting the sibling
// fills vacated space, and saved freeform desktops migrate once on first load.
export function reconcileDesktopTiles(desk: TilingDesk, excluded: ReadonlySet<string> = new Set()): TileNode | null | undefined {
  const visible: WindowFrame[] = []
  const visibleIds = new Set<string>()
  for (const frame of desk.windows) {
    if (!frame.minimized && !excluded.has(frame.id)) {
      visible.push(frame)
      visibleIds.add(frame.id)
    }
  }
  desk.tiling = prune(desk.tiling, visibleIds)
  const presentIds = new Set<string>()
  collectLeafIds(desk.tiling, presentIds)
  for (const frame of visible) {
    if (!presentIds.has(frame.id)) {
      presentIds.add(insert(desk, frame.id, null, deskAspect(desk)))
    }
  }
  delete desk.arrangement
  if (desk.windows.some(frame => "arranged" in frame)) {
    desk.windows = desk.windows.map(frame => {
      if (!("arranged" in frame)) return frame
      const { arranged: _, ...rest } = frame
      return rest
    })
  }
  return desk.tiling
}

export function openTiledWindow(desk: TilingDesk, frame: WindowFrame, focusedId?: string | null, excluded: ReadonlySet<string> = new Set()): string {
  reconcileDesktopTiles(desk, excluded)
  let windows = desk.windows
  let cloned = false
  for (let i = 0; i < windows.length; i++) {
    const win = windows[i]!
    if (win.maximized && !win.minimized && !excluded.has(win.id)) {
      if (!cloned) { windows = [...windows]; cloned = true }
      windows[i] = { ...win, maximized: false }
    }
  }
  desk.windows = [...windows, frame]
  return insert(desk, frame.id, focusedId, deskAspect(desk))
}

export function swapDesktopTiles(desk: TilingDesk, sourceId: string, targetId: string): void {
  if (sourceId === targetId || !desk.tiling) return
  const swap = (tree: TileNode): TileNode =>
    isLeaf(tree)
      ? { id: tree.id === sourceId ? targetId : tree.id === targetId ? sourceId : tree.id }
      : { ...tree, first: swap(tree.first), second: swap(tree.second) }
  desk.tiling = swap(desk.tiling)
}

export function tileDropAction(desk: TilingDesk, sourceId: string, targetId: string, onHeader: boolean, detachedTab: boolean): TileDropAction | null {
  const target = tileLeaves(desk.tiling).find(leaf => leaf.id === targetId)
  if (!target || sourceId === targetId) return null
  if (onHeader || (detachedTab && !canSplit(target))) return "bundle"
  return detachedTab ? "split" : "swap"
}

export function placeDetachedTile(desk: TilingDesk, frameId: string, targetId: string): string {
  const ids = new Set(desk.windows.filter(frame => !frame.minimized && frame.id !== frameId).map(frame => frame.id))
  desk.tiling = prune(desk.tiling, ids)
  return insert(desk, frameId, targetId, deskAspect(desk))
}

export function tileFrameGeometry(leaf: TileRect): Record<"left" | "top" | "width" | "height", string> {
  return {
    left: `calc(${leaf.x * 100}% + var(--desktop-tile-gap))`,
    top: `calc(${leaf.y * 100}% + var(--desktop-tile-gap))`,
    width: `calc(${leaf.w * 100}% - var(--desktop-tile-gap) * 2)`,
    height: `calc(${leaf.h * 100}% - var(--desktop-tile-gap) * 2)`,
  }
}
