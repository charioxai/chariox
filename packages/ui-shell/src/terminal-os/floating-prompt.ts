// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Desktop hidden-prompt geometry and dynamic Spotlight-style sizing.
export { desktopPromptVisibilityKey, useDesktopPromptHidden, type FloatingPoint, type FloatingPromptPlacement, type FloatingRect } from "./floating-prompt-pref.js"
import type { FloatingPoint, FloatingPromptPlacement, FloatingRect } from "./floating-prompt-pref.js"

export const FLOATING_PROMPT_MIN_WIDTH = 390
export const FLOATING_PROMPT_MAX_WIDTH = 560
export const FLOATING_PROMPT_MIN_HEIGHT = 96
export const FLOATING_PROMPT_MAX_HEIGHT = 280
export const FLOATING_PROMPT_POINTER_GAP = 14
export const FLOATING_PROMPT_EDGE_MARGIN = 14
export const FLOATING_PROMPT_CARD_GAP = 8

/**
 * Single source of truth for direct floating attachments inside `.prompt-bar` (outside `.prompt-box`)
 * that must float beside `.prompt-box` with `pointer-events: auto` while hidden-floating.
 */
export const PROMPT_FLOATING_ATTACHMENT_SELECTORS = [
  ".skill-picker",
  "[data-skill-picker]",
  ".dictation-error",
  "[data-dictation-problem]",
  ".prompt-bar-note",
] as const

export const PROMPT_FLOATING_ATTACHMENT_SELECTOR = PROMPT_FLOATING_ATTACHMENT_SELECTORS.join(", ")

/** Direct-child notice elements of `.prompt-bar` (outside `.prompt-box`) whose height counts as part of the floating box. */
export const PROMPT_FLOATING_NOTICE_SELECTOR = ".dictation-error, [data-dictation-problem], .prompt-bar-note"

/**
 * Single source of truth for portaled or prompt-owned overlays/menus whose pointer/focus events
 * belong to the active prompt and must NOT trigger floating click-outside dismissal.
 */
export const PROMPT_OWNED_OVERLAY_SELECTORS = [
  "[data-prompt-owned]",
  "[data-prompt-owned-dialog]",
  "[data-stop-confirmation]",
  ...PROMPT_FLOATING_ATTACHMENT_SELECTORS,
  ".prompt-plus-menu",
  ".provider-menu",
  ".agent-option-submenu",
  ".model-chooser-menu",
  "[data-action='show-prompt-bar']",
  "[data-screenshot-overlay]",
  ".screenshot-capture-overlay",
  "[data-notes-overlay]",
  ".notes-overlay",
] as const

export const PROMPT_OWNED_OVERLAY_SELECTOR = PROMPT_OWNED_OVERLAY_SELECTORS.join(", ")

/** True when `node` belongs to the PromptBar itself or any registered prompt-owned menu/dialog/overlay. */
export function isPromptOwnedOverlay(
  node: EventTarget | null,
  promptBarEl: HTMLElement | null,
  promptBoxEl: HTMLElement | null,
): boolean {
  const el = node && typeof (node as Element).closest === "function" ? (node as Element) : null
  if (!el) return false
  if (promptBoxEl?.contains(el)) return true
  if (promptBarEl?.contains(el)) return true
  return Boolean(el.closest(PROMPT_OWNED_OVERLAY_SELECTOR))
}

export interface FloatingViewportInsets {
  readonly top: number
  readonly left: number
  readonly right: number
  readonly bottom: number
}

/** Computes the width of the floating prompt: starts compact enough for whole labels and expands horizontally with text up to maxWidth before wrapping. */
export function computeFloatingPromptWidth({
  textWidth,
  availableWidth,
  minWidth = FLOATING_PROMPT_MIN_WIDTH,
  maxWidth = FLOATING_PROMPT_MAX_WIDTH,
  horizontalChrome = 44,
}: {
  readonly textWidth: number
  readonly availableWidth: number
  readonly minWidth?: number
  readonly maxWidth?: number
  readonly horizontalChrome?: number
}): number {
  const effectiveMin = Math.min(minWidth, Math.max(280, Math.floor(availableWidth)))
  const clampedMax = Math.max(effectiveMin, Math.min(maxWidth, Math.floor(availableWidth)))
  const desired = Math.ceil(textWidth + horizontalChrome)
  return Math.max(effectiveMin, Math.min(clampedMax, desired))
}

/**
 * Computes the fixed placement of the floating prompt ONCE when it opens (at the first letter),
 * kept unchanged until the box closes (re-clamped only if the viewport itself resizes):
 * - Horizontal: reserves room for `effectiveMaxWidth` from the very first letter (`left` is offset left
 *   near the right edge so growing from compact -> max width NEVER moves the box sideways).
 * - Vertical: opens downward from a fixed `top` when `effectiveMaxHeight` fits below the pointer,
 *   or anchors a fixed `bottom` edge near the bottom so multi-line/tile growth expands cleanly upward.
 */
