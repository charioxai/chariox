// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Right-click (desktop) and touch long-press (phone) menu trigger for App tiles.
// Cancels if the finger moves (so scrolling still works) and suppresses the trailing tap so releasing a long-press never opens the App.
import { useEffect, useRef } from "react"

export const tileLongPressMs = 450
const moveThresholdPx = 6

export interface TileMenuTrigger {
  readonly x: number
  readonly y: number
  readonly anchor: HTMLElement
}

export function useTileLongPress(onTrigger: (trigger: TileMenuTrigger) => void) {
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const origin = useRef({ x: 0, y: 0, pointerId: -1 })
  const touchActive = useRef(false)
  const held = useRef(false)

  const cancel = () => {
    if (timer.current !== null) clearTimeout(timer.current)
    timer.current = null
  }

  useEffect(() => cancel, [])

  return {
    onPointerDown(event: React.PointerEvent<HTMLElement>) {
      if (event.pointerType !== "touch") return
      touchActive.current = true
      held.current = false
      const anchor = event.currentTarget
      const x = event.clientX
      const y = event.clientY
      origin.current = { x, y, pointerId: event.pointerId }
      cancel()
      timer.current = setTimeout(() => {
        timer.current = null
        held.current = true
        onTrigger({ x, y, anchor })
      }, tileLongPressMs)
    },
    onPointerMove(event: React.PointerEvent<HTMLElement>) {
      if (timer.current === null || event.pointerId !== origin.current.pointerId) return
      if (Math.hypot(event.clientX - origin.current.x, event.clientY - origin.current.y) > moveThresholdPx) {
        cancel()
      }
    },
    onPointerUp() {
      touchActive.current = false
      cancel()
    },
    /** For a menu that opens as a sheet: without this the lifted finger still clicks, and the click closes the sheet it opened. */
    onTouchEnd(event: React.TouchEvent<HTMLElement>) {
      if (!held.current) return
      held.current = false
      if (event.cancelable) event.preventDefault()
    },
    onPointerCancel() {
      touchActive.current = false
      cancel()
    },
    onPointerLeave() {
      cancel()
    },
    onContextMenu(event: React.MouseEvent<HTMLElement>) {
      event.preventDefault()
      event.stopPropagation()
      cancel()
      if (touchActive.current) {
        if (held.current) return
        held.current = true
      }
      onTrigger({ x: event.clientX, y: event.clientY, anchor: event.currentTarget })
    },
    consumeClick(): boolean {
      touchActive.current = false
      cancel()
      if (!held.current) return false
      held.current = false
      return true
    },
  }
}
