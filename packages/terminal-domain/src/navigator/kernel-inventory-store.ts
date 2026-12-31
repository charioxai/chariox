// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the Navigator knows about how current one kernel's Room list is, and the only place that decides when it is read.
// A list that was just confirmed, by a read or by an event that changed it, is not read again because a link came back, a tab
// was shown or an event could not be applied: those ask for a revalidation, which waits for a reason, for the shortest gap
// between two reads and for a visible page, and coalesces into one read.
import type { PublicSnapshotReading } from "../inventory/public-snapshot.js"
import { withheldByDeviceLock } from "../platform/kernel-link.js"
import type { LinkVisibility } from "../platform/shared-kernel-links.js"
import { longestReadWaitMs } from "./read-backoff.js"

/**
 * cold: nothing known, or only rows from an earlier link; cached: shown from the cache, not confirmed lately; fresh: confirmed
 * lately and no event since said otherwise; stale: shown, and something says it may have changed; error: the last read failed.
 */
export type InventoryPhase = "cold" | "cached" | "fresh" | "stale" | "error"

export interface InventoryState {
  readonly phase: InventoryPhase
  /** When the kernel last vouched for the list: a read that answered, or an event that changed it. Null until then. */
  readonly confirmedAt: number | null
  readonly lastReadStartedAt: number | null
}

/** Why a list is asked for again; `changed` says the list is out of date, the others only ask whether it is. */
export type RevalidateReason = "link-ready" | "visible" | "changed"

/** A confirmed list stays current this long without news. */
export const inventoryFreshMs = 60_000

/** The shortest time between the starts of two reads that nobody asked for in person. */
export const inventoryReadGapMs = 5_000

export interface InventoryStoreDeps {
  readonly now: () => number
  readonly schedule: (run: () => void, delayMs: number) => () => void
  readonly jitter: (delayMs: number) => number
  /** Pauses between reads that failed; the last repeats up to the longest wait. */
  readonly retryDelaysMs: readonly number[]
  readonly visibility: LinkVisibility | undefined
  /** Whether the link can carry a read now. */
  readonly linkReady: () => boolean
  /** Whether this store still belongs to the live connection. */
  readonly live: () => boolean
  readonly read: () => Promise<PublicSnapshotReading>
  /** A read answered with a complete list. */
  readonly apply: (snapshot: Extract<PublicSnapshotReading, { kind: "snapshot" }>["snapshot"]) => void
  /** A read failed: the list is unknown until one works. */
  readonly failed: (reason: string) => void
  readonly readStarted: () => void
  readonly readEnded: () => void
}

export interface KernelInventoryStore {
  state(): InventoryState
  /** A read is on its way. */
  reading(): boolean
  /** The cache held this list, confirmed at `confirmedAt` (null when it never was). */
  seed(confirmedAt: number | null): void
  /** Reads when the list needs it and the rules allow; otherwise remembers that it should be read as soon as they do. */
  revalidate(reason: RevalidateReason): void
  /** The link came back (true) or went away (false). A link that never was ready has lost nothing. */
  linkChanged(ready: boolean): void
  /** An event changed the list and the rows were applied to it. */
  rowsApplied(): void
  /** Reads now, whatever the gap: a person is waiting for the answer. A read in flight is followed by one more. */
  read(): Promise<void>
  /** Pauses automatic retries while this device's screen lock withholds the Room list. */
  setLocked(locked: boolean): void
  stop(): void
}

