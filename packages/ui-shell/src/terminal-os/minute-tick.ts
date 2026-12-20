// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react"

// One 60-second clock shared across notification rows and minute-granularity age labels; pauses while hidden.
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
  timer = setInterval(notify, 60_000)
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

const still = () => () => {}
const current = () => now

/** Current time ticking once per minute while at least one subscriber is active. */
export function useMinuteNow(ticking: boolean): number {
  return useSyncExternalStore(ticking ? subscribe : still, current, Date.now)
}
