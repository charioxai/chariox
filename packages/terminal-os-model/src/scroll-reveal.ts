// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export function scrollTopToRevealItem({ scrollTop, viewportTop, viewportBottom, itemTop, itemBottom }: { scrollTop: number; viewportTop: number; viewportBottom: number; itemTop: number; itemBottom: number }): number {
  if (itemTop < viewportTop) return Math.max(0, scrollTop - (viewportTop - itemTop))
  if (itemBottom > viewportBottom) return scrollTop + itemBottom - viewportBottom
  return scrollTop
}
