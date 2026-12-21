import { reindexTranscriptEntries } from "@chariox/kernel-client/transcript-entry-state"
// MP-08 / MP-10 / MP-11: reconcile presentation only after the kernel confirms agent membership and sequence.
import type { BootstrapDeferredState, RuntimeSession, TranscriptEntry } from "./cli-types.js"
import type { CliCachedView } from "./client-view-cache.js"
type AttachedHistory = Awaited<NonNullable<BootstrapDeferredState["attachedHistory"]>>
export function historyEntrySequence(entry: TranscriptEntry): number[] {
  return [entry.historyEntryIndex, ...(entry.historySequenceRanges ?? []).flat()].filter((value): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0 && value < Number.MAX_SAFE_INTEGER)
}
function maxSequenceOf(entries: readonly TranscriptEntry[]): number {
  let max = 0
  for (const entry of entries) {
    for (const value of historyEntrySequence(entry)) {
      if (value > max) max = value
    }
  }
  return max
}

function minSequenceOf(entries: readonly TranscriptEntry[]): number {
  let min = Number.POSITIVE_INFINITY
  for (const entry of entries) {
    for (const value of historyEntrySequence(entry)) {
      if (value < min) min = value
    }
  }
  return min
}

function maxNumber(values: readonly number[]): number {
  let max = Number.NEGATIVE_INFINITY
  for (const value of values) {
    if (value > max) max = value
  }
  return max
}

export function reconcileCachedHistory(cached: CliCachedView | null, session: RuntimeSession, history: AttachedHistory): { history: AttachedHistory; discard: boolean } {
  if (!cached || cached.sessionId !== session.id || history.sessionId !== session.id
    || !Array.isArray(cached.entries)
    || !session.agents.some(agent => agent.id === cached.agentId)) return { history, discard: false }
  if (!Object.prototype.hasOwnProperty.call(history.agentEntries, cached.agentId)) return { history, discard: false }
  const current = history.agentEntries[cached.agentId]
  if (!Array.isArray(current)) return { history, discard: false }
  const sequence = maxSequenceOf(current)
  if (!Number.isSafeInteger(cached.sequence) || cached.sequence < 0 || cached.sequence > sequence) return { history, discard: true }
  // A null server cursor confirms there is no earlier visible history to restore.
  if (history.visibleAgentId !== cached.agentId || !history.nextHistoryCursor) return { history, discard: false }
  const turnEntries = current.filter(entry => entry.turnId != null)
  const first = minSequenceOf(turnEntries.length ? turnEntries : current)
  if (!Number.isFinite(first)) return { history, discard: false }
  // A missing interval must still be fetched through the server cursor.
  const currentSequences = new Set<number>()
  for (const entry of current) {
    for (const value of historyEntrySequence(entry)) {
      currentSequences.add(value)
    }
  }
  if (!cached.entries.some(entry => historyEntrySequence(entry).some(seq => currentSequences.has(seq)))) return { history, discard: false }
  const older = cached.entries.filter(entry => {
    const sequences = historyEntrySequence(entry)
    return sequences.length > 0 && maxNumber(sequences) < first
  })
  if (!older.length) return { history, discard: false }
  const oldTurns = new Set(older.map(entry => entry.turnId))
  const included = new Set(older)
  const prefix = cached.entries.filter(entry => included.has(entry)
    || entry.role === "turn_toggle" && entry.turnId != null && oldTurns.has(entry.turnId))
    .map(entry => { const copy = { ...entry, historyBlobLoading: false }; delete copy.queuedPrompt; return copy })
  const entries = reindexTranscriptEntries([...prefix, ...current], 0)
  return { history: { ...history, agentEntries: { ...history.agentEntries, [cached.agentId]: entries },
    historyEntries: entries,
    nextHistoryCursor: { agentId: cached.agentId, cursor: { before_sequence: minSequenceOf(prefix) } } }, discard: false }
}
