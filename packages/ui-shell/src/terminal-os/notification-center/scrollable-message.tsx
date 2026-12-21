// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useLayoutEffect, useRef, useState, type ReactNode } from "react"

/** Scrollable Notification Center card message area with a soft bottom-edge fade while content overflows below. */
export function ScrollableMessage({ contentKey, children }: { readonly contentKey?: string | null; readonly children?: ReactNode }) {
  const ref = useRef<HTMLDivElement | null>(null)
  const [moreBelow, setMoreBelow] = useState(false)

  const measure = useCallback(() => {
    const el = ref.current
    if (!el) return
    const next = el.scrollHeight - el.clientHeight - el.scrollTop > 2
    setMoreBelow(current => (current === next ? current : next))
  }, [])

  useLayoutEffect(() => {
    measure()
    const el = ref.current
    if (!el || typeof ResizeObserver === "undefined") return
    const observer = new ResizeObserver(measure)
    observer.observe(el)
    return () => observer.disconnect()
  }, [measure, contentKey])

  return (
    <div
      ref={ref}
      className="center-card-message"
      data-overflow-bottom={moreBelow ? "true" : undefined}
      onScroll={measure}
    >
      {children}
    </div>
  )
}
