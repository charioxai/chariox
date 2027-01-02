import type { TerminalOutputEntry, TerminalTurnState } from "@chariox/transcript-view"
import type { Conversation } from "./agent-trigger-conversation.js"

/** What the trigger page has shown so far: the newest requests and the earlier ones the visitor asked for. */
export type LiveState = { entries: Map<string, TerminalOutputEntry>; turns: Map<string, TerminalTurnState> }

/** A page read replaces every request it covers; earlier ones stay as they are. */
export function reconcileSnapshot(state: LiveState, value: Conversation) {
  const covered = new Set(value.entries.map(entry => entry.turnId))
  for (const [key, entry] of state.entries) if (covered.has(entry.turnId)) state.entries.delete(key)
  for (const entry of value.entries) state.entries.set(entry.key, entry)
  for (const turn of value.turns) state.turns.set(turn.id, { ...turn, expanded: state.turns.get(turn.id)?.expanded ?? turn.expanded })
}

/** Requests in the order they were sent, each with its answers below it, however late they came. */
export function orderedEntries(state: LiveState): TerminalOutputEntry[] {
  const place = (key: string) => key.split(":").map(Number) as [number, number]
  return [...state.entries.values()].sort((a, b) => {
    const [request, row] = place(a.key), [otherRequest, otherRow] = place(b.key)
    return request - otherRequest || row - otherRow
  })
}
