// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2925: resolve visible selectable text carets even under see-through/stretched links or icons.

export type MirrorCaretPoint = { node: Node; offset: number }

type CaretPositionLike = { offsetNode: Node | null; offset: number }
type CaretPositionDocument = Document & {
  caretPositionFromPoint?: (x: number, y: number, options?: { shadowRoots?: ShadowRoot[] }) => CaretPositionLike | null
}

const NON_SELECTABLE_CONTROL = 'input,textarea,select,button,[contenteditable]:not([contenteditable="false"])'
const MAX_DESCENDANTS_PER_LAYER = 200

function composedParent(el: Element): Element | null {
  if (el.assignedSlot) return el.assignedSlot
  if (el.parentElement) return el.parentElement
  const root = el.getRootNode?.() as (Node & { host?: Element }) | undefined
  return root?.nodeType === 11 ? root.host ?? null : null
}

function closestComposed(target: Element, selector: string): Element | null {
  if (typeof target.matches !== 'function') return target.closest?.(selector) ?? null
  for (let el: Element | null = target, depth = 0; el && depth < 512; el = composedParent(el), depth++) {
    if (el.matches?.(selector)) return el
  }
  return null
}

function userSelectOf(style: CSSStyleDeclaration | undefined): string {
  if (!style) return ''
  const raw = style.userSelect
    || (style as CSSStyleDeclaration & { webkitUserSelect?: string }).webkitUserSelect
    || style.getPropertyValue?.('user-select')
    || style.getPropertyValue?.('-webkit-user-select')
    || ''
  return raw.trim().toLowerCase()
}

function isUnselectable(target: Element, view: Window | null): boolean {
  if (!view) return false
  for (let el: Element | null = target, depth = 0; el && depth < 64; el = composedParent(el), depth++) {
    const raw = userSelectOf(view.getComputedStyle(el))
    if (raw === 'none') return true
    if (raw && raw !== 'auto') return false
  }
  return false
}

function isVisuallyHidden(target: Element, view: Window | null): boolean {
  if (!view) return false
  for (let el: Element | null = target, depth = 0; el && depth < 6; el = el.parentElement, depth++) {
    const cs = view.getComputedStyle(el)
    if (cs.visibility === 'hidden' || cs.visibility === 'collapse') return true
    if (Number.parseFloat(cs.opacity || '1') === 0) return true
    const rect = el.getBoundingClientRect()
    if (rect.width <= 2 && rect.height <= 2 && (cs.overflow === 'hidden' || cs.overflow === 'clip' || (cs.clip && cs.clip !== 'auto'))) return true
  }
  return false
}

function isSelectableText(view: Window | null, text: Text, isMasked: (node: Node) => boolean): boolean {
  if (!text.isConnected || !text.data.trim() || isMasked(text)) return false
  const parent = text.parentElement
  if (!parent || !parent.isConnected) return false
  if (closestComposed(parent, NON_SELECTABLE_CONTROL)) return false
  if (isUnselectable(parent, view) || isVisuallyHidden(parent, view)) return false
  return true
}

function isOpaqueBlocker(el: Element, view: Window | null): boolean {
  if (!view) return false
  const rect = el.getBoundingClientRect()
  if (rect.width < 48 || rect.height < 48) return false
  const cs = view.getComputedStyle(el)
  if (Number.parseFloat(cs.opacity || '1') < 0.95) return false
  const bg = (cs.backgroundColor || '').trim().toLowerCase()
  if (!bg || bg === 'transparent') return false
  const rgba = bg.match(/^rgba?\(([^)]+)\)$/)
  if (!rgba) return false
  const body = rgba[1]!
  const slash = body.split('/')
  if (slash.length === 2) {
    const raw = slash[1]!.trim()
    const alpha = raw.endsWith('%') ? Number.parseFloat(raw) / 100 : Number.parseFloat(raw)
    return Number.isFinite(alpha) && alpha >= 0.95
  }
  const parts = body.split(',').map(part => part.trim())
  if (parts.length === 3) return true
  if (parts.length === 4) {
    const alpha = Number.parseFloat(parts[3]!)
    return Number.isFinite(alpha) && alpha >= 0.95
  }
  return false
}

