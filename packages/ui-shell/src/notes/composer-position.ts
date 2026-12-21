// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Rect } from "../screenshot/geometry.js"

const gap = 8

/** Below the selection when it fits, else above when it fits, else the side with more room; always inside the viewport, even when the anchor is off screen. */
export function composerPosition(anchor: Rect, size: { width: number; height: number }, viewport: { width: number; height: number }) {
  const left = Math.max(gap, Math.min(viewport.width - size.width - gap, anchor.x))
  const below = anchor.y + anchor.height + gap
  const above = anchor.y - size.height - gap
  const spaceBelow = viewport.height - gap - below
  const spaceAbove = anchor.y - 2 * gap
  const top = spaceBelow >= size.height ? below : spaceAbove >= size.height ? above : spaceBelow >= spaceAbove ? below : above
  return { left, top: Math.max(gap, Math.min(viewport.height - size.height - gap, top)) }
}
