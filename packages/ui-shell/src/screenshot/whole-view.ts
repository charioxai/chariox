// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { intersection, type Rect } from "./geometry.js"

const maxCrop = 2

/** The whole view a click captures: whole CSS pixels the source owns. A fractional edge pixel, or an edge line a sibling's
 * border or scrollbar mostly covers, is cropped (at most two pixels per side) instead of making the capture refuse. */
export function wholeViewRegion(view: Rect, owns: (x: number, y: number) => boolean): Rect {
  let left = Math.ceil(view.x), top = Math.ceil(view.y)
  let right = Math.floor(view.x + view.width), bottom = Math.floor(view.y + view.height)
  // An edge line counts as the source's while at least half of its pixels are.
  const ownsColumn = (x: number) => { let own = 0; for (let y = top; y < bottom; y++) own += owns(x + 0.5, y + 0.5) ? 1 : 0; return own * 2 >= bottom - top }
  const ownsRow = (y: number) => { let own = 0; for (let x = left; x < right; x++) own += owns(x + 0.5, y + 0.5) ? 1 : 0; return own * 2 >= right - left }
  for (let i = 0; i < maxCrop && right - left > 1 && !ownsColumn(left); i++) left++
  for (let i = 0; i < maxCrop && right - left > 1 && !ownsColumn(right - 1); i++) right--
  for (let i = 0; i < maxCrop && bottom - top > 1 && !ownsRow(top); i++) top++
  for (let i = 0; i < maxCrop && bottom - top > 1 && !ownsRow(bottom - 1); i++) bottom--
  return right > left && bottom > top ? { x: left, y: top, width: right - left, height: bottom - top } : view
}

/** The surface a click lands on: the one the topmost element or its enclosing window belongs to (a window opened over
 * another surface hides it); otherwise use the first rectangle containing the point. A click on the blank part of a window
 * (around its page) is the window's own surface: the person is capturing the window, never the host UI hidden below it. */
export function surfaceAtPoint<T extends { element: Element; surface: { bounds: Rect } }>(surfaces: T[], point: Rect, top: Element | null): T | undefined {
  let firstHit: T | undefined
  for (let i = 0; i < surfaces.length; i++) {
    const candidate = surfaces[i]!
    if (!intersection(point, candidate.surface.bounds)) continue
    if (firstHit === undefined) firstHit = candidate
    if (top !== null && candidate.element.contains(top)) return candidate
  }
  const window = top?.closest('[role="dialog"]')
  if (window) {
    for (let i = 0; i < surfaces.length; i++) {
      const candidate = surfaces[i]!
      if (window.contains(candidate.element)) return candidate
    }
  }
  return firstHit
}