function nativeCaret(doc: Document, x: number, y: number, shadowRoots: ShadowRoot[], isMasked: (node: Node) => boolean): MirrorCaretPoint | null {
  const caretDoc = doc as CaretPositionDocument
  const pos = shadowRoots.length
    ? caretDoc.caretPositionFromPoint?.(x, y, { shadowRoots })
    : caretDoc.caretPositionFromPoint?.(x, y)
  let node: Node | null | undefined = pos?.offsetNode
  let offset = pos?.offset ?? 0
  if (!node) {
    const range = doc.caretRangeFromPoint?.(x, y)
    node = range?.startContainer
    offset = range?.startOffset ?? 0
  }
  if (!node || !node.isConnected || isMasked(node)) return null
  return { node, offset }
}

type RectHit = { rect: DOMRect; dx: number; dy: number }

function bestRectForText(range: Range, text: Text, x: number, y: number): RectHit | null {
  range.selectNodeContents(text)
  const rects = range.getClientRects()
  let best: RectHit | null = null
  for (let i = 0; i < rects.length; i++) {
    const rect = rects[i]!
    if (rect.width <= 0 || rect.height <= 0) continue
    const dy = y < rect.top ? rect.top - y : y > rect.bottom ? y - rect.bottom : 0
    const dx = x < rect.left ? rect.left - x : x > rect.right ? x - rect.right : 0
    if (!best || dy < best.dy || (dy === best.dy && dx < best.dx)) best = { rect, dx, dy }
  }
  return best
}

function charRectAt(range: Range, text: Text, index: number, lineRect: DOMRect): DOMRect | null {
  range.setStart(text, index)
  range.setEnd(text, index + 1)
  const rects = range.getClientRects()
  let fallback: DOMRect | null = null
  for (let i = 0; i < rects.length; i++) {
    const r = rects[i]!
    if (r.width <= 0 && r.height <= 0) continue
    if (!fallback) fallback = r
    if (r.bottom > lineRect.top + 1 && r.top < lineRect.bottom - 1) return r
  }
  return fallback
}

function offsetInTextAt(range: Range, text: Text, lineRect: DOMRect, x: number, isRtl: boolean): number {
  const len = text.length
  let lo = 0, hi = len
  while (lo < hi) {
    const mid = (lo + hi) >> 1
    let probe = -1
    let r: DOMRect | null = null
    for (let step = 0; mid + step < hi || mid - step >= lo; step++) {
      const right = mid + step
      if (right < hi) {
        r = charRectAt(range, text, right, lineRect)
        if (r) { probe = right; break }
      }
      if (step > 0) {
        const left = mid - step
        if (left >= lo) {
          r = charRectAt(range, text, left, lineRect)
          if (r) { probe = left; break }
        }
      }
    }
    if (probe < 0 || !r) break
    if (r.bottom <= lineRect.top + 2) {
      lo = probe + 1
    } else if (r.top >= lineRect.bottom - 2) {
      hi = probe
    } else {
      const midX = (r.left + r.right) / 2
      if (isRtl ? x > midX : x < midX) hi = probe
      else lo = probe + 1
    }
  }
  let offset = Math.max(0, Math.min(len, lo))
  if (offset > 0 && offset < len) {
    const code = text.data.charCodeAt(offset)
    if (code >= 0xDC00 && code <= 0xDFFF) offset -= 1
  }
  return offset
}

function collectLayerStack(doc: Document, x: number, y: number, shadowRoots: ShadowRoot[]): Element[] {
  const stack: Element[] = []
  const seen = new Set<Element>()
  const push = (el: Element): void => {
    if (seen.has(el)) return
    seen.add(el)
    const sr = el.shadowRoot
    if (sr && shadowRoots.includes(sr) && typeof sr.elementsFromPoint === 'function') {
      for (const inner of sr.elementsFromPoint(x, y)) push(inner)
    }
    stack.push(el)
  }
  const base = typeof doc.elementsFromPoint === 'function' ? doc.elementsFromPoint(x, y) : []
  for (const el of base) push(el)
  return stack
}

