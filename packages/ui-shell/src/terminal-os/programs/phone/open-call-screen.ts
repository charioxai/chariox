// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1546: a modal makes everything behind it inert, and for that the browser restyles the whole desktop before it can draw the dialog.
// A ringing screen is therefore drawn on top first and becomes modal right after. Until then this file keeps the desktop out of reach.

/** Becomes modal by now also when the browser never says that the screen was shown, as on a dark phone. */
export const RINGING_MODAL_MS = 2_000

/** What starts something. The end of a touch or a key that began before still reaches the desktop, as it does behind a modal. */
const starts = ["pointerdown", "mousedown", "touchstart", "click", "dblclick", "contextmenu", "wheel", "keydown", "beforeinput", "paste", "dragstart"]

/** Shows the screen modal at once. Returns what closes it. */
export function openCallScreen(dialog: HTMLDialogElement): () => void {
  dialog.showModal()
  return () => dialog.close()
}

/** Shows the screen on top at once, and modal as soon as it has been drawn. Returns what closes it. */
export function openRingingScreen(dialog: HTMLDialogElement): () => void {
  const doc = dialog.ownerDocument, view = doc.defaultView!
  // Behind another modal, such as the quick settings, all but that one is inert already, and this screen would be too.
  if (!dialog.showPopover || doc.querySelector("dialog:modal")) return openCallScreen(dialog)
  const before = doc.activeElement as HTMLElement | null
  // Gives the focus to the same control as a modal does, or to the call itself when no button can take it, before the page draws again.
  dialog.show()
  dialog.popover = "manual"
  dialog.showPopover()
  let focused = doc.activeElement as HTMLElement

  const outside = (event: Event) => !(event.target instanceof view.Node && dialog.contains(event.target))
  const refuse = (event: Event) => {
    if (!outside(event)) return
    event.preventDefault()
    event.stopImmediatePropagation()
  }
  const keepFocus = (event: Event) => {
    if (!outside(event)) { focused = event.target as HTMLElement; return }
    event.stopImmediatePropagation()
    focused.focus({ preventScroll: true })
    // A button that is gone or switched off by now takes no focus: then the call itself does.
    if (!dialog.contains(doc.activeElement)) dialog.focus({ preventScroll: true })
  }
  for (const type of starts) view.addEventListener(type, refuse, { capture: true, passive: false })
  view.addEventListener("focusin", keepFocus, true)

  let timer = 0, frame = 0, modal = false
  const becomeModal = () => {
    stop()
    modal = true
    const inside = dialog.contains(doc.activeElement) ? doc.activeElement as HTMLElement : null
    // One task, so the page never draws without the screen. Without close(), which gives the focus back to the desktop.
    dialog.hidePopover()
    dialog.removeAttribute("popover")
    dialog.removeAttribute("open")
    dialog.showModal()
    if (inside && doc.activeElement !== inside) inside.focus({ preventScroll: true })
  }
  // In a task of its own: whoever waits for the drawn screen, as the ring tone does, hears of it before the desktop is restyled.
  const drawn = () => { shown?.disconnect(); view.clearTimeout(timer); timer = view.setTimeout(becomeModal, 0) }
  const reports = view.PerformanceObserver?.supportedEntryTypes?.includes("element")
  const shown = reports ? new view.PerformanceObserver(list => {
    if (list.getEntries().some(entry => dialog.contains((entry as PerformanceEntry & { readonly element: Element | null }).element))) drawn()
  }) : null
  shown?.observe({ type: "element" })
  if (!shown) frame = view.requestAnimationFrame(() => { frame = view.requestAnimationFrame(drawn) })
  timer = view.setTimeout(becomeModal, RINGING_MODAL_MS)
  const stop = () => {
    shown?.disconnect()
    view.clearTimeout(timer)
    view.cancelAnimationFrame(frame)
    for (const type of starts) view.removeEventListener(type, refuse, true)
    view.removeEventListener("focusin", keepFocus, true)
  }

  return () => {
    if (!modal) {
      stop()
      dialog.hidePopover()
    }
    dialog.close()
    // The dialog that became modal remembers its own button as the place to return to.
    const now = doc.activeElement
    if (before?.isConnected && before !== doc.body && (!now || now === doc.body || dialog.contains(now))) before.focus({ preventScroll: true })
  }
}
