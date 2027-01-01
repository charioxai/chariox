// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, type ReactNode } from "react"

/** A setting line's name in a box one line high. Where fewer than about four of its letters fit, the style sheet moves it out of the
 * box and the button's icon stands alone; when mounted, the effect collapses the hidden box so no empty gap remains beside the icon. */
export const FitName = ({ children, className }: { readonly children: ReactNode; readonly className?: string }) => {
  const fitRef = useRef<HTMLSpanElement>(null)
  useLayoutEffect(() => {
    const fit = fitRef.current
    if (!fit) return
    // Never collapse inside the hidden full-width measurement copy of DesktopPromptSettings.
    if (fit.closest(".prompt-settings:not(.prompt-settings-new-room) > .prompt-settings-full")) return
    const textEl = fit.firstElementChild as HTMLElement | null
    const host = fit.closest<HTMLElement>(".prompt-settings-collapsed, .prompt-settings-new-room .prompt-settings-full, .phone-bar, .system-bar, .prompt-bar") ?? fit.parentElement
    if (!textEl || !host) return
    let syncing = false
    const sync = () => {
      if (syncing) return
      syncing = true
      try {
        const fits = Array.from(host.querySelectorAll<HTMLElement>(".prompt-fit")).filter(
          el => !el.closest(".prompt-settings:not(.prompt-settings-new-room) > .prompt-settings-full"),
        )
        const flexItemOf = (el: HTMLElement): HTMLElement => {
          let cur: HTMLElement | null = el
          while (cur && cur.parentElement && cur.parentElement !== host) cur = cur.parentElement
          return cur ?? el
        }
        const shrinkOf = (el: HTMLElement) => {
          const cs = fit.ownerDocument.defaultView?.getComputedStyle?.(flexItemOf(el))
          const v = cs ? Number.parseFloat(cs.flexShrink) : 0
          return Number.isFinite(v) ? v : 0
        }
        const ordered = fits.sort((a, b) => shrinkOf(b) - shrinkOf(a))
        const prevHidden = new Map(ordered.map(el => [el, el.dataset.hidden === "true"]))
        for (const el of ordered) delete el.dataset.hidden
        for (const el of ordered) {
          const inner = el.firstElementChild as HTMLElement | null
          const parentBox = el.parentElement?.getBoundingClientRect()
          if (!inner || !parentBox || parentBox.width <= 0) {
            if (prevHidden.get(el)) el.dataset.hidden = "true"
            continue
          }
          const fitBox = el.getBoundingClientRect()
          const textBox = inner.getBoundingClientRect()
          if (fitBox.height <= 0 || textBox.height <= 0) {
            if (prevHidden.get(el)) el.dataset.hidden = "true"
            continue
          }
          if (fitBox.width <= 1 || textBox.top >= fitBox.bottom - 1) {
            el.dataset.hidden = "true"
          }
        }
      } finally {
        syncing = false
      }
    }
    sync()
    const view = fit.ownerDocument.defaultView
    const Resize = view?.ResizeObserver
    const Mutation = view?.MutationObserver
    const observed = new Set<Element>()
    const resizeObserver = typeof Resize === "function" ? new Resize(sync) : null
    const observe = (el: Element) => {
      if (!resizeObserver || observed.has(el)) return
      observed.add(el)
      resizeObserver.observe(el)
    }
    const observeHost = () => {
      if (!resizeObserver) return
      observe(host)
      for (const child of Array.from(host.children)) {
        if (!child.contains(fit)) observe(child)
      }
    }
    observeHost()
    let mutationObserver: MutationObserver | null = null
    if (typeof Mutation === "function") {
      mutationObserver = new Mutation(records => {
        if (syncing) return
        let relevant = false
        let childrenChanged = false
        for (const record of records) {
          const target = record.target
          if (target === fit || (target instanceof Node && fit.contains(target))) continue
          relevant = true
          if (record.type === "childList") childrenChanged = true
        }
        if (!relevant) return
        if (childrenChanged) observeHost()
        sync()
      })
      mutationObserver.observe(host, {
        childList: true,
        subtree: true,
        characterData: true,
        attributes: true,
        attributeFilter: ["style", "class", "hidden"],
      })
    }
    return () => {
      resizeObserver?.disconnect()
      mutationObserver?.disconnect()
    }
  }, [children])
  return <span ref={fitRef} className={className ? `prompt-fit ${className}` : "prompt-fit"}><span>{children}</span></span>
}
