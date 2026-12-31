// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Deferred Overlay wrapper for error fallbacks and rarely-shown popups so overlay.ts stays out of the initial bundle.
import { memo, useEffect, useRef, type ComponentProps } from "react"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import type { Overlay } from "./overlay.js"

const overlayChunk = deferredChunk("overlay", () => import("./overlay.js"))
export const loadOverlay = overlayChunk.load

export const DeferredOverlay = memo(function DeferredOverlay(props: ComponentProps<typeof Overlay>) {
  const state = useDeferredChunk(overlayChunk)
  const closeRef = useRef(props.onClose)
  closeRef.current = props.onClose
  const active = props.open !== false && !props.prewarm
  const canDismiss = active && props.dismissible !== false && !props.beside
  useEffect(() => {
    if ((state !== "loading" && state !== "failed") || !canDismiss) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.key !== "Escape") return
      event.preventDefault()
      event.stopPropagation()
      closeRef.current()
    }
    document.addEventListener("keydown", onKeyDown)
    return () => document.removeEventListener("keydown", onKeyDown)
  }, [state, canDismiss])
  // Keep children unmounted while overlay.js loads so they never mount once in a fallback and remount when Overlay arrives.
  if (state === "loading") return null
  if (state === "failed") {
    return (
      <div
        hidden={props.open === false}
        className={`shell-overlay ${props.layer ?? ""}`.trim()}
        onPointerDown={event => { if (canDismiss && event.target === event.currentTarget) closeRef.current() }}
      >
        <div role="dialog" aria-modal="true" aria-label={props.label} className={props.className}>
          {props.children}
        </div>
      </div>
    )
  }
  return <state.Overlay {...props} />
})
