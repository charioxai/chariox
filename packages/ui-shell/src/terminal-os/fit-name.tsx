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

function isFitOverflowing(el: HTMLElement): boolean | null {
  const inner = el.firstElementChild as HTMLElement | null
  const parentBox = el.parentElement?.getBoundingClientRect()
  if (!inner || !parentBox || parentBox.width <= 0) return null
  const fitBox = el.getBoundingClientRect()
  const textBox = inner.getBoundingClientRect()
  if (fitBox.height <= 0 || textBox.height <= 0) return null
  return fitBox.width <= 1 || textBox.top >= fitBox.bottom - 1
}

function isSplitOverflowing(split: HTMLElement): boolean | null {
  const baseEl = split.querySelector<HTMLElement>(".machine-name-base")
  if (!baseEl) return null
  const splitBox = split.getBoundingClientRect()
  const baseBox = baseEl.getBoundingClientRect()
  if (splitBox.width <= 0 || splitBox.height <= 0 || baseBox.height <= 0) return null
  return baseBox.top >= splitBox.bottom - 1
}

function anyHigherPrioritySqueezed(remaining: readonly HTMLElement[]): boolean {
  for (const el of remaining) {
    if (el.classList.contains("machine-name-split")) {
      const baseEl = el.querySelector<HTMLElement>(".machine-name-base")
      if (!baseEl) continue
      const sb = el.getBoundingClientRect()
      const bb = baseEl.getBoundingClientRect()
      if (sb.height > 0 && bb.height > 0 && (bb.top >= sb.bottom - 1 || baseEl.scrollWidth > baseEl.clientWidth + 1)) return true
      continue
    }
    if (isFitOverflowing(el) === true) return true
    const inner = el.firstElementChild as HTMLElement | null
    if (inner && inner.clientWidth > 0 && inner.scrollWidth > inner.clientWidth + 1) return true
  }
  return false
}

/** Runs the host's coordinated fit pass if mounted; returns true when handled so split machine names follow the same shrink order. */
export function syncPromptHost(host: HTMLElement): boolean {
  const coordinator = coordinators.get(host)
  if (!coordinator) return false
  coordinator.sync()
  return true
}

/** Re-measures every mounted FitName (and split machine name in a folded prompt bar) in `host` in descending flex-shrink order so lower-priority words collapse before higher-priority ones and leave zero empty gap beside their icon. */
export function syncFitNameHost(host: HTMLElement, fits?: Iterable<HTMLElement>): void {
  const fitList = fits
    ? Array.from(fits).filter(el => el.isConnected && host.contains(el) && !el.closest(HIDDEN_FULL_ROW))
    : Array.from(host.querySelectorAll<HTMLElement>(".prompt-fit")).filter(el => !el.closest(HIDDEN_FULL_ROW))
  const collapsed = host.classList.contains("prompt-settings-collapsed")
  const splitList = collapsed
    ? Array.from(host.querySelectorAll<HTMLElement>(".prompt-setting-kernel .machine-name-split"))
    : []
  const items = [...fitList, ...splitList]
  if (items.length === 0) return
  const ordered = items.sort((a, b) => shrinkOf(host, b) - shrinkOf(host, a))
  const prevHidden = new Map(fitList.map(el => [el, el.dataset.hidden === "true"]))
  const prevSuffixOnly = new Map(splitList.map(el => [el, el.dataset.suffixOnly === "true"]))
  const accountBtn = collapsed
    ? host.querySelector<HTMLElement>(".prompt-setting-account")
    : null
  const prevChipHidden = accountBtn?.dataset.chipHidden === "true"
  if (accountBtn) delete accountBtn.dataset.chipHidden
  for (const el of fitList) delete el.dataset.hidden
  for (const el of splitList) delete el.dataset.suffixOnly
  for (let i = 0; i < ordered.length; i += 1) {
    const el = ordered[i]!
    if (el.classList.contains("machine-name-split")) {
      const overflowing = isSplitOverflowing(el)
      if (overflowing === null) {
        if (prevSuffixOnly.get(el)) el.dataset.suffixOnly = "true"
      } else if (overflowing) {
        el.dataset.suffixOnly = "true"
      }
      continue
    }
    const overflowing = isFitOverflowing(el)
    if (overflowing === null) {
      if (prevHidden.get(el)) el.dataset.hidden = "true"
      if (accountBtn && accountBtn.contains(el) && prevChipHidden) accountBtn.dataset.chipHidden = "true"
      continue
    }
    if (overflowing) {
      el.dataset.hidden = "true"
      // In a full folded row, yield the account chip's sign too before squeezing branch, folder, or machine.
      if (accountBtn && accountBtn.contains(el) && anyHigherPrioritySqueezed(ordered.slice(i + 1))) {
        accountBtn.dataset.chipHidden = "true"
      }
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
