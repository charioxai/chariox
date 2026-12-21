// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, type ReactNode } from "react"

type SharedObserver = {
  readonly ctor: typeof ResizeObserver
  readonly observer: ResizeObserver
  readonly callbacks: WeakMap<Element, () => void>
}

const sharedObservers = new WeakMap<Window, SharedObserver>()

function getSharedResizeObserver(view: Window): SharedObserver | null {
  const Ctor = (view as Window & { ResizeObserver?: typeof ResizeObserver }).ResizeObserver ?? (typeof ResizeObserver !== "undefined" ? ResizeObserver : undefined)
  if (!Ctor) return null
  const existing = sharedObservers.get(view)
  if (existing && existing.ctor === Ctor) return existing
  const callbacks = new WeakMap<Element, () => void>()
  const observer = new Ctor(entries => {
    for (const entry of entries) {
      if (entry.contentRect.width === 0 && entry.contentRect.height === 0) continue
      callbacks.get(entry.target)?.()
    }
  })
  const created: SharedObserver = { ctor: Ctor, observer, callbacks }
  sharedObservers.set(view, created)
  return created
}

/** Scrollable Notification Center card message area with a soft bottom-edge fade while content overflows below. */
export function ScrollableMessage({ contentKey, children }: { readonly contentKey?: string | null; readonly children?: ReactNode }) {
  const ref = useRef<HTMLDivElement | null>(null)
  const hasContent = children !== null && children !== undefined && children !== false

  const measure = useCallback(() => {
    const el = ref.current
    if (!el) return
    const next = el.scrollHeight - el.clientHeight - el.scrollTop > 2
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
    shared.callbacks.set(el, measure)
    shared.observer.observe(el)
    return () => {
      shared.observer.unobserve(el)
      shared.callbacks.delete(el)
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
}
