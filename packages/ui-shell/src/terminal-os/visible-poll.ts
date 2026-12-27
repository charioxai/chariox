// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { retryDelayAfter, withRetryJitter } from "@chariox/terminal-domain"
import { onPageScreenBlanked, pageScreenIsBlanked } from "./page-screen-blank.js"

/** Whether the person can see the page, and when that changes. */
export interface PageVisibility {
  visible(): boolean
  onChange(listener: () => void): () => void
}

export const documentVisibility = (doc: Document = document): PageVisibility => ({
  visible: () => doc.visibilityState !== "hidden" && !pageScreenIsBlanked(),
  onChange: listener => {
    doc.addEventListener("visibilitychange", listener)
    const unsubscribe = onPageScreenBlanked(listener)
    return () => {
      doc.removeEventListener("visibilitychange", listener)
      unsubscribe()
    }
  },
})

export interface VisiblePollOptions {
  /** The pause after a read that worked; also the shortest pause between two reads. */
  readonly intervalMs: number
  /** Shortest pause before retrying a failed read when `intervalMs` is long (defaults to `intervalMs`). */
  readonly retryFloorMs?: number
  /** False waits one interval before the first read, for a poll that starts right after a read that just failed. */
  readonly immediate?: boolean
  readonly visibility?: PageVisibility
  readonly now?: () => number
  readonly random?: () => number
}

/** What a read resolves to when there is nothing left to wait for: the polling ends. */
export const pollDone = Symbol("pollDone")

/**
 * Reads again and again while the page is shown, and never while it is hidden: a hidden tab asks nothing, and the first
 * read after it is shown again goes out at once unless one just did. A read that fails is repeated after a growing pause
 * with jitter, so a kernel that does not answer is not asked every few seconds. Returns what ends the polling.
 */
export function pollWhileVisible(read: () => Promise<unknown>, options: VisiblePollOptions): () => void {
  const visibility = options.visibility ?? documentVisibility()
  const now = options.now ?? Date.now
  let timer: ReturnType<typeof setTimeout> | null = null
  let reading = false, stopped = false, failures = 0, startedAt = -Infinity
  const schedule = (delayMs: number) => {
    if (timer) clearTimeout(timer)
    timer = null
    if (stopped || reading || !visibility.visible()) return
    timer = setTimeout(() => { timer = null; void run() }, delayMs)
  }
  const run = async () => {
    if (stopped || reading || !visibility.visible()) return
    reading = true
    startedAt = now()
    let finished = false
    try { finished = (await read()) === pollDone; failures = 0 } catch { failures++ }
    reading = false
    if (finished) { end(); return }
    const retryFloorMs = options.retryFloorMs ?? options.intervalMs
    const wait = failures === 0 ? options.intervalMs : withRetryJitter(Math.max(retryFloorMs, retryDelayAfter(failures)), options.random)
    schedule(wait)
  }
  const end = () => { stopped = true; off(); if (timer) clearTimeout(timer); timer = null }
  const changed = () => {
    if (!visibility.visible()) { if (timer) clearTimeout(timer); timer = null; return }
    const pause = failures === 0 ? options.intervalMs : Math.max(options.retryFloorMs ?? options.intervalMs, retryDelayAfter(failures))
    schedule(Math.max(0, startedAt + pause - now()))
  }
  const off = visibility.onChange(changed)
  if (options.immediate === false) schedule(options.intervalMs)
  else void run()
  return end
}
