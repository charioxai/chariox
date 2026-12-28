// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { activityCountsSummary, editedFilesInTitle, toolActivityKind } from "./activity-label.js"
import { parseToolDisplay } from "./tool-display.js"

/** A turn's step as the line under its prompt counts it: a thought, or a tool call titled by its row or by its blob. */
export interface TurnLineItem {
  readonly role: string
  readonly text: string
  readonly sourceText?: string
  /** The call's id and title when only its history blob is known. */
  readonly blob?: { readonly callId?: string; readonly title: string }
}

/**
 * A settled turn's work counted by kind from the shared tool titles: "Read 2 files · Ran 3 commands · Thought".
 * One count per tool call: a history row (titled from its preview) and a live row of the same call count once.
 */
export function turnActivitySummary(items: readonly TurnLineItem[]): string {
  const counts = new Map<string, number>()
  const callIds = new Set<string>()
  for (const item of items) {
    const display = item.role === "tool" ? parseToolDisplay(item.sourceText ?? item.text) : null
    const callId = item.blob?.callId ?? (display ? callIdOf(item) : null)
    if (callId && callIds.has(callId)) continue
    if (callId) callIds.add(callId)
    const kind = item.role === "reasoning" ? "thought" : item.role === "tool" ? toolActivityKind(display?.title ?? item.blob?.title ?? "") : null
    if (kind) counts.set(kind, (counts.get(kind) ?? 0) + (kind === "edit" ? editedFilesInTitle(display?.title ?? "") : 1))
  }
  return activityCountsSummary(counts)
}

function callIdOf(item: TurnLineItem): string | null {
  const raw = item.sourceText ?? item.text
  if (!raw.includes('"id"')) return null
  try {
    const id = (JSON.parse(raw) as { id?: unknown }).id
    return typeof id === "string" && id ? id : null
  } catch {
    return null
  }
}
