// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

// A page that draws nothing (a hidden one) gets no frames: then this long is enough.
const DRAWN_LATEST_MS = 120

/** Runs `then` right after the next picture. A movement that has begun in it goes on by itself, so longer work holds nothing up. The answer calls it off. */
export function afterPicture(view: Window | null, then: () => void): () => void {
  let frame = 0
  const run = () => { view?.cancelAnimationFrame?.(frame); clearTimeout(timer); then() }
  let timer = setTimeout(run, DRAWN_LATEST_MS)
  if (typeof view?.requestAnimationFrame === "function") frame = view.requestAnimationFrame(() => { clearTimeout(timer); timer = setTimeout(run, 0) })
  return () => { view?.cancelAnimationFrame?.(frame); clearTimeout(timer) }
}
