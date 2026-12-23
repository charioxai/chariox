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
  // The walk below sees what the range crosses, not what it lies in.
  for (let at = range.commonAncestorContainer.parentNode; at; at = at.parentNode) if (protectedNode(at)) return false
  const walk = doc.createTreeWalker(range.commonAncestorContainer, NodeFilter.SHOW_ELEMENT)
  let node: Node | null = walk.currentNode
  do { if (protectedNode(node) && range.intersectsNode(node)) return false } while ((node = walk.nextNode()))
  doc.getSelection()?.setBaseAndExtent(anchor, saved.anchor.offset, focus, saved.focus.offset)
  return true
}

type ComposedSelection = Selection & {
  getComposedRanges?: (options?: { shadowRoots?: ShadowRoot[] }) => StaticRange[]
}

// One step up the flat tree. A shadow root is a step of its own, before its host.
function composedParent(node: Node): Node | null {
  return (node as Element).assignedSlot ?? node.parentNode ?? (node.nodeType === 11 ? (node as ShadowRoot).host : null)
}

function composedContains(ancestor: Node, target: Node): boolean {
  for (let at: Node | null = target, depth = 0; at && depth < 512; at = composedParent(at), depth++) if (at === ancestor) return true
  return false
}

// Child indexes from the top of the flat tree down to a node: comparing two gives their order across shadow roots and slots.
function composedPath(node: Node): number[] {
  const path: number[] = []
  let at = node
  for (let depth = 0; depth < 512; depth++) {
    const parent = composedParent(at)
    if (!parent) break
    if (at.nodeType === 11) path.push(-1) // a host's shadow content comes before its unslotted children
    else path.push(Array.prototype.indexOf.call((at as Element).assignedSlot?.assignedNodes() ?? parent.childNodes, at))
    at = parent
  }
  return path.reverse()
}

function boundaryPath(container: Node, offset: number): number[] {
  if (container.nodeType === 3) return composedPath(container)
  const child = container.childNodes[offset]
  return child ? composedPath(child) : [...composedPath(container), Number.POSITIVE_INFINITY]
}

function comparePaths(a: number[], b: number[]): number {
  for (let i = 0; i < Math.min(a.length, b.length); i++) if (a[i] !== b[i]) return a[i]! - b[i]!
  return a.length - b.length
}

// The open shadow roots a selection near `el` can sit in: those around `el` and around the selection's ends, and those
// inside `el` (bounded). getComposedRanges() answers only within the roots it is given.
function shadowRootsNear(el: Element, selection: Selection): ShadowRoot[] {
  const roots = new Set<ShadowRoot>()
  for (const start of [el, selection.anchorNode, selection.focusNode]) {
    for (let at: Node | null = start, depth = 0; at && depth < 512; at = composedParent(at), depth++) if (at.nodeType === 11) roots.add(at as ShadowRoot)
  }
  const inside: Element[] = [el]
  for (let i = 0; i < inside.length && roots.size < 64; i++) {
    const { shadowRoot, children } = inside[i]!
    if (shadowRoot) roots.add(shadowRoot)
    for (const list of [shadowRoot?.children ?? [], children]) for (const child of list) if (inside.length < 256) inside.push(child)
  }
  return [...roots]
}

/** A click on `el` ends a select gesture when the range overlaps it; a triple click selects past its target (a link or <b> holds neither end). */
export function selectionOverlaps(selection: Selection | null, el: Element): boolean {
  if (!selection) return false
  if (!selection.isCollapsed && selection.rangeCount && selection.getRangeAt(0).intersectsNode(el)) return true
  const roots = shadowRootsNear(el, selection)
  if (!roots.length) return false
  const range = (selection as ComposedSelection).getComposedRanges?.({ shadowRoots: roots })[0]
  if (!range || range.collapsed) return false
  if (composedContains(el, range.startContainer) || composedContains(el, range.endContainer)) return true
  const target = composedPath(el)
  return comparePaths(boundaryPath(range.startContainer, range.startOffset), target) <= 0 && comparePaths(target, boundaryPath(range.endContainer, range.endOffset)) < 0
}
