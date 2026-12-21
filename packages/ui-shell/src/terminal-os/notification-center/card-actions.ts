// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Single-row card action layout for the Notification center (../ Row 920):
// every card's buttons stay on one row on both desktop and phone; extra choices move into the card's overflow menu.

export interface CardActionItem {
  readonly id: string
  readonly label: string
  readonly primary: boolean
  readonly refusal?: boolean
}

const MAX_SHORT_ROW_BUTTONS = 3
const MAX_COMPACT_ROW_BUTTONS = 2
const MAX_THREE_BUTTON_CHARS = 28
const MAX_CANCEL_WAIT_LABEL_CHARS = 22

const CANCEL_WAIT_LABEL = /^Cancel .+'s wait$/

/** Shortens long blocked-work stop labels ("Cancel <long-agent-name>'s wait") for compact one-row card buttons. */
export function compactCardActionLabel(label: string): string {
  if (label.length > MAX_CANCEL_WAIT_LABEL_CHARS && CANCEL_WAIT_LABEL.test(label)) return "Cancel wait"
  return label
}

/**
 * Orders card actions with any primary action first and splits overflow actions into the card's menu so the button row
 * never wraps onto a second line on desktop tiles or phone screens.
 */
export function splitCardActions<T extends CardActionItem>(actions: readonly T[]): { readonly row: readonly T[]; readonly overflow: readonly T[] } {
  if (actions.length === 0) return { row: [], overflow: [] }
  const primary: T[] = []
  const refusal: T[] = []
  const other: T[] = []
  for (let i = 0; i < actions.length; i++) {
    const action = actions[i]!
    if (action.primary) primary.push(action)
    else if (action.refusal) refusal.push(action)
    else other.push(action)
  }
  const ordered = primary.length === actions.length
    ? primary
    : refusal.length === 0 && other.length === 0
      ? primary
      : [...primary, ...refusal, ...other]
  if (ordered.length <= MAX_COMPACT_ROW_BUTTONS) return { row: ordered, overflow: [] }
  let totalChars = 0
  const sampleCount = Math.min(ordered.length, MAX_SHORT_ROW_BUTTONS)
  for (let i = 0; i < sampleCount; i++) totalChars += ordered[i]!.label.length
  const limit = ordered.length === MAX_SHORT_ROW_BUTTONS && totalChars <= MAX_THREE_BUTTON_CHARS
    ? MAX_SHORT_ROW_BUTTONS
    : MAX_COMPACT_ROW_BUTTONS
  return { row: ordered.slice(0, limit), overflow: ordered.slice(limit) }
}
