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
  /** The page the person sees. A press never goes out whole on another page than it began on: `elsewhere` says so instead. */
  page(): string | undefined
  /** `refusedBy`: that video refused the press just now, after its release; it keeps its place among what else was refused. */
  whole(input: KernelBrowserInput, refusedBy?: Target): void
  elsewhere(): void
  failed(error: unknown): void
}) {
  type Press = { target: Target | undefined; down: PressInput; up?: PressInput; page: string | undefined; dragged: boolean; refused: boolean; timer?: ReturnType<typeof setInterval> | undefined }
  let current: Press | undefined
  const quiet = (press: Press, input: PressInput) => { if (press.target !== undefined) void options.send(press.target, input).catch(() => {}) }
  const whole = (press: Press, up: PressInput, refusedBy?: Target) => { if (options.page() === press.page) options.whole(pressAsWhole(press.down, up, press.dragged), refusedBy); else options.elsewhere() }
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
    /** `free`: nothing that was done before waits for a video. */
    input(value: PressInput, free = true) {
      if (value.phase === "down") {
        cancel()
        const target = free ? options.target() : undefined
        const press: Press = { target, down: value, page: options.page(), dragged: false, refused: !target }
        current = press
        if (!target) return
        press.timer = setInterval(() => { if (!press.refused) quiet(press, { ...value, phase: "hold" }) }, PRESS_HOLD_MS)
        void options.send(target, value).catch(error => {
          if (press.down.phase === "cancel") return
          if (!options.refusedUnsent(error)) { stop(press); options.failed(error); return }
          press.refused = true
          if (press.up) whole(press, press.up, target)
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
      if (press.refused) whole(press, value)
      // On a video without a button of its own the release is the whole click: when it fails, the person hears of it like of
      // every click. A page or video that went away under the press answers as stale, and that is no fault.
      else if (press.target !== undefined) void options.send(press.target, value).catch(error => { if (!options.refusedUnsent(error)) options.failed(error) })
    },
    cancel,
  }
}
