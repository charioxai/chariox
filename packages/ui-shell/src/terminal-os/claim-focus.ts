// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * `focus` returns false when the claim no longer applies.
 * A view that was just opened takes the keys as soon as it can. A menu that closes just after the view opens gives its trigger the focus back,
 * and a pane still being laid out refuses it, so the claim is renewed for a second unless the person clicks, taps or types elsewhere: in quick steps at first, so that the first key typed is not lost.
 */
const quickTries = 10
export function claimFocus(focus: () => boolean | void, surface: HTMLElement): () => void {
  const doc = surface.ownerDocument
  let tries = 0
  let stopped = false
  let timer: ReturnType<typeof setTimeout> | undefined
  const events = ["pointerdown", "click", "keydown"] as const
  const stop = () => {
    if (stopped) return
    stopped = true
    clearTimeout(timer)
    timer = undefined
    for (const event of events) doc.removeEventListener(event, stop, true)
  }
  const detached = () => surface.isConnected === false
  const attempt = () => {
    if (stopped || detached()) return stop()
    if (focus() === false || stopped || detached() || surface.contains(doc.activeElement) || ++tries >= 27) return stop()
    timer = setTimeout(attempt, tries <= quickTries ? 16 : 50)
  }
  for (const event of events) doc.addEventListener(event, stop, true)
  attempt()
  return stop
}
