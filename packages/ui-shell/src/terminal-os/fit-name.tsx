// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, type ReactNode } from "react"

const HIDDEN_FULL_ROW = ".prompt-settings:not(.prompt-settings-new-room) > .prompt-settings-full"
const HOST_SELECTOR = ".prompt-settings-collapsed, .prompt-settings-new-room .prompt-settings-full, .phone-bar, .system-bar, .prompt-bar"

interface HostCoordinator {
  readonly fits: Set<HTMLElement>
  readonly observed: Set<Element>
  readonly resizeObserver: ResizeObserver | null
  readonly mutationObserver: MutationObserver | null
  syncing: boolean
  observeHost(): void
  sync(): void
  disconnect(): void
}

const coordinators = new WeakMap<HTMLElement, HostCoordinator>()

function flexItemOf(host: HTMLElement, el: HTMLElement): HTMLElement {
  let cur: HTMLElement | null = el
  while (cur && cur.parentElement && cur.parentElement !== host) cur = cur.parentElement
  return cur ?? el
}

function shrinkOf(host: HTMLElement, el: HTMLElement): number {
  const cs = el.ownerDocument.defaultView?.getComputedStyle?.(flexItemOf(host, el))
  const value = cs ? Number.parseFloat(cs.flexShrink) : 0
  return Number.isFinite(value) ? value : 0
}

/** Re-measures every mounted FitName in `host` in descending flex-shrink order so lower-priority words collapse before higher-priority ones and leave zero empty gap beside their icon. */
export function syncFitNameHost(host: HTMLElement, fits?: Iterable<HTMLElement>): void {
  const list = fits
    ? Array.from(fits).filter(el => el.isConnected && host.contains(el) && !el.closest(HIDDEN_FULL_ROW))
    : Array.from(host.querySelectorAll<HTMLElement>(".prompt-fit")).filter(el => !el.closest(HIDDEN_FULL_ROW))
  if (list.length === 0) return
  const ordered = list.sort((a, b) => shrinkOf(host, b) - shrinkOf(host, a))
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
}

function coordinatorFor(host: HTMLElement): HostCoordinator {
  const existing = coordinators.get(host)
  if (existing) return existing

  const view = host.ownerDocument.defaultView
  const Resize = view?.ResizeObserver
  const Mutation = view?.MutationObserver
  const fits = new Set<HTMLElement>()
  const observed = new Set<Element>()

  const entry: HostCoordinator = {
    fits,
    observed,
    resizeObserver: null,
    mutationObserver: null,
    syncing: false,
    observeHost() {
      if (!entry.resizeObserver) return
      const observe = (el: Element) => {
        if (observed.has(el)) return
        observed.add(el)
        entry.resizeObserver!.observe(el)
      }
      observe(host)
      for (const child of Array.from(host.children)) observe(child)
    },
    sync() {
      if (entry.syncing) return
      entry.syncing = true
      try {
        syncFitNameHost(host, fits)
      } finally {
        entry.syncing = false
      }
    },
    disconnect() {
      entry.resizeObserver?.disconnect()
      entry.mutationObserver?.disconnect()
      observed.clear()
      coordinators.delete(host)
    },
  }

  const resizeObserver = typeof Resize === "function" ? new Resize(() => entry.sync()) : null
  ;(entry as { resizeObserver: ResizeObserver | null }).resizeObserver = resizeObserver

  if (typeof Mutation === "function") {
    const mutationObserver = new Mutation(records => {
      if (entry.syncing) return
      let relevant = false
      let childrenChanged = false
      for (const record of records) {
        relevant = true
        if (record.type === "childList") childrenChanged = true
      }
      if (!relevant) return
      if (childrenChanged) entry.observeHost()
      entry.sync()
    })
    // Observe direct host structure/style changes only — never subtree characterData (e.g. .system-bar clock ticks).
    mutationObserver.observe(host, {
      childList: true,
      attributes: true,
      attributeFilter: ["style", "class", "hidden"],
    })
    ;(entry as { mutationObserver: MutationObserver | null }).mutationObserver = mutationObserver
  }

  coordinators.set(host, entry)
  return entry
}

/** A setting line's name in a box one line high. Where fewer than about four of its letters fit, the style sheet moves it out of the
 * box and the button's icon stands alone; when mounted, a shared host coordinator collapses hidden boxes so no empty gap remains beside the icon. */
export const FitName = ({ children, className }: { readonly children: ReactNode; readonly className?: string }) => {
  const fitRef = useRef<HTMLSpanElement>(null)
  useLayoutEffect(() => {
    const fit = fitRef.current
    if (!fit) return
    // Never collapse inside the hidden full-width measurement copy of DesktopPromptSettings.
    if (fit.closest(HIDDEN_FULL_ROW)) return
    const textEl = fit.firstElementChild as HTMLElement | null
    const host = fit.closest<HTMLElement>(HOST_SELECTOR) ?? fit.parentElement
    if (!textEl || !host) return
    const coordinator = coordinatorFor(host)
    coordinator.fits.add(fit)
    coordinator.observeHost()
    coordinator.sync()
    return () => {
      coordinator.fits.delete(fit)
      if (coordinator.fits.size === 0) coordinator.disconnect()
    }
  }, [children])
  return <span ref={fitRef} className={className ? `prompt-fit ${className}` : "prompt-fit"}><span>{children}</span></span>
}
