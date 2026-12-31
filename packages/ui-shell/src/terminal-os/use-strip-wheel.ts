// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// How a person moves the strip with a pointer device: a deliberate sideways swipe or Shift + wheel steps one column
// (one pane in full screen), a pinch opens and closes the overview. Vertical scrolling and scrolling inside wide
// code blocks, tables, or terminals stay untouched.
import { useEffect, useRef } from "react"

import { stripPanes } from "@chariox/terminal-os-model/dist/pane-strip.js"
import {
  advanceWheelGesture,
  hasNestedHorizontalScroller,
  wheelDefaultPaneWidthPx,
  type WheelGesture,
} from "@chariox/terminal-os-model/dist/room-canvas-wheel.js"
import type { RoomStrip } from "./use-room-strip.js"

const pinchThreshold = 30
const pinchLock = 500
const lineDeltaPx = 40
const contentScrollBlockSelector = "[data-room-terminal-screen], [data-room-terminal], .xterm"

function wheelDeltaPx(value: number, deltaMode: number, pageSize: number): number {
  if (!Number.isFinite(value)) return 0
  if (deltaMode === 1) return value * lineDeltaPx
  if (deltaMode === 2) return value * pageSize
  return value
}

function targetPaneWidth(target: HTMLElement | null, strip: RoomStrip): number {
  const paneId = target?.closest<HTMLElement>("[data-strip-pane]")?.dataset.stripPane ?? strip.selected
  const boxed = paneId ? strip.geometry.boxes[paneId]?.w : undefined
  if (boxed && boxed > 0) return boxed
  const firstVisible = strip.geometry.columns.find(column => column.visible)
  if (firstVisible && firstVisible.w > 0) return firstVisible.w
  if (strip.size.width > 0) return strip.size.width
  return wheelDefaultPaneWidthPx
}

export function useStripWheel(strip: RoomStrip, scrollOverview: (delta: number) => void): void {
  const latest = useRef({ strip, scrollOverview })
  latest.current = { strip, scrollOverview }
  // The hook belongs to the component that draws the strip's view, so the element is there once it has mounted.
  useEffect(() => {
    const element = latest.current.strip.view.current
    if (!element) return
    const view = element.ownerDocument.defaultView!
    let gesture: WheelGesture | null = null
    let pinch = 0, lockedUntil = 0
    const wheel = (event: WheelEvent) => {
      const { strip: current, scrollOverview: scrolled } = latest.current
      if (event.ctrlKey) {
        // A trackpad pinch arrives as a wheel with Control held; the browser would zoom the page.
        event.preventDefault()
        if (event.timeStamp < lockedUntil) return
        pinch += event.deltaY
        if (!current.overview && pinch > pinchThreshold) { pinch = 0; lockedUntil = event.timeStamp + pinchLock; current.toggleOverview() }
        else if (current.overview && pinch < -pinchThreshold) { pinch = 0; lockedUntil = event.timeStamp + pinchLock; current.leaveOverview() }
        return
      }
      pinch = 0
      if (current.overview) { event.preventDefault(); scrolled(event.deltaX || event.deltaY); return }
      // With a single pane in the Room there are no neighbouring panes to switch to.
      if (stripPanes(current.layout).length <= 1) return
      const target = event.target instanceof view.HTMLElement ? event.target : (event.target as Node | null)?.parentElement ?? null
      const paneWidth = targetPaneWidth(target, current)
      // Shift turns the vertical wheel sideways; some browsers do it before the event, some leave it to the scroll.
      const shiftHorizontal = event.shiftKey && event.deltaX === 0
      const dx = wheelDeltaPx(shiftHorizontal ? event.deltaY : event.deltaX, event.deltaMode, paneWidth)
      const dy = shiftHorizontal ? 0 : wheelDeltaPx(event.deltaY, event.deltaMode, current.size.height || paneWidth)
      const blockedByContent = Boolean(
        event.defaultPrevented
        || target?.closest(contentScrollBlockSelector)
        || hasNestedHorizontalScroller(target, element, node => view.getComputedStyle(node).overflowX),
      )
      const step = advanceWheelGesture(gesture, {
        dx,
        dy,
        at: event.timeStamp,
        paneWidth,
        shiftKey: event.shiftKey,
        blockedByContent,
      })
      gesture = step.gesture
      if (step.preventDefault) event.preventDefault()
      if (step.navigate !== 0) current.scroll(step.navigate)
    }
    let touch: { readonly x: number; readonly y: number } | null = null
    let spread = 0
    const distance = (touches: TouchList) => Math.hypot(touches[0]!.clientX - touches[1]!.clientX, touches[0]!.clientY - touches[1]!.clientY)
    const start = (event: TouchEvent) => {
      touch = event.touches.length === 1 ? { x: event.touches[0]!.clientX, y: event.touches[0]!.clientY } : null
      if (event.touches.length === 2) spread = distance(event.touches)
    }
    const move = (event: TouchEvent) => {
      if (event.touches.length !== 2 || spread === 0) return
      const ratio = distance(event.touches) / spread
      const { strip: current } = latest.current
      if (ratio < 0.75 && !current.overview) { spread = 0; current.toggleOverview() }
      else if (ratio > 1.3 && current.overview) { spread = 0; current.leaveOverview() }
    }
    const end = (event: TouchEvent) => {
      spread = 0
      const { strip: current } = latest.current
      if (!touch || current.overview || event.changedTouches.length === 0) return
      const dx = event.changedTouches[0]!.clientX - touch.x, dy = event.changedTouches[0]!.clientY - touch.y
      touch = null
      if (Math.abs(dx) > 60 && Math.abs(dx) > 1.5 * Math.abs(dy)) current.scroll(dx < 0 ? 1 : -1)
    }
    // Safari reports a pinch as gesture events.
    const gestureChange = (event: Event) => {
      const { strip: current } = latest.current, scale = (event as Event & { scale?: number }).scale ?? 1
      event.preventDefault()
      if (scale < 0.8 && !current.overview) current.toggleOverview()
      else if (scale > 1.2 && current.overview) current.leaveOverview()
    }
    element.addEventListener("wheel", wheel, { passive: false })
    element.addEventListener("touchstart", start, { passive: true })
    element.addEventListener("touchmove", move, { passive: true })
    element.addEventListener("touchend", end, { passive: true })
    element.addEventListener("gesturechange", gestureChange)
    return () => {
      element.removeEventListener("wheel", wheel); element.removeEventListener("touchstart", start); element.removeEventListener("touchmove", move)
      element.removeEventListener("touchend", end); element.removeEventListener("gesturechange", gestureChange)
    }
  }, [])
}
