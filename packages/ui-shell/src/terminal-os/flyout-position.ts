// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the Room flyouts share to place and key a menu; a module of its own so the Sidebar's project flyout does not load the Room flyout.
import type { KeyboardEvent as ReactKeyboardEvent } from "react"

const MARGIN = 8
const SUBMENU_GAP = 6
const MIN_STACKED_HEIGHT = 120

export interface FlyoutRect {
  readonly left: number
  readonly right: number
  readonly top: number
  readonly bottom: number
}

export function position(panel: HTMLElement, left: number, top: number, view: Window) {
  const safeLeft = Number.isFinite(left) ? left : MARGIN
  const safeTop = Number.isFinite(top) ? top : MARGIN
  // Batch both dimension reads before writing inline styles so flyout placement never triggers read-write-read layout thrash.
  const panelWidth = panel.offsetWidth
  const panelHeight = panel.offsetHeight
  const nextLeft = `${Math.max(MARGIN, Math.min(Math.max(MARGIN, view.innerWidth - panelWidth - MARGIN), safeLeft))}px`
  const nextTop = `${Math.max(MARGIN, Math.min(Math.max(MARGIN, view.innerHeight - panelHeight - MARGIN), safeTop))}px`
  if (panel.style.left !== nextLeft) panel.style.left = nextLeft
  if (panel.style.top !== nextTop) panel.style.top = nextTop
}

export type SubmenuPlacement = "right" | "left" | "below" | "above"

export function isStackedPlacement(placement: SubmenuPlacement | null): boolean {
  return placement === "below" || placement === "above"
}

/**
 * Places a submenu beside its parent panel when either side fits inside the viewport.
 * On narrow viewports where neither side has room without overlapping the parent menu, stacks the
 * submenu below (or above) the parent instead of clamping horizontally on top of its items.
 */
export function positionSubmenu(
  panel: HTMLElement,
  parent: FlyoutRect,
  targetTop: number,
  view: Window,
  avoid: FlyoutRect = parent,
): SubmenuPlacement {
  const panelWidth = panel.offsetWidth
  const panelHeight = panel.style.maxHeight ? Math.max(panel.offsetHeight, panel.scrollHeight) : panel.offsetHeight
  const fitsRight = parent.right + SUBMENU_GAP + panelWidth <= view.innerWidth - MARGIN
  const fitsLeft = parent.left - SUBMENU_GAP - panelWidth >= MARGIN

  let left: number
  let top: number
  let maxHeight = ""
  let placement: SubmenuPlacement

  if (fitsRight) {
    left = parent.right + SUBMENU_GAP
    top = targetTop
    placement = "right"
  } else if (fitsLeft) {
    left = parent.left - SUBMENU_GAP - panelWidth
    top = targetTop
    placement = "left"
  } else {
    left = parent.left
    const belowTop = avoid.bottom + SUBMENU_GAP
    const belowSpace = Math.max(0, view.innerHeight - MARGIN - belowTop)
    const aboveSpace = Math.max(0, avoid.top - SUBMENU_GAP - MARGIN)
    if (panelHeight <= belowSpace) {
      top = belowTop
      placement = "below"
    } else if (panelHeight <= aboveSpace) {
      top = avoid.top - SUBMENU_GAP - panelHeight
      placement = "above"
    } else if (belowSpace >= aboveSpace && belowSpace >= MIN_STACKED_HEIGHT) {
      top = belowTop
      maxHeight = `${Math.floor(belowSpace)}px`
      placement = "below"
    } else if (aboveSpace >= MIN_STACKED_HEIGHT) {
      top = MARGIN
      maxHeight = `${Math.floor(aboveSpace)}px`
      placement = "above"
    } else if (belowSpace >= aboveSpace) {
      top = belowTop
      placement = "below"
    } else {
      top = MARGIN
      placement = "above"
    }
  }

  const effectiveHeight = maxHeight ? Math.min(panelHeight, Number.parseFloat(maxHeight)) : panelHeight
  const safeLeft = Number.isFinite(left) ? left : MARGIN
  const safeTop = Number.isFinite(top) ? top : MARGIN
  const nextLeft = `${Math.max(MARGIN, Math.min(Math.max(MARGIN, view.innerWidth - panelWidth - MARGIN), safeLeft))}px`
  const nextTop = `${Math.max(MARGIN, Math.min(Math.max(MARGIN, view.innerHeight - effectiveHeight - MARGIN), safeTop))}px`
  if (panel.style.maxHeight !== maxHeight) panel.style.maxHeight = maxHeight
  if (panel.style.left !== nextLeft) panel.style.left = nextLeft
  if (panel.style.top !== nextTop) panel.style.top = nextTop
  return placement
}

export function moveMenuFocus(event: ReactKeyboardEvent<HTMLElement>) {
  const typeahead = event.key.length === 1 && event.key !== " " && !event.metaKey && !event.ctrlKey && !event.altKey
  if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key) && !typeahead) return
  const choices = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")]
  const target = event.target as { closest?: (selector: string) => Element | null } | null
  const button = (typeof target?.closest === "function" ? target.closest("button") : target) as HTMLButtonElement | null
  const index = button ? choices.indexOf(button) : -1
  if (index < 0 || choices.length === 0) return
  event.preventDefault(); event.stopPropagation()
  if (event.key === "Home") choices[0]?.focus()
  else if (event.key === "End") choices.at(-1)?.focus()
  else if (typeahead) [...choices.slice(index + 1), ...choices.slice(0, index + 1)].find(choice => choice.textContent?.trim().toLowerCase().startsWith(event.key.toLowerCase()))?.focus()
  else choices[(index + (event.key === "ArrowDown" ? 1 : choices.length - 1)) % choices.length]?.focus()
}
