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

const blockedHostTargetSelector = 'input,textarea,select,[contenteditable]:not([contenteditable="false"]),[data-prompt-bar],.prompt-bar,.prompt-box,.window-header,.window-resize-handle,.phone-sheet-controls,.kernel-browser-toolbar,.kernel-browser-bar,.kernel-browser-band'
const allowedHostContainerSelector = '.window-frame:not([hidden]):not([inert]),[data-agent-id].freeform-agent-pane:not([hidden]):not([inert]),.kernel-browser-page-surface'

function hostElement(target: unknown): Element | null {
  if (!target || typeof target !== "object" || typeof document === "undefined") return null
  const node = target as { nodeType?: number; ownerDocument?: Document | null; parentElement?: Element | null }
  if (typeof node.nodeType !== "number" || node.ownerDocument !== document) return null
  return node.nodeType === 1 ? (target as Element) : node.parentElement ?? null
}

/** True when a host-document event targets an editable field, prompt bar, window chrome, or region outside window content (row 2925). */
export function isNoteBlockedTarget(target: unknown, allowWindowFrame = false): boolean {
  const el = hostElement(target)
  if (!el) return false
  if (el.closest(blockedHostTargetSelector)) return true
  const frame = el.closest('.window-frame:not([hidden]):not([inert])')
  if (frame) {
    if (allowWindowFrame && el === frame) return false
    if (frame.querySelector('.window-body') && !el.closest('.window-body:not([hidden]):not([inert])')) return true
    return false
  }
  return !el.closest(allowedHostContainerSelector)
}

/** True when a gesture originated in blocked chrome or outside window content.
 * For pointer release, judges by where the press began so dragging text inside a window and releasing just past its border still succeeds (row 2925). */
export function isNoteBlockedGesture(event: GestureEvent, pressedAt: { x: number; y: number; target?: unknown } | null): boolean {
  if ((event.type === "pointerup" || event.type === "pointercancel") && pressedAt?.target !== undefined && pressedAt?.target !== null) {
    return isNoteBlockedTarget(pressedAt.target)
  }
  return isNoteBlockedTarget(event.target, event.type === "keydown" || event.type === "keyup")
}

/** Whether an input event is a person selecting text, so a note that cannot open for it deserves a visible reason.
 * A screenshot click (on the capture overlay), non-primary clicks, and Shift+letter shortcuts such as Ctrl+Shift+S are not selections. */
export function isSelectionGesture(event: GestureEvent, pressedAt: { x: number; y: number; target?: unknown } | null): boolean {
  if (isNoteResizeGesture(event, pressedAt)) return false
  if (isNoteBlockedGesture(event, pressedAt)) return false
  if (matchesSelector(event.target, "[data-screenshot-overlay]")
    || (event.type === "pointerup" && matchesSelector(pressedAt?.target, "[data-screenshot-overlay]"))) return false
  if (event.type === "pointerup") {
    if (typeof event.button === "number" && event.button !== 0) return false
    return (event.detail ?? 0) >= 2 || (pressedAt !== null && Math.hypot((event.clientX ?? 0) - pressedAt.x, (event.clientY ?? 0) - pressedAt.y) > 4)
  }
  if (event.shiftKey === true && /^(?:Arrow|Home$|End$|Page)/.test(event.key ?? "")) return true
  return (event.ctrlKey === true || event.metaKey === true) && !event.altKey && !event.shiftKey && /^a$/i.test(event.key ?? "")
}
