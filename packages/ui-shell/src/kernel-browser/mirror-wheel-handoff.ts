// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/**
 * Cancelable bubbling event dispatched on the mirror container before Mirror2 consumes an ordinary
 * (non-pageWheel, non-chariox-wheel, non-opaque-tile) trusted wheel event, so a Room's side-by-side
 * Mirror2 Browser pane can hand clearly horizontal swipes to the Room strip when the page can no
 * longer scroll sideways (Row 3289, Draft 2).
 */
export const mirrorWheelHandoffEvent = "chariox-mirror-wheel-handoff"

export interface MirrorWheelHandoffDetail {
  readonly event: WheelEvent
  readonly doc: Document
  readonly composedTarget: Node | null
}
