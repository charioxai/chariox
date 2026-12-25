// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { createContext, memo, type ReactNode } from "react"
import { formatSentAt, formatTurnDuration, lastActivityText, liveActivityStep, runningStepWaitNote, type CallAgentRemedy, type KernelId, type RoomLiveness, type SessionHistoryOutlineTurn } from "@chariox/terminal-domain"
import { Icon } from "./icon.js"
import { useWorkspaceRelative } from "./pane-activity.js"
import { usePaneNow } from "./pane-tick.js"

/** Opens Settings at a kernel's provider accounts, where a person signs a provider in again. */
export const OpenAccountsContext = createContext<((kernelId: KernelId) => void) | null>(null)
/** Opens the settings page that helps a machine's call agent take a call: Wi-Fi, the call agent itself, or its accounts. */
export const OpenCallAgentRemedyContext = createContext<((kernelId: KernelId, remedy: CallAgentRemedy) => void) | null>(null)
/** Opens Settings > Software Update for one machine (row 2135). */
export const OpenSoftwareUpdateContext = createContext<((kernelId: KernelId) => void) | null>(null)
/** Opens the Messages window on a kernel, optionally focused on a specific thread or pre-filled recipient number. */
export const OpenMessagesContext = createContext<((kernelId: KernelId, threadId?: string, peer?: string) => void) | null>(null)
/** Opens the Phone window on a kernel, optionally focused on a specific tab or pre-filling a dial number. */
export const OpenPhoneContext = createContext<((kernelId: KernelId, target?: string, callId?: string) => void) | null>(null)
/** Opens the Contacts window on a kernel, optionally previewing a `.vcf` file path for import. */
export const OpenContactsContext = createContext<((kernelId: KernelId, importPath?: string) => void) | null>(null)
/** What the notice that opens an App knows: the item it is about and the App's name as the notice shows it. */
export interface OpenAppItem {
  readonly itemId?: string | null
  readonly itemData?: unknown
  readonly appName?: string | null
}
/** Opens an installed App window on a kernel, optionally navigating to a specific item; returns false if unavailable. */
export const OpenAppContext = createContext<((kernelId: KernelId, appId: string, item?: OpenAppItem) => boolean | void) | null>(null)
/** Opens an Assistant thread on a kernel by its session id, returning false when no matching assistant is available. */
export const OpenAssistantContext = createContext<((kernelId: KernelId, sessionId: string | null) => boolean | void) | null>(null)
/** Opens the Machines window on the row of a command waiting for room, by its process id. */
export const OpenMachinesRowContext = createContext<((processId: string) => void) | null>(null)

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
export const PaneTurnInfo = memo(function PaneTurnInfo({ turn, steered = false, unconfirmedSteer = false, onEdit }: { readonly turn: SessionHistoryOutlineTurn; /** Whether this prompt was steered into a running turn (never show "worked for 0s"). */ readonly steered?: boolean; /** True when a turn-root steered prompt was followed by an unconfirmed-delivery note (omit both "delivered into turn" and "worked for 0s"). */ readonly unconfirmedSteer?: boolean; /** Puts the turn's prompt back into the Prompt bar. */ readonly onEdit?: () => void }) {
  const live = turn.lifecycle === "open"
  const sent = `sent at ${formatSentAt(turn.started_at_ms)}`
  const settled = live || unconfirmedSteer ? "" : steered ? "delivered into turn" : settledText(turn)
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
  const quiet = lastActivityText(liveness, now) ?? (liveness?.waitingOn?.kind === "tool" ? runningStepWaitNote(liveness, now) : undefined)
  return <div className="ap-clock" aria-hidden="true" data-stalled={liveness?.stalled ? "true" : undefined}>
    <span className="ap-clock-step">{shownStep}</span>
    <span className="ap-clock-time">{formatTurnDuration(Math.max(0, now - (sinceMs ?? turn.started_at_ms)))}</span>
    {quiet ? <span className="ap-clock-quiet" data-clock-quiet>{quiet}</span> : null}
  </div>
})
