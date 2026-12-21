// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Floating windows follow the viewport: scaled on resize, one full window on
// compact screens, and always inside the viewport.

export interface Viewport {
  width: number
  height: number
}

export interface WindowBounds {
  x: number
  y: number
  w: number
  h: number
  maximized?: boolean
}

export interface ResizeContext {
  compact: boolean
  wasCompact: boolean
  focused: boolean
}

function fitBounds(bounds: WindowBounds, viewport: Viewport): WindowBounds {
  const next = { ...bounds }
  next.w = Math.max(310, Math.min(next.w, viewport.width - 16))
  next.h = Math.max(245, Math.min(next.h, viewport.height - 16))
  next.x = Math.max(8, Math.min(next.x, viewport.width - next.w - 8))
  next.y = Math.max(8, Math.min(next.y, viewport.height - next.h - 8))
  return next
}

function compactBounds(bounds: WindowBounds, viewport: Viewport): WindowBounds {
  return { ...bounds, x: 6, y: 6, w: Math.max(0, viewport.width - 12), h: Math.max(0, viewport.height - 12) }
}

export function resizeFloatingWindow(bounds: WindowBounds, previousViewport: Viewport | null, viewport: Viewport, { compact, wasCompact, focused }: ResizeContext): WindowBounds {
  if (bounds.maximized) return { ...bounds }
  if (compact) return focused ? compactBounds(bounds, viewport) : { ...bounds }
  if (!previousViewport) return fitBounds(bounds, viewport)
  if (wasCompact && !focused) return fitBounds(bounds, viewport)
  const source = wasCompact ? compactBounds(bounds, previousViewport) : bounds
  return fitBounds(
    {
      ...source,
      x: (source.x * viewport.width) / previousViewport.width,
      y: (source.y * viewport.height) / previousViewport.height,
      w: (source.w * viewport.width) / previousViewport.width,
      h: (source.h * viewport.height) / previousViewport.height,
    },
    viewport,
  )
}
