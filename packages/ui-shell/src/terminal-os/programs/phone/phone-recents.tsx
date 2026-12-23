// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import { ActionButton } from "../../../design-system/ActionButton.js"
import { memo } from "react"
import { type CallSnapshot, type CallTranscriptLine, type PhoneContact } from "@chariox/terminal-domain"
import { formatCallDuration, formatDialNumber, matchContactForNumber } from "@chariox/terminal-domain/phone"
import { Icon } from "../../icon.js"
import { formatRecentTimestamp } from "../../recent-timestamp.js"
import { CallTranscript } from "./call-transcript.js"
import { CallVoiceFallbackBanner } from "./call-voice-fallback-banner.js"

export type RecentsFilter = "all" | "missed"

/** Formats a recent call's timestamp with iOS-style relative day + time (Rows 1240 & 1408). */
export function formatRecentCallTimestamp(ms: number, nowMs: number = Date.now()): string {
  return formatRecentTimestamp(ms, nowMs) ?? ""
}

function callLabel(call: CallSnapshot): string {
  if (call.missed) return "Missed"
  const dir = call.direction === "inbound" ? "Incoming" : "Outgoing"
  if (call.answered_at_ms !== undefined && call.ended_at_ms !== undefined) {
    return `${dir} · ${formatCallDuration(call.answered_at_ms, call.ended_at_ms)}`
  }
  return dir
}

