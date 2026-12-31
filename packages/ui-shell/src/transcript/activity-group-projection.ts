// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { turnActivitySummary } from "@chariox/terminal-domain/dist/transcript/turn-activity-summary.js"
import type {
  TerminalOutputEntry,
} from "./runtime-state.js"

export function terminalActivitySummary(text: string): string {
  const singleLine = text
    .replace(/^\s{0,3}#{1,6}\s+/gm, "")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .replace(/__([^_]+)__/g, "$1")
    .replace(/`([^`]+)`/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
    .replace(/\s+/g, " ")
    .trim()
  return singleLine.length > 120 ? `${singleLine.slice(0, 117)}...` : singleLine
}

// Settled turn label counted by item kind: "Read 2 files · Ran 3 commands · Thought".
export function terminalTurnActivitySummary(entries: readonly TerminalOutputEntry[]): string {
  return turnActivitySummary(entries.map((entry) => ({
    role: entry.role,
    text: entry.text,
    ...(entry.sourceText === undefined ? {} : { sourceText: entry.sourceText }),
    ...(entry.historyBlob ? { blob: { ...(entry.historyBlob.callId ? { callId: entry.historyBlob.callId } : {}), title: entry.historyBlob.title } } : {}),
  })))
}
