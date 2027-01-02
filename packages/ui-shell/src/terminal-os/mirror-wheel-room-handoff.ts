// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Arbitrates whether a trusted horizontal wheel swipe over a Room's side-by-side Mirror2
// Browser pane should steer the Room's multi-pane strip instead of being swallowed by a
// page that cannot scroll sideways (Row 3289, Draft 2):
// - Scalar direction checks run first (before any DOM lookup or style read).
// - A page or inner scroller (including across open Shadow DOM and assigned slots) that can still
//   scroll sideways in the swipe direction keeps the swipe; CSS Overflow 3 viewport `overflow-x`
//   (`hidden` / `clip` with `<body>` propagation) and signed/reversed ranges (RTL, vertical
//   writing-mode, reversed flex) match Mirror2Wheel's native scroll contract.
// - Gesture locking and run-out handling use the Room strip's single `advanceWheelGesture` rule
//   (`blockedByContent`), with no second gesture state machine here.
// - A 1-pane Room (or fullscreen Browser hiding the strip) keeps everything identical to main.
import { wheelHorizontalDominance } from "@chariox/terminal-os-model/dist/room-canvas-wheel.js"
import { bodyPropagatesToViewport } from "../kernel/browser-mirror2-wheel.js"
import type { MirrorWheelHandoffDetail } from "../kernel-browser/mirror-wheel-handoff.js"
import { forwardStripWheel } from "./use-strip-wheel.js"

function isScrollableOverflow(value: string | undefined): boolean {
  return value === "auto" || value === "scroll" || value === "overlay"
}

function isHiddenOverflow(value: string | undefined): boolean {
  return value === "hidden" || value === "clip"
}

function hasSignedHorizontalRange(el: Element, style: CSSStyleDeclaration | null): boolean {
  if (el.scrollLeft < 0) return true
  if (!style) return false
  if (style.direction === "rtl") return true
  if (style.writingMode && style.writingMode !== "horizontal-tb") return true
  if (style.flexDirection && style.flexDirection.endsWith("reverse")) return true
  if ((style.display === "flex" || style.display === "inline-flex") && style.flexWrap === "wrap-reverse") return true
  return false
}

function elementCanScrollSideways(el: Element, style: CSSStyleDeclaration | null, dx: number): boolean {
  const maxX = el.scrollWidth - el.clientWidth
  if (maxX <= 1) return false
  // Mirror2Wheel leaves signed/reversed ranges (RTL, vertical writing-mode, reversed flex) to native scrolling.
  if (hasSignedHorizontalRange(el, style)) return true
  return dx > 0 ? el.scrollLeft < maxX - 1 : el.scrollLeft > 1
}

function nextComposedAncestor(cur: Element): Element | null {
  if (cur.assignedSlot) return cur.assignedSlot
  if (cur.parentElement) return cur.parentElement
  return (cur.getRootNode?.() as ShadowRoot | undefined)?.host ?? null
}

/**
 * Cheap scalar check run before any DOM walk so vertical, diagonal, untrusted, pinch/ctrl,
 * and 1-pane Room wheel events return immediately at zero DOM cost.
 */
export function isHorizontalBrowserPaneWheel(params: {
  readonly isTrusted: boolean
  readonly dx: number
  readonly dy: number
  readonly shiftKey: boolean
  readonly ctrlKey: boolean
  readonly stripPaneCount: number
}): boolean {
  if (!params.isTrusted || params.ctrlKey || params.stripPaneCount <= 1) return false
  const absDx = Math.abs(params.dx)
  if (absDx <= 0) return false
  return params.shiftKey || absDx >= wheelHorizontalDominance * Math.abs(params.dy)
}

/**
 * Whether `start` inside a mirrored document (walking composed ancestors across open Shadow DOM
 * and assigned slots, single-line `<input>`, document root respecting viewport `overflow-x`, and
 * enclosing same-origin nested iframes) can still scroll sideways in direction `dx` or owns a
 * signed/reversed horizontal range.
 */
