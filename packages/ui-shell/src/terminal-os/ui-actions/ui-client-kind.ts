// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { UiClientKind } from "@chariox/terminal-domain"

export const PHONE_MAX_WIDTH = 700

/** The client's kind: the web is a desktop, a tablet by a coarse pointer, or a phone by a coarse pointer on a small screen. */
export function uiClientKind(view: Pick<Window, "matchMedia" | "screen"> & Partial<Pick<Window, "navigator">>): UiClientKind {
  const coarse = view.matchMedia("(pointer: coarse)").matches
  const small = Math.min(view.screen.width, view.screen.height)
  const mobile = /\bMobi(?:le)?\b/i.test(view.navigator?.userAgent ?? "")
  if (small === 0) return view.matchMedia(`(max-width: ${PHONE_MAX_WIDTH}px)`).matches ? "phone" : "desktop"
  if (!coarse && !mobile) return "desktop"
  return small < 600 || (mobile && small <= PHONE_MAX_WIDTH) ? "phone" : "tablet"
}
