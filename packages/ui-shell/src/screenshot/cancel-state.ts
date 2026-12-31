// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

let cancelHandler: (() => void) | null = null
let generation = 0
const cancelListeners = new Set<() => void>()

/** Monotonic counter bumped on every cancel so in-flight lazy chunk loads drop stale capture starts. */
export const screenshotCancelGeneration = (): number => generation

/** Registers the mounted overlay's cancel callback (cleared on unmount). */
export function registerScreenshotCancel(handler: (() => void) | null): void {
  cancelHandler = handler
}

/** Subscribes to cancel signals (e.g. prompt-capture clearing a queued start while overlay.js loads). */
export function subscribeScreenshotCancel(listener: () => void): () => void {
  cancelListeners.add(listener)
  return () => { cancelListeners.delete(listener) }
}

/** Cancels any pending, armed, or open region capture overlay (e.g. when the device lock screen engages). */
export function cancelScreenshotCapture(): void {
  generation += 1
  cancelHandler?.()
  for (const listener of cancelListeners) listener()
}
