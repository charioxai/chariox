// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { SessionHistoryEntry, SessionHistoryPageEntry } from "./kernel-types.js"
import {
  cloneSessionHistoryPromptAttachments,
  mergeSessionHistoryPromptAttachments,
} from "./session-history-attachments.js"
import { sessionHistoryFragmentsAreAdjacent } from "./session-history-fragments.js"

export function mergeAdjacentSessionHistoryPageEntries<T extends SessionHistoryPageEntry>(
  historyEntries: readonly T[],
): SessionHistoryPageEntry[] {
  if (!Array.isArray(historyEntries)) {
    return []
  }
  const merged: SessionHistoryPageEntry[] = []

  for (const entry of historyEntries) {
    if (!entry || typeof entry !== "object" || !entry.entry || typeof entry.entry !== "object") {
      continue
    }
    const previous = merged.at(-1)
    if (
      previous
      && sessionHistoryFragmentsAreAdjacent(previous, entry)
      && previous.entry.kind === entry.entry.kind
      && sessionHistoryFragmentIdentityMetadataMatches(previous.entry, entry.entry)
    ) {
      previous.fragment_end = entry.fragment_end
      previous.entry.text += entry.entry.text
      const prevChars = Number.isFinite(previous.total_chars) ? previous.total_chars : 0
      const nextChars = Number.isFinite(entry.total_chars) ? entry.total_chars : 0
      previous.total_chars = Math.max(prevChars, nextChars)
      if (entry.entry.attachments !== undefined) {
        previous.entry.attachments = mergeSessionHistoryPromptAttachments(previous.entry.attachments, entry.entry.attachments)
      }
      continue
    }

    merged.push({
      entry_index: entry.entry_index,
      fragment_start: entry.fragment_start,
      fragment_end: entry.fragment_end,
      total_chars: entry.total_chars,
      entry: cloneSessionHistoryEntry(entry.entry),
    })
  }

  return merged
}

function sessionHistoryFragmentIdentityMetadataMatches(
  left: SessionHistoryEntry,
  right: SessionHistoryEntry,
): boolean {
  return nullableField(left.agent_id) === nullableField(right.agent_id)
    && nullableField(left.provider_run_id) === nullableField(right.provider_run_id)
    && nullableField(left.prompt_origin) === nullableField(right.prompt_origin)
    && nullableField(left.merge_key) === nullableField(right.merge_key)
    && nullableField(left.source) === nullableField(right.source)
    && nullableField(left.external_provider) === nullableField(right.external_provider)
    && nullableField(left.external_provider_session_id) === nullableField(right.external_provider_session_id)
    && nullableField(left.external_provider_turn_id) === nullableField(right.external_provider_turn_id)
    && nullableField(left.observed_at_ms) === nullableField(right.observed_at_ms)
    && normalizedExternalObservation(left) === normalizedExternalObservation(right)
    && nullableField(left.source_attachment_id) === nullableField(right.source_attachment_id)
    && nullableField(left.notice_kind) === nullableField(right.notice_kind)
    && nullableField(left.notice_reason) === nullableField(right.notice_reason)
    && nullableField(left.timestamp_ms) === nullableField(right.timestamp_ms)
}

function nullableField(value: string | number | null | undefined): string | number | undefined {
  return value ?? undefined
}

function normalizedExternalObservation(entry: SessionHistoryEntry): string | undefined {
  if (entry.external_observation === undefined || entry.external_observation === null) {
    return undefined
  }
  try {
    return JSON.stringify(entry.external_observation)
  } catch {
    return undefined
  }
}

export function cloneSessionHistoryEntry(entry: SessionHistoryEntry): SessionHistoryEntry {
  return {
    kind: entry.kind,
    text: entry.text,
    ...(entry.agent_id !== undefined ? { agent_id: entry.agent_id } : {}),
    ...(entry.provider_run_id !== undefined ? { provider_run_id: entry.provider_run_id } : {}),
    ...(entry.prompt_origin !== undefined ? { prompt_origin: entry.prompt_origin } : {}),
    ...(entry.merge_key !== undefined ? { merge_key: entry.merge_key } : {}),
    ...(entry.source !== undefined ? { source: entry.source } : {}),
    ...(entry.external_provider !== undefined ? { external_provider: entry.external_provider } : {}),
    ...(entry.external_provider_session_id !== undefined ? { external_provider_session_id: entry.external_provider_session_id } : {}),
    ...(entry.external_provider_turn_id !== undefined ? { external_provider_turn_id: entry.external_provider_turn_id } : {}),
    ...(entry.observed_at_ms !== undefined ? { observed_at_ms: entry.observed_at_ms } : {}),
    ...(entry.external_observation !== undefined ? { external_observation: entry.external_observation } : {}),
    ...(entry.source_attachment_id !== undefined ? { source_attachment_id: entry.source_attachment_id } : {}),
    ...(entry.attachments !== undefined ? { attachments: cloneSessionHistoryPromptAttachments(entry.attachments) } : {}),
    ...(entry.notice_kind !== undefined ? { notice_kind: entry.notice_kind } : {}),
    ...(entry.notice_reason !== undefined ? { notice_reason: entry.notice_reason } : {}),
    ...(entry.timestamp_ms !== undefined ? { timestamp_ms: entry.timestamp_ms } : {}),
  }
}
