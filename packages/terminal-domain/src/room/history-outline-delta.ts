// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { SessionHistoryOutlineTurn, SessionHistoryOutlineTurnDelta, SessionHistoryPageEntry } from "@chariox/kernel-transport/session-history-requests"

function sameArray<T>(previous: readonly T[] | undefined, next: readonly T[]): previous is readonly T[] {
  if (!Array.isArray(previous) || previous.length !== next.length) return false
  for (let i = 0; i < next.length; i++) if (previous[i] !== next[i]) return false
  return true
}

export function restoreHistoryOutlineTurns(
  deltas: readonly SessionHistoryOutlineTurnDelta[],
  previous: readonly SessionHistoryOutlineTurn[] | undefined,
): readonly SessionHistoryOutlineTurn[] {
  if (!previous || !Array.isArray(deltas)) throw new Error("session history delta has no baseline")

  // Indices address the previous latest page in wire order. The displayed
  // transcript can also hold older pages, so it cannot be used as the basis.
  const parts: unknown[] = []
  const turnStartIndex = new Map<number, SessionHistoryOutlineTurn>()
  for (const turn of previous) {
    const { entries = [], blobs = [], summary, ...header } = turn
    turnStartIndex.set(parts.length, turn)
    parts.push(header)
    if (summary != null) parts.push(summary)
    for (const entry of entries) parts.push(entry)
    for (const blob of blobs) parts.push(blob)
  }

  const restore = <T>(item: T | number): T => {
    if (typeof item !== "number") return item
    if (!Number.isSafeInteger(item) || item < 0 || item >= parts.length) {
      throw new Error("session history delta references a missing row")
    }
    return parts[item] as T
  }

  const restoreSummary = (change: SessionHistoryOutlineTurnDelta["summary"]) => {
    if (change == null) return undefined
    if (typeof change === "object" && "append_to" in change) {
      const prior = restore<SessionHistoryPageEntry>(change.append_to)
      const suffix = change.suffix
      if (typeof prior?.entry?.text !== "string" || typeof suffix?.entry?.text !== "string") {
        throw new Error("session history delta has no streamed text to extend")
      }
      return { ...suffix, entry: { ...suffix.entry, text: prior.entry.text + suffix.entry.text } }
    }
    return restore<SessionHistoryPageEntry>(change)
  }

  let allSame = deltas.length === previous.length
  const restored = deltas.map(({ header, summary, entries, blobs }: SessionHistoryOutlineTurnDelta, index) => {
    const prevTurn = typeof header === "number" ? turnStartIndex.get(header) : undefined
    const nextSummary = restoreSummary(summary)
    const rawEntries = entries.map(restore)
    const rawBlobs = blobs.map(blob => restore(blob))
    const nextEntries = prevTurn && sameArray(prevTurn.entries, rawEntries) ? prevTurn.entries : rawEntries
    const nextBlobs = prevTurn && sameArray(prevTurn.blobs, rawBlobs) ? prevTurn.blobs : rawBlobs
    if (prevTurn && prevTurn.summary === nextSummary && nextEntries === prevTurn.entries && nextBlobs === prevTurn.blobs) {
      if (prevTurn !== previous[index]) allSame = false
      return prevTurn
    }
    allSame = false
    return {
      ...restore<SessionHistoryOutlineTurn>(header),
      summary: nextSummary,
      entries: nextEntries,
      blobs: nextBlobs,
    }
  })
  return allSame ? previous : restored
}
