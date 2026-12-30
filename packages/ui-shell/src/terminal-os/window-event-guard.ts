// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy per-window UI event error logger (loaded after first paint): logs outside-render event errors without touching any window.
import { reportUiError } from "./ui-error.js"

const trackedEvents = "click dblclick mousedown mouseup pointerdown pointerup touchstart touchend keydown keyup input change submit focusin focusout contextmenu wheel".split(" ")
const capturePassive = { capture: true, passive: true } as const
const bubblePassive = { capture: false, passive: true } as const

type Tracker = {
  count: number
  active: string | null
  event: Event | null
  timer: ReturnType<typeof setTimeout> | null
  readonly onCapture: (event: Event) => void
  readonly onBubble: () => void
  readonly onError: (event: ErrorEvent) => void
}

const trackers = new WeakMap<Window, Tracker>()

function windowNameFromTarget(target: EventTarget | null): string | null {
  let node = target as { readonly getAttribute?: (name: string) => string | null; readonly parentElement?: unknown } | null
  while (node && typeof node === "object") {
    const name = node.getAttribute?.("data-window-name")
    if (name) return name
    node = (node.parentElement as typeof node) ?? null
  }
  return null
}

/** Contains and logs uncaught UI event errors fired inside a `[data-window-name]` window without remounting or blanking it. */
export function acquireWindowEventGuard(win: Window | null | undefined): () => void {
  if (!win) return () => {}
  let tracker = trackers.get(win)
  if (!tracker) {
    const clear = () => {
      created.active = null
      created.event = null
      if (created.timer !== null) {
        clearTimeout(created.timer)
        created.timer = null
      }
    }
    const created: Tracker = {
      count: 0,
      active: null,
      event: null,
      timer: null,
      onCapture: event => {
        created.active = windowNameFromTarget(event.target)
        created.event = created.active ? event : null
        // event.eventPhase is 1..3 strictly during active dispatch (even across native microtask checkpoints) and resets to 0 on exit; timer only releases the GC reference after stopPropagation().
        if (created.timer !== null) clearTimeout(created.timer)
        created.timer = created.active ? setTimeout(clear, 0) : null
      },
      onBubble: clear,
      onError: event => {
        const name = created.active
        if (!name || !created.event || created.event.eventPhase === 0) {
          clear()
          return
        }
        event.preventDefault()
        clear()
        logWindowError(name, event.error ?? new Error("Window event error"))
      },
    }
    for (const type of trackedEvents) {
      win.addEventListener(type, created.onCapture, capturePassive)
      win.addEventListener(type, created.onBubble, bubblePassive)
    }
    win.addEventListener("error", created.onError)
    trackers.set(win, created)
    tracker = created
  }
  tracker.count += 1
  const current = tracker
  return () => {
    if (--current.count <= 0) {
      current.active = null
      current.event = null
      if (current.timer !== null) {
        clearTimeout(current.timer)
        current.timer = null
      }
      for (const type of trackedEvents) {
        win.removeEventListener(type, current.onCapture, true)
        win.removeEventListener(type, current.onBubble, false)
      }
      win.removeEventListener("error", current.onError)
      trackers.delete(win)
    }
  }
}

/** Log only the window kind name, error type, and top stack frame — never message text or window content. */
export function logWindowError(windowName: string, error: unknown): void {
  const name = error instanceof Error && error.name ? error.name : "Error"
  const frame = error instanceof Error ? error.stack?.split("\n").find(line => /^\s*at /.test(line))?.trim() : undefined
  const detail = frame ? `${name} (${frame.replace(/[?#][^\s):]*/g, "").slice(0, 140)})` : name
  reportUiError(`window.${windowName}`, detail)
}
