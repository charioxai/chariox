// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState } from "react"

type Visibility = (near: boolean) => void
type Watcher = { observer: IntersectionObserver; targets: Map<Element, Visibility> }
const paneWatchers = new WeakMap<Element, Map<string, Watcher>>()

export function watchOutput(element: Element, margin: string, update: Visibility) {
  const pane = element.closest(".agent-terminal")
  const view = element.ownerDocument.defaultView
  if (!pane || !view?.IntersectionObserver) { update(true); return }
  const byMargin = paneWatchers.get(pane) ?? new Map<string, Watcher>()
  let watcher = byMargin.get(margin)
  if (!watcher) {
    const targets = new Map<Element, Visibility>()
    const observer = new view.IntersectionObserver(entries => {
      for (const entry of entries) targets.get(entry.target)?.(entry.isIntersecting)
    }, { root: pane, rootMargin: margin })
    watcher = { observer, targets }
    byMargin.set(margin, watcher)
    paneWatchers.set(pane, byMargin)
  }
  const { observer, targets } = watcher
  // Replacing a text node under either end of a native drag loses that end of the range.
  const doc = element.ownerDocument
  let pending = false
  const deliver = () => {
    const selection = doc.getSelection()
    if (selection && !selection.isCollapsed && selection.containsNode(element, true)) {
      doc.addEventListener("selectionchange", deliver)
      return
    }
    doc.removeEventListener("selectionchange", deliver)
    update(pending)
  }
  targets.set(element, near => { pending = near; deliver() })
  observer.observe(element)
  return () => {
    doc.removeEventListener("selectionchange", deliver)
    observer.unobserve(element)
    targets.delete(element)
    if (!targets.size) {
      observer.disconnect()
      byMargin.delete(margin)
      if (!byMargin.size) paneWatchers.delete(pane)
    }
  }
}

/** Read-only stripes, and older long answers, fetch the contents of stored rows as they approach the person’s viewport. */
export function useVisibleOutput(waits: boolean, margin = "240px 0px", onNear?: () => void) {
  const row = useRef<HTMLElement>(null)
  const [visible, setVisible] = useState(false)
  useEffect(() => {
    // A read stays enabled once started. Re-expanding a pending answer, however,
    // needs a new intersection after the reader scrolls away.
    if (!waits || (visible && !onNear)) return
    const element = row.current
    if (!element) { setVisible(true); return }
    return watchOutput(element, margin, near => {
      if (!near) return
      setVisible(true)
      onNear?.()
    })
  }, [waits, visible, margin, onNear])
  return { row, visible: !waits || visible }
}
