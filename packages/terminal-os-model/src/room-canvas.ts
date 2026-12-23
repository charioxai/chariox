// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// How many whole canvas tiles fit in the available size.
export function visibleCanvasTiles(availableSize: number, step: number): number {
  // client sizes are rounded to pixels; computed grid tracks retain fractions.
  // Don't mistake that rounding difference for a whole hidden track.
  return Math.max(1, Math.floor((availableSize + 0.5) / step))
}

export interface CanvasGrid { readonly rows: number; readonly columnWidth: number }

const gap = 5, padding = 12, minimumPaneWidth = 185, minimumPaneHeight = 126

/**
 * The prototype's balance of tiles over the canvas: as many columns as fit, no more than the panes need to
 * keep to the canvas's shape, so the rest scrolls sideways. One tile is the whole canvas: that is a lone pane's grid, and the grid of full screen.
 */
export function canvasGrid(size: { readonly width: number; readonly height: number }, tiles: number): CanvasGrid {
  const usableWidth = Math.max(minimumPaneWidth, size.width - padding)
  const usableHeight = Math.max(minimumPaneHeight, size.height - padding)
  const columnsThatFit = Math.max(1, Math.floor((usableWidth + gap) / (minimumPaneWidth + gap)))
  const rowsThatFit = Math.max(1, Math.floor((usableHeight + gap) / (minimumPaneHeight + gap)))
  const balancedColumns = Math.max(1, Math.round(Math.sqrt((Math.max(1, tiles) * usableWidth * minimumPaneHeight) / (usableHeight * minimumPaneWidth))))
  const desiredColumns = Math.min(columnsThatFit, balancedColumns)
  const rows = Math.max(1, Math.min(rowsThatFit, Math.max(1, Math.ceil(tiles / desiredColumns))))
  const visibleColumns = Math.min(columnsThatFit, Math.max(1, Math.ceil(tiles / rows)))
  return { rows, columnWidth: Math.max(minimumPaneWidth, (usableWidth - gap * (visibleColumns - 1)) / visibleColumns) }
}
