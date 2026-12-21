// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, type ReactNode } from "react"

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
    if (typeof ResizeObserver === "undefined") {
      measure()
      return
    }
    // Defer overflow measurement to ResizeObserver so opening Notification Center never forces
    // synchronous layout across off-screen content-visibility:auto cards before frame 1 (Row 1394).
    const observer = new ResizeObserver(entries => {
      const entry = entries[entries.length - 1]
      if (entry && entry.contentRect.width === 0 && entry.contentRect.height === 0) return
      measure()
    })
    observer.observe(el)
    return () => observer.disconnect()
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
