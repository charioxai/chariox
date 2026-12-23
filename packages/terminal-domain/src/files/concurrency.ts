// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Small helpers the file model shares: requests in flight at once, abort, and polling that rests while the page is hidden.

const abortReason = (signal: AbortSignal): unknown => signal.reason ?? Object.assign(Error("The operation was canceled."), { name: "AbortError" })

export function throwIfAborted(signal: AbortSignal | undefined): void {
  if (signal?.aborted) throw abortReason(signal)
}

/** Runs `task(0..count-1)` with at most `limit` in flight, tasks starting in order. Results come back in order; the first failure or abort stops starting new tasks and rejects at once. */
export function runInOrder<T>(count: number, limit: number, task: (index: number) => Promise<T>, signal?: AbortSignal): Promise<T[]> {
  return new Promise<T[]>((resolve, reject) => {
    const results = new Array<T>(count)
    let next = 0
    let finished = 0
    let settled = false
    const fail = (reason: unknown) => { if (settled) return; settled = true; signal?.removeEventListener("abort", onAbort); reject(reason) }
    const onAbort = () => fail(abortReason(signal!))
    const start = () => {
      while (!settled && next < count && next - finished < limit) {
        const index = next++
        task(index).then(value => { results[index] = value; finished++; if (finished === count) { settled = true; signal?.removeEventListener("abort", onAbort); resolve(results) } else start() }, fail)
      }
    }
    if (signal?.aborted) return fail(abortReason(signal))
    signal?.addEventListener("abort", onAbort, { once: true })
    if (count === 0) { settled = true; signal?.removeEventListener("abort", onAbort); resolve(results); return }
    start()
  })
}

/** Whether the page is in front. Anything that is not a page (no `document`) counts as visible. */
export function pageVisible(): boolean {
  const page = (globalThis as { document?: { visibilityState?: string } }).document
  return page?.visibilityState !== "hidden"
}

/** Calls `tick` now (or after one interval) and then every `intervalMs`, never two at once and not while the page is hidden. A failed tick is tried again at the next one. Returns the stop. */
export function poll(tick: () => Promise<void>, intervalMs: number, visible: () => boolean, immediate = true): () => void {
  let stopped = false
  let timer: ReturnType<typeof setTimeout> | undefined
  const run = async () => {
    if (stopped) return
    if (visible()) { try { await tick() } catch { /* a dropped link or a busy kernel must not end the watch; the next tick asks again */ } }
    if (!stopped) timer = setTimeout(run, intervalMs)
  }
  if (immediate) void run()
  else timer = setTimeout(run, intervalMs)
  return () => { stopped = true; clearTimeout(timer) }
}
