// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Sidebar flyouts: when a hover opens one, and where it sits beside its anchor.

export const SIDEBAR_SESSION_INITIAL_HOVER_DELAY = 1_000

export function sidebarSessionHoverDelay(flyoutOpen: boolean): number {
  return flyoutOpen ? 0 : SIDEBAR_SESSION_INITIAL_HOVER_DELAY
}

export function sidebarFlyoutShellAction(currentRoomId: string | null | undefined, nextRoomId: string): "create" | "keep" | "update" {
  if (!currentRoomId) return "create"
  return currentRoomId === nextRoomId ? "keep" : "update"
}

export function adjacentFlyoutLeft(anchorRect: { left: number; right: number }, flyoutWidth: number, viewportWidth: number, gap = 6, edge = 8): number {
  const right = anchorRect.right + gap
  if (right + flyoutWidth <= viewportWidth - edge) return right

  const left = anchorRect.left - flyoutWidth - gap
  if (left >= edge) return left

  const maximumLeft = Math.max(edge, viewportWidth - flyoutWidth - edge)
  return Math.max(edge, Math.min(maximumLeft, right))
}
