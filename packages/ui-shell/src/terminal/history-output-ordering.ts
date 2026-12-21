// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  TerminalOutputEntry,
} from "./runtime-state.js"
import {
  terminalHistorySequenceFromSourceEntryId,
} from "./terminal-history-identity.js"
import {
  hasTerminalTurnId,
} from "./turn-state.js"

export function compareTerminalHistoryOutputEntries(
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
  leftKey: string,
  rightKey: string,
): number {
  const leftSequence = terminalOutputHistorySequence(left)
  const rightSequence = terminalOutputHistorySequence(right)
  if (
    leftSequence !== null
    && rightSequence !== null
    && leftSequence !== rightSequence
    && terminalOutputEntriesShareTurnOrderScope(left, right)
  ) {
    return leftSequence - rightSequence
  }
  if (leftSequence !== null && rightSequence === null) {
    return -1
  }
  if (leftSequence === null && rightSequence !== null) {
    return 1
  }
  const liveOrder = compareTerminalLiveOutputOrder(left, right)
  if (liveOrder !== 0 && terminalOutputEntriesShareTurnOrderScope(left, right)) {
    return liveOrder
  }
  const created = (left.createdAtMs ?? Number.MAX_SAFE_INTEGER) - (right.createdAtMs ?? Number.MAX_SAFE_INTEGER)
  if (created === 0 && leftSequence !== null && rightSequence !== null && leftSequence !== rightSequence) {
    return leftSequence - rightSequence
  }
  return created || leftKey.localeCompare(rightKey)
}

function terminalOutputEntriesShareTurnOrderScope(
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
): boolean {
  if (!hasTerminalTurnId(left.turnId) || !hasTerminalTurnId(right.turnId)) {
    return true
  }
  return left.turnId === right.turnId
}

export function terminalOutputHistorySequence(entry: TerminalOutputEntry): number | null {
  for (const sourceEntryId of entry.sourceEntryIds ?? []) {
    const sequence = terminalHistorySequenceFromSourceEntryId(sourceEntryId)
    if (sequence !== null) {
      return sequence
    }
  }
  return null
}

type TerminalLiveOutputOrder = {
  readonly scope: string
  readonly sequence: string
  readonly recordIndex: string
}

function compareTerminalLiveOutputOrder(
  left: TerminalOutputEntry,
  right: TerminalOutputEntry,
): number {
  const leftOrder = terminalLiveOutputOrder(left)
  const rightOrder = terminalLiveOutputOrder(right)
  if (!leftOrder || !rightOrder || leftOrder.scope !== rightOrder.scope) {
    return 0
  }
  return compareDecimalIds(leftOrder.sequence, rightOrder.sequence)
    || compareDecimalIds(leftOrder.recordIndex, rightOrder.recordIndex)
}

function terminalLiveOutputOrder(entry: TerminalOutputEntry): TerminalLiveOutputOrder | null {
  for (const sourceEntryId of entry.sourceEntryIds ?? []) {
    const durableRecord = /^live-record:(.+):(\d+)$/.exec(sourceEntryId)
    if (durableRecord?.[1] && durableRecord[2]) {
      return {
        scope: `record:${durableRecord[1]}`,
        sequence: durableRecord[2],
        recordIndex: "0",
      }
    }
    const eventRecord = /^live:(\d+):(\d+)$/.exec(sourceEntryId)
    if (eventRecord?.[1] && eventRecord[2]) {
      return {
        scope: "event",
        sequence: eventRecord[1],
        recordIndex: eventRecord[2],
      }
    }
  }
  return null
}

function compareDecimalIds(left: string, right: string): number {
  const normalizedLeft = left.replace(/^0+(?=\d)/, "")
  const normalizedRight = right.replace(/^0+(?=\d)/, "")
  if (normalizedLeft.length !== normalizedRight.length) {
    return normalizedLeft.length - normalizedRight.length
  }
  return normalizedLeft === normalizedRight ? 0 : normalizedLeft < normalizedRight ? -1 : 1
}
