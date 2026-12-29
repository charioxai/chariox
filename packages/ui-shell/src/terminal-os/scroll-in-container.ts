// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Scrolls an element into view strictly inside its own scroll container without
// calling native scrollIntoView(), which walks ancestor scrollports and jumps
// outer windows or the phone shell viewport (Row 1600).

export type ContainedScrollBlock = "start" | "center" | "nearest"

export function findScrollContainer(target: HTMLElement, boundary?: HTMLElement | null): HTMLElement | null {
  const doc = target.ownerDocument
  let current: HTMLElement | null = target.parentElement
  while (current) {
    if (current === doc?.body || current === doc?.documentElement) break
    const overflowY = doc?.defaultView?.getComputedStyle?.(current)?.overflowY
    if (overflowY === "auto" || overflowY === "scroll" || overflowY === "overlay") return current
    if (boundary && current === boundary) return current
    current = current.parentElement
  }
  return boundary ?? null
}

export function scrollIntoContainer(
  target: HTMLElement | null | undefined,
  options: { readonly container?: HTMLElement | null; readonly block?: ContainedScrollBlock } = {},
): boolean {
  if (!target) return false
  const container = options.container ?? findScrollContainer(target)
  if (!container) return false
  const block = options.block ?? "nearest"
  const containerRect = container.getBoundingClientRect()
  const targetRect = target.getBoundingClientRect()
  const hasRects = containerRect.height > 0 || targetRect.height > 0
  const top = hasRects ? targetRect.top - containerRect.top + container.scrollTop : target.offsetTop
  const height = hasRects ? targetRect.height : target.offsetHeight
  const viewHeight = container.clientHeight || containerRect.height

  let nextTop = container.scrollTop
  if (block === "start") {
    nextTop = top
  } else if (block === "center") {
    nextTop = viewHeight > 0 ? top - (viewHeight - height) / 2 : top
  } else if (viewHeight > 0) {
    const viewTop = container.scrollTop
    const viewBottom = viewTop + viewHeight
    const bottom = top + height
    const spansViewport = top <= viewTop && bottom >= viewBottom
    const fitsViewport = top >= viewTop && bottom <= viewBottom
    if (!spansViewport && !fitsViewport) {
      if (height > viewHeight) {
        // Match CSSOM View block:"nearest" for targets taller than the viewport:
        // align the top when starting below viewTop (keeping headings visible),
        // or align the bottom when ending above viewBottom.
        nextTop = top > viewTop ? top : bottom - viewHeight
      } else if (top < viewTop) {
        nextTop = top
      } else {
        nextTop = bottom - viewHeight
      }
    }
  } else if (top < container.scrollTop) {
    nextTop = top
  }

  const maxTop = container.scrollHeight > 0 && viewHeight > 0
    ? Math.max(0, container.scrollHeight - viewHeight)
    : Number.POSITIVE_INFINITY
  const clamped = Math.max(0, Math.min(nextTop, maxTop))
  if (clamped === container.scrollTop) return false
  container.scrollTop = clamped
  return true
}
