// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { withheldByDeviceLock, type KernelId, type Navigator } from "@chariox/terminal-domain"

/**
 * Starts `ask` with `start`, and starts it afresh when the machine's link announces that its events have a gap (a reconnect,
 * or the unlock of the device's screen) and the last question got no answer. Returns what ends it.
 */
export function askAgainWhenMissed(
  navigator: Pick<Navigator, "onMissedEvents">,
  kernelId: KernelId,
  ask: () => Promise<unknown>,
  start: (run: () => Promise<unknown>) => () => void,
): () => void {
  let asking = false, failed = false, missed = false, ended = false
  let stop = () => {}
  const run = async () => {
    asking = true; missed = false
    try {
      const answer = await ask()
      failed = false
      return answer
    } catch (error) {
      failed = true
      // The device screen lock withholds answers until unlock; pause the repeating poll and let `onMissedEvents` resume on unlock.
      if (withheldByDeviceLock(error)) { stop(); stop = () => {} }
      throw error
    } finally {
      asking = false
      // The gap ended while this question was on its way, so it may have been refused just before.
      if (failed && missed) begin()
    }
  }
  const begin = () => {
    if (ended) return
    stop()
    stop = start(run)
  }
  const stopEvents = navigator.onMissedEvents(kernelId, () => {
    if (asking) missed = true
    else if (failed) begin()
  })
  begin()
  return () => { ended = true; stop(); stopEvents() }
}
