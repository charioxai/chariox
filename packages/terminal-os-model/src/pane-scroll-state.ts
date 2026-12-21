// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type PaneScrollState = { readonly following: boolean; readonly unread: boolean }
type ScrollEvent = { readonly kind: "sent" | "output" | "latest" } | { readonly kind: "scroll"; readonly atEnd: boolean; readonly user: boolean }

export const paneScrollState = (): PaneScrollState => ({ following: true, unread: false })

export function paneScrollUpdate(state: PaneScrollState, event: ScrollEvent): PaneScrollState {
  if (event.kind === "sent") return { following: false, unread: false }
  if (event.kind === "latest") return paneScrollState()
  if (event.kind === "output") return state.following ? state : { ...state, unread: true }
  if (event.kind === "scroll" && event.user) return { following: event.atEnd, unread: event.atEnd ? false : state.unread }
  return state
}

export const reservedTurnSpace = (height: number, turnHeight: number, live: boolean): number => live ? Math.max(0, height - turnHeight) : 0


/** The nearest prompt starting above the viewport (offsets from its top, in document order), or none when the reader is already inside the first one. */
export const promptAbove = (offsets: readonly number[]): number | undefined => {
  for (let index = offsets.length - 1; index >= 0; index--) if (offsets[index]! < -6) return index
  return undefined
}
