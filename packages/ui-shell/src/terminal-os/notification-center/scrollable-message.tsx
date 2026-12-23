// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useEffect, useRef, type ReactNode } from "react"

type SharedObserver = {
  readonly ctor: typeof ResizeObserver
  readonly observer: ResizeObserver
  readonly elements: WeakSet<Element>
}

const sharedObservers = new WeakMap<Window, SharedObserver>()

function getSharedResizeObserver(view: Window): SharedObserver | null {
  const Ctor = (view as Window & { ResizeObserver?: typeof ResizeObserver }).ResizeObserver ?? (typeof ResizeObserver !== "undefined" ? ResizeObserver : undefined)
  if (!Ctor) return null
  const existing = sharedObservers.get(view)
  if (existing && existing.ctor === Ctor) return existing
  const elements = new WeakSet<Element>()
  const observer = new Ctor(entries => {
    if (view.document.hidden) return
    // Phase 1: read layout geometry for all resized cards before writing any data-overflow-bottom
    // attributes so opening or hydrating Notification Center never forces interleaved reflows (Row 1394).
    const updates: Array<readonly [HTMLElement, boolean]> = []
    for (const entry of entries) {
      if (entry.contentRect.width === 0 && entry.contentRect.height === 0) continue
      if (!elements.has(entry.target)) continue
      const el = entry.target as HTMLElement
      const next = el.scrollHeight - el.clientHeight - el.scrollTop > 2
      const had = el.dataset.overflowBottom === "true"
      if (next !== had) updates.push([el, next])
    }
    // Phase 2: apply only changed attribute mutations in one write pass.
    for (const [el, next] of updates) {
      if (next) el.dataset.overflowBottom = "true"
      else delete el.dataset.overflowBottom
    }
  })
  const created: SharedObserver = { ctor: Ctor, observer, elements }
  sharedObservers.set(view, created)
  return created
}

/** Scrollable Notification Center card message area with a soft bottom-edge fade while content overflows below. */
export const ScrollableMessage = memo(function ScrollableMessage({ contentKey, children }: { readonly contentKey?: string | null; readonly children?: ReactNode }) {
  const ref = useRef<HTMLDivElement | null>(null)
  const hasContent = children !== null && children !== undefined && children !== false

  const measure = useCallback(() => {
    const el = ref.current
    if (!el) return
    const next = el.scrollHeight - el.clientHeight - el.scrollTop > 2
    const had = el.dataset.overflowBottom === "true"
    if (next === had) return
    if (next) el.dataset.overflowBottom = "true"
    else delete el.dataset.overflowBottom
  }, [])

  useEffect(() => {
    const el = ref.current
    if (!el) return
    if (!hasContent) {
      delete el.dataset.overflowBottom
      return
    }
    const view = el.ownerDocument.defaultView
    const shared = view ? getSharedResizeObserver(view) : null
    if (!shared) {
      measure()
      return
    }
    // Share one ResizeObserver per window so opening Notification Center never constructs
    // one observer per card or forces synchronous layout across off-screen cards (Row 1394).
    shared.elements.add(el)
    shared.observer.observe(el)
    return () => {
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
      {children}
    </div>
  )
})
