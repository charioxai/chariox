// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { browserCanvasInputState } from "./canvas-text-input.js"
import { browserKeyInput } from "./input.js"

/** A key that waited for the page's copy, as the video takes it. */
export function videoKey(action: { kind: string; key?: string; text?: string; modifiers?: number }): KernelBrowserInput | null {
  if (action.kind === "text" && action.text) return { kind: "text", text: action.text }
  if (action.kind !== "key" || !action.key) return null
  const shift = action.key.startsWith("Shift+")
  return browserKeyInput(shift ? action.key.slice(6) : action.key, (action.modifiers ?? 0) | (shift ? 8 : 0))
}

/** The person was on the page and followed a link: the copy of the page they leave goes inert, and the focus drops out of it to
 *  nothing. The keys still belong to the page, as in Chrome, until the person moves on: whatever shows the next page takes them.
 *  `typed` gets a key that lands on nothing meanwhile, and says whether it took it. */
export function keepPageKeys(canvas: HTMLCanvasElement, container: HTMLElement, typed: (input: KernelBrowserInput) => boolean) {
  const doc = canvas.ownerDocument as Document | undefined
  let kept = false
  // A click on the video gives the focus to its text input, which stands beside the canvas.
  const inPage = (element: Element | null) => !!element && (element === canvas || container.contains?.(element) === true
    || element === doc?.activeElement && browserCanvasInputState(canvas).focused)
  const movedOn = (event: Event) => { if (event.target !== doc?.body && !inPage(event.target as Element | null)) kept = false }
  const onKey = (event: KeyboardEvent) => {
    if (!kept || event.target !== doc?.body || event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return
    const input = browserKeyInput(event.key, event.shiftKey && event.key.length > 1 ? 8 : 0)
    if (input && typed(input)) event.preventDefault()
  }
  const held = () => kept && (!doc?.activeElement || doc.activeElement === doc.body || inPage(doc.activeElement))
  doc?.addEventListener?.("focusin", movedOn, true)
  doc?.addEventListener?.("pointerdown", movedOn, true)
  // Before the chat's own listener, which takes every letter typed on nothing.
  doc?.addEventListener?.("keydown", onKey, true)
  return {
    /** The page on screen is about to go. A touch screen keeps its keyboard closed: there the person taps the field they want. */
    leaving(): void {
      const active = doc?.activeElement
      if (active?.localName === "iframe" && inPage(active) && doc?.defaultView?.matchMedia?.("(pointer: coarse)").matches !== true) kept = true
    },
    held,
    done(): void { kept = false },
    close(): void {
      kept = false
      doc?.removeEventListener?.("focusin", movedOn, true)
      doc?.removeEventListener?.("pointerdown", movedOn, true)
      doc?.removeEventListener?.("keydown", onKey, true)
    },
  }
}
