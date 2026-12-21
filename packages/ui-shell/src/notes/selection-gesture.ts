// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type GestureEvent = { type: string; button?: number; detail?: number; clientX?: number; clientY?: number; shiftKey?: boolean; ctrlKey?: boolean; metaKey?: boolean; altKey?: boolean; key?: string; target?: unknown }

function matchesSelector(target: unknown, selector: string): boolean {
  const node = target as { closest?(sel: string): unknown; parentElement?: { closest?(sel: string): unknown } | null } | null | undefined
  if (!node) return false
  if (typeof node.closest === "function") return Boolean(node.closest(selector))
  return Boolean(node.parentElement?.closest?.(selector))
}

export function isNoteResizeGesture(event: GestureEvent, pressedAt: { x: number; y: number; target?: unknown } | null): boolean {
  if (event.type !== "pointerup") return false
  const resizeHandle = "[data-app-sidebar-resize], [role='separator']"
  return matchesSelector(event.target, resizeHandle) || matchesSelector(pressedAt?.target, resizeHandle)
}

/** Whether an input event is a person selecting text, so a note that cannot open for it deserves a visible reason.
 * A screenshot click (on the capture overlay), non-primary clicks, and Shift+letter shortcuts such as Ctrl+Shift+S are not selections. */
export function isSelectionGesture(event: GestureEvent, pressedAt: { x: number; y: number; target?: unknown } | null): boolean {
  if (isNoteResizeGesture(event, pressedAt)) return false
  if (matchesSelector(event.target, "[data-screenshot-overlay]")
    || (event.type === "pointerup" && matchesSelector(pressedAt?.target, "[data-screenshot-overlay]"))) return false
  if (event.type === "pointerup") {
    if (typeof event.button === "number" && event.button !== 0) return false
    return (event.detail ?? 0) >= 2 || (pressedAt !== null && Math.hypot((event.clientX ?? 0) - pressedAt.x, (event.clientY ?? 0) - pressedAt.y) > 4)
  }
  if (event.shiftKey === true && /^(?:Arrow|Home$|End$|Page)/.test(event.key ?? "")) return true
  return (event.ctrlKey === true || event.metaKey === true) && !event.altKey && !event.shiftKey && /^a$/i.test(event.key ?? "")
}
