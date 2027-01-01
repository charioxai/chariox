// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useRef, type ReactNode } from "react"
import { lastActivityText, liveActivityStep, runningStepWaitNote, type RoomLiveness, type SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { formatSentAt, formatTurnDuration } from "@chariox/terminal-domain/dist/transcript/turn-line.js"
import { Icon } from "./icon.js"
import { useWorkspaceRelative } from "./pane-activity.js"
import { usePaneNow } from "./pane-tick.js"
export {
  OpenAccountsContext,
  OpenAppContext,
  OpenAssistantContext,
  OpenCallAgentRemedyContext,
  OpenContactsContext,
  OpenMachinesRowContext,
  OpenMessagesContext,
  OpenPhoneContext,
  OpenSoftwareUpdateContext,
  type OpenAppItem,
} from "./open-surface-contexts.js"

export function workedTime(milliseconds: number): string {
  const seconds = Math.max(0, Math.floor(milliseconds / 1000))
  return seconds >= 60 ? `${Math.floor(seconds / 60)}m ${seconds % 60}s` : `${seconds}s`
}

const ClockIcon = () => <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><circle cx="12" cy="12" r="9" /><path d="M12 7v5l3 2" /></svg>

/** What a settled turn says after the send time, as the classic transcript does. */
function settledText(turn: SessionHistoryOutlineTurn): string {
  const timed = typeof turn.completed_at_ms === "number"
  const took = timed ? ` after ${formatTurnDuration(Math.max(0, turn.completed_at_ms! - turn.started_at_ms))}` : ""
  if (turn.lifecycle === "failed") return `failed${took}`
  if (turn.lifecycle === "cancelled") return `cancelled${took}`
  return timed ? `worked for ${formatTurnDuration(Math.max(0, turn.completed_at_ms! - turn.started_at_ms))}` : ""
}

/** The classic line under a prompt: a clock, then its words. */
export const TurnMeta = memo(function TurnMeta({ children }: { readonly children: ReactNode }) {
  return <div className="ap-info"><div className="ap-meta"><ClockIcon />{children}</div></div>
})

/** The line under a prompt: when it was sent and, once settled, how long it took; nothing of what the turn did, which shows in full below it. */
export const PaneTurnInfo = memo(function PaneTurnInfo({ turn, steered = false, unconfirmedSteer = false, hideFailure = false, onEdit }: { readonly turn: SessionHistoryOutlineTurn; /** Whether this prompt was steered into a running turn (never show "worked for 0s"). */ readonly steered?: boolean; /** True when a turn-root steered prompt was followed by an unconfirmed-delivery note (omit both "delivered into turn" and "worked for 0s"). */ readonly unconfirmedSteer?: boolean; /** True when the turn's failure was superseded because work moved on (omit "failed after ..."). */ readonly hideFailure?: boolean; /** Puts the turn's prompt back into the Prompt bar. */ readonly onEdit?: () => void }) {
  const live = turn.lifecycle === "open"
  const sent = `sent at ${formatSentAt(turn.started_at_ms)}`
  const omitFailure = turn.lifecycle === "failed" && (hideFailure || turn.outcome?.kind === "usage_limit")
  const settled = live || unconfirmedSteer || omitFailure ? "" : steered ? "delivered into turn" : settledText(turn)
  return <div className="ap-info">
    <div className="ap-meta">
      <ClockIcon />
      {/* A running turn says what it does in its status at its end; this line only says when it was sent. */}
      <span className="ap-meta-text" data-tooltip={settled ? `${sent}, ${settled}` : sent} data-tooltip-overflow="">{sent}</span>
      {settled ? <span className="ap-meta-text">{settled}</span> : null}
      {onEdit ? <ToolbarButton className="ap-edit" data-action="edit-prompt" label="Edit and resend" data-tooltip="Edit and resend" onClick={event => { event.stopPropagation(); onEdit() }}><Icon name="edit" /></ToolbarButton> : null}
    </div>
  </div>
})

/**
 * The running turn's live status at its end: what it is doing now and for how long, kept in view while the turn is.
 * `step`: the running call's title, or what the turn does between calls. `sinceMs`: when that status began, when it is not the turn's own start
 * (a card the turn waits on).
 */
export const TurnClock = memo(function TurnClock({ turn, step, sinceMs, liveness }: { readonly turn: SessionHistoryOutlineTurn | undefined; readonly step: string; readonly sinceMs?: number | undefined; /** The kernel's liveness of this agent: current tool/wait/stall, and how long the provider has been quiet. */ readonly liveness?: RoomLiveness | undefined }) {
  const ticking = turn?.lifecycle === "open"
  const now = usePaneNow(ticking)
  const activeStep = step === "Working" ? (liveActivityStep(liveness) ?? step) : step
  const shownStep = useWorkspaceRelative(activeStep)
  if (turn?.lifecycle !== "open") return null
  if (step !== "Stopping…" && liveness?.waitingOn?.kind === "provider" && liveness.waitingOn.resource === "disk") {
    // A follow-up can reach the transcript before its activity snapshot.
    if (liveness.waitingOn.sinceMs < turn.started_at_ms) return null
    const waiting = liveness.waitingOn.detail
      ? "This computer’s disk is full, so keep Chariox running until it saves the answer automatically when space is available."
      : "This computer’s disk is full, so Chariox will keep the answer and save it automatically when space is available."
    return <div className="ap-clock" role="status">{waiting}</div>
  }
  const quiet = lastActivityText(liveness, now) ?? (liveness?.waitingOn?.kind === "tool" ? runningStepWaitNote(liveness, now) : undefined)
  return <div className="ap-clock" aria-hidden="true" data-stalled={liveness?.stalled ? "true" : undefined}>
    <span className="ap-clock-step">{shownStep}</span>
    <span className="ap-clock-time">{formatTurnDuration(Math.max(0, now - (sinceMs ?? turn.started_at_ms)))}</span>
    {quiet ? <span className="ap-clock-quiet" data-clock-quiet>{quiet}</span> : null}
  </div>
})

/** Row 2468: live working clock shown when an agent is continuing work between settled turns (e.g. tool reload). */
export const ContinuingClock = memo(function ContinuingClock({ sinceMs }: { readonly sinceMs?: number | undefined }) {
  const startedRef = useRef<number>(sinceMs ?? Date.now())
  const start = sinceMs ?? startedRef.current
  const now = usePaneNow(true)
  return <div className="ap-clock" role="status" data-continuing-indicator>
    <span className="ap-clock-step">Working</span>
    <span className="ap-clock-time">{formatTurnDuration(Math.max(0, now - start))}</span>
  </div>
})
