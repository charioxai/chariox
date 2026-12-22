// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The draggable, keyboard-adjustable line between two tiles.
import { memo, type KeyboardEvent, type PointerEvent, type RefObject } from "react"

import type { TileSplit } from "@chariox/terminal-os-model"

const keyStep = 0.05

export const Splitter = memo(function Splitter({ split, desktop, onResize }: { readonly split: TileSplit; readonly desktop: RefObject<HTMLElement | null>; readonly onResize: (path: string, ratio: number) => void }) {
  const horizontal = split.axis === "y"
  const boundary = (horizontal ? split.y + split.h * split.ratio : split.x + split.w * split.ratio) * 100
  // The prototype's handle: as wide as the gap between the tiles, between their ends.
  const position = horizontal
    ? { left: `calc(${split.x * 100}% + var(--desktop-tile-gap))`, top: `calc(${boundary}% - var(--desktop-tile-gap))`, width: `calc(${split.w * 100}% - var(--desktop-tile-gap) * 2)`, height: "calc(var(--desktop-tile-gap) * 2)" }
    : { left: `calc(${boundary}% - var(--desktop-tile-gap))`, top: `calc(${split.y * 100}% + var(--desktop-tile-gap))`, width: "calc(var(--desktop-tile-gap) * 2)", height: `calc(${split.h * 100}% - var(--desktop-tile-gap) * 2)` }
  const drag = (event: PointerEvent) => {
    const bounds = desktop.current?.getBoundingClientRect()
    if (!bounds || bounds.width === 0 || bounds.height === 0 || event.button !== 0) return
    event.preventDefault()
    const move = (moved: globalThis.PointerEvent) => {
      const along = horizontal ? (moved.clientY - bounds.top) / bounds.height : (moved.clientX - bounds.left) / bounds.width
      onResize(split.path, (along - (horizontal ? split.y : split.x)) / (horizontal ? split.h : split.w))
    }
    const end = () => {
      document.removeEventListener("pointermove", move)
      document.removeEventListener("pointerup", end)
      document.removeEventListener("pointercancel", end)
    }
    document.addEventListener("pointermove", move, { passive: true })
    document.addEventListener("pointerup", end, { passive: true })
    document.addEventListener("pointercancel", end, { passive: true })
  }
  const nudge = (event: KeyboardEvent) => {
    const smaller = horizontal ? "ArrowUp" : "ArrowLeft"
    const larger = horizontal ? "ArrowDown" : "ArrowRight"
    if (event.key !== smaller && event.key !== larger) return
    // A modified arrow is a shell shortcut (window or Desk navigation): leave it to the document listener.
    if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return
    event.preventDefault()
    onResize(split.path, split.ratio + (event.key === larger ? keyStep : -keyStep))
  }
  return (
    <div role="separator" tabIndex={0} className="desktop-tile-separator" data-axis={split.axis} data-split-path={split.path} style={position}
      aria-label="Resize tiles" aria-orientation={horizontal ? "horizontal" : "vertical"} aria-valuemin={Math.round(split.min * 100)} aria-valuemax={Math.round(split.max * 100)} aria-valuenow={Math.round(split.ratio * 100)}
      onPointerDown={drag} onKeyDown={nudge} />
  )
})
