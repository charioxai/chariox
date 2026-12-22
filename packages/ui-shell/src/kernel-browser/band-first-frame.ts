// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Watched } from "./watched.js"

/** The band that has not painted once cannot be left grey: a first frame that does not come in time ends the attempt (a retry, then the window's own strip and address bar).
 * Only time the band is watched counts: its display deliberately stops while the document is hidden. */
export const BAND_FIRST_FRAME_MS = 8000

export function firstFrameDeadline(watched: Pick<Watched, "value" | "subscribe">, ms: number = BAND_FIRST_FRAME_MS, now: () => number = () => performance.now()) {
  let remaining = Math.max(0, ms), since: number | null = null, timer: ReturnType<typeof setTimeout> | undefined, ended = false
  let stop: (() => void) | undefined
  let expire!: (error: Error) => void
  const late = new Promise<never>((_, reject) => { expire = reject })
  late.catch(() => {})
  const finish = () => {
    if (ended) return
    ended = true
    clearTimeout(timer)
    timer = undefined
    since = null
    const unsub = stop
    stop = undefined
    unsub?.()
  }
  const run = () => {
    if (ended || since !== null) return
    since = now()
    timer = setTimeout(() => { finish(); expire(new Error("band_first_frame_timeout")) }, Math.max(0, remaining))
  }
  const pause = () => {
    if (ended || since === null) return
    clearTimeout(timer)
    timer = undefined
    remaining = Math.max(0, remaining - Math.max(0, now() - since))
    since = null
  }
  stop = watched.subscribe(value => { if (!value) pause(); else if (since === null) run() })
  if (ended) {
    const unsub = stop
    stop = undefined
    unsub?.()
  } else if (watched.value) {
    run()
  }
  return {
    /** The frame, or `band_first_frame_timeout` once the watched time is spent. */
    within<T>(frame: Promise<T>): Promise<T> { return Promise.race([frame, late]) },
    close: finish,
  }
}
