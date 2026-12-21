// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Keeps the launch reader from asking a kernel again and again for something it keeps refusing.
// After a failed read the next one waits 1 s, then 2 s, doubling to 30 s, plus up to a quarter more
// so that many windows do not retry together. A successful read, or a kernel announcement, ends the wait.
const firstWaitMs = 1_000
/** The longest pause between reads of something the kernel keeps not answering; the reader goes on asking at this pace until it does. */
export const longestReadWaitMs = 30_000
const jitterShare = 0.25

export interface ReadBackoff {
  /** Milliseconds until a read of `key` may go out; 0 when it may now. */
  remaining(key: string): number
  failed(key: string): void
  /** The read worked, or the kernel announced a change and the next read should go out at once. */
  clear(key?: string): void
}

export function readBackoff(now: () => number, random: () => number): ReadBackoff {
  const waits = new Map<string, { failures: number; until: number }>()
  return {
    remaining: key => Math.max(0, (waits.get(key)?.until ?? 0) - now()),
    failed(key) {
      const failures = (waits.get(key)?.failures ?? 0) + 1
      const wait = Math.min(firstWaitMs * 2 ** (failures - 1), longestReadWaitMs)
      waits.set(key, { failures, until: now() + wait * (1 + jitterShare * random()) })
    },
    clear: key => { if (key === undefined) waits.clear(); else waits.delete(key) },
  }
}
