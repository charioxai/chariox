// SPDX-License-Identifier: AGPL-3.0-only
const INTERACTIVE = "input,textarea,button,select,[contenteditable]"

function eventTarget(event: Event): EventTarget | null {
  return (typeof event.composedPath === "function" ? event.composedPath()[0] : undefined) ?? event.target
}

function flatParent(node: Node): Node | null {
  const slotted = (node as Node & { assignedSlot?: HTMLSlotElement | null }).assignedSlot
  if (slotted) return slotted
  if (node.parentNode) return node.parentNode
  return node.nodeType === 11 ? ((node as ShadowRoot).host ?? null) : null
}

function targetElement(document: Document, target: EventTarget | null): Element | null {
  const view = document.defaultView
  if (!view || !target) return null
  if (target instanceof view.Element) return target
  if (!(target instanceof view.Node)) return null
  const slotted = (target as Node & { assignedSlot?: HTMLSlotElement | null }).assignedSlot
  if (slotted) return slotted
  if (target.parentElement) return target.parentElement
  const parent = target.parentNode
  return parent && parent.nodeType === 11 ? ((parent as ShadowRoot).host ?? null) : null
}

function isInteractive(element: Element): boolean {
  if (typeof element.matches !== "function") return Boolean(element.closest?.(INTERACTIVE))
  for (let cur: Node | null = element, depth = 0; cur && depth < 512; cur = flatParent(cur), depth++) {
    if (cur.nodeType === 1 && (cur as Element).matches(INTERACTIVE)) return true
  }
  return false
}

function flatContains(container: Element, node: Node | null): boolean {
  if (!node) return false
  if (container.contains(node)) return true
  for (let cur: Node | null = node, depth = 0; cur && depth < 512; cur = flatParent(cur), depth++) {
    if (cur === container) return true
  }
  return false
}

/** A click emitted at the end of a text drag must not forward a second native
 * click that collapses the selection just sent by the pinned renderer. */
export function mirrorSelectionClick(document: Document, target: EventTarget | null): boolean {
  const element = targetElement(document, target)
  if (!element || isInteractive(element)) return false
  const selected = document.getSelection()
  return Boolean(selected && !selected.isCollapsed && (flatContains(element, selected.anchorNode) || flatContains(element, selected.focusNode)))
}
/** Keep the inert viewport at the last kernel paint while native Chromium
 * handles wheel input. Chromium defaults document wheel listeners to passive. */
export function guardMirrorWheel(document: Document): () => void {
  const cancel = (event: Event) => event.preventDefault()
  let origin: { x: number; y: number; eligible: boolean } | undefined, dragged = false
  const down = (event: PointerEvent) => {
    if (!event.isTrusted || event.button !== 0) return
    const element = targetElement(document, eventTarget(event))
    origin = { x: event.clientX, y: event.clientY, eligible: Boolean(element && !isInteractive(element)) }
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
  document.defaultView?.addEventListener("pointerdown", down, true)
  document.defaultView?.addEventListener("pointermove", move, true)
  document.defaultView?.addEventListener("pointercancel", cancelDrag, true)
  document.defaultView?.addEventListener("click", click, true)
  return () => {
    document.removeEventListener("wheel", cancel, true)
    document.defaultView?.removeEventListener("pointerdown", down, true)
    document.defaultView?.removeEventListener("pointermove", move, true)
    document.defaultView?.removeEventListener("pointercancel", cancelDrag, true)
    document.defaultView?.removeEventListener("click", click, true)
  }
}
