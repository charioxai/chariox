// SPDX-License-Identifier: AGPL-3.0-only
function targetElement(document: Document, target: EventTarget | null): Element | null {
  const view = document.defaultView
  if (!view || !target) return null
  if (target instanceof view.Element) return target
  return target instanceof view.Node ? target.parentElement : null
}

/** A click emitted at the end of a text drag must not forward a second native
 * click that collapses the selection just sent by the pinned renderer. */
export function mirrorSelectionClick(document: Document, target: EventTarget | null): boolean {
  const element = targetElement(document, target)
  if (!element || element.closest("input,textarea,button,select,[contenteditable]")) return false
  const selected = document.getSelection()
  return Boolean(selected && !selected.isCollapsed && (element.contains(selected.anchorNode) || element.contains(selected.focusNode)))
}
/** Keep the inert viewport at the last kernel paint while native Chromium
 * handles wheel input. Chromium defaults document wheel listeners to passive. */
export function guardMirrorWheel(document: Document): () => void {
  const cancel = (event: Event) => event.preventDefault()
  let origin: { x: number; y: number; eligible: boolean } | undefined, dragged = false
  const down = (event: PointerEvent) => {
    if (!event.isTrusted || event.button !== 0) return
    const element = targetElement(document, event.target)
    origin = { x: event.clientX, y: event.clientY, eligible: Boolean(element && !element.closest("input,textarea,button,select,[contenteditable]")) }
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
    if (dragged || mirrorSelectionClick(document, event.target)) {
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
