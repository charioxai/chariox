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

function flatParent(node: Node): Node | null {
  const slotted = (node as { assignedSlot?: HTMLSlotElement | null }).assignedSlot
  if (slotted) return slotted
  if (node.parentNode) return node.parentNode
  return node.nodeType === 11 ? (node as ShadowRoot).host : null
}

function composedContains(ancestor: Node, target: Node | null): boolean {
  for (let cur: Node | null = target, depth = 0; cur && depth < 512; cur = flatParent(cur), depth++) {
    if (cur === ancestor) return true
  }
  return false
}

function composedNodePath(node: Node): number[] {
  const path: number[] = []
  for (let cur: Node | null = node, depth = 0; cur && depth < 512; depth++) {
    const slotted: HTMLSlotElement | null | undefined = (cur as { assignedSlot?: HTMLSlotElement | null }).assignedSlot
    if (slotted) {
      const assigned = slotted.assignedNodes()
      const idx = assigned.indexOf(cur as ChildNode)
      path.push(idx >= 0 ? idx : 0)
      cur = slotted
    } else if (cur.parentNode) {
      let idx = 0
      for (let sib: ChildNode | null = cur.parentNode.firstChild; sib && sib !== cur; sib = sib.nextSibling) idx++
      path.push(idx)
      cur = cur.parentNode
    } else if (cur.nodeType === 11 && (cur as ShadowRoot).host) {
      path.push(-1)
      cur = (cur as ShadowRoot).host
    } else break
  }
  path.reverse()
  return path
}

function composedBoundaryPath(container: Node, offset: number): number[] {
  if (container.nodeType === 3) return composedNodePath(container)
  const child = offset >= 0 && offset < container.childNodes.length ? container.childNodes[offset] : null
  if (child) return composedNodePath(child)
  const base = composedNodePath(container)
  base.push(Number.POSITIVE_INFINITY)
  return base
}

function cmpPaths(a: number[], b: number[]): number {
  const len = Math.min(a.length, b.length)
  for (let i = 0; i < len; i++) if (a[i] !== b[i]) return a[i]! - b[i]!
  return a.length - b.length
}

function addShadowRootsUp(node: Node | null, into: ShadowRoot[]): void {
  for (let cur: Node | null = node, depth = 0; cur && depth < 512; depth++) {
    const root = cur.getRootNode()
    if (root && root.nodeType === 11) {
      const sr = root as ShadowRoot
      if (!into.includes(sr)) into.push(sr)
    }
    const slotted = (cur as { assignedSlot?: HTMLSlotElement | null }).assignedSlot
    if (slotted) { cur = slotted; continue }
    if (root && root.nodeType === 11) { cur = (root as ShadowRoot).host ?? null; continue }
    break
  }
}

function shadowRootsOf(el: Element, selection: Selection): ShadowRoot[] {
  const roots: ShadowRoot[] = []
  addShadowRootsUp(el, roots)
  addShadowRootsUp(selection.anchorNode, roots)
  addShadowRootsUp(selection.focusNode, roots)
  // Collect open shadow roots owned by el or its descendants (bounded) so selections inside a host overlap it.
  const queue: Element[] = [el]
  for (let i = 0; i < queue.length && queue.length < 256 && roots.length < 64; i++) {
    const node = queue[i]!
    const sr = node.shadowRoot
    if (sr) {
      if (!roots.includes(sr)) roots.push(sr)
      for (const child of sr.children) if (queue.length < 256) queue.push(child)
    }
    for (const child of node.children) if (queue.length < 256) queue.push(child)
  }
  return roots
}

/** A click on `el` ends a select gesture when the range overlaps it; a triple click selects past its target (a link or <b> holds neither end). */
export function selectionOverlaps(selection: Selection | null, el: Element): boolean {
  if (!selection) return false
  if (!selection.isCollapsed && selection.rangeCount && selection.getRangeAt(0).intersectsNode(el)) return true
  const roots = shadowRootsOf(el, selection)
  if (!roots.length) return false
  const ranges = (selection as ComposedSelection).getComposedRanges?.({ shadowRoots: roots })
  const r = ranges?.[0]
  if (!r || r.collapsed) return false
  const elRoot = el.getRootNode()
  if (r.startContainer.getRootNode() === elRoot && r.endContainer.getRootNode() === elRoot) {
    const live = el.ownerDocument.createRange()
    live.setStart(r.startContainer, r.startOffset)
    live.setEnd(r.endContainer, r.endOffset)
    return live.intersectsNode(el)
  }
  if (composedContains(el, r.startContainer) || composedContains(el, r.endContainer)) return true
  const startPath = composedBoundaryPath(r.startContainer, r.startOffset)
  const endPath = composedBoundaryPath(r.endContainer, r.endOffset)
  const elPath = composedNodePath(el)
  return cmpPaths(startPath, elPath) <= 0 && cmpPaths(elPath, endPath) < 0
}
