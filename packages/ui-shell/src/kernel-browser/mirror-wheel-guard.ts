// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
function targetElement(document: Document, target: EventTarget | null): Element | null {
  const view = document.defaultView
  if (!view || !target) return null
  if (target instanceof view.Element) return target
  if (!(target instanceof view.Node)) return null
  if (target.parentElement) return target.parentElement
  return target.parentNode?.nodeType === 11 ? ((target.parentNode as ShadowRoot).host ?? null) : null
}

function composedParentElement(el: Element): Element | null {
  const root = el.getRootNode?.() as (Node & { host?: Element }) | undefined
  return el.assignedSlot ?? el.parentElement ?? (root?.nodeType === 11 ? root.host ?? null : null)
}

function composedContains(ancestor: Element, node: Node | null): boolean {
  for (let cur: Node | null = node, depth = 0; cur && depth < 512; depth++) {
    if (cur === ancestor) return true
    if (cur.nodeType === 1) {
      cur = composedParentElement(cur as Element)
    } else if (cur.nodeType === 11) {
      cur = (cur as ShadowRoot).host ?? null
    } else {
      cur = cur.parentNode
    }
  }
  return false
}

const CONTROL_TAGS = new Set(["input", "textarea", "button", "select"])
function isInteractiveControl(element: Element): boolean {
  let editableBlocked = false
  for (let el: Element | null = element, depth = 0; el && depth < 512; el = composedParentElement(el), depth++) {
    if (CONTROL_TAGS.has(el.localName)) return true
    if (!editableBlocked) {
      const ce = el.getAttribute?.("contenteditable")
      if (ce !== null && ce !== undefined) {
        const value = ce.trim().toLowerCase()
        if (value === "false") editableBlocked = true
        else if (value === "" || value === "true" || value === "plaintext-only") return true
      }
    }
  }
  return false
}

function shadowRootsNear(element: Element): ShadowRoot[] {
  const roots: ShadowRoot[] = []
  const add = (sr: ShadowRoot | null | undefined) => { if (sr && !roots.includes(sr)) roots.push(sr) }
  for (let el: Element | null = element, depth = 0; el && depth < 512; el = composedParentElement(el), depth++) {
    const root = el.getRootNode?.()
    if (root && root.nodeType === 11) add(root as ShadowRoot)
    add(el.shadowRoot)
  }
  const queue: Array<Element | ShadowRoot> = [element]
  if (element.shadowRoot) queue.push(element.shadowRoot)
  for (let i = 0; i < queue.length && roots.length < 64 && i < 256; i++) {
    const container = queue[i]!
    const children = container.children
    for (let j = 0; j < children.length && queue.length < 256; j++) {
      const child = children[j]!
      if (child.shadowRoot) { add(child.shadowRoot); queue.push(child.shadowRoot) }
      queue.push(child)
    }
  }
  return roots
}

type ComposedSelection = Selection & {
  getComposedRanges?: (options?: { shadowRoots?: ShadowRoot[] }) => Array<{ startContainer: Node; endContainer: Node; collapsed: boolean }>
}

/** A click emitted at the end of a text drag must not forward a second native
 * click that collapses the selection just sent by the pinned renderer. */
export function mirrorSelectionClick(document: Document, target: EventTarget | null): boolean {
  const element = targetElement(document, target)
  if (!element || isInteractiveControl(element)) return false
  const selected = document.getSelection() as ComposedSelection | null
  if (!selected) return false
  const roots = shadowRootsNear(element)
  if (roots.length && typeof selected.getComposedRanges === "function") {
    const ranges = selected.getComposedRanges({ shadowRoots: roots })
    for (let i = 0; i < ranges.length; i++) {
      const range = ranges[i]!
      if (!range.collapsed && (composedContains(element, range.startContainer) || composedContains(element, range.endContainer))) return true
    }
  }
  return Boolean(!selected.isCollapsed && (composedContains(element, selected.anchorNode) || composedContains(element, selected.focusNode)))
}

function eventTarget(event: Event): EventTarget | null {
  return typeof event.composedPath === "function" ? (event.composedPath()[0] ?? event.target) : event.target
}

/** Keep the inert viewport at the last kernel paint while native Chromium
 * handles wheel input. Chromium defaults document wheel listeners to passive. */
export function guardMirrorWheel(document: Document): () => void {
  const cancel = (event: Event) => event.preventDefault()
  let origin: { x: number; y: number; eligible: boolean } | undefined, dragged = false
  const down = (event: PointerEvent) => {
    if (!event.isTrusted || event.button !== 0) return
    const element = targetElement(document, eventTarget(event))
    origin = { x: event.clientX, y: event.clientY, eligible: Boolean(element && !isInteractiveControl(element)) }
    dragged = false
  }
  const move = (event: PointerEvent) => {
    if (event.isTrusted && origin?.eligible && (event.buttons & 1) && Math.hypot(event.clientX - origin.x, event.clientY - origin.y) > 4) dragged = true
  }
  const cancelDrag = () => { origin = undefined; dragged = false }
  const click = (event: Event) => {
    if (!event.isTrusted) return
    // Keyboard-activated clicks (Enter/Space) have detail === 0 and must not be swallowed by a prior pointer drag.
    if ((event as MouseEvent).detail === 0) { dragged = false; return }
    if (dragged || mirrorSelectionClick(document, eventTarget(event))) {
      event.preventDefault(); event.stopImmediatePropagation(); dragged = false
    }
  }
  document.addEventListener("wheel", cancel, { capture: true, passive: false })
  document.defaultView?.addEventListener("pointerdown", down, { capture: true, passive: true })
  document.defaultView?.addEventListener("pointermove", move, { capture: true, passive: true })
  document.defaultView?.addEventListener("pointercancel", cancelDrag, { capture: true, passive: true })
  document.defaultView?.addEventListener("click", click, true)
  return () => {
    document.removeEventListener("wheel", cancel, true)
    document.defaultView?.removeEventListener("pointerdown", down, true)
    document.defaultView?.removeEventListener("pointermove", move, true)
    document.defaultView?.removeEventListener("pointercancel", cancelDrag, true)
    document.defaultView?.removeEventListener("click", click, true)
  }
}
