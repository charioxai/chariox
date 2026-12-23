import type { TerminalTurnState } from "./runtime-state.js"

function finiteTimestampOrZero(value: number | undefined): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0
}

export function terminalTurnIsCompleted(
  turn: TerminalTurnState,
): turn is TerminalTurnState & { readonly completedAtMs: number } {
  return typeof turn.completedAtMs === "number" && Number.isFinite(turn.completedAtMs)
}

export function terminalTurnExpandedForDisplay(turn: TerminalTurnState): boolean {
  return !terminalTurnIsCompleted(turn) || turn.expanded
}

export function terminalTurnCompletionSortValue(turn: TerminalTurnState): number {
  return Math.max(
    finiteTimestampOrZero(turn.completedAtMs),
    finiteTimestampOrZero(turn.lastEntryAtMs),
    finiteTimestampOrZero(turn.startedAtMs),
  )
}

export function hasTerminalTurnId(turnId: string | null | undefined): turnId is string {
  return typeof turnId === "string"
}
