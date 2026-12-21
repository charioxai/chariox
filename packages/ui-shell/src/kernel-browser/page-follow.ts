// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Client resilience (MIRROR-ROBUST-STUCK): the page view follows the native document. A view that keeps showing a
 * document the native tab left re-attaches after a bounded wait, whatever stopped it from following (a hung teardown,
 * a binding the kernel retired). The wait doubles while the divergence persists, so a busy page is not re-attached in a loop.
 */
export const FOLLOW_GRACE_MS = 15_000
const FOLLOW_GRACE_MAX_MS = 120_000

export function pageFollowWatchdog(options: {shown(): string | undefined; native(): string | undefined; rebind(): void; grace: {ms: number}; now?(): number}): () => void {
  const now = options.now ?? (() => performance.now())
  let since: number | undefined
  let lastShown: string | undefined
  return () => {
    const shown = options.shown(), native = options.native()
    if (!shown || !native || shown === native) { since = undefined; lastShown = undefined; options.grace.ms = FOLLOW_GRACE_MS; return }
    // Initialize the first observed divergent document without resetting an inherited backoff; reset grace only on subsequent shown-document progress.
    if (lastShown === undefined) { lastShown = shown; since = now() }
    else if (lastShown !== shown) { lastShown = shown; since = now(); options.grace.ms = FOLLOW_GRACE_MS }
    since ??= now()
    if (now() - since < options.grace.ms) return
    since = undefined
    options.grace.ms = Math.min(options.grace.ms * 2, FOLLOW_GRACE_MAX_MS)
    options.rebind()
  }
}
