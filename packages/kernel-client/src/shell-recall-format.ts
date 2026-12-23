import {
  formatToolTranscriptUpdate,
  mergeToolTranscriptUpdate,
  parseToolTranscriptUpdate,
  type ToolTranscriptUpdate,
} from "@chariox/tool-display"

import type {
  RecallEvent,
  SemanticRecallMatch,
  SessionHistoryPageEntry,
} from "./kernel-types.js"

const MAX_ECMA_DATE_MS = 8.64e15

export function formatPromptSummary(history: SessionHistoryPageEntry[]): string {
  if (!Array.isArray(history)) return "(no summary output)"
  const summary = history
    .filter((entry) => entry?.entry?.kind === "provider_output" && typeof entry.entry.text === "string")
    .map((entry) => entry.entry.text.trim())
    .filter(Boolean)
    .join("\n")
  return summary || "(no summary output)"
}

export function formatPromptReply(history: SessionHistoryPageEntry[]): string {
  if (!Array.isArray(history)) return "(no reply output)"
  const tools = new Map<string, ToolTranscriptUpdate>()
  const reply = history
    .map((entry) => formatPromptHistoryEntry(entry, tools))
    .filter(Boolean)
    .join("\n")
  return reply || "(no reply output)"
}

export function formatRecallEvents(events: RecallEvent[]): string {
  if (!Array.isArray(events) || events.length === 0) {
    return "no matching recall"
  }
  return events
    .filter((event): event is RecallEvent => typeof event === "object" && event !== null)
    .map((event) => formatRecallEventLine(event))
    .join("\n\n") || "no matching recall"
}

export function formatSemanticRecallMatches(matches: SemanticRecallMatch[]): string {
  if (!Array.isArray(matches) || matches.length === 0) {
    return "no semantic matches"
  }
  return matches
    .filter((match): match is SemanticRecallMatch => typeof match === "object" && match !== null && typeof match.event === "object" && match.event !== null)
    .map((match) => {
      const score = typeof match.score_millis === "number" && Number.isFinite(match.score_millis)
        ? ` score=${(match.score_millis / 1000).toFixed(3)}`
        : ""
      const chunk = typeof match.chunk_index === "number" && Number.isInteger(match.chunk_index) ? ` chunk=${match.chunk_index}` : ""
      const reason = typeof match.reason === "string" && match.reason ? `\nreason: ${truncateRecallText(match.reason)}` : ""
      const chunkText = typeof match.chunk_text === "string" && match.chunk_text ? `\n${truncateRecallText(match.chunk_text)}` : ""
      return `${formatRecallEventLine(match.event)}${score}${chunk}${chunkText}${reason}`
    }).join("\n\n") || "no semantic matches"
}

export function formatPromptBlob(promptId: string, title: string, content: string): string {
  const indent = "                        "
  const safeContent = typeof content === "string" ? content : ""
  const lines = safeContent.split(/\r?\n/)
  return [`${promptId} ${title}`, ...lines.map((line) => `${indent}${line}`)].join("\n")
}

function formatRecallEventLine(event: RecallEvent): string {
  const timestamp = typeof event.timestamp_ms === "number"
    && Number.isFinite(event.timestamp_ms)
    && Math.abs(event.timestamp_ms) <= MAX_ECMA_DATE_MS
    ? new Date(event.timestamp_ms).toISOString()
    : "unknown-time"
  const label = [
    event.kind,
    event.provider,
    event.model,
    event.session_id ? `session=${event.session_id}` : null,
    event.agent_id ? `agent=${event.agent_id}` : null,
  ].filter(Boolean).join(" ")
  const content = truncateRecallText(typeof event.content === "string" ? event.content : "")
  return content ? `${timestamp} ${label}\n${content}` : `${timestamp} ${label}`
}

function truncateRecallText(text: string): string {
  if (typeof text !== "string") return ""
  const normalized = text.replace(/\s+/g, " ").trim()
  return normalized.length > 320 ? `${normalized.slice(0, 317)}...` : normalized
}

function formatPromptHistoryEntry(
  entry: SessionHistoryPageEntry,
  tools: Map<string, ToolTranscriptUpdate>,
): string {
  if (!entry?.entry || typeof entry.entry.text !== "string") return ""
  const text = entry.entry.text.trim()
  if (!text) return ""
  if (entry.entry.kind === "provider_output") return text
  if (entry.entry.kind !== "provider_tool") return `[${entry.entry.kind}] ${text}`

  const parsed = parseToolTranscriptUpdate(entry.entry.text)
  if (!parsed) return `[${entry.entry.kind}] ${text}`

  const merged = mergeToolTranscriptUpdate(tools.get(parsed.id) ?? null, parsed)
  tools.set(parsed.id, merged)
  return formatToolTranscriptUpdate(merged)
}
