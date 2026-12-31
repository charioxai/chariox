// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import { ActionButton } from "../../../design-system/ActionButton.js"
import { memo, useState } from "react"
import { describeCallEndCause, type CallSnapshot, type CallTranscriptLine, type PhoneContact } from "@chariox/terminal-domain"
import { formatCallDuration, formatDialNumber, matchContactForNumber } from "@chariox/terminal-domain/phone"
import { Icon } from "../../icon.js"
import { ListLoadFailed, resolveListLoadState } from "../../list-load-state.js"
import { LoadingMark } from "../../loading-mark.js"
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
  const described = describeCallEndCause(call)
  if (described && call.end_cause !== "no_answer") {
    return `Outgoing · ${described.listLabel}`
  }
  return dir
}

export const PhoneRecents = memo(function PhoneRecents({
  history,
  contacts,
  filter,
  busy,
  loaded,
  failed,
  onRetry,
  onInfo,
  nowMs,
  onFilterChange,
  onCall,
}: {
  readonly history: readonly CallSnapshot[]
  readonly contacts: readonly PhoneContact[]
  readonly filter: RecentsFilter
  readonly busy: boolean
  readonly loaded: boolean
  readonly failed: boolean
  readonly onRetry: () => void
  readonly onInfo: (entry: CallSnapshot) => void
  readonly nowMs?: number
  readonly onFilterChange: (filter: RecentsFilter) => void
  readonly onCall: (number: string) => void
}) {
  const shown = filter === "missed" ? history.filter(call => call.missed) : history
  const referenceNowMs = nowMs ?? Date.now()
  const listState = resolveListLoadState({
    hasItems: history.length > 0,
    loading: !loaded && !failed,
    failed,
  })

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

      {listState === "loading" ? (
        <LoadingMark data-phone-recents-loading="" data-deferred-loading="true" />
      ) : listState === "failed" ? (
        <ListLoadFailed
          message="Couldn’t load recent calls."
          onRetry={onRetry}
          className="phone-empty"
          retryAction="phone-recents-retry"
          wrapperProps={{ "data-phone-recents-error": "" }}
        />
      ) : listState === "empty" ? (
        <p className="phone-empty" data-phone-recents-empty>
          {filter === "missed" ? "No missed calls." : "No recent calls."}
        </p>
      ) : (
        <>
          {failed ? (
            <ListLoadFailed
              layout="inline"
              message="Couldn’t load recent calls."
              onRetry={onRetry}
              retryAction="phone-recents-retry"
              wrapperProps={{ "data-phone-recents-error": "" }}
            />
          ) : null}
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
        </>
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
  const did = call.direction === "outbound" ? "made" : "took"
  switch (call.handler.kind) {
    case "agent": return `Your agent ${did} this call`
    case "message_taker": return "The message taker took this call"
    case "person": return `You ${did} this call`
    default: return null
  }
}

/** Asks before a call is deleted; the answer cannot be undone. */
const DeleteCallConfirm = memo(function DeleteCallConfirm({ onCancel, onDelete }: {
  readonly onCancel: () => void
  readonly onDelete: () => Promise<void>
}) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const confirm = async () => {
    setBusy(true)
    setError(null)
    try {
      await onDelete()
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
      setBusy(false)
    }
  }
  return (
    <div className="phone-detail-card" role="group" aria-label="Delete this call?" data-call-delete-confirm>
      <strong>Delete this call?</strong>
      <p className="phone-detail-text">Deletes this call and its text. What an agent has already read stays in its conversation and with its service.</p>
      {error ? <p className="phone-detail-text phone-delete-error" role="alert">{error}</p> : null}
      <div className="phone-delete-actions">
        <button type="button" className="button-secondary" data-action="phone-delete-cancel" autoFocus disabled={busy} onClick={onCancel}>Cancel</button>
        <button type="button" className="button-danger" data-solid="true" data-action="phone-delete-confirm" disabled={busy} onClick={() => void confirm()}>{busy ? "Deleting…" : "Delete"}</button>
      </div>
    </div>
  )
})

export const RecentNumberInfo = memo(function RecentNumberInfo({
  entry,
  contactName,
  lines = [],
  loaded = true,
  nowMs,
  onBack,
  onViewContact,
  onDelete,
  onOpenVault,
  onOpenVoiceSettings,
}: {
  readonly entry: CallSnapshot
  readonly contactName?: string | null
  readonly lines?: readonly CallTranscriptLine[]
  readonly loaded?: boolean
  readonly nowMs?: number
  readonly onBack: () => void
  readonly onViewContact?: () => void
  readonly onDelete: () => Promise<void>
  readonly onOpenVault?: (() => void) | undefined
  readonly onOpenVoiceSettings?: (() => void) | undefined
}) {
  const [asking, setAsking] = useState(false)
  const displayName = contactName?.trim() || entry.contact_name?.trim() || null
  const handlerText = callHandlerLabel(entry)
  const summary = entry.summary?.trim() || null
  const voiceFallback = entry.voice_fallback?.trim() || null
  const instruction = formatCallInstruction(entry.instruction?.trim() || (entry.handler.kind === "agent" ? entry.handler.instruction.trim() : ""))

  return (
    <div className="phone-surface phone-recent-detail" data-recent-number-info>
      <div className="phone-list-toolbar">
        <ActionButton kind="secondary" data-phone-page-back onClick={onBack}>Back to Recents</ActionButton>
        {onViewContact ? (
          <ActionButton kind="secondary" data-action="phone-recent-view-contact" onClick={onViewContact}>View contact</ActionButton>
        ) : null}
        <button
          type="button"
          className="button-secondary phone-recent-delete"
          data-action="phone-delete-call"
          aria-label="Delete call"
          aria-expanded={asking}
          onClick={() => setAsking(value => !value)}
        >
          <Icon name="trash" />
        </button>
      </div>
      {asking ? <DeleteCallConfirm onCancel={() => setAsking(false)} onDelete={onDelete} /> : null}
      <div className="phone-incall-head">
        {displayName ? <strong>{displayName}</strong> : null}
        <span>{formatDialNumber(entry.number) || "Unknown caller"}</span>
        <small className="phone-row-meta">{callLabel(entry)} · {formatRecentCallTimestamp(entry.started_at_ms, nowMs ?? Date.now())}</small>
        {handlerText ? <small className="phone-row-meta" data-call-detail-handler>{handlerText}</small> : null}
      </div>
      {(() => {
        const described = describeCallEndCause(entry)
        return described && entry.end_cause !== "no_answer" ? (
          <div className="phone-detail-card" data-call-detail-end-reason>
            <p className="phone-detail-text">{described.detail}</p>
          </div>
        ) : null
      })()}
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
          <small className="phone-detail-label">Text of the call</small>
          <CallTranscript lines={lines} label="Text of the call" />
        </div>
      ) : null}
      {entry.text_locked ? (
        <div className="phone-empty" data-call-detail-locked={entry.text_locked}>
          <p>{entry.text_locked === "vault"
            ? "Unlock the Vault to read what was said."
            : "This text was locked with a Vault that is no longer here. It cannot be read."}</p>
          {entry.text_locked === "vault" && onOpenVault ? (
            <button type="button" className="button-secondary" data-action="phone-open-vault" onClick={onOpenVault}>Open Vault</button>
          ) : null}
        </div>
      ) : loaded && lines.length === 0 ? (
        <p className="phone-empty" data-call-detail-empty>No text was kept of this call.</p>
      ) : null}
    </div>
  )
})
