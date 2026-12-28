// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { takeAddressFocus, type AddressFocus } from "./address-typing.js"
import { browserCanvasInputState } from "./canvas-text-input.js"
import { browserKeyInput } from "./input.js"

/** The person was on the page and followed a link: the copy of the page they leave goes inert, and the focus drops out of it to
 *  nothing. The keys still belong to the page, as in Chrome, until the person moves on: whatever shows the next page takes them.
 *  `typed` gets a key that lands on nothing meanwhile, and says whether it took it. */
export function keepPageKeys(canvas: HTMLCanvasElement, container: HTMLElement, typed: (input: KernelBrowserInput) => boolean) {
  const doc = canvas.ownerDocument as Document | undefined
  let kept = false
  let copy: { frame: Element; address: AddressFocus; destination?: string } | undefined
  const cancelCopy = () => { copy = undefined }
  // A click on the video gives the focus to its text input, which stands beside the canvas.
  const inPage = (element: Element | null) => !!element && (element === canvas || container.contains?.(element) === true
    || element === doc?.activeElement && browserCanvasInputState(canvas).focused)
  const movedOn = (event: Event) => {
    const outside = event.target !== doc?.body && !inPage(event.target as Element | null)
    if (outside) kept = false
    if (outside || event.type === "pointerdown") cancelCopy()
  }
  const onKey = (event: KeyboardEvent) => {
    cancelCopy()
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
    gaveAddressFocus(browser: Element, frame: Element): void {
      const address = takeAddressFocus(browser)
      if (address) copy = { frame, address }
    },
    /** An inert frame drops focus to body. On touch, pass focus only to the next copy, never to the video keyboard. */
    leaving(destination: string): void {
      if (copy?.destination && copy.destination !== destination) cancelCopy()
      const active = doc?.activeElement
      if (active?.localName === "iframe" && inPage(active)) {
        const touch = doc?.defaultView?.matchMedia?.("(pointer: coarse)").matches
        if (!touch) kept = true
        else if (copy?.frame === active) copy.destination = destination
      }
    },
    holdsAddressFocus: () => Boolean(copy?.destination && doc?.activeElement === doc?.body && copy.address(copy.destination)),
    held,
    cancelCopy,
    done(): void { kept = false; cancelCopy() },
    close(): void {
      kept = false; cancelCopy()
      doc?.removeEventListener?.("focusin", movedOn, true)
      doc?.removeEventListener?.("pointerdown", movedOn, true)
      doc?.removeEventListener?.("keydown", onKey, true)
    },
  }
}
