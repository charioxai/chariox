// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
const terminalHistoryIdPrefix = "history:"
const terminalHistoryBlobSourceIdPrefix = "history-blob:"
// Live records name the history row they were stored as (protocol ≥508).
export const terminalHistorySequenceIdPrefix = "history-sequence:"

export function terminalHistoryFallbackTurnId(agentId: string, startedAtMs: number): string {
  return `${terminalHistoryIdPrefix}${agentId}:${startedAtMs}`
}

export function terminalHistorySourceEntryId(
  providerRunId: string,
  entryIndex: number,
  fragmentStart: number,
  fragmentEnd: number,
): string {
  return `${terminalHistoryIdPrefix}${providerRunId}:${entryIndex}:${fragmentStart}:${fragmentEnd}`
}

export function terminalHistoryBlobSourceEntryId(
  agentId: string,
  sequenceStart: number,
  sequenceEnd: number,
): string {
  return `${terminalHistoryBlobSourceIdPrefix}${agentId}:${sequenceStart}:${sequenceEnd}`
}

export function isTerminalHistoryId(id: string | null | undefined): boolean {
  return id?.startsWith(terminalHistoryIdPrefix) === true
}

export function terminalHistorySequenceFromSourceEntryId(sourceEntryId: string): number | null {
  if (sourceEntryId.startsWith(terminalHistorySequenceIdPrefix)) {
    return sequenceNumberFromDelimitedPart(sourceEntryId, -1)
  }
  if (sourceEntryId.startsWith(terminalHistoryBlobSourceIdPrefix)) {
    return sequenceNumberFromDelimitedPart(sourceEntryId, -2)
  }
  if (sourceEntryId.startsWith(terminalHistoryIdPrefix)) {
    return sequenceNumberFromDelimitedPart(sourceEntryId, -3)
  }
  return null
}

function sequenceNumberFromDelimitedPart(value: string, offsetFromEnd: number): number | null {
  const parts = value.split(":")
  const index = parts.length + offsetFromEnd
  if (index < 1) return null
  const raw = parts[index]
  if (!raw || !/^\d+$/.test(raw)) return null
  const sequence = Number(raw)
  return Number.isSafeInteger(sequence) ? sequence : null
}
