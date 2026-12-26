// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
let coverCount = 0
let covered = false
let releaseQueued = false
const listeners = new Set<() => void>()
const notify = () => { for (const listener of [...listeners]) listener() }

/** Record that a full-screen modal `CallScreen` covers the display, so the Browser's picture pauses while its sound and page stay alive. */
export function enterCallScreenCover(): () => void {
  let active = true
  coverCount += 1
  if (!covered) {
    covered = true
    notify()
  }
  return () => {
    if (!active) return
    active = false
    coverCount = Math.max(0, coverCount - 1)
    if (coverCount === 0 && !releaseQueued) {
      releaseQueued = true
      // Defer release by one microtask so swapping one CallScreen for another in the same commit
      // (e.g. incoming full-screen -> active full-screen) does not flicker the Browser awake.
      queueMicrotask(() => {
        releaseQueued = false
        if (coverCount === 0 && covered) {
          covered = false
          notify()
        }
      })
    }
  }
}

export const callScreenIsCovering = () => covered

export function onCallScreenCovering(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}
