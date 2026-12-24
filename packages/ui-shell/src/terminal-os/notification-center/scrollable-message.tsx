// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useEffect, useRef, type ReactNode } from "react"

type SharedObserver = {
  readonly ctor: typeof ResizeObserver
  readonly observer: ResizeObserver
  readonly elements: WeakSet<Element>
}

const sharedObservers = new WeakMap<Window, SharedObserver>()

type ScrollState = {
  readonly scrollable: boolean
  readonly overflowBottom: boolean
  readonly overflowTop: boolean
  readonly railHeight: number
  readonly thumbHeight: number
  readonly thumbOffset: number
}

const MIN_THUMB_PX = 16

function readScrollState(el: HTMLElement): ScrollState {
  const clientHeight = el.clientHeight
  const scrollHeight = el.scrollHeight
  const maxScroll = Math.max(0, scrollHeight - clientHeight)
  const scrollable = maxScroll > 2
  const overflowBottom = scrollHeight - clientHeight - el.scrollTop > 2
  const overflowTop = el.scrollTop > 2
  if (!overflowBottom || clientHeight <= 0 || maxScroll <= 0) {
    return { scrollable, overflowBottom, overflowTop, railHeight: 0, thumbHeight: 0, thumbOffset: 0 }
  }
  const railHeight = Math.round(clientHeight)
  const thumbHeight = Math.max(MIN_THUMB_PX, Math.min(railHeight, Math.round((clientHeight / scrollHeight) * railHeight)))
  const maxOffset = Math.max(0, railHeight - thumbHeight)
  const thumbOffset = Math.round((Math.min(Math.max(el.scrollTop, 0), maxScroll) / maxScroll) * maxOffset)
  return { scrollable, overflowBottom, overflowTop, railHeight, thumbHeight, thumbOffset }
}

function sameScrollState(el: HTMLElement, next: ScrollState): boolean {
  return (el.dataset.scrollable === "true") === next.scrollable
    && (el.dataset.overflowBottom === "true") === next.overflowBottom
    && (el.dataset.overflowTop === "true") === next.overflowTop
    && el.style.getPropertyValue("--scroll-rail-h") === (next.railHeight > 0 ? `${next.railHeight}px` : "")
    && el.style.getPropertyValue("--scroll-thumb-h") === (next.thumbHeight > 0 ? `${next.thumbHeight}px` : "")
    && el.style.getPropertyValue("--scroll-thumb-y") === (next.railHeight > 0 ? `${next.thumbOffset}px` : "")
}

function writeScrollState(el: HTMLElement, next: ScrollState): void {
  if (next.scrollable) el.dataset.scrollable = "true"
  else delete el.dataset.scrollable
  if (next.overflowBottom) el.dataset.overflowBottom = "true"
  else delete el.dataset.overflowBottom
  if (next.overflowTop) el.dataset.overflowTop = "true"
  else delete el.dataset.overflowTop
  if (next.railHeight > 0) {
    el.style.setProperty("--scroll-rail-h", `${next.railHeight}px`)
    el.style.setProperty("--scroll-thumb-h", `${next.thumbHeight}px`)
    el.style.setProperty("--scroll-thumb-y", `${next.thumbOffset}px`)
  } else {
    el.style.removeProperty("--scroll-rail-h")
    el.style.removeProperty("--scroll-thumb-h")
    el.style.removeProperty("--scroll-thumb-y")
  }
}

function clearScrollState(el: HTMLElement): void {
  delete el.dataset.scrollable
  delete el.dataset.overflowBottom
  delete el.dataset.overflowTop
  el.style.removeProperty("--scroll-rail-h")
  el.style.removeProperty("--scroll-thumb-h")
  el.style.removeProperty("--scroll-thumb-y")
}

function getSharedResizeObserver(view: Window): SharedObserver | null {
  const Ctor = (view as Window & { ResizeObserver?: typeof ResizeObserver }).ResizeObserver ?? (typeof ResizeObserver !== "undefined" ? ResizeObserver : undefined)
  if (!Ctor) return null
  const existing = sharedObservers.get(view)
  if (existing && existing.ctor === Ctor) return existing
  const elements = new WeakSet<Element>()
  const observer = new Ctor(entries => {
    if (view.document.hidden) return
    // Phase 1: read layout geometry for all resized cards before writing any scroll-state
    // attributes so opening or hydrating Notification Center never forces interleaved reflows (Row 1394).
    const updates: Array<readonly [HTMLElement, ScrollState]> = []
    for (const entry of entries) {
      if (entry.contentRect.width === 0 && entry.contentRect.height === 0) continue
      if (!elements.has(entry.target)) continue
      const el = entry.target as HTMLElement
      const next = readScrollState(el)
      if (!sameScrollState(el, next)) updates.push([el, next])
    }
    // Phase 2: apply only changed attribute mutations in one write pass.
    for (const [el, next] of updates) {
      writeScrollState(el, next)
    }
  })
  const created: SharedObserver = { ctor: Ctor, observer, elements }
  sharedObservers.set(view, created)
  return created
}

/** Scrollable Notification Center card message area with a persistent scrollbar when overflowing and soft top/bottom edge fades. */
export const ScrollableMessage = memo(function ScrollableMessage({ contentKey, children }: { readonly contentKey?: string | null; readonly children?: ReactNode }) {
  const ref = useRef<HTMLDivElement | null>(null)
  const hasContent = children !== null && children !== undefined && children !== false

  const measure = useCallback(() => {
    const el = ref.current
    if (!el) return
    const next = readScrollState(el)
    if (sameScrollState(el, next)) return
    writeScrollState(el, next)
  }, [])

  useEffect(() => {
    const el = ref.current
    if (!el) return
    if (!hasContent) {
      clearScrollState(el)
      return
    }
    // Re-measure when an embedded <details> (such as sudo Details) opens or closes:
    // toggle does not bubble, so capture it on the scrollable container.
    el.addEventListener("toggle", measure, true)
    const view = el.ownerDocument.defaultView
    const shared = view ? getSharedResizeObserver(view) : null
    if (!shared) {
      measure()
      return () => {
        el.removeEventListener("toggle", measure, true)
      }
    }
    // Share one ResizeObserver per window so opening Notification Center never constructs
    // one observer per card or forces synchronous layout across off-screen cards (Row 1394).
    shared.elements.add(el)
    shared.observer.observe(el)
    return () => {
      el.removeEventListener("toggle", measure, true)
      shared.observer.unobserve(el)
      shared.elements.delete(el)
    }
  }, [measure, contentKey, hasContent])

  return (
    <div
      ref={ref}
      className="center-card-message"
      onScroll={measure}
    >
      <span className="center-card-scroll-rail" data-scroll-indicator aria-hidden="true">
        <span className="center-card-scroll-thumb" />
      </span>
      {children}
    </div>
  )
})