function textPointFromElements(doc: Document, x: number, y: number, shadowRoots: ShadowRoot[], isMasked: (node: Node) => boolean): MirrorCaretPoint | null {
  const view = doc.defaultView
  const stack = collectLayerStack(doc, x, y, shadowRoots)
  if (!stack.length) return null
  const range = doc.createRange()
  const seen = new Set<Text>()
  type TextHit = { text: Text; hit: RectHit }
  const best: { direct: TextHit | null; line: TextHit | null; near: TextHit | null } = { direct: null, line: null, near: null }

  const consider = (text: Text): void => {
    if (seen.has(text)) return
    seen.add(text)
    if (!isSelectableText(view, text, isMasked)) return
    const hit = bestRectForText(range, text, x, y)
    if (!hit) return
    if (hit.dy <= 2 && hit.dx <= 4) {
      if (!best.direct || hit.dy < best.direct.hit.dy || (hit.dy === best.direct.hit.dy && hit.dx < best.direct.hit.dx)) {
        best.direct = { text, hit }
      }
      return
    }
    if (hit.dy <= 6 && hit.dx <= 160) {
      if (!best.line || hit.dx < best.line.hit.dx || (hit.dx === best.line.hit.dx && hit.dy < best.line.hit.dy)) {
        best.line = { text, hit }
      }
      return
    }
    if (hit.dy <= 24 && hit.dx <= 80) {
      if (!best.near || hit.dy < best.near.hit.dy || (hit.dy === best.near.hit.dy && hit.dx < best.near.hit.dx)) {
        best.near = { text, hit }
      }
    }
  }

  for (const el of stack) {
    for (let child = el.firstChild; child; child = child.nextSibling) {
      if (child.nodeType === 3) consider(child as Text)
    }
    if (best.direct) break
    if (el !== doc.documentElement && el !== doc.body) {
      const walker = doc.createTreeWalker(el, 4 /* NodeFilter.SHOW_TEXT */)
      let visited = 0
      for (let node = walker.nextNode(); node && visited < MAX_DESCENDANTS_PER_LAYER; node = walker.nextNode(), visited++) {
        consider(node as Text)
        if (best.direct) break
      }
      if (best.direct) break
      if (isOpaqueBlocker(el, view)) break
    }
  }

  const winner = best.direct ?? best.line ?? best.near
  if (!winner) return null
  const parent = winner.text.parentElement
  const isRtl = ((parent ? view?.getComputedStyle(parent).direction : '') || '').toLowerCase() === 'rtl'
  const offset = offsetInTextAt(range, winner.text, winner.hit.rect, x, isRtl)
  return { node: winner.text, offset }
}

function caretMatchesPoint(range: Range, text: Text, offset: number, x: number, y: number): boolean {
  const clamped = Math.max(0, Math.min(text.length, offset))
  range.setStart(text, clamped)
  range.setEnd(text, clamped)
  let rects = range.getClientRects()
  if (!rects.length && text.length > 0) {
    const start = Math.max(0, clamped - 1)
    const end = Math.min(text.length, Math.max(start + 1, clamped + 1))
    range.setStart(text, start)
    range.setEnd(text, end)
    rects = range.getClientRects()
  }
  for (let i = 0; i < rects.length; i++) {
    const rect = rects[i]!
    if (rect.height <= 0) continue
    const dy = y < rect.top ? rect.top - y : y > rect.bottom ? y - rect.bottom : 0
    const dx = x < rect.left ? rect.left - x : x > rect.right ? x - rect.right : 0
    if (dy <= 4 && dx <= 10) return true
  }
  return false
}

/** Returns true when native caretPositionFromPoint does not land on a visible text caret at (x, y). */
export function needsCoveringCaret(doc: Document, x: number, y: number, shadowRoots: ShadowRoot[], isMasked: (node: Node) => boolean): boolean {
  const native = nativeCaret(doc, x, y, shadowRoots, isMasked)
  if (!native || native.node.nodeType !== 3) return true
  const view = doc.defaultView
  if (!isSelectableText(view, native.node as Text, isMasked)) return true
  return !caretMatchesPoint(doc.createRange(), native.node as Text, native.offset, x, y)
}

/** Resolves a caret point at (x, y), piercing see-through covering/stretched links to underlying text. */
export function resolveCaretPoint(doc: Document, x: number, y: number, shadowRoots: ShadowRoot[], isMasked: (node: Node) => boolean): MirrorCaretPoint | null {
  const view = doc.defaultView
  const native = nativeCaret(doc, x, y, shadowRoots, isMasked)
  if (native && native.node.nodeType === 3 && isSelectableText(view, native.node as Text, isMasked)) {
    if (caretMatchesPoint(doc.createRange(), native.node as Text, native.offset, x, y)) return native
  }
  const resolved = textPointFromElements(doc, x, y, shadowRoots, isMasked)
  if (resolved) return resolved
  if (native && native.node.nodeType === 3 && isSelectableText(view, native.node as Text, isMasked)) return native
  return null
}
