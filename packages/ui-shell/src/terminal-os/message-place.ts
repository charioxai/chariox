// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where a message lies: over the windows, never over something a person can press, never over the prompt or a question.
import { useLayoutEffect, type RefObject } from "react"

export interface Box { readonly left: number; readonly top: number; readonly right: number; readonly bottom: number }

const PRESSABLE = 'button,a[href],input,textarea,select,summary,[role="button"],[role="tab"],[role="menuitem"],[role="option"],[role="switch"],[role="slider"],[contenteditable="true"],.prompt-bar,.agent-work-item,.center-card,.phone-status-bar,.phone-controls,.phone-bar,.toast,.ds-toast,[data-notification-banner]'
/** A web page or a drawn screen can hold buttons this page does not know. */
const UNKNOWN = "canvas,iframe,video"
const GAP = 8

const meets = (a: Box, b: Box): boolean => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom

/** The first free place from the top: in the middle, else at the right, else at the left. Without one, the place that covers the fewest. */
export function freePlace(area: Box, width: number, height: number, taken: readonly Box[]): { readonly left: number; readonly top: number } {
  const centre = Math.round((area.left + area.right - width) / 2), right = area.right - width - GAP, left = area.left + GAP
  let best = { left: centre, top: area.top + GAP }, fewest = Infinity
  for (let top = area.top + GAP; top + height + GAP <= area.bottom; top += GAP) for (const x of [centre, right, left]) {
    const place = { left: x - GAP / 2, top: top - GAP / 2, right: x + width + GAP / 2, bottom: top + height + GAP / 2 }
    const covered = taken.reduce((count, box) => count + Number(meets(place, box)), 0)
    if (covered < fewest) { best = { left: x, top }; fewest = covered }
    if (!covered) return best
  }
  return best
}

/** Keeps a message in a free place. It moves again only when something that can be pressed has come to lie under it, or when it would leave the screen. */
export function useMessagePlace(ref: RefObject<HTMLElement | null>, visible: boolean): void {
  useLayoutEffect(() => {
    const el = ref.current, shell = el?.parentElement, view = el?.ownerDocument.defaultView
    if (!visible || !el || !shell?.classList.contains("shell") || !view) return
    const desktop = shell.querySelector<HTMLElement>(":scope > .desktop")
    const boxes = (selector: string) => [...shell.querySelectorAll<HTMLElement>(selector)]
      .filter(node => !el.contains(node) && node.checkVisibility?.({ visibilityProperty: true }) !== false)
      .map(node => node.getBoundingClientRect()).filter(box => box.width > 0 && box.height > 0)
    const place = () => {
      const own = el.getBoundingClientRect(), pressable = boxes(PRESSABLE)
      const rawArea = (desktop ?? shell).getBoundingClientRect()
      // On phone, a docked .phone-assistant sheet sits above .toast in z-order; keep toasts in the visible band above it.
      const phoneSheet = shell.querySelector<HTMLElement>(".phone-assistant")
      const sheetBox = phoneSheet && phoneSheet.checkVisibility?.({ visibilityProperty: true }) !== false ? phoneSheet.getBoundingClientRect() : null
      const area: Box = sheetBox && sheetBox.height > 0 && sheetBox.top - rawArea.top >= own.height + GAP * 2
        ? { left: rawArea.left, top: rawArea.top, right: rawArea.right, bottom: Math.min(rawArea.bottom, sheetBox.top) }
        : rawArea
      const inside = own.left >= area.left && own.right <= area.right && own.top >= area.top && own.bottom <= area.bottom
      if (el.style.top && inside && !pressable.some(box => meets(own, box))) return
      const origin = (el.offsetParent ?? shell).getBoundingClientRect()
      const all = [...pressable, ...boxes(UNKNOWN)]
      let at = freePlace(area, own.width, own.height, all)
      if (all.some(box => meets({ ...at, right: at.left + own.width, bottom: at.top + own.height }, box))) at = freePlace(area, own.width, own.height, pressable)
      el.style.left = `${at.left - origin.left}px`; el.style.top = `${at.top - origin.top}px`; el.style.right = "auto"
    }
    place()
    // The page may still be taking its shape under the message (a start, a window that opens), so what comes later is looked at too.
    let timer: number | undefined
    const later = () => { timer ??= view.setTimeout(() => { timer = undefined; place() }, 300) }
    const arrived = new view.MutationObserver(later), resized = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(later) : null
    arrived.observe(shell, { childList: true, subtree: true })
    for (const node of [desktop ?? shell, el]) resized?.observe(node, { box: "border-box" })
    shell.addEventListener("click", later); shell.addEventListener("keyup", later); view.addEventListener("resize", later)
    return () => { view.clearTimeout(timer); arrived.disconnect(); resized?.disconnect(); shell.removeEventListener("click", later); shell.removeEventListener("keyup", later); view.removeEventListener("resize", later) }
  }, [ref, visible])
}
