// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The hover path into an open submenu: a pointer crossing other rows on its way there keeps the submenu.

type Point = { readonly x: number; readonly y: number; readonly at: number }
type Box = { readonly left: number; readonly right: number; readonly top: number; readonly bottom: number }

/** How far back the movement that counts as the pointer's heading reaches. */
const headingMs = 120
/** Rows near the submenu's edges still count as on the way. */
const slack = 8

/** Whether the pointer, moving from `from` to `to`, is heading into the submenu at `box`. */
export function headingInto(from: Point, to: Point, box: Box): boolean {
  const edge = box.left >= from.x ? box.left : box.right <= from.x ? box.right : null
  if (edge === null) return false
  const run = to.x - from.x, toward = edge - from.x
  if (run === 0 || Math.sign(run) !== Math.sign(toward)) return false
  const y = from.y + (to.y - from.y) * toward / run
  return y >= box.top - slack && y <= box.bottom + slack
}

/** Follows the pointer while a submenu is open and says whether its last movement aims into the submenu. */
export function pointerAim(doc: Document): { readonly aiming: (submenu: Element | null) => boolean; readonly stop: () => void } {
  const trail: Point[] = []
  const move = (event: MouseEvent) => {
    const now = Date.now()
    trail.push({ x: event.clientX, y: event.clientY, at: now })
    while (trail.length > 2 && now - trail[1]!.at > headingMs) trail.shift()
  }
  doc.addEventListener("pointermove", move, { capture: true, passive: true })
  return {
    aiming: submenu => {
      const to = trail.at(-1), from = trail[0]
      if (!submenu || !to || !from || to === from || Date.now() - to.at > headingMs) return false
      return headingInto(from, to, submenu.getBoundingClientRect())
    },
    stop: () => doc.removeEventListener("pointermove", move, true),
  }
}
