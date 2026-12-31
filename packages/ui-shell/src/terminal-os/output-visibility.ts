// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState } from "react"

type Visibility = (near: boolean) => void
const paneWatchers = new WeakMap<Element, { observer: IntersectionObserver; targets: Map<Element, Visibility> }>()

export function watchOutput(element: Element, margin: string, update: Visibility) {
  const pane = element.closest(".agent-terminal")
  const view = element.ownerDocument.defaultView
  if (!pane || !view?.IntersectionObserver) { update(true); return }
  let watcher = paneWatchers.get(pane)
  if (!watcher) {
    const targets = new Map<Element, Visibility>()
    const observer = new view.IntersectionObserver(entries => {
      for (const entry of entries) targets.get(entry.target)?.(entry.isIntersecting)
    }, { root: pane, rootMargin: margin })
    watcher = { observer, targets }
    paneWatchers.set(pane, watcher)
  }
  const { observer, targets } = watcher
  targets.set(element, update)
  observer.observe(element)
  return () => {
    observer.unobserve(element)
    targets.delete(element)
    if (!targets.size) {
      observer.disconnect()
      paneWatchers.delete(pane)
    }
  }
}

/** Read-only stripes, and older long answers, fetch the contents of stored rows as they approach the person’s viewport. */
export function useVisibleOutput(waits: boolean, margin = "240px 0px") {
  const row = useRef<HTMLElement>(null)
  const [visible, setVisible] = useState(false)
  useEffect(() => {
    if (!waits || visible) return
    const element = row.current
    if (!element) { setVisible(true); return }
    return watchOutput(element, margin, near => { if (near) setVisible(true) })
  }, [waits, visible, margin])
  return { row, visible: !waits || visible }
}
