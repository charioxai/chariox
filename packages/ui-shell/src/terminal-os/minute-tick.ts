// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react"
import { useScreenBlanked } from "./screen-lock-context.js"

const still = () => () => {}

// Ticks on wall-clock multiples of the interval, so a clock face turns over with the minute rather than up to a minute late.
function createVisibleTicker(intervalMs: number) {
  const listeners = new Set<() => void>()
  let now = Date.now()
  let timer: ReturnType<typeof setTimeout> | undefined
  let listeningVisibility = false

  function notify() {
    now = Date.now()
    for (const each of listeners) each()
  }

  function startTimer() {
    if (timer || !listeners.size || (typeof document !== "undefined" && document.hidden)) return
    timer = setTimeout(() => {
      timer = undefined
      notify()
      startTimer()
    }, intervalMs - (Date.now() % intervalMs))
  }

  function stopTimer() {
    if (!timer) return
    clearTimeout(timer)
    timer = undefined
  }

  function onVisibilityChange() {
    if (typeof document !== "undefined" && document.hidden) {
      stopTimer()
    } else if (listeners.size) {
      notify()
      startTimer()
    }
  }

  function subscribe(listener: () => void): () => void {
    const first = listeners.size === 0
    listeners.add(listener)
    if (first) {
      const previous = now
      now = Date.now()
      if (typeof document !== "undefined" && !listeningVisibility) {
        document.addEventListener("visibilitychange", onVisibilityChange)
        listeningVisibility = true
      }
      startTimer()
      if (now !== previous) listener()
    }
    return () => {
      listeners.delete(listener)
      if (!listeners.size) {
        stopTimer()
        if (listeningVisibility && typeof document !== "undefined") {
          document.removeEventListener("visibilitychange", onVisibilityChange)
          listeningVisibility = false
        }
      }
    }
  }

  const current = () => now
  return (ticking: boolean): number => {
    const screenBlanked = useScreenBlanked()
    return useSyncExternalStore(ticking && !screenBlanked ? subscribe : still, current, Date.now)
  }
}

// One 60-second clock shared across Clock, notification rows, interaction cards, and inbox expiry; pauses while hidden or blanked.
export const useMinuteNow = createVisibleTicker(60_000)

// One 30-second clock shared across waiting-agent, provider-usage, and account age labels; pauses while hidden or blanked.
export const useHalfMinuteNow = createVisibleTicker(30_000)

// One 15-second clock shared across sudo-window and vault-lease countdowns; pauses while hidden or blanked.
export const useQuarterMinuteNow = createVisibleTicker(15_000)
