// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Rect } from "../geometry.js"

/** Replace the sharp pixels, including at the edge of a small selection. */
export function paintBlur(context: CanvasRenderingContext2D, rect: Rect) {
  if (![rect.x, rect.y, rect.width, rect.height].every(Number.isFinite) || rect.width <= 0 || rect.height <= 0) return
  const source = context.canvas
  const doc = source.ownerDocument ?? globalThis.document
  if (!doc) return
  const radius = Math.max(24, Math.min(128, rect.height / 2)), pad = Math.ceil(radius * 3)
  const copy = doc.createElement("canvas")
  try {
    copy.width = rect.width + pad * 2; copy.height = rect.height + pad * 2
    const target = copy.getContext("2d")
    if (!target) return
    // Extend the selected edge pixels so the filter never mixes in transparency
    // or sharp text from outside the user's rectangle.
    const xs = [[rect.x, 1, 0, pad], [rect.x, rect.width, pad, rect.width], [rect.x + rect.width - 1, 1, pad + rect.width, pad]]
    const ys = [[rect.y, 1, 0, pad], [rect.y, rect.height, pad, rect.height], [rect.y + rect.height - 1, 1, pad + rect.height, pad]]
    for (const [sx, sw, dx, dw] of xs) for (const [sy, sh, dy, dh] of ys) target.drawImage(source, sx!, sy!, sw!, sh!, dx!, dy!, dw!, dh!)
    context.save()
    try {
      context.beginPath(); context.rect(rect.x, rect.y, rect.width, rect.height); context.clip()
      context.clearRect(rect.x, rect.y, rect.width, rect.height)
      context.filter = `blur(${radius}px)`
      context.drawImage(copy, rect.x - pad, rect.y - pad)
    } finally { context.restore() }
  } finally { copy.width = 0; copy.height = 0 }
}
