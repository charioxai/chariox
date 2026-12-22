// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useSyncExternalStore } from "react"
import { useScreenBlanked } from "./screen-lock-context.js"

// One tick for the whole pane: every running line reads the same clock, which runs only while a line shows a live time and the document is visible.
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
  timer = setInterval(notify, 1000)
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
const still = () => () => {}
const current = () => now
const serverNow = () => Date.now()

/** The pane's time now, ticking each second while `ticking` and the screen is awake. */
export function usePaneNow(ticking: boolean): number {
  const screenBlanked = useScreenBlanked()
  return useSyncExternalStore(ticking && !screenBlanked ? subscribe : still, current, serverNow)
}

/** "2s", "14s", "1m 5s", "1h 2m". */
export function formatElapsed(milliseconds: number): string {
  const total = Math.max(0, Math.floor(milliseconds / 1000)), hours = Math.floor(total / 3600), minutes = Math.floor(total % 3600 / 60)
  return hours ? `${hours}h ${minutes}m` : minutes ? `${minutes}m ${total % 60}s` : `${total % 60}s`
}

/** When a call ran: from its own record when it carries one, else from when this pane saw it running and saw it stop. */
export type RunTime = { readonly since: number | undefined; readonly until: number | undefined }
const seen = new WeakMap<object, Map<string, { since: number; until?: number }>>()

/** The run time of call `id` in the Room `owner` shows, noting now when the pane first sees it running and when it stops. */
export function observeRunTime(owner: object, id: string, running: boolean, known: { readonly startedAt?: number | undefined; readonly finishedAt?: number | undefined } = {}): RunTime {
  const calls = seen.get(owner) ?? seen.set(owner, new Map()).get(owner)!
  let call = calls.get(id)
  if (running && !call) calls.set(id, call = { since: Date.now() })
  if (!running && call && call.until === undefined) call.until = Date.now()
  return { since: known.startedAt ?? call?.since, until: known.finishedAt ?? (running ? undefined : call?.until) }
}
