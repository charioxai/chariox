// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const INNER_PANEL_COLLAPSE_WIDTH = 455

export function shouldCollapseInnerPanel({ width, collapsedByUser = false, expandedByUser = false }: { width: number; collapsedByUser?: boolean; expandedByUser?: boolean }): boolean {
  return collapsedByUser || (width <= INNER_PANEL_COLLAPSE_WIDTH && !expandedByUser)
}
