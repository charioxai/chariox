// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react"

// One 60-second clock shared across notification rows and minute-granularity age labels.
const listeners = new Set<() => void>()
let now = Date.now()
let timer: ReturnType<typeof setInterval> | undefined

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  if (!timer) {
    now = Date.now()
    timer = setInterval(() => {
      now = Date.now()
      for (const each of listeners) each()
    }, 60_000)
  }
  return () => {
    listeners.delete(listener)
    if (!listeners.size && timer) {
      clearInterval(timer)
      timer = undefined
    }
  }
}

const still = () => () => {}
const current = () => now

/** Current time ticking once per minute while at least one subscriber is active. */
export function useMinuteNow(ticking: boolean): number {
  return useSyncExternalStore(ticking ? subscribe : still, current, Date.now)
}
