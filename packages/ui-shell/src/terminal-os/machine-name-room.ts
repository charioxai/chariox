// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/** Gives the System bar's machine chip the room the window tabs leave over, on top of the width its style allows, so that the
 * machine's name never costs a window title anything: with nothing left over the bar lays out as it does without this.
 * The style sheet alone cannot say it: a full bar shrinks the chip below that width together with the titles, and a minimum
 * width that made the chip give way first would stop that. So the room is measured, always before the next paint: here at
 * once, on a change right after it, and on a resize between layout and paint.
 * Self-contained, so a test can run it in a browser as it is. */
export function observeMachineNameRoom(bar: HTMLElement): () => void {
  const view = bar.ownerDocument.defaultView
  if (!view?.ResizeObserver) return () => {}
  const room = "--machine-name-room"
  const fit = () => {
    const area = bar.querySelector<HTMLElement>(":scope > .system-window-area")
    const strip = area?.querySelector<HTMLElement>(":scope > .system-window-strip")
    const chip = bar.querySelector<HTMLElement>(":scope > .machine-chip")
    if (area && strip && chip) {
      // Measured without the extra: what the tabs do not use then is what the name may take.
      chip.style.removeProperty(room)
      if (!area.classList.contains("collapsed")) {
        const box = area.getBoundingClientRect()
        const spare = Math.floor(box.right - Math.max(box.left, ...[...strip.children].map(tab => tab.getBoundingClientRect().right)))
        if (spare > 0) chip.style.setProperty(room, `${spare}px`)
      }
    }
    // What was just written here is no change to answer.
    content.takeRecords()
  }
  const content = new view.MutationObserver(fit)
  content.observe(bar, { childList: true, subtree: true, characterData: true, attributes: true })
  // The appearance settings restyle the bar from above it.
  for (let above = bar.parentElement; above; above = above.parentElement) content.observe(above, { attributes: true })
  // Only the bar's own size is observed: what is written here does not change it, so the observer cannot loop.
  const size = new view.ResizeObserver(fit)
  size.observe(bar)
  const fonts = bar.ownerDocument.fonts
  fonts?.addEventListener("loadingdone", fit)
  fit()
  return () => {
    content.disconnect()
    size.disconnect()
    fonts?.removeEventListener("loadingdone", fit)
  }
}
