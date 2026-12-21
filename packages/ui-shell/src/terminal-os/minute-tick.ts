// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react"

const still = () => () => {}

function createVisibleTicker(intervalMs: number) {
  const listeners = new Set<() => void>()
  let now = Date.now()
  let timer: ReturnType<typeof setInterval> | undefined
  let listeningVisibility = false

  function notify() {
    now = Date.now()
    for (const each of listeners) each()
  }

  function startTimer() {
    if (timer || !listeners.size || (typeof document !== "undefined" && document.hidden)) return
    timer = setInterval(notify, intervalMs)
  }

  function stopTimer() {
    if (!timer) return
    clearInterval(timer)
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
      now = Date.now()
      if (typeof document !== "undefined" && !listeningVisibility) {
        document.addEventListener("visibilitychange", onVisibilityChange)
        listeningVisibility = true
      }
      startTimer()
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
  return (ticking: boolean): number => useSyncExternalStore(ticking ? subscribe : still, current, Date.now)
}

// One 60-second clock shared across notification rows, interaction cards, and inbox expiry; pauses while hidden.
export const useMinuteNow = createVisibleTicker(60_000)

// One 30-second clock shared across waiting-agent and provider-usage age labels; pauses while hidden.
export const useHalfMinuteNow = createVisibleTicker(30_000)
