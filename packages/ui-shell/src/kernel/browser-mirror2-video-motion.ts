// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** A region sends a frame only when its picture changes. A paused video sends a few when it is shown or repaired; a playing
 * one passes this many within the window. */
const FRAMES = 10
const WINDOW_MS = 10_000
/** A smaller video is not one a person watches. */
const MIN_SIDE = 64

/** Whether a shown `<video>` region moves now (row 1524). `changed` hears true and false in turn, false at the latest on
 * `close`; when the frames stop for any reason, it is false after the window. */
export class Mirror2VideoMotion {
  private frames = new Map<object, number[]>()
  private check?: ReturnType<typeof setInterval>
  constructor(private changed: (moving: boolean) => void) {}
  frame(region: object, size: { width: number; height: number }): void {
    if (size.width < MIN_SIDE || size.height < MIN_SIDE) return
    const now = performance.now(), times = this.frames.get(region) ?? []
    times.push(now)
    if (times.length > FRAMES) times.shift()
    this.frames.set(region, times)
    if (this.check !== undefined || !this.moves(now)) return
    this.check = setInterval(() => { if (!this.moves(performance.now())) this.stop() }, 1000)
    this.changed(true)
  }
  drop(region: object): void { this.frames.delete(region) }
  close(): void { this.frames.clear(); this.stop() }
  private moves(now: number): boolean {
    for (const times of this.frames.values()) if (times.length === FRAMES && now - times[0]! <= WINDOW_MS) return true
    return false
  }
  private stop(): void {
    if (this.check === undefined) return
    clearInterval(this.check)
    this.check = undefined
    this.changed(false)
  }
}