export function resolveFloatingPromptPlacement({
  pointer,
  focusedWindow,
  viewport,
  insets,
  maxWidth = FLOATING_PROMPT_MAX_WIDTH,
  maxHeight = FLOATING_PROMPT_MAX_HEIGHT,
  gap = FLOATING_PROMPT_POINTER_GAP,
}: {
  readonly pointer: FloatingPoint | null
  readonly focusedWindow: FloatingRect | null
  readonly viewport: { readonly width: number; readonly height: number }
  readonly insets: FloatingViewportInsets
  readonly maxWidth?: number
  readonly maxHeight?: number
  readonly gap?: number
}): FloatingPromptPlacement {
  const availW = Math.max(240, Math.floor(viewport.width - insets.left - insets.right))
  const availH = Math.max(96, Math.floor(viewport.height - insets.top - insets.bottom))
  const effectiveMaxWidth = Math.min(maxWidth, availW)
  const effectiveMaxHeight = Math.min(maxHeight, availH)

  const minLeft = insets.left
  const maxLeft = Math.max(minLeft, viewport.width - insets.right - effectiveMaxWidth)

  let rawLeft: number
  if (pointer) {
    // Clamp pointer into current viewport first so cross-monitor coordinates never push placement off-screen.
    const px = Math.max(0, Math.min(viewport.width, pointer.x))
    rawLeft = px + gap
  } else if (focusedWindow && focusedWindow.width > 0 && focusedWindow.height > 0) {
    rawLeft = focusedWindow.left + (focusedWindow.width - effectiveMaxWidth) / 2
  } else {
    rawLeft = minLeft + (availW - effectiveMaxWidth) / 2
  }
  const left = Math.round(Math.max(minLeft, Math.min(maxLeft, rawLeft)))

  if (pointer) {
    const py = Math.max(0, Math.min(viewport.height, pointer.y))
    const candidateTop = Math.max(insets.top, py + gap)
    if (candidateTop + effectiveMaxHeight <= viewport.height - insets.bottom) {
      const top = Math.round(candidateTop)
      return {
        left,
        verticalAnchor: "top",
        top,
        bottom: null,
        maxWidth: effectiveMaxWidth,
        maxHeight: Math.max(96, viewport.height - insets.bottom - top),
        topInset: insets.top,
      }
    }
    const maxBottom = Math.max(insets.bottom, viewport.height - insets.top - effectiveMaxHeight)
    const rawBottom = viewport.height - (py - gap)
    const bottom = Math.round(Math.max(insets.bottom, Math.min(maxBottom, rawBottom)))
    return {
      left,
      verticalAnchor: "bottom",
      top: null,
      bottom,
      maxWidth: effectiveMaxWidth,
      maxHeight: Math.max(96, viewport.height - insets.top - bottom),
      topInset: insets.top,
    }
  }

  const minTop = insets.top
  const maxTop = Math.max(minTop, viewport.height - insets.bottom - effectiveMaxHeight)
  const rawTop = focusedWindow && focusedWindow.width > 0 && focusedWindow.height > 0
    ? focusedWindow.top + (focusedWindow.height - effectiveMaxHeight) / 2
    : minTop + (availH - effectiveMaxHeight) / 2
  const top = Math.round(Math.max(minTop, Math.min(maxTop, rawTop)))
  return {
    left,
    verticalAnchor: "top",
    top,
    bottom: null,
    maxWidth: effectiveMaxWidth,
    maxHeight: Math.max(96, viewport.height - insets.bottom - top),
    topInset: insets.top,
  }
}

/**
 * Legacy helper kept for existing tests: places a known box size within safe viewport bounds,
 * using the same fixed-origin clamping rule.
 */
export function clampFloatingPromptPosition({
  pointer,
  focusedWindow,
  viewport,
  insets,
  size,
  gap = FLOATING_PROMPT_POINTER_GAP,
}: {
  readonly pointer: FloatingPoint | null
  readonly focusedWindow: FloatingRect | null
  readonly viewport: { readonly width: number; readonly height: number }
  readonly insets: FloatingViewportInsets
  readonly size: { readonly width: number; readonly height: number }
  readonly gap?: number
}): { readonly left: number; readonly top: number } {
  const placed = resolveFloatingPromptPlacement({
    pointer,
    focusedWindow,
    viewport,
    insets,
    maxWidth: size.width,
    maxHeight: size.height,
    gap,
  })
  const top = placed.verticalAnchor === "top"
    ? (placed.top ?? insets.top)
    : Math.round(Math.max(insets.top, viewport.height - (placed.bottom ?? insets.bottom) - size.height))
  return { left: placed.left, top }
}

