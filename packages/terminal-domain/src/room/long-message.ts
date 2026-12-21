// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { SessionHistoryOutlineTurn } from "@chariox/kernel-transport/session-history-requests"
import type { RoomTranscript as Transcript } from "./room-session.js"
import { record } from "./room-state.js"

type OutlineBlob = NonNullable<SessionHistoryOutlineTurn["blobs"]>[number]

export const turnRows = (turn: SessionHistoryOutlineTurn): readonly unknown[] => [turn.user_prompt, ...(turn.entries ?? []), turn.summary]

/** A message the kernel truncated in the outline, the blobs that back its whole text, and the rows of its own text those blobs have delivered. */
export type LongMessage = { readonly sequence: number; readonly blobs: readonly OutlineBlob[]; readonly rows: readonly unknown[]; readonly complete: boolean }

function codePointCount(text: string): number {
  let count = 0
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
      const next = text.charCodeAt(i + 1)
      if (next >= 0xdc00 && next <= 0xdfff) i++
    }
    count++
  }
  return count
}

const charCount = (row: unknown): number => {
  const text = record(record(row)?.entry)?.text
  return typeof text === "string" ? codePointCount(text) : 0
}

const bySequenceStart = (left: OutlineBlob, right: OutlineBlob) => left.sequence_start - right.sequence_start
const byEntryIndex = (left: unknown, right: unknown) => (record(left)!.entry_index as number) - (record(right)!.entry_index as number)

/**
 * The kernel sends a message longer than its inline limit as a truncated row
 * plus blobs that hold the whole message. The blobs are consecutive blobs of
 * the row's own kind, starting at the one that holds the row's sequence; a
 * blob of another kind (a tool call whose range spans the message) is not
 * part of it. The kernel splits a blob at 256 events and does not separate
 * one message from the next in a blob, so a blob can hold the end of an
 * earlier message and the start of this one. A loaded blob therefore counts
 * only the rows from the message's own sequence, and the message takes blobs
 * until its own text adds up to the row's total. The other messages in those
 * blobs (an earlier message too long for an inline row has none) are not part
 * of it; RoomTurn shows them in place.
 */
export function longMessages(turn: SessionHistoryOutlineTurn, transcript: Transcript): readonly LongMessage[] {
  const turnBlobs = turn.blobs
  if (!turnBlobs || turnBlobs.length === 0) return []
  const messages: LongMessage[] = []
  let blobsByKind: Map<string, OutlineBlob[]> | null = null
  const blobsForKind = (kind: string): OutlineBlob[] => {
    if (blobsByKind === null) {
      blobsByKind = new Map()
      for (let i = 0; i < turnBlobs.length; i++) {
        const blob = turnBlobs[i]!
        let list = blobsByKind.get(blob.kind)
        if (!list) { list = []; blobsByKind.set(blob.kind, list) }
        list.push(blob)
      }
      for (const list of blobsByKind.values()) if (list.length > 1) list.sort(bySequenceStart)
    }
    return blobsByKind.get(kind) ?? []
  }
  const visitRow = (row: unknown): void => {
    const page = record(row)
    const sequence = page?.entry_index
    const kind = record(page?.entry)?.kind
    if (typeof sequence !== "number" || typeof kind !== "string" || typeof page?.fragment_end !== "number" || typeof page.total_chars !== "number" || page.fragment_end >= page.total_chars) return
    const ofKind = blobsForKind(kind)
    let first = -1
    for (let i = 0; i < ofKind.length; i++) {
      const blob = ofKind[i]!
      if (blob.sequence_start <= sequence && sequence <= blob.sequence_end) { first = i; break }
    }
    if (first < 0) return
    const blobs: OutlineBlob[] = []
    const rows: unknown[] = []
    let chars = 0
    let next = first
    let allLoaded = true
    // A blob not loaded yet counts at its whole size, which is as much of the message as it can hold.
    for (; chars < page.total_chars && next < ofKind.length; next++) {
      const blob = ofKind[next]!
      blobs.push(blob)
      const content = transcript.blobs[blob.blob_id]
      if (!content) { allLoaded = false; chars += blob.total_chars; continue }
      const entries = content.entries
      if (!entries || entries.length === 0) continue
      const own: unknown[] = []
      let prevIndex = -Infinity
      let sorted = true
      for (let i = 0; i < entries.length; i++) {
        const entry = entries[i]
        const index = record(entry)?.entry_index
        if (typeof index === "number" && index >= sequence) {
          if (index < prevIndex) sorted = false
          prevIndex = index
          own.push(entry)
        }
      }
      if (!sorted) own.sort(byEntryIndex)
      for (let i = 0; i < own.length; i++) {
        if (chars >= page.total_chars) break
        const entry = own[i]
        rows.push(entry)
        chars += charCount(entry)
      }
    }
    messages.push({ sequence, blobs, rows, complete: allLoaded && (chars >= page.total_chars || next >= ofKind.length) })
  }
  visitRow(turn.user_prompt)
  const entries = turn.entries
  if (entries) for (let i = 0; i < entries.length; i++) visitRow(entries[i])
  visitRow(turn.summary)
  return messages
}

/** True while the latest turn still shows only the start of a long message. */
export function fullReplyPending(transcript: Transcript | undefined): boolean {
  const turns = transcript?.turns
  if (!turns || turns.length === 0) return false
  const latest = turns[turns.length - 1]!
  if (!latest.blobs || latest.blobs.length === 0) return false
  const messages = longMessages(latest, transcript!)
  for (let i = 0; i < messages.length; i++) if (!messages[i]!.complete) return true
  return false
}

/** The messages of each agent's latest turn whose full text is not here yet. */
export function unfinishedLatestMessages(transcripts: Readonly<Record<string, Transcript>>): readonly { readonly agentId: string; readonly blobIds: readonly string[] }[] {
  const result: { readonly agentId: string; readonly blobIds: readonly string[] }[] = []
  for (const agentId in transcripts) {
    if (!Object.prototype.hasOwnProperty.call(transcripts, agentId)) continue
    const transcript = transcripts[agentId]!
    const turns = transcript.turns
    if (turns.length === 0) continue
    const latest = turns[turns.length - 1]!
    if (!latest.blobs || latest.blobs.length === 0) continue
    const messages = longMessages(latest, transcript)
    let blobIds: string[] | null = null
    for (let i = 0; i < messages.length; i++) {
      const message = messages[i]!
      if (message.complete) continue
      for (let j = 0; j < message.blobs.length; j++) {
        const id = message.blobs[j]!.blob_id
        if (!transcript.blobs[id]) {
          blobIds ??= []
          blobIds.push(id)
        }
      }
    }
    if (blobIds !== null && blobIds.length > 0) result.push({ agentId, blobIds })
  }
  return result
}
