// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3293: iPhone-style bottom-edge-only upward unlock swipe gesture rules.
// Shared by DeviceLockScreen and the locked ActiveAgentCallScreen so a mere touch,
// long press, sideways brush, or swipe starting higher on the glass never unlocks.

export const BOTTOM_EDGE_RATIO = 0.18
export const BOTTOM_EDGE_MIN_PX = 96
export const BOTTOM_EDGE_MAX_PX = 160
export const SWIPE_UP_MIN_PX = 100
export const SWIPE_UP_HEIGHT_RATIO = 0.14
// Require clearly upward travel (at least ~51 deg above horizontal) so sideways drags never unlock.
export const SWIPE_UP_MIN_SLOPE = 1.25
export const SWIPE_MAX_DURATION_MS = 1_500

export interface SwipeContainerBounds {
  readonly bottom: number
  readonly height: number
}

export function resolveSwipeContainerBounds(
  element: Pick<HTMLElement, "getBoundingClientRect"> | null | undefined,
  fallbackHeight = typeof window !== "undefined" && window.innerHeight > 0 ? window.innerHeight : 800,
): SwipeContainerBounds {
  const rect = element?.getBoundingClientRect()
  if (rect && rect.height > 0) {
    return { bottom: rect.bottom, height: rect.height }
  }
  return { bottom: fallbackHeight, height: fallbackHeight }
}

export function bottomEdgeThresholdY(bounds: SwipeContainerBounds): number {
  const zoneHeight = Math.min(
    BOTTOM_EDGE_MAX_PX,
    Math.max(BOTTOM_EDGE_MIN_PX, bounds.height * BOTTOM_EDGE_RATIO),
  )
  return bounds.bottom - zoneHeight
}

export function isInBottomEdgeZone(startY: number, bounds: SwipeContainerBounds): boolean {
  if (!Number.isFinite(startY) || bounds.height <= 0) return false
  return startY >= bottomEdgeThresholdY(bounds) && startY <= bounds.bottom + 8
}

export function minUnlockSwipeDistancePx(containerHeight: number): number {
  return Math.max(SWIPE_UP_MIN_PX, containerHeight * SWIPE_UP_HEIGHT_RATIO)
}

export function isValidUnlockSwipe(input: {
  readonly startX: number
  readonly startY: number
  readonly endX: number
  readonly endY: number
  readonly durationMs: number
  readonly bounds: SwipeContainerBounds
}): boolean {
  if (!isInBottomEdgeZone(input.startY, input.bounds)) return false
  if (input.durationMs < 0 || input.durationMs > SWIPE_MAX_DURATION_MS) return false
  const upward = input.startY - input.endY
  const sideways = Math.abs(input.endX - input.startX)
  if (upward < minUnlockSwipeDistancePx(input.bounds.height)) return false
  return upward >= sideways * SWIPE_UP_MIN_SLOPE
}
