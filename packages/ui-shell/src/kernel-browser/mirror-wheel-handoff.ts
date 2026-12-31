// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/**
 * Cancelable bubbling event dispatched on the mirror container before Mirror2 consumes an ordinary
 * (non-pageWheel, non-chariox-wheel, non-opaque-tile) trusted wheel event, so an enclosing multi-pane
 * Room Browser card can claim clearly horizontal Room swipes when nothing in the card overflows
 * horizontally (Row 3289).
 */
export const mirrorWheelHandoffEvent = "chariox-mirror-wheel-handoff"

export interface MirrorWheelHandoffDetail {
  readonly event: WheelEvent
  readonly doc: Document
}
