export type SessionHistoryFragmentRange = {
  readonly entry_index?: number | null | undefined
  readonly fragment_start?: number | null | undefined
  readonly fragment_end?: number | null | undefined
}

export type TranscriptHistoryFragmentRange = {
  readonly historyEntryIndex?: number | null | undefined
  readonly historyFragmentStart?: number | null | undefined
  readonly historyFragmentEnd?: number | null | undefined
}

export type TranscriptHistoryDeferrableEntry = TranscriptHistoryFragmentRange & {
  historyDeferred?: boolean | undefined
}

function nonNegativeSafeInt(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0
}

export function sessionHistoryFragmentsAreAdjacent(
  older: SessionHistoryFragmentRange | null | undefined,
  newer: SessionHistoryFragmentRange | null | undefined,
): boolean {
  return nonNegativeSafeInt(older?.entry_index)
    && nonNegativeSafeInt(newer?.entry_index)
    && older.entry_index === newer.entry_index
    && nonNegativeSafeInt(older.fragment_end)
    && nonNegativeSafeInt(newer.fragment_start)
    && older.fragment_end === newer.fragment_start
}

export function transcriptHistoryFragmentsAreAdjacent(
  older: TranscriptHistoryFragmentRange | null | undefined,
  newer: TranscriptHistoryFragmentRange | null | undefined,
): boolean {
  return nonNegativeSafeInt(older?.historyEntryIndex)
    && nonNegativeSafeInt(newer?.historyEntryIndex)
    && older.historyEntryIndex === newer.historyEntryIndex
    && nonNegativeSafeInt(older.historyFragmentEnd)
    && nonNegativeSafeInt(newer.historyFragmentStart)
    && older.historyFragmentEnd === newer.historyFragmentStart
}

export function transcriptHistoryFragmentShouldDefer(
  entry: TranscriptHistoryFragmentRange,
): boolean {
  return nonNegativeSafeInt(entry?.historyFragmentStart) && entry.historyFragmentStart > 0
}

export function applyTranscriptHistoryDeferral<T extends TranscriptHistoryDeferrableEntry>(entry: T): T {
  if (transcriptHistoryFragmentShouldDefer(entry)) {
    entry.historyDeferred = true
  } else {
    delete entry.historyDeferred
  }
  return entry
}

export function markDeferredTranscriptHistoryEntries<T extends TranscriptHistoryDeferrableEntry>(items: T[]): T[] {
  if (items.length === 0) {
    return items
  }

  return items.map((entry, index) => {
    if (index === 0) {
      return applyTranscriptHistoryDeferral({ ...entry })
    }
    if (!entry.historyDeferred) {
      return entry
    }
    const next = { ...entry }
    delete next.historyDeferred
    return next
  })
}
