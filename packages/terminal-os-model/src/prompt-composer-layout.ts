// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Prompt bar grows with its text up to a maximum height, then scrolls.

export interface ComposerMeasure {
  contentHeight: number
  lineHeight: number
}

export interface ComposerLayout {
  rows: number
  visibleRows: number
  textHeight: number
  boxHeight: number
  scrollable: boolean
}

export function promptComposerRows({ contentHeight, lineHeight }: ComposerMeasure): number {
  return Math.max(1, Math.ceil((contentHeight - 0.5) / lineHeight))
}

export function promptComposerLayout({ contentHeight, lineHeight, maximumBoxHeight }: ComposerMeasure & { maximumBoxHeight: number }): ComposerLayout {
  const rows = promptComposerRows({ contentHeight, lineHeight })
  const fixedBoxHeight = 40 - lineHeight
  const maximumVisibleRows = Math.max(1, Math.floor((maximumBoxHeight - fixedBoxHeight) / lineHeight))
  const visibleRows = Math.min(rows, maximumVisibleRows)
  const textHeight = visibleRows * lineHeight

  return { rows, visibleRows, textHeight, boxHeight: fixedBoxHeight + textHeight, scrollable: rows > visibleRows }
}
