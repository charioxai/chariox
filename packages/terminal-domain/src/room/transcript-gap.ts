// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The turns a person reads stay loaded when many new ones began while the page was away. Until the turns between are read, the
// transcript has one gap: the older turns end with `after`, and `cursor` reaches the page that ends right before the newer ones.
import type { SessionHistoryOutlineAgent, SessionHistoryOutlineCursor, SessionHistoryOutlineTurn } from "@chariox/kernel-transport/session-history-requests"
import type { RoomTranscript } from "./room-session.js"

export interface TranscriptGap { readonly after: string; readonly cursor: SessionHistoryOutlineCursor }

/** At most this many pages are read into one gap; then the older turns are let go, as for a reader at the end. */
export const mostGapPages = 50
/** Pauses before a failed read of the missing turns is tried again; after the last one the older turns are let go. */
export const gapPausesMs = [2_000, 4_000, 8_000]

/** The turns on each side of the gap; without one, every turn is on the newer side. */
function sides(transcript: Pick<RoomTranscript, "turns" | "gap">): readonly [older: readonly SessionHistoryOutlineTurn[], newer: readonly SessionHistoryOutlineTurn[]] {
  const last = transcript.gap ? transcript.turns.findIndex(turn => turn.turn_id === transcript.gap!.after) : -1
  return [transcript.turns.slice(0, last + 1), transcript.turns.slice(last + 1)]
}

/** The transcript as far as it is unbroken: the newest turns up to the gap, with the turns before them still to page to. */
export function withoutGap(transcript: RoomTranscript): RoomTranscript {
  if (!transcript.gap) return transcript
  const { gap, ...rest } = transcript
  const turns = sides(transcript)[1]
  const named = new Set(turns.flatMap(turn => (turn.blobs ?? []).map(blob => blob.blob_id)))
  return { ...rest, turns, cursor: gap.cursor, blobs: Object.fromEntries(Object.entries(transcript.blobs).filter(([id]) => named.has(id))) }
}

/**
 * What a reader keeps when the newest page does not reach the turns held: the turns they read, and a gap before the page. Null when
 * the page reaches the first turn (the history was replaced) or the held turns are only a remembered view, which cannot page back.
 * A gap still open keeps its older side; the newer side is read again with the rest.
 */
export function heldBeforeGap(previous: RoomTranscript, page: SessionHistoryOutlineAgent): (RoomTranscript & { readonly gap: TranscriptGap }) | null {
  const turns = previous.gap ? sides(previous)[0] : previous.turns
  const after = turns.at(-1)?.turn_id
  if (!page.next_cursor || previous.partial || after === undefined) return null
  return { ...previous, turns, gap: { after, cursor: page.next_cursor } }
}

/** Whether `page`, one unbroken run of turns, reaches the older side: nothing is missing any more. */
export function closesGap(transcript: RoomTranscript, page: SessionHistoryOutlineAgent): boolean {
  if (!transcript.gap) return false
  const older = new Set(sides(transcript)[0].map(turn => turn.turn_id))
  return (page.turns ?? []).some(turn => older.has(turn.turn_id))
}
