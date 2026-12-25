// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Which content Chrome keeps in place when a page changes above it (its scroll anchoring), for a browser that has none (Safari).
export interface ScrollAnchor { node: Element | Text; top: number }

const px = (value: string, size: number): number => value.endsWith('%') ? parseFloat(value) * size / 100 : parseFloat(value) || 0

const topOf = (node: Element | Text): number | null => {
  // Hidden, itself or with what it stands in: no box.
  if (node.nodeType === 1) return node.isConnected && (node as Element).getClientRects().length ? (node as Element).getBoundingClientRect().top : null
  const range = node.ownerDocument.createRange(); range.selectNodeContents(node)
  const rect = range.getBoundingClientRect()
  return rect.width > 0 && rect.height > 0 ? rect.top : null
}

/** How far the first anchor that is still in the page has moved, from one screen pixel to another as Chrome counts it; 0 where Chrome would not follow it. */
export const anchorShift = (anchors: readonly ScrollAnchor[], suppressed: (node: ScrollAnchor['node']) => boolean = () => false): number => {
  const view = anchors[0]?.node.ownerDocument.defaultView, scale = view?.devicePixelRatio || 1
  const pixel = (value: number): number => Math.floor((value + (view?.scrollY ?? 0)) * scale + 0.5) / scale
  for (const { node, top } of anchors) {
    const now = topOf(node)
    if (now === null) continue
    const shift = pixel(now) - pixel(top)
    return shift && !suppressed(node) ? shift : 0
  }
  return 0
}

/**
 * The page's anchors at this moment, Chrome's own choice first and then what it would take if that one left the page.
 * Chrome walks the page in document order: the first box or text wholly in view is it; of a box partly in view it looks
 * inside first and takes the box itself when nothing in it qualifies. `opaque` names boxes that scroll on their own.
 */
export const scrollAnchors = (doc: Document, opaque: (el: Element, style: CSSStyleDeclaration) => boolean, limit = 8): ScrollAnchor[] => {
  const view = doc.defaultView, html = doc.documentElement, found: ScrollAnchor[] = []
  if (!view || !html || view.scrollY <= 0) return found
  const root = view.getComputedStyle(html), height = html.clientHeight || view.innerHeight, width = html.clientWidth || view.innerWidth
  const top = px(root.scrollPaddingTop, height), bottom = height - px(root.scrollPaddingBottom, height)
  const range = doc.createRange()
  const seen = (rect: { left: number; right: number; top: number; bottom: number }): 'whole' | 'part' | null =>
    rect.right <= rect.left || rect.bottom <= rect.top || rect.bottom <= top || rect.top >= bottom || rect.right <= 0 || rect.left >= width ? null
      : rect.top >= top && rect.bottom <= bottom && rect.left >= 0 && rect.right <= width ? 'whole' : 'part'
  const children = (el: Element): Iterable<Node> => {
    if (el.shadowRoot) return el.shadowRoot.childNodes
    if (el.localName === 'slot') { const given = (el as HTMLSlotElement).assignedNodes(); if (given.length) return given }
    return el.childNodes
  }
  const walk = (parent: Element): void => {
    for (const node of children(parent)) {
      if (found.length >= limit) return
      if (node.nodeType === 3) {
        range.selectNodeContents(node)
        const rect = range.getBoundingClientRect()
        if (seen(rect)) found.push({ node: node as Text, top: rect.top })
        continue
      }
      if (node.nodeType !== 1) continue
      const el = node as Element, box = el.getBoundingClientRect()
      const rect = { left: box.left, right: box.right, top: box.top, bottom: box.bottom }
      // What stands out of a box counts to it, unless the box cuts it off.
      const over = el.scrollHeight - el.clientHeight
      if (over > 0 || !(rect.right > rect.left && rect.bottom > rect.top)) {
        const style = view.getComputedStyle(el)
        if (style.display === 'none') continue
        if (style.display === 'contents') { if (style.overflowAnchor !== 'none') walk(el); continue }
        if (style.overflowY === 'visible' || el === doc.body && root.overflowX === 'visible' && root.overflowY === 'visible') rect.bottom = Math.max(rect.bottom, box.top + el.clientTop + el.scrollHeight)
      }
      const shown = seen(rect)
      if (!shown) continue
      const style = view.getComputedStyle(el)
      if (style.overflowAnchor === 'none' || style.position === 'fixed' || style.position === 'sticky') continue
      if (style.display === 'inline' && !(el.localName in REPLACED)) { walk(el); continue }
      if (shown === 'part' && !(el instanceof (view as unknown as typeof globalThis).SVGElement) && !opaque(el, style)) walk(el)
      if (found.length < limit) found.push({ node: el, top: box.top })
    }
  }
  walk(html)
  return found
}
const REPLACED: Record<string, true> = { img: true, svg: true, video: true, audio: true, canvas: true, iframe: true, embed: true, object: true, input: true, textarea: true, select: true, button: true, meter: true, progress: true }