export const PhoneRecents = memo(function PhoneRecents({
  history,
  contacts,
  filter,
  busy,
  onInfo,
  nowMs,
  onFilterChange,
  onCall,
}: {
  readonly history: readonly CallSnapshot[]
  readonly contacts: readonly PhoneContact[]
  readonly filter: RecentsFilter
  readonly busy: boolean
  readonly onInfo: (entry: CallSnapshot) => void
  readonly nowMs?: number
  readonly onFilterChange: (filter: RecentsFilter) => void
  readonly onCall: (number: string) => void
}) {
  const shown = filter === "missed" ? history.filter(call => call.missed) : history
  const referenceNowMs = nowMs ?? Date.now()

  return (
    <div className="phone-surface" data-phone-recents>
      <div className="phone-list-toolbar">
        <div className="phone-filter-group" role="tablist" aria-label="Call log filter">
          <button
            type="button"
            role="tab"
            className="phone-tab"
            aria-selected={filter === "all"}
            data-recents-filter="all"
            onClick={() => onFilterChange("all")}
          >
            All
          </button>
          <button
            type="button"
            role="tab"
            className="phone-tab"
            aria-selected={filter === "missed"}
            data-recents-filter="missed"
            onClick={() => onFilterChange("missed")}
          >
            Missed
          </button>
        </div>
      </div>

      {shown.length === 0 ? (
        <p className="phone-empty" data-phone-recents-empty>
          {filter === "missed" ? "No missed calls." : "No recent calls."}
        </p>
      ) : (
        <div className="phone-list" role="list" aria-label="Recent calls">
          {shown.map(call => {
            const name = matchContactForNumber(call.number, contacts)?.name || call.contact_name
            const number = formatDialNumber(call.number)
            const title = name || number || "Unknown caller"
            const timestamp = formatRecentCallTimestamp(call.started_at_ms, referenceNowMs)
            return (
              <div key={call.call_id} className="phone-row" role="listitem" data-call-log-entry={call.call_id} data-missed={call.missed ? "true" : "false"}>
                <button
                  type="button"
                  className="phone-redial"
                  data-action="phone-call-back"
                  disabled={busy || !call.number}
                  aria-label={`Call ${title}, ${callLabel(call)}, ${timestamp}`}
                  onClick={() => onCall(call.number)}
                >
                  <span className="phone-row-main">
                    <span className="phone-row-title" data-missed={call.missed ? "true" : "false"}>{title}</span>
                    <small className="phone-row-sub">{callLabel(call)}{name && number ? ` · ${number}` : ""}</small>
                  </span>
                  <small className="phone-row-meta" data-call-log-time>{timestamp}</small>
                </button>
                <ToolbarButton
                  className="phone-recent-info"
                  data-action="phone-recent-info"
                  label={`Information about ${title}`}
                  onClick={() => onInfo(call)}
                >
                  <Icon name="info" />
                </ToolbarButton>
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
})

const rawAgentIdInSentence = /\bAgent\s+agent-[0-9a-f]{8,}(?:-[0-9a-f]+)*\b/gi
const rawAgentIdAtStart = /^agent-[0-9a-f]{8,}(?:-[0-9a-f]+)*\b/i
const rawAgentIdToken = /\bagent-[0-9a-f]{8,}(?:-[0-9a-f]+)*\b/gi

export function formatCallInstruction(raw: string | null | undefined): string | null {
  const trimmed = raw?.trim() ?? ""
  if (!trimmed) return null
  return trimmed
    .replace(rawAgentIdInSentence, "An agent")
    .replace(rawAgentIdAtStart, "An agent")
    .replace(rawAgentIdToken, "an agent")
}

function callHandlerLabel(call: CallSnapshot): string | null {
  switch (call.handler.kind) {
    case "agent": return "Handled by Agent"
    case "message_taker": return "Handled by Message taker"
    case "person": return "Handled by You"
    default: return null
  }
}

export const RecentNumberInfo = memo(function RecentNumberInfo({
  entry,
  contactName,
  lines = [],
  loaded = true,
  nowMs,
  onBack,
  onViewContact,
  onOpenVoiceSettings,
}: {
  readonly entry: CallSnapshot
  readonly contactName?: string | null
  readonly lines?: readonly CallTranscriptLine[]
  readonly loaded?: boolean
  readonly nowMs?: number
  readonly onBack: () => void
  readonly onViewContact?: () => void
  readonly onOpenVoiceSettings?: (() => void) | undefined
}) {
  const displayName = contactName?.trim() || entry.contact_name?.trim() || null
  const handlerText = callHandlerLabel(entry)
  const summary = entry.summary?.trim() || null
  const voiceFallback = entry.voice_fallback?.trim() || null
  const instruction = formatCallInstruction(entry.instruction?.trim() || (entry.handler.kind === "agent" ? entry.handler.instruction.trim() : ""))
  const hasContext = Boolean(summary || instruction || voiceFallback || lines.length > 0)

  return (
    <div className="phone-surface phone-recent-detail" data-recent-number-info>
      <div className="phone-list-toolbar">
        <ActionButton kind="secondary" data-phone-page-back onClick={onBack}>Back to Recents</ActionButton>
        {onViewContact ? (
          <ActionButton kind="secondary" data-action="phone-recent-view-contact" onClick={onViewContact}>View contact</ActionButton>
        ) : null}
      </div>
      <div className="phone-incall-head">
        {displayName ? <strong>{displayName}</strong> : null}
        <span>{formatDialNumber(entry.number) || "Unknown caller"}</span>
        <small className="phone-row-meta">{callLabel(entry)} · {formatRecentCallTimestamp(entry.started_at_ms, nowMs ?? Date.now())}</small>
        {handlerText ? <small className="phone-row-meta" data-call-detail-handler>{handlerText}</small> : null}
      </div>
      <CallVoiceFallbackBanner voiceFallback={voiceFallback} onOpenVoiceSettings={onOpenVoiceSettings} />
      {summary || instruction ? (
        <div className="phone-detail-card">
          {summary ? (
            <div className="phone-detail-section">
              <small className="phone-detail-label">Summary</small>
              <p className="phone-detail-text" data-call-detail-summary>{summary}</p>
            </div>
          ) : null}
          {instruction ? (
            <div className="phone-detail-section">
              <small className="phone-detail-label">Instructions</small>
              <p className="phone-detail-text" data-call-detail-instruction>{instruction}</p>
            </div>
          ) : null}
        </div>
      ) : null}
      {lines.length > 0 ? (
        <div className="phone-detail-section">
          <small className="phone-detail-label">Transcript</small>
          <CallTranscript lines={lines} label="Call transcript" />
        </div>
      ) : null}
      {loaded && !hasContext ? (
        <p className="phone-empty" data-call-detail-empty>No transcript or summary was saved for this call.</p>
      ) : null}
    </div>
  )
})
