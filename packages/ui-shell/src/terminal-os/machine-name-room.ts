// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/** Gives the System bar's machine chip the room the window tabs leave over, on top of the width its style allows, so that the
 * machine's name never costs a window title anything: with nothing left over the bar lays out as it does without this.
 * Self-contained, so a test can run it in a browser as it is. */
export function observeMachineNameRoom(bar: HTMLElement): () => void {
  const view = bar.ownerDocument.defaultView
  if (!view?.ResizeObserver) return () => {}
  const room = "--machine-name-room"
  let frame = 0
  const fit = () => {
    frame = 0
    const area = bar.querySelector<HTMLElement>(":scope > .system-window-area")
    const strip = area?.querySelector<HTMLElement>(":scope > .system-window-strip")
    const chip = bar.querySelector<HTMLElement>(":scope > .machine-chip")
    if (!area || !strip || !chip) return
    // Measured without the extra: what the tabs do not use then is what the name may take.
    chip.style.removeProperty(room)
    if (area.classList.contains("collapsed")) return
    const box = area.getBoundingClientRect()
    const spare = Math.floor(box.right - Math.max(box.left, ...[...strip.children].map(tab => tab.getBoundingClientRect().right)))
    if (spare > 0) chip.style.setProperty(room, `${spare}px`)
  }
  const schedule = () => { frame ||= view.requestAnimationFrame(fit) }
  const sizes = new view.ResizeObserver(schedule)
  const watchSizes = () => {
    sizes.disconnect()
    for (const element of [bar, ...bar.querySelectorAll(":scope > *, .system-window-strip > *")]) sizes.observe(element)
  }
  // Windows, titles, pills and the machine's name come and go; the observed set follows them.
  const content = new view.MutationObserver(() => { watchSizes(); schedule() })
  content.observe(bar, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ["class"] })
  watchSizes()
  return () => {
    sizes.disconnect()
    content.disconnect()
    if (frame) view.cancelAnimationFrame(frame)
  }
}
