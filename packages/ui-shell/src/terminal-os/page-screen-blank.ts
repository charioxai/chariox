// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
let pageScreenBlanked = false
const listeners = new Set<() => void>()

/** Record whether the kiosk display is physically blanked (`DPMS=Off`), so what runs only for a visible page pauses even while `document.visibilityState` stays `"visible"`. */
export function setPageScreenBlanked(blanked: boolean): void {
  if (pageScreenBlanked === blanked) return
  pageScreenBlanked = blanked
  for (const listener of listeners) listener()
}

export const pageScreenIsBlanked = () => pageScreenBlanked

export function onPageScreenBlanked(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}