/** Measures the single-line rendered width of text using the textarea's computed font (canvas fast-path with character fallback for jsdom). */
export function measureSingleLineTextWidth(text: string, textarea: HTMLTextAreaElement | null): number {
  if (!text) return 0
  const lines = text.split("\n")
  let longest = ""
  for (const line of lines) {
    if (line.length > longest.length) longest = line
  }
  if (!longest) return 0
  if (textarea && typeof document !== "undefined") {
    try {
      const view = textarea.ownerDocument.defaultView
      if (!/jsdom/i.test(view?.navigator?.userAgent ?? "")) {
        const computed = view?.getComputedStyle(textarea)
        const canvas = textarea.ownerDocument.createElement("canvas")
        const ctx = canvas.getContext("2d")
        if (ctx && computed) {
          const font = computed.font || `${computed.fontWeight || "400"} ${computed.fontSize || "14px"} ${computed.fontFamily || "sans-serif"}`
          ctx.font = font
          const measured = ctx.measureText(longest).width
          if (Number.isFinite(measured) && measured > 0) return measured
        }
      }
    } catch {
      // Fallback below when canvas context is unavailable.
    }
  }
  return longest.length * 8.2
}

export type FloatingCardAvoidanceSide = "above" | "below" | "left" | "right"

export interface FloatingCardAvoidancePlacement {
  readonly side: FloatingCardAvoidanceSide
  readonly attachmentSide: "above" | "below"
  readonly left: number
  readonly verticalAnchor: "top" | "bottom"
  readonly top: number | null
  readonly bottom: number | null
  readonly maxWidth: number
  readonly maxHeight: number
  readonly fallbackOverlap: boolean
}

/**
 * Keeps an open floating prompt (including any attached floating notice) clear of overlapping Room question cards
 * without jumping while typing:
 * 1) Above the card if >= minHeight + noticeReserve fits (shrinking & scrolling internally down to minHeight).
 * 2) Otherwise below the card by the same rule.
 * 3) Otherwise beside it (left or right) if >= normalWidth fits.
 * 4) Only if none fits: the side with the most room at smallest height, keeping the typed line inside the viewport.
 */
