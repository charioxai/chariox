// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { callScreenIsCovering, onCallScreenCovering } from "../terminal-os/call-screen-cover.js"
import { onPageScreenBlanked, pageScreenIsBlanked } from "../terminal-os/page-screen-blank.js"

/** Whether a person can see an element: its document is shown, some part of it is inside the viewport and the
 * application has not hidden it (`visibility: hidden`, inherited from a closed window or a retained tab, which keep
 * their box in the viewport). Opacity is not a signal: the window preview that covers a changing Tab dims every layer,
 * the incoming one that has to prepare included. A stream that feeds the element runs only while this is true.
 * Without IntersectionObserver (or a document) the viewport part stays true.
 * A `retain` element is the Tab a mounted view is showing: it stays watched while that view is hidden (another Desk, a
 * minimized window), so its stream keeps running and coming back shows the last frame at once. Only a hidden document stops it.
 * A phone's dark screen or a full-screen call sheet counts as a hidden document (row 1826): the web browser still calls the page visible. */
export interface Watched {
  readonly value: boolean
  subscribe(listener: (watched: boolean) => void): () => void
}
export interface WatchOptions {
  /** True while the element belongs to the Tab its mounted view shows; read again on `refresh()`. */
  retain?: () => boolean
  /** True while the host suspended this surface (phone off-screen, locked, or dark screen); read again on `refresh()`. */
  suspended?: () => boolean
}

function hiddenByApp(element: Element): boolean {
  return element.ownerDocument.defaultView?.getComputedStyle(element).visibility === "hidden"
}

export function watchElement(element: Element, options: WatchOptions = {}): Watched & { refresh(): void; close(): void } {
  const owner = element.ownerDocument as Document | undefined
  const document = typeof owner?.addEventListener === "function" ? owner : null
  const listeners = new Set<(watched: boolean) => void>()
  let closed = false
  const pageShown = () => !document || !document.hidden && !pageScreenIsBlanked() && !callScreenIsCovering()
  let shown = pageShown(), inView = true
  let shownByAppStale = Boolean(document && (!shown || options.retain?.()))
  let shownByApp = shownByAppStale ? true : !(document && hiddenByApp(element))
  let value = shown && !options.suspended?.() && (!!options.retain?.() || inView && shownByApp)
  const refreshHiddenByApp = () => {
    if (closed || !shownByAppStale || !document || !shown || options.retain?.()) return
    shownByAppStale = false
    shownByApp = !hiddenByApp(element)
  }
  const update = () => {
    if (closed) return
    const next = shown && !options.suspended?.() && (!!options.retain?.() || inView && shownByApp)
    if (next === value) return
    value = next
    for (const listener of [...listeners]) listener(next)
  }
  const visibility = () => { if (closed) return; shown = pageShown(); refreshHiddenByApp(); update() }
  document?.addEventListener("visibilitychange", visibility)
  const stopBlanked = document ? onPageScreenBlanked(visibility) : undefined
  const stopCovered = document ? onCallScreenCovering(visibility) : undefined
  const View = document?.defaultView?.IntersectionObserver
  const observer = View ? new View(entries => {
    if (closed || !entries.length) return
    inView = entries[entries.length - 1]!.isIntersecting
    update()
  }) : undefined
  observer?.observe(element)
  // The application hides with attributes or classes on the element or an ancestor; none of them is a viewport change.
  const Mutation = document?.defaultView?.MutationObserver
  const hiding = Mutation ? new Mutation(() => {
    if (closed) return
    if (!shown || options.retain?.()) { shownByAppStale = true; return }
    shownByAppStale = false
    shownByApp = !hiddenByApp(element)
    update()
  }) : undefined
  if (hiding) for (let node: Element | null = element; node; node = node.parentElement) hiding.observe(node, { attributes: true })
  return {
    get value() { return value },
    subscribe(listener) {
      if (closed) return () => {}
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    refresh() {
      if (closed) return
      refreshHiddenByApp()
      update()
    },
    close() {
      if (closed) return
      closed = true
      document?.removeEventListener("visibilitychange", visibility)
      stopBlanked?.()
      stopCovered?.()
      observer?.disconnect()
      hiding?.disconnect()
      listeners.clear()
    },
  }
}
