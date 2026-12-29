// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared reading-time and visibility timing helpers for shell notices and version-mismatch banners.

/** Time to read a message before it closes by itself. A pointer or the keyboard on it holds it open; time in which nobody can see it does not count. */
export const noticeReadingTime = (message: string): number => 6000 + message.length * 50
export const NOTICE_TICK_MS = 500

/** Whether the message is in sight: the page is shown, and no panel, call or lock screen lies over the message. */
export function noticeInSight(message: HTMLElement | null): boolean {
  const doc = message?.ownerDocument
  if (!message || !doc || doc.visibilityState === "hidden") return false
  if (!doc.elementFromPoint) return true
  const { left, top, width, height } = message.getBoundingClientRect(), on = doc.elementFromPoint(left + width / 2, top + height / 2)
  return on !== null && message.contains(on)
}