export function startKernelInventoryStore(deps: InventoryStoreDeps): KernelInventoryStore {
  let phase: InventoryPhase = "cold"
  let confirmedAt: number | null = null
  let lastReadStartedAt: number | null = null
  /** Counts the events that said the list changed; a read that began before the latest one cannot make the list fresh. */
  let changedSeq = 0
  let reading: Promise<void> | null = null
  let again = false
  let wasReady = false
  let failures = 0
  let queued: (() => void) | null = null
  let retrying: (() => void) | null = null
  let locked = false
  let stopped = false

  const visible = () => deps.visibility?.visible() ?? true
  const aged = () => confirmedAt === null || deps.now() - confirmedAt >= inventoryFreshMs
  const needsRead = () => phase !== "fresh" || aged()
  const linkUsable = () => !stopped && deps.live() && deps.linkReady()
  const usable = () => linkUsable() && visible() && !locked
  const clearTimers = () => { queued?.(); queued = null; retrying?.(); retrying = null }

  const retryLater = () => {
    if (retrying || !usable()) return
    const attempt = failures++
    retrying = deps.schedule(() => { retrying = null; if (usable() && phase === "error") void read() }, deps.jitter(Math.min(deps.retryDelaysMs[Math.min(attempt, deps.retryDelaysMs.length - 1)] ?? 10_000, longestReadWaitMs)))
  }

  const read = (): Promise<void> => {
    locked = false
    retrying?.()
    retrying = null
    if (reading) { again = true; return reading }
    const run = async () => {
      do {
        again = false
        const seq = changedSeq
        lastReadStartedAt = deps.now()
        deps.readStarted()
        try {
          const answer = await deps.read()
          if (stopped || !deps.live()) return
          if (answer.kind === "snapshot") {
            failures = 0
            confirmedAt = deps.now()
            phase = seq === changedSeq ? "fresh" : "stale"
            deps.apply(answer.snapshot)
          } else {
            phase = "error"
            deps.failed(answer.reason)
            retryLater()
          }
        } catch (error) {
          if (stopped || !deps.live()) return
          if (withheldByDeviceLock(error)) {
            failures = 0
            lastReadStartedAt = null
            // Unlock / revalidate("changed") overtook this pre-unlock refusal: run the fresh read instead of staying locked.
            if (seq !== changedSeq || again) {
              locked = false
              again = true
              continue
            }
            // The kernel withholds the Room list while this device's screen is locked; unlock announces missed events and revalidates at once.
            locked = true
            clearTimers()
            if (phase === "fresh" || phase === "cached") phase = "stale"
            return
          }
          phase = "error"
          deps.failed(error instanceof Error ? error.message : String(error))
          retryLater()
        } finally {
          deps.readEnded()
        }
      } while (again && !stopped)
    }
    reading = run().finally(() => { reading = null })
    return reading
  }

  /** Reads as soon as the shortest gap since the last read allows, once however many ask meanwhile. */
  const requestGated = () => {
    if (queued) return
    const wait = Math.max(0, (lastReadStartedAt ?? -Infinity) + inventoryReadGapMs - deps.now())
    if (wait === 0) { void read(); return }
    queued = deps.schedule(() => { queued = null; if (usable() && needsRead()) requestGated() }, wait)
  }

  const revalidate = (reason: RevalidateReason) => {
    if (stopped) return
    if (reason === "changed") {
      locked = false
      changedSeq++
      if (phase === "fresh" || phase === "cached") phase = "stale"
    } else if (locked || !needsRead()) return
    // A list nobody has read yet is read once even in a page nobody sees, so it is there when the page is shown; nothing after that is.
    if (usable() || (linkUsable() && !locked && phase === "cold")) requestGated()
  }

  const stopWatchingPage = deps.visibility?.onChange(() => {
    if (!visible()) { clearTimers(); return }
    revalidate("visible")
  })

  return {
    state: () => ({ phase: phase === "fresh" && aged() ? "stale" : phase, confirmedAt, lastReadStartedAt }),
    reading: () => reading !== null,
    seed(at) {
      confirmedAt = at === null ? null : Math.min(at, deps.now())
      phase = at === null ? "cold" : aged() ? "cached" : "fresh"
    },
    revalidate,
    linkChanged(ready) {
      if (ready) {
        wasReady = true
        failures = 0
        revalidate("link-ready")
      } else if (wasReady) {
        locked = false
        clearTimers()
        changedSeq++
        if (phase === "fresh" || phase === "cached") phase = "stale"
      }
    },
    rowsApplied() { if (phase === "fresh") confirmedAt = deps.now() },
    read,
    setLocked(next) {
      locked = next
      if (next) clearTimers()
    },
    stop() { stopped = true; clearTimers(); stopWatchingPage?.() },
  }
}
