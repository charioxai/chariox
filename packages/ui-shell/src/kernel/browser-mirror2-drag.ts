// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// text selection stays local; widget drags use the existing page-input path.
export type MirrorPageDrag = { kind: 'drag'; x: number; y: number; to_x: number; to_y: number }

const DRAG_CURSOR = /^(?:move|grab|grabbing|all-scroll|col-resize|row-resize|ns-resize|ew-resize|nesw-resize|nwse-resize|[ns]?[ew]-resize|[ns]-resize)$/
const WIDGET_TARGET = 'button,canvas,img,video,[role="slider"],[role="scrollbar"]'
const userSelect = (style: CSSStyleDeclaration | undefined): string => style?.userSelect || style?.getPropertyValue('-webkit-user-select') || ''

const FOCUSABLE = 'a[href],area[href],button:not(:disabled),input:not(:disabled):not([type="hidden"]),select:not(:disabled),textarea:not(:disabled),details>summary:first-of-type,[contenteditable]:not([contenteditable="false"])'
const validTabIndex = (el: Element): boolean => {
  const raw = el.getAttribute?.('tabindex')
  return typeof raw === 'string' && /^-?\d+$/.test(raw.trim())
}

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

/** Nearest mouse-focusable element for a prevented pointerdown, matching Chrome's native press focus target. */
export function pointerFocusTarget(target: Element): HTMLElement | null {
  let candidate: HTMLElement | null = null
  for (let el: Element | null = target, depth = 0; el && depth < 512; el = composedParent(el), depth++) {
    if (el.hasAttribute?.('inert')) return null
    if (!candidate && (el.matches?.(FOCUSABLE) || validTabIndex(el))) candidate = el as HTMLElement
  }
  return candidate
}

function isUnselectable(doc: Document, target: Element): boolean {
  const view = doc.defaultView
  if (!view) return false
  for (let el: Element | null = target, depth = 0; el && depth < 64; el = composedParent(el), depth++) {
    const cs = view.getComputedStyle(el)
    const raw = (cs.userSelect || (cs as CSSStyleDeclaration & { webkitUserSelect?: string }).webkitUserSelect || cs.getPropertyValue?.('user-select') || cs.getPropertyValue?.('-webkit-user-select') || '').trim()
    if (raw === 'none') return true
    if (raw && raw !== 'auto') return false
  }
  return false
}

type CaretPositionLike = { offsetNode: Node | null; offset: number }
type CaretPositionDocument = Document & {
  caretPositionFromPoint?: (x: number, y: number, options?: { shadowRoots?: ShadowRoot[] }) => CaretPositionLike | null
}

function isEditable(target: Element): boolean {
  for (let el: Element | null = target, depth = 0; el && depth < 512; el = composedParent(el), depth++) {
    const tag = el.tagName.toUpperCase()
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return true
    const ce = el.getAttribute?.('contenteditable')
    if (ce != null) {
      const value = ce.trim().toLowerCase()
      if (value === 'false') return false
      if (value === '' || value === 'true' || value === 'plaintext-only') return true
    }
  }
  return false
}

function isDraggable(target: Element): boolean {
  for (let el: Element | null = target, depth = 0; el && depth < 512; el = composedParent(el), depth++) {
    if (el.getAttribute?.('draggable')?.toLowerCase() === 'true') return true
  }
  return false
}

function shadowRootsOf(target: Element): ShadowRoot[] {
  const roots: ShadowRoot[] = []
  for (let el: Element | null = target, depth = 0; el && depth < 512; el = composedParent(el), depth++) {
    if (el.shadowRoot && !roots.includes(el.shadowRoot)) roots.push(el.shadowRoot)
    const root = el.getRootNode()
    if (root && root.nodeType === 11 && !roots.includes(root as ShadowRoot)) roots.push(root as ShadowRoot)
  }
  return roots
}

export function forwardsDrag(doc: Document, target: Element, x: number, y: number): boolean {
  if (x >= doc.documentElement.clientWidth || y >= doc.documentElement.clientHeight) return false
  // A select opens its own list on the press, which a forwarded drag would prevent.
  if (isEditable(target)) return false
  const view = doc.defaultView
  const style = view?.getComputedStyle(target)
  const cursor = style?.cursor ?? ''
  if (isDraggable(target) || DRAG_CURSOR.test(cursor) || userSelect(style) === 'none' || isUnselectable(doc, target) || closestComposed(target, WIDGET_TARGET) || (closestComposed(target, 'svg') && !closestComposed(target, 'text,tspan'))) return true
  if (cursor === 'text') return false
  // Forward drags only for actual drag widgets or unselectable areas above; ordinary page content
  // and surrounding padding/gutters keep local text selection (row 2925). When pressing a shadow
  // host whose event was retargeted, inspect its composed shadow text for user-select: none.
  const roots = shadowRootsOf(target)
  if (roots.length) {
    const caretPos = (doc as CaretPositionDocument).caretPositionFromPoint?.(x, y, { shadowRoots: roots })
    const node = caretPos?.offsetNode
    if (node?.nodeType === 3 && node.textContent?.length) {
      const parent = node.parentElement
      const textStyle = parent ? view?.getComputedStyle(parent) : style
      if (userSelect(textStyle) === 'none') return true
    }
  }
  return false
}

export function pageDragPoint(doc: Document, frame: HTMLIFrameElement, x: number, y: number): { x: number; y: number } | null {
  let current: Document | null = doc
  for (let depth = 0; current && depth < 512; depth++) {
    const parent = current.defaultView?.frameElement as HTMLIFrameElement | null
    if (!parent) return null
    if (parent === frame) return { x: Math.max(0, Math.min(frame.offsetWidth - 1, Math.round(x))), y: Math.max(0, Math.min(frame.offsetHeight - 1, Math.round(y))) }
    const box = parent.getBoundingClientRect()
    const style = parent.ownerDocument.defaultView?.getComputedStyle(parent)
    const padLeft = style ? parseFloat(style.paddingLeft) || 0 : 0
    const padTop = style ? parseFloat(style.paddingTop) || 0 : 0
    const scaleX = parent.offsetWidth ? box.width / parent.offsetWidth : 1
    const scaleY = parent.offsetHeight ? box.height / parent.offsetHeight : 1
    x = box.left + (x + parent.clientLeft + padLeft) * scaleX
    y = box.top + (y + parent.clientTop + padTop) * scaleY
    current = parent.ownerDocument
  }
  return null
}
