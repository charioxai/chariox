// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Desktop hidden-prompt geometry, per-device preference, and dynamic Spotlight-style sizing.
import { useCallback, useEffect, useState } from "react"
import { clientStorageChoiceKey, type ClientStorage } from "@chariox/terminal-domain"

export const FLOATING_PROMPT_MIN_WIDTH = 390
export const FLOATING_PROMPT_WIDE_THRESHOLD = 520
export const FLOATING_PROMPT_MAX_WIDTH = 560
export const FLOATING_PROMPT_POINTER_GAP = 14
export const FLOATING_PROMPT_EDGE_MARGIN = 14

export interface FloatingPoint {
  readonly x: number
  readonly y: number
}

export interface FloatingRect {
  readonly left: number
  readonly top: number
  readonly width: number
  readonly height: number
}

export interface FloatingViewportInsets {
  readonly top: number
  readonly left: number
  readonly right: number
  readonly bottom: number
}

export function desktopPromptVisibilityKey(principal: string) {
  return clientStorageChoiceKey(`chariox.os.v1.desktop-prompt.${principal}`, ["shown", "hidden"])
}

export function useDesktopPromptHidden(storage: ClientStorage, principal: string | null): {
  readonly hidden: boolean
  readonly setHidden: (next: boolean) => void
  readonly toggleHidden: () => void
} {
  const [hidden, setHiddenState] = useState(() => (principal ? storage.read(desktopPromptVisibilityKey(principal)) === "hidden" : false))
  useEffect(() => {
    setHiddenState(principal ? storage.read(desktopPromptVisibilityKey(principal)) === "hidden" : false)
  }, [principal, storage])
  const setHidden = useCallback((next: boolean) => {
    setHiddenState(next)
    if (principal) storage.write(desktopPromptVisibilityKey(principal), next ? "hidden" : "shown")
  }, [principal, storage])
  const toggleHidden = useCallback(() => {
    setHiddenState(prev => {
      const next = !prev
      if (principal) storage.write(desktopPromptVisibilityKey(principal), next ? "hidden" : "shown")
      return next
    })
  }, [principal, storage])
  return { hidden, setHidden, toggleHidden }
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
 * Places the floating prompt beside the mouse pointer (or centered in the focused window if pointer is outside/unmoved),
 * flipping away from right/bottom edges and clamping strictly inside the safe desktop viewport bounds.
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
  const minLeft = insets.left
  const maxLeft = Math.max(minLeft, viewport.width - insets.right - size.width)
  const minTop = insets.top
  const maxTop = Math.max(minTop, viewport.height - insets.bottom - size.height)

  let left: number
  let top: number

  if (pointer) {
    left = pointer.x + gap
    if (left + size.width > viewport.width - insets.right) {
      left = pointer.x - size.width - gap
    }
    top = pointer.y + gap
    if (top + size.height > viewport.height - insets.bottom) {
      top = pointer.y - size.height - gap
    }
  } else if (focusedWindow && focusedWindow.width > 0 && focusedWindow.height > 0) {
    left = focusedWindow.left + (focusedWindow.width - size.width) / 2
    top = focusedWindow.top + (focusedWindow.height - size.height) / 2
  } else {
    left = minLeft + (Math.max(0, viewport.width - insets.left - insets.right) - size.width) / 2
    top = minTop + (Math.max(0, viewport.height - insets.top - insets.bottom) - size.height) / 2
  }

  return {
    left: Math.round(Math.max(minLeft, Math.min(maxLeft, left))),
    top: Math.round(Math.max(minTop, Math.min(maxTop, top))),
  }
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
