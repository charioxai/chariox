// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import { browserLetterKey } from "./input.js"

export type KeyStroke = Extract<KernelBrowserInput, { kind: "keystroke" }>
type StrokeDown = Extract<KeyStroke, { phase: "down" }>
/** While keys are down the kernel hears this often that the line stands; after three seconds without it, it lets them go. */
export const STROKE_HOLD_MS = 1000

export const isModifierKey = (key: string) => key === "Shift" || key === "Control" || key === "Alt" || key === "Meta"

/** The whole key, for a view that does not take its way down; Shift, Control, Alt or Meta alone has no such form. */
export function strokeAsWhole(down: StrokeDown): KernelBrowserInput | null {
  const { key, modifiers } = down
  if (isModifierKey(key)) return null
  if (key.length > 1 && !/^[^\p{C}]$/u.test(key) || modifiers & 7) return modifiers ? { kind: "key", key, modifiers } : { kind: "key", key }
  return browserLetterKey(key) ?? { kind: "text", text: key }
}

/**
 * Sends each key's way down, repeats and way up to the video it went down on. A way down that the kernel refused had no
 * effect: `refused` gets it, to go out whole on the next video. Nothing else is ever sent twice; a late or lost way up types
 * nothing, the kernel lets go itself.
 */
export function strokeSender<Target>(options: {
  target(): Target | undefined
  send(target: Target, input: KeyStroke): Promise<unknown>
  refusedUnsent(error: unknown): boolean
  /** The page the target shows, which a refused key was meant for. */
  page(target: Target): string | undefined
  refused(target: Target, input: StrokeDown, page: string | undefined): void
  failed(error: unknown): void
}) {
  type Stroke = { target: Target; down: StrokeDown }
  const strokes = new Map<number, Stroke>()
  let timer: ReturnType<typeof setInterval> | undefined
  const quiet = (target: Target, input: KeyStroke) => { void options.send(target, input).catch(() => {}) }
  const forget = (press: number) => { strokes.delete(press); if (!strokes.size) { clearInterval(timer); timer = undefined } }
  const hold = () => {
    const target = options.target()
    // Another video took over: the kernel let go of what was down on the one before.
    for (const [press, stroke] of [...strokes]) if (stroke.target !== target) forget(press)
    const [last] = [...strokes.keys()].slice(-1)
    if (last !== undefined) quiet(strokes.get(last)!.target, { kind: "keystroke", phase: "hold", press: last })
  }
  return {
    input(value: KeyStroke) {
      const stroke = strokes.get(value.press)
      if (value.phase === "down" && !value.repeat) {
        const target = options.target()
        if (!target) return
        const own: Stroke = { target, down: value }, page = options.page(target)
        strokes.set(value.press, own)
        timer ??= setInterval(hold, STROKE_HOLD_MS)
        void options.send(target, value).catch(error => {
          if (strokes.get(value.press) === own) forget(value.press)
          if (options.refusedUnsent(error)) options.refused(target, value, page); else options.failed(error)
        })
        return
      }
      if (!stroke) return
      if (value.phase === "down" && stroke.target !== options.target()) { forget(value.press); return }
      quiet(stroke.target, value)
      if (value.phase === "up" || value.phase === "cancel") forget(value.press)
    },
    cancel() { for (const [press, stroke] of [...strokes]) { forget(press); quiet(stroke.target, { kind: "keystroke", phase: "cancel", press }) } },
  }
}

/** The keys a person holds down over the video, as their keyboard reports them: one number for each, from down to up. */
export function strokeKeys(send: (input: KeyStroke) => void) {
  const held = new Map<string, StrokeDown>()
  let presses = 0, last: StrokeDown | undefined
  const bits = (event: KeyboardEvent) => (event.altKey ? 1 : 0) | (event.ctrlKey ? 2 : 0) | (event.metaKey ? 4 : 0) | (event.shiftKey ? 8 : 0)
  const letGo = (code: string, modifiers?: number) => {
    const one = held.get(code)
    if (!one) return
    held.delete(code)
    send(modifiers === undefined ? { kind: "keystroke", phase: "cancel", press: one.press } : { kind: "keystroke", phase: "up", press: one.press, modifiers })
  }
  return {
    /** `true` when the page gets this key as it is pressed; of a key without a code nobody could say when it goes up. */
    down(event: KeyboardEvent, key: string): boolean {
      const { code } = event
      if (!code) return false
      if (event.repeat) {
        const one = held.get(code)
        if (one) send({ ...one, modifiers: bits(event), repeat: true })
        return true // one that was let go meanwhile types nothing more
      }
      letGo(code)
      last = { kind: "keystroke", phase: "down", press: ++presses, key, code, key_code: event.keyCode & 255, modifiers: bits(event) }
      held.set(code, last)
      send(last)
      return true
    },
    /** A repeat that the system typed (macOS types none while it offers a key's other letters). */
    again(text: string): boolean {
      if (!last || last.key !== text || held.get(last.code) !== last) return false
      send({ ...last, repeat: true })
      return true
    },
    up(event: KeyboardEvent) {
      letGo(event.code, bits(event))
      // macOS reports no way up of a letter while Command is down: with Command they all go up.
      if (event.key === "Meta") for (const [code, one] of [...held]) if (!isModifierKey(one.key)) letGo(code, bits(event))
    },
    /** The view loses the keyboard. */
    cancel() { for (const code of [...held.keys()]) letGo(code); last = undefined },
  }
}