export function resolveFloatingPromptCardAvoidance({
  placed,
  boxWidth,
  boxHeight,
  cards,
  viewport,
  insets,
  lockedSide = null,
  gap = FLOATING_PROMPT_CARD_GAP,
  minHeight = FLOATING_PROMPT_MIN_HEIGHT,
  normalWidth = FLOATING_PROMPT_MIN_WIDTH,
  noticeReserve = 0,
  baseAttachmentSide = "above",
}: {
  readonly placed: FloatingPromptPlacement
  readonly boxWidth: number
  readonly boxHeight: number
  readonly cards: readonly FloatingRect[]
  readonly viewport: { readonly width: number; readonly height: number }
  readonly insets: FloatingViewportInsets
  readonly lockedSide?: FloatingCardAvoidanceSide | null
  readonly gap?: number
  readonly minHeight?: number
  readonly normalWidth?: number
  readonly noticeReserve?: number
  readonly baseAttachmentSide?: "above" | "below"
}): FloatingCardAvoidancePlacement | null {
  if (cards.length === 0 || boxHeight <= 0) return null
  const reserve = Math.max(0, Math.ceil(noticeReserve))
  const neededVert = minHeight + reserve
  const effWidth = Math.max(normalWidth, Math.min(placed.maxWidth, Math.round(boxWidth) || normalWidth))
  const baseLeft = placed.left
  const baseRight = baseLeft + effWidth
  const baseTop = placed.verticalAnchor === "top" && placed.top !== null
    ? placed.top
    : viewport.height - (placed.bottom ?? insets.bottom) - boxHeight
  const baseBottom = baseTop + boxHeight
  // Include any attached external notice in the overlap footprint so a notice alone cannot land over a question card.
  const combinedTop = reserve > 0 && baseAttachmentSide === "above" ? baseTop - reserve : baseTop
  const combinedBottom = reserve > 0 && baseAttachmentSide === "below" ? baseBottom + reserve : baseBottom

  let cardTop = Number.POSITIVE_INFINITY
  let cardBottom = Number.NEGATIVE_INFINITY
  let cardLeft = Number.POSITIVE_INFINITY
  let cardRight = Number.NEGATIVE_INFINITY
  let overlaps = false
  for (const card of cards) {
    if (card.width <= 0 || card.height <= 0) continue
    const cLeft = card.left
    const cRight = card.left + card.width
    const cTop = card.top
    const cBottom = card.top + card.height
    if (baseLeft < cRight && baseRight > cLeft && combinedTop < cBottom && combinedBottom > cTop) {
      overlaps = true
      cardTop = Math.min(cardTop, cTop)
      cardBottom = Math.max(cardBottom, cBottom)
      cardLeft = Math.min(cardLeft, cLeft)
      cardRight = Math.max(cardRight, cRight)
    }
  }
  if (!overlaps) return null

  const availAbove = Math.floor(cardTop - gap - insets.top)
  const belowTop = Math.ceil(cardBottom + gap)
  const availBelow = Math.floor(viewport.height - insets.bottom - belowTop)
  const availLeft = Math.floor(cardLeft - gap - insets.left)
  const rightLeft = Math.ceil(cardRight + gap)
  const availRight = Math.floor(viewport.width - insets.right - rightLeft)
  const fullVertAvail = Math.max(minHeight, Math.floor(viewport.height - insets.top - insets.bottom))

  const placeAbove = (fallbackOverlap: boolean): FloatingCardAvoidancePlacement => {
    const maxBottom = Math.max(insets.bottom, Math.floor(viewport.height - insets.top - minHeight))
    const bottom = fallbackOverlap
      ? maxBottom
      : Math.min(maxBottom, Math.max(insets.bottom, Math.round(viewport.height - (cardTop - gap))))
    const maxHeight = fallbackOverlap
      ? minHeight
      : Math.max(minHeight, Math.floor(viewport.height - bottom - insets.top - reserve))
    return {
      side: "above",
      attachmentSide: fallbackOverlap ? "below" : "above",
      left: placed.left,
      verticalAnchor: "bottom",
      top: null,
      bottom,
      maxWidth: placed.maxWidth,
      maxHeight,
      fallbackOverlap,
    }
  }
  const placeBelow = (fallbackOverlap: boolean): FloatingCardAvoidancePlacement => {
    const maxTop = Math.max(insets.top, Math.floor(viewport.height - insets.bottom - minHeight))
    const top = fallbackOverlap ? maxTop : Math.min(maxTop, Math.max(insets.top, belowTop))
    const maxHeight = fallbackOverlap
      ? minHeight
      : Math.max(minHeight, Math.floor(viewport.height - insets.bottom - top - reserve))
    return {
      side: "below",
      attachmentSide: fallbackOverlap ? "above" : "below",
      left: placed.left,
      verticalAnchor: "top",
      top,
      bottom: null,
      maxWidth: placed.maxWidth,
      maxHeight,
      fallbackOverlap,
    }
  }
  const placeSide = (side: "left" | "right", left: number, maxWidth: number): FloatingCardAvoidancePlacement => {
    const clampedTop = Math.round(Math.max(insets.top, Math.min(viewport.height - insets.bottom - neededVert, baseTop)))
    const attachmentSide: "above" | "below" = clampedTop - insets.top >= reserve ? "above" : "below"
    const maxHeight = Math.max(
      minHeight,
      Math.floor(viewport.height - insets.bottom - clampedTop - (attachmentSide === "below" ? reserve : 0)),
    )
    return {
      side,
      attachmentSide,
      left,
      verticalAnchor: "top",
      top: clampedTop,
      bottom: null,
      maxWidth,
      maxHeight,
      fallbackOverlap: false,
    }
  }
  const placeLeft = (): FloatingCardAvoidancePlacement => {
    const maxWidth = Math.min(placed.maxWidth, Math.max(normalWidth, availLeft))
    const width = Math.min(maxWidth, effWidth)
    const left = Math.max(insets.left, Math.round(cardLeft - gap - width))
    return placeSide("left", left, maxWidth)
  }
  const placeRight = (): FloatingCardAvoidancePlacement => {
    const maxWidth = Math.min(placed.maxWidth, Math.max(normalWidth, availRight))
    const left = Math.max(insets.left, rightLeft)
    return placeSide("right", left, maxWidth)
  }

  const fits = (side: FloatingCardAvoidanceSide): boolean => {
    if (side === "above") return availAbove >= neededVert
    if (side === "below") return availBelow >= neededVert
    if (side === "left") return availLeft >= normalWidth && fullVertAvail >= neededVert
    return availRight >= normalWidth && fullVertAvail >= neededVert
  }

  if (lockedSide && fits(lockedSide)) {
    if (lockedSide === "above") return placeAbove(false)
    if (lockedSide === "below") return placeBelow(false)
    if (lockedSide === "left") return placeLeft()
    return placeRight()
  }

  if (fits("above")) return placeAbove(false)
  if (fits("below")) return placeBelow(false)
  if (fits("left") || fits("right")) {
    if (fits("left") && fits("right")) return availLeft >= availRight ? placeLeft() : placeRight()
    return fits("left") ? placeLeft() : placeRight()
  }
  // Tier 4 fallback: neither above, below, nor beside fits cleanly; pick the vertical edge with the most room at smallest height so the typed line stays visible.
  return availAbove >= availBelow ? placeAbove(true) : placeBelow(true)
}
