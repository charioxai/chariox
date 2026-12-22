// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// reset IDs are epoch-local. Reconcile only an unchanged
// visible text range by structure, never by an old ID or a saved native input.
type Endpoint = { path: number[]; text: string; offset: number }
export type Mirror2Range = { anchor: Endpoint; focus: Endpoint; text: string }
export function rememberMirror2Range(doc: Document, indexed: (node: Node) => boolean): Mirror2Range | null {
  const selection = doc.getSelection()
  if (!selection || selection.isCollapsed) return null
  const endpoint = (node: Node | null, offset: number): Endpoint | null => {
    if (!node || node.nodeType !== 3 || !indexed(node)) return null
    const text = node.textContent ?? '', path: number[] = []
    for (let current: Node = node; current !== doc.documentElement;) {
      const parent = current.parentNode
      // Child documents and shadow roots reconcile through their own native
      // packets, not a positional guess across a frame or shadow boundary.
      if (!parent || path.length >= 512) return null
      const index = [...parent.childNodes].filter(indexed).findIndex(child => child === current)
      if (index < 0) return null
      path.unshift(index); current = parent
    }
    return { path, text, offset }
  }
  const anchor = endpoint(selection.anchorNode, selection.anchorOffset), focus = endpoint(selection.focusNode, selection.focusOffset)
  return anchor && focus ? { anchor, focus, text: selection.toString() } : null
}
export function restoreMirror2Range(doc: Document, saved: Mirror2Range | null, indexed: (node: Node) => boolean, protectedNode: (node: Node) => boolean): boolean {
  if (!saved) return false
  const resolve = (endpoint: Endpoint): Node | null => {
    let node: Node = doc.documentElement
    for (const index of endpoint.path) { const child = [...node.childNodes].filter(indexed)[index]; if (!child) return null; node = child }
    return node.nodeType === 3 && node.textContent === endpoint.text && endpoint.offset <= endpoint.text.length ? node : null
  }
  const anchor = resolve(saved.anchor), focus = resolve(saved.focus)
  if (!anchor || !focus) return false
  const range = doc.createRange(), backwards = anchor === focus ? saved.anchor.offset > saved.focus.offset : !!(anchor.compareDocumentPosition(focus) & Node.DOCUMENT_POSITION_PRECEDING)
  range.setStart(backwards ? focus : anchor, backwards ? saved.focus.offset : saved.anchor.offset)
  range.setEnd(backwards ? anchor : focus, backwards ? saved.anchor.offset : saved.focus.offset)
  if (range.toString() !== saved.text) return false
  const walk = doc.createTreeWalker(range.commonAncestorContainer, NodeFilter.SHOW_ELEMENT)
  let node: Node | null = walk.currentNode
  do { if (protectedNode(node) && range.intersectsNode(node)) return false } while ((node = walk.nextNode()))
  doc.getSelection()?.setBaseAndExtent(anchor, saved.anchor.offset, focus, saved.focus.offset)
  return true
}

type ComposedSelection = Selection & {
  getComposedRanges?: (options?: { shadowRoots?: ShadowRoot[] }) => StaticRange[]
}

function composedParent(node: Node): Element | null {
  if (node.nodeType === 1) {
    const el = node as Element
    if (el.assignedSlot) return el.assignedSlot
    if (el.parentElement) return el.parentElement
    const root = el.getRootNode()
    return root && root.nodeType === 11 ? (root as ShadowRoot).host ?? null : null
  }
  const slot = (node as Text).assignedSlot
  if (slot) return slot
  if (node.parentElement) return node.parentElement
  const parent = node.parentNode
  return parent && parent.nodeType === 11 ? (parent as ShadowRoot).host ?? null : null
}

function inComposedSubtree(ancestor: Element, descendant: Node): boolean {
  for (let at: Node | null = descendant, depth = 0; at && depth < 512; depth++) {
    if (at === ancestor) return true
    at = composedParent(at)
  }
  return false
}

function shadowRootsOf(el: Element): ShadowRoot[] {
  const roots: ShadowRoot[] = []
  if (el.shadowRoot) roots.push(el.shadowRoot)
  for (let at: Element | null = el, depth = 0; at && depth < 512; at = composedParent(at), depth++) {
    const root = at.getRootNode()
    if (root && root.nodeType === 11) {
      const sr = root as ShadowRoot
      if (!roots.includes(sr)) roots.push(sr)
    }
  }
  return roots
}

/** A click on `el` ends a select gesture when the range overlaps it; a triple click selects past its target (a link or <b> holds neither end). */
export function selectionOverlaps(selection: Selection | null, el: Element): boolean {
  if (!selection) return false
  if (!selection.isCollapsed && selection.rangeCount && selection.getRangeAt(0).intersectsNode(el)) return true
  const roots = shadowRootsOf(el)
  if (!roots.length) return false
  const ranges = (selection as ComposedSelection).getComposedRanges?.({ shadowRoots: roots })
  const r = ranges?.[0]
  if (!r || r.collapsed) return false
  const rangeRoot = r.startContainer.getRootNode()
  if (rangeRoot === r.endContainer.getRootNode()) {
    const live = el.ownerDocument.createRange()
    live.setStart(r.startContainer, r.startOffset)
    live.setEnd(r.endContainer, r.endOffset)
    let target: Element | null = el
    for (let depth = 0; target && target.getRootNode() !== rangeRoot && depth < 512; depth++) {
      target = composedParent(target)
    }
    if (target && target.getRootNode() === rangeRoot) return live.intersectsNode(target)
    return inComposedSubtree(el, r.startContainer) || inComposedSubtree(el, r.endContainer)
  }
  return inComposedSubtree(el, r.startContainer) || inComposedSubtree(el, r.endContainer)
}
