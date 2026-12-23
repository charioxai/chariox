// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

// A page this slow gets the bars and the window back to their own rules.
const ARRIVE_LIMIT_MS = 1500

/** The put-away window of a card in the window list. One with an app inside is shown by the app itself. */
function putAwayWindow(from: Element | null, windowId: string | null): HTMLElement | undefined {
  const frames = from?.closest(".shell")?.querySelectorAll<HTMLElement>(":scope > .desktop[data-desk-active='true'] > .window-layer > .window-frame[hidden]:not([data-has-app-view])") ?? []
  return [...frames].find(frame => frame.dataset.windowId === windowId)
}

/** Draws the window of the middle card unseen while the list is at rest, so choosing it has nothing left to draw. */
export function readyWindow(from: Element | null, windowId: string | null): (() => void) | undefined {
  const frame = putAwayWindow(from, windowId)
  if (!frame) return
  frame.dataset.phonePrewarm = "true"
  return () => { delete frame.dataset.phonePrewarm }
}

/** Lets the chosen window and the input bar come in with the tap, under the leaving list. The page then only has to say that the window
 * is open: the movement has the same name in both rules, so it goes on where it is. The answer puts the window away again. */
export function arriveWindow(from: Element | null, windowId: string): (() => void) | undefined {
  const frame = putAwayWindow(from, windowId), shell = frame?.closest<HTMLElement>(".shell")
  if (!frame || !shell) return
  const prompt = shell.querySelector<HTMLElement>(":scope > .prompt-bar:not([data-phone-typing='true'])")
  frame.dataset.phoneArriving = "true"
  if (prompt) prompt.style.transform = "var(--prompt-window-place)"
  const observer = new shell.ownerDocument.defaultView!.MutationObserver(() => { if (!frame.hidden) arrived() })
  const timer = setTimeout(() => arrived(), ARRIVE_LIMIT_MS)
  const arrived = () => {
    observer.disconnect()
    clearTimeout(timer)
    delete frame.dataset.phoneArriving
    prompt?.style.removeProperty("transform")
  }
  observer.observe(frame, { attributes: true, attributeFilter: ["hidden"] })
  return arrived
}
