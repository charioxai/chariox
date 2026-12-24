// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"

export type PressInput = Extract<KernelBrowserInput, { kind: "press" }>
/** Local protocol 1093: the live video takes a person's button and keys down and up as the finger does. */
export const heldInputMinimumProtocolVersion = 1093
/** While the finger rests the kernel hears this often that the line stands; after three seconds without it, it lets go. */
export const PRESS_HOLD_MS = 1000
const DRAG_PX = 5

/** The whole press as an ordinary click or drag, for one the kernel did not take. */
export function pressAsWhole(down: PressInput, up: PressInput, dragged: boolean): KernelBrowserInput {
  return dragged || Math.hypot(up.x - down.x, up.y - down.y) >= DRAG_PX
    ? { kind: "drag", x: down.x, y: down.y, to_x: up.x, to_y: up.y } : { kind: "click", x: down.x, y: down.y }
}

/**
 * Sends one press after another to the video it began on. A `down` the kernel refused had no effect, so the press goes out
 * whole once the finger is up. Nothing else is ever sent twice: a late or lost `up` presses nothing, the kernel lets go itself.
 */
export function pressSender<Target>(options: {
  target(): Target | undefined
  send(target: Target, input: PressInput): Promise<unknown>
  refusedUnsent(error: unknown): boolean
  whole(input: KernelBrowserInput): void
  failed(error: unknown): void
}) {
  type Press = { target: Target; down: PressInput; up?: PressInput; dragged: boolean; refused: boolean; timer?: ReturnType<typeof setInterval> | undefined }
  let current: Press | undefined
  const quiet = (press: Press, input: PressInput) => { void options.send(press.target, input).catch(() => {}) }
  const stop = (press: Press) => { clearInterval(press.timer); press.timer = undefined; if (current === press) current = undefined }
  const cancel = () => {
    const press = current
    if (!press) return
    stop(press)
    if (!press.refused) quiet(press, { ...press.down, phase: "cancel" })
    press.refused = false // given up: it never goes out as a whole press
    delete press.up
    press.down = { ...press.down, phase: "cancel" }
  }
  return {
    input(value: PressInput) {
      if (value.phase === "down") {
        cancel()
        const target = options.target()
        if (!target) return
        const press: Press = { target, down: value, dragged: false, refused: false }
        current = press
        press.timer = setInterval(() => { if (!press.refused) quiet(press, { ...value, phase: "hold" }) }, PRESS_HOLD_MS)
        void options.send(target, value).catch(error => {
          if (press.down.phase === "cancel") return
          if (!options.refusedUnsent(error)) { stop(press); options.failed(error); return }
          press.refused = true
          if (press.up) options.whole(pressAsWhole(press.down, press.up, press.dragged))
        })
        return
      }
      const press = current
      if (!press || press.down.press !== value.press) return
      if (value.phase === "cancel") { cancel(); return }
      if (value.phase === "move") {
        if (Math.hypot(value.x - press.down.x, value.y - press.down.y) >= DRAG_PX) press.dragged = true
        if (!press.refused) quiet(press, value)
        return
      }
      if (value.phase !== "up") return
      stop(press)
      press.up = value
      if (press.refused) options.whole(pressAsWhole(press.down, value, press.dragged))
      else quiet(press, value)
    },
    cancel,
  }
}