export function canDocumentScrollSideways(
  startDoc: Document,
  start: Node | null,
  stopDoc: Document | null,
  dx: number,
): boolean {
  if (dx === 0) return false
  let curDoc: Document | null = startDoc
  let curNode: Node | null = start
  while (curDoc && curDoc !== stopDoc) {
    const curView: Window | null = curDoc.defaultView
    const root = curDoc.scrollingElement ?? curDoc.documentElement
    let cur: Element | null = curNode?.nodeType === 1 ? curNode as Element : curNode?.parentElement ?? null
    for (let depth = 0; cur && depth < 512; cur = nextComposedAncestor(cur), depth++) {
      if (cur === root || !curView) continue
      const style = curView.getComputedStyle(cur)
      if ((cur.localName === "input" || isScrollableOverflow(style.overflowX)) && elementCanScrollSideways(cur, style, dx)) {
        return true
      }
    }
    if (root) {
      const rootMaxX = root.scrollWidth - root.clientWidth
      if (rootMaxX > 1) {
        const htmlStyle = curView && curDoc.documentElement ? curView.getComputedStyle(curDoc.documentElement) : null
        const bodyStyle = curView && curDoc.body ? curView.getComputedStyle(curDoc.body) : null
        const viewportOverflowX = bodyPropagatesToViewport(curDoc) ? bodyStyle?.overflowX : htmlStyle?.overflowX
        if (!isHiddenOverflow(viewportOverflowX)) {
          if (
            hasSignedHorizontalRange(root, htmlStyle)
            || hasSignedHorizontalRange(root, bodyStyle)
            || elementCanScrollSideways(root, htmlStyle, dx)
          ) {
            return true
          }
        }
      }
    }
    let frameEl: Element | null = null
    try { frameEl = curView?.frameElement ?? null } catch { frameEl = null }
    curNode = frameEl
    curDoc = frameEl?.ownerDocument ?? null
  }
  return false
}

function toParentTimestamp(event: WheelEvent, sourceView: Window | null, parentView: Window | null): number {
  if (!sourceView || !parentView || sourceView === parentView) return event.timeStamp
  const srcOrigin = sourceView.performance?.timeOrigin
  const dstOrigin = parentView.performance?.timeOrigin
  if (Number.isFinite(srcOrigin) && Number.isFinite(dstOrigin) && srcOrigin !== dstOrigin) {
    return srcOrigin + event.timeStamp - dstOrigin
  }
  return event.timeStamp
}

/** Returns `strip` only when it is mounted and visible (not hidden or covered by secondary-fullscreen). */
export function visibleRoomStrip(strip: HTMLElement | null): HTMLElement | null {
  if (!strip || !strip.isConnected || strip.closest("[hidden], .secondary-fullscreen")) return null
  return strip
}

export function handleMirrorBrowserPaneWheelHandoff(handoffEvent: Event, strip: HTMLElement | null): boolean {
  const detail = (handoffEvent as CustomEvent<MirrorWheelHandoffDetail>).detail
  if (!detail || detail.event.defaultPrevented || detail.event.ctrlKey) return false
  const wheel = detail.event
  const shiftHorizontal = wheel.shiftKey && !wheel.deltaX
  const dx = shiftHorizontal ? wheel.deltaY : wheel.deltaX
  const dy = shiftHorizontal ? 0 : wheel.deltaY
  // Check direction and trust BEFORE touching the DOM (`visibleRoomStrip` -> `.closest(...)`).
  if (!isHorizontalBrowserPaneWheel({
    isTrusted: wheel.isTrusted,
    dx,
    dy,
    shiftKey: wheel.shiftKey,
    ctrlKey: wheel.ctrlKey,
    stripPaneCount: 2,
  })) {
    return false
  }
  const targetStrip = visibleRoomStrip(strip)
  const stripPaneCount = targetStrip ? Number(targetStrip.dataset.panes ?? "0") : 0
  if (stripPaneCount <= 1) return false

  const startTarget = detail.composedTarget ?? (wheel.target as Node | null)
  const blockedByContent = canDocumentScrollSideways(detail.doc, startTarget, targetStrip!.ownerDocument, dx)
  const parentAt = toParentTimestamp(wheel, detail.doc.defaultView, targetStrip!.ownerDocument.defaultView)
  // Feed `blockedByContent` into the Room strip's single `advanceWheelGesture` rule so page-scrolling
  // run-out (including tiny opposite lift-bounces) stays locked without a second state machine.
  const handled = forwardStripWheel(targetStrip, {
    dx: wheel.deltaX,
    dy: wheel.deltaY,
    deltaMode: wheel.deltaMode,
    shiftKey: wheel.shiftKey,
    ctrlKey: wheel.ctrlKey,
    at: parentAt,
    blockedByContent,
  })
  if (handled) {
    wheel.preventDefault()
    wheel.stopPropagation()
    handoffEvent.preventDefault()
    return true
  }
  return false
}
