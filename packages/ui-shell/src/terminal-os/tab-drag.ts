// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Dragging a window tab, as the prototype's tab-drag-layout does: over a window header it takes a place in
// that header's strip, over another window's body it asks for a tile beside it, and away from its own
// window it asks to become a window. Nothing changes until the pointer is released.
export type Rect = { readonly left: number; readonly top: number; readonly right: number; readonly bottom: number }

export type TabDrop =
  | { readonly type: "header"; readonly frameId: string; readonly beforeTabId: string | null }
  | { readonly type: "split"; readonly frameId: string; readonly axis: "x" | "y" }
  | { readonly type: "detach" }

/** What the drag can land on, read from the screen at each pointer move. */
export type DragScene = {
  readonly source: { readonly frameId: string; readonly tabCount: number; readonly rect: Rect }
  /** Every window's header and the tabs in its strip, in order. */
  readonly headers: readonly { readonly frameId: string; readonly rect: Rect; readonly tabs: readonly { readonly id: string; readonly rect: Rect }[] }[]
  /** The other windows' bodies, topmost first. */
  readonly bodies: readonly { readonly frameId: string; readonly rect: Rect; readonly action: "split" | "bundle" | null }[]
  readonly sourceTabId: string
}

const contains = (rect: Rect, x: number, y: number) => x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom

export function dropForPoint(x: number, y: number, scene: DragScene): TabDrop | null {
  let body: DragScene["bodies"][number] | undefined
  for (let i = 0; i < scene.bodies.length; i++) {
    const candidate = scene.bodies[i]!
    if (contains(candidate.rect, x, y)) { body = candidate; break }
  }
  let header: DragScene["headers"][number] | undefined
  for (let i = 0; i < scene.headers.length; i++) {
    const candidate = scene.headers[i]!
    if (contains(candidate.rect, x, y)) { header = candidate; break }
  }
  if (!header && body?.action === "bundle") {
    for (let i = 0; i < scene.headers.length; i++) {
      const candidate = scene.headers[i]!
      if (candidate.frameId === body.frameId) { header = candidate; break }
    }
  }
  if (header) {
    // A window's only tab dropped on its own header has nowhere else to go.
    if (header.frameId === scene.source.frameId && scene.source.tabCount < 2) return null
    let beforeTabId: string | null = null
    for (let i = 0; i < header.tabs.length; i++) {
      const tab = header.tabs[i]!
      if (tab.id !== scene.sourceTabId && x < tab.rect.left + (tab.rect.right - tab.rect.left) / 2) {
        beforeTabId = tab.id
        break
      }
    }
    return { type: "header", frameId: header.frameId, beforeTabId }
  }
  if (body?.action === "split") return { type: "split", frameId: body.frameId, axis: body.rect.right - body.rect.left >= body.rect.bottom - body.rect.top ? "x" : "y" }
  if (!contains(scene.source.rect, x, y) && scene.source.tabCount > 1) return { type: "detach" }
  return null
}

export const canStartTabDrag = (event: { readonly button: number; readonly ctrlKey: boolean }) => event.button === 0 && !event.ctrlKey

/**
 * Follows one pointer on the window rather than capturing it on the dragged element: the preview re-renders the
 * strip, and a captured element that React moves in the DOM loses its capture. Returns a cancel.
 */
export function trackPointerDrag(pointerId: number, move: (event: PointerEvent) => void, finish: (event: { readonly type: string; readonly clientX?: number; readonly clientY?: number }) => void, target: Window): () => void {
  let active = true
  const removers: (() => void)[] = []
  const listen = <E extends Event>(node: EventTarget, type: string, callback: (event: E) => void, capture = false) => {
    node.addEventListener(type, callback as EventListener, capture)
    removers.push(() => node.removeEventListener(type, callback as EventListener, capture))
  }
  const end = (event: { readonly type: string; readonly clientX?: number; readonly clientY?: number }) => {
    if (!active) return
    active = false
    for (let i = 0; i < removers.length; i++) removers[i]!()
    finish(event)
  }
  const cancel = () => end({ type: "pointercancel" })
  listen<PointerEvent>(target, "pointermove", event => {
    if (event.pointerId !== pointerId) return
    if (!(event.buttons & 1)) cancel()
    else move(event)
  })
  listen<PointerEvent>(target, "pointerup", event => { if (event.pointerId === pointerId) end(event) })
  listen<PointerEvent>(target, "pointercancel", event => { if (event.pointerId === pointerId) cancel() })
  listen(target, "contextmenu", cancel)
  listen(target, "blur", cancel)
  listen<KeyboardEvent>(target, "keydown", event => { if (event.key === "Escape") { event.preventDefault(); cancel() } }, true)
  return cancel
}
