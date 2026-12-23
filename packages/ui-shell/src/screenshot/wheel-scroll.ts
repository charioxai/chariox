// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** DOM wheel units to the kernel's i32 pixel contract. Retain subpixel motion
 * across touchpad events; each mounted tab/generation owns its accumulator. */
export class WheelScrollAccumulator {
  private x = 0
  private y = 0
  take(dx: number, dy: number, mode: number, viewport: {width: number; height: number}): {delta_x: number; delta_y: number} | null {
    if (![dx, dy, viewport.width, viewport.height].every(Number.isFinite) || viewport.width <= 0 || viewport.height <= 0 || ![0,1,2].includes(mode)) return null
    const bound = (value: number) => Math.max(-2147483648, Math.min(2147483647, value))
    // Line scrolling uses a conventional 16 CSS px line; page mode is a viewport.
    this.x = bound(this.x + dx * (mode === 1 ? 16 : mode === 2 ? viewport.width : 1))
    this.y = bound(this.y + dy * (mode === 1 ? 16 : mode === 2 ? viewport.height : 1))
    const delta_x = Math.trunc(this.x) || 0, delta_y = Math.trunc(this.y) || 0
    this.x -= delta_x; this.y -= delta_y
    return delta_x || delta_y ? {delta_x,delta_y} : null
  }
}
