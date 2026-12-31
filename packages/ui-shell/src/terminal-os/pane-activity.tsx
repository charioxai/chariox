// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { OpenArea } from "../design-system/OpenArea.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { createContext, memo, useContext, useEffect, useRef, useState, type ReactNode } from "react"
import { useCompact } from "./use-compact.js"
import { ActionControl } from "./action-control.js"
import { useAgentPaneCommands } from "./agent-pane-commands.js"
import { Icon } from "./icon.js"
import { Overlay } from "./overlay.js"
import { formatWaitAge, formatWaitClock, isSubAgentWait, livenessWithoutSubAgents, runningStepWaitNote, waitReasonText, waitTaskDisplayName, type AgentRef, type Navigator, type RoomAgent, type RoomLiveness, type RoomSession, type RoomWaitEvent } from "@chariox/terminal-domain"
import type { ActivityStatus } from "./activity-run.js"
import { disclose } from "./use-pane-scroll.js"
import { formatElapsed, usePaneNow, type RunTime } from "./pane-tick.js"
import { useStore } from "./use-store.js"
import { useKernelUnreachable } from "./kernel-unreachable.js"
import { useActionFailureNotice } from "./data/data-context.js"
import { formatRollbackReason, useAction } from "./data/use-action.js"
import { reportUiError } from "./ui-error.js"

// Consecutive calls leave a run idle for a moment between them; its running look stays through that gap instead of blinking off and on.
function useSteadyStatus(status: ActivityStatus): ActivityStatus {
  const [shown, setShown] = useState(status)
  useEffect(() => {
    if (status === "running" || shown !== "running") { setShown(status); return }
    const timer = setTimeout(() => setShown(status), 400)
    return () => clearTimeout(timer)
  }, [status])
  return status === "running" ? status : shown
}

/** The agent's workspace folder: paths inside it read as relative names, as the person knows them. */
export const PaneWorkspaceContext = createContext<string | undefined>(undefined)

// The kernel stores a prompt's attached file as <dir>/chariox-terminal-prompt-attachments/<session>/<agent>/<ms>-<index>-<name>.
const ATTACHED_FILE = /(?:\/[^\s/]+)*\/chariox-terminal-prompt-attachments\/[^\s/]+\/[^\s/]+\/\d+-\d+-([^\s/]+)/g

/** `text` with every path inside `root` written relative to it, and a file the person attached named as they named it. */
export function workspaceRelative(text: string, root: string | undefined): string {
  const base = root?.replace(/\/+$/, "")
  const named = text.replace(ATTACHED_FILE, "$1")
  return base && base.startsWith("/") ? named.split(`${base}/`).join("") : named
}

/** The workspace-relative form of `text` in this pane. */
export const useWorkspaceRelative = (text: string) => workspaceRelative(text, useContext(PaneWorkspaceContext))

const stateClass = (status: ActivityStatus) => status === "running" ? " live" : status === "failed" ? " failed" : ""
const hintTitle = (hint: string | undefined, shown: string, root: string | undefined) => { const text = hint ? workspaceRelative(hint, root) : undefined; return text && text !== shown ? text : undefined }

/** A thought, or a call whose result is shown in place (a plan, a picture): what it ran and returned is never folded away. `onShow` fires when the row is shown and again when its content becomes loadable (a live call stored as a blob). */
export const ActivityRow = memo(function ActivityRow({ title, hint, status: reported, time, onShow, children }: { readonly title: string; readonly hint?: string | undefined; readonly status: ActivityStatus; readonly time?: RunTime | undefined; readonly onShow?: () => void; readonly children?: ReactNode }) {
  const status = useSteadyStatus(reported)
  const root = useContext(PaneWorkspaceContext)
  const { liveness } = useContext(PaneWaitContext)
  const elapsed = useLineTime(status, time, false)
  const waiting = reported === "running" && liveness !== undefined
  const stepNow = usePaneNow(waiting)
  const waitNote = waiting ? runningStepWaitNote(liveness, stepNow) : undefined
  const shown = workspaceRelative(title, root)
  const loadable = onShow !== undefined
  useEffect(() => { onShow?.() }, [loadable])
  return <section className={`ap-step${stateClass(status)}`}>
    <div className="ap-step-row">
      <span className="ap-what" title={hintTitle(hint, shown, root)}>{shown}{status === "failed" || status === "stopped" ? <span className="sr-only"> ({status})</span> : null}</span>
      {elapsed !== null ? <span className="ap-clock-time">{elapsed}</span> : null}
      {waitNote ? <span className="ap-meta-text" data-step-wait>{waitNote}</span> : null}
    </div>
    {children ? <div className="ap-step-body">{children}</div> : null}
  </section>
})

/** Who keeps which call and run rows a person opened: the Room session, so they stay open through re-renders, older history paged in and a pane drawn again. */
export const PaneOpenRowsContext = createContext<object | null>(null)
const openRows = new WeakMap<object, Set<string>>()

function useOpenRows(): Set<string> | null {
  const owner = useContext(PaneOpenRowsContext)
  return owner ? openRows.get(owner) ?? openRows.set(owner, new Set()).get(owner)! : null
}

function useOpenRow(id: string): readonly [boolean, (open: boolean) => void] {
  const rows = useOpenRows()
  const [open, setOpen] = useState(() => rows?.has(id) === true)
  return [open, next => { if (next) rows?.add(id); else rows?.delete(id); setOpen(next) }]
}

// A running line counts its time up live; a call opened after it finished says how long it ran, when that is known.
function useLineTime(status: ActivityStatus, time: RunTime | undefined, open: boolean): string | null {
  const running = status === "running" && time?.since !== undefined && time.until === undefined
  const now = usePaneNow(running)
  if (running) return formatElapsed(now - time.since!)
  return open && time?.since !== undefined && time.until !== undefined ? formatElapsed(time.until - time.since) : null
}

/** One tool call as its title on one line and a chevron; a click opens the call itself (what it ran and returned) in place, another closes it. `note` follows the title ("View live output"). */
/** The events and liveness the waiting agent of this pane is reporting, as the kernel lists them. */
export const PaneWaitContext = createContext<Pick<RoomAgent, "waitEvents" | "goalTaskIds" | "liveness">>({})

/** Row 1256: clear, unambiguous time text for one wait item: due/expected clock when a deadline is known
 *  (drops misleading "(1 d 15 h)" ages), or explicitly "waiting <age>" when elapsed-only. */
export function formatWaitItemTime(event: Pick<RoomWaitEvent, "kind" | "sinceMs" | "dueAtMs">, now: number, timeZone?: string): string | null {
  if (event.dueAtMs !== undefined) {
    return `${event.kind === "declared" ? "expected" : "due"} ${formatWaitClock(event.dueAtMs, now, timeZone)}`
  }
  if (event.sinceMs !== undefined) {
    return `waiting ${formatWaitAge(now - event.sinceMs)}`
  }
  return null
}

/** What the agent waits for, in plain words: "Waiting for check CI build (12 min) and 10 other events". */
export function waitSentence(events: readonly RoomWaitEvent[], now?: number): string {
  if (events.length === 0) return "Waiting"
  const first = events[0]!
  const age = now !== undefined && first.sinceMs !== undefined ? ` (${formatWaitAge(now - first.sinceMs)})` : ""
  const label = backgroundLabel(first)
  if (events.length === 1) return `Waiting for ${label}${age}`
  return `Waiting for ${label}${age} and ${events.length - 1} other ${events.length === 2 ? "event" : "events"}`
}

/** Clean task name for the Waiting row; a background command notes ", in background" so it never reads as a stuck foreground command (row 1282). */
function backgroundLabel(event: RoomWaitEvent): string {
  const name = waitTaskDisplayName({ kind: event.kind ?? "source", label: event.label })
  return event.kind === "background_command" ? `${name}, in background` : name
}

/** Whether `liveness` shows a live elapsed age that needs the shared 1-second clock. */
export function livenessNeedsClock(liveness: RoomLiveness | undefined): boolean {
  if (!liveness) return false
  if (liveness.stalled) return liveness.lastActivityAtMs !== undefined
  if (liveness.events.length > 0) return true
  const on = liveness.waitingOn
  if (!on || on.kind === "provider") return false
  return (on.kind !== "timer" && on.kind !== "declared") || on.dueAtMs === undefined
}

/** Collapsed Waiting row already begins with "Waiting for …", so elapsed-only time omits the repeated "waiting" word. */
function formatWaitSummaryTime(event: Pick<RoomWaitEvent, "kind" | "sinceMs" | "dueAtMs">, now: number, timeZone?: string): string | null {
  if (event.dueAtMs !== undefined) {
    return `${event.kind === "declared" ? "expected" : "due"} ${formatWaitClock(event.dueAtMs, now, timeZone)}`
  }
  if (event.sinceMs !== undefined) {
    return formatWaitAge(now - event.sinceMs)
  }
  return null
}

/** Whether TranscriptWaitRow renders a live Waiting row for this agent (shared with AgentPane so the TurnClock pill never doubles above it). */
export function transcriptWaitActive(
  events: readonly RoomWaitEvent[],
  liveness: RoomLiveness | undefined,
  stops: { readonly waits: readonly string[]; readonly wakes: readonly string[] },
  now: number,
): boolean {
  const taskEvents = events.filter(event => !isSubAgentWait(event))
  const taskLiveness = livenessWithoutSubAgents(liveness)
  const shown = taskEvents.filter(event =>
    !stops.waits.includes(`${event.taskId}@${event.waitStartedAtMs}`)
    && !(event.cancelWakeId !== undefined && stops.wakes.includes(event.cancelWakeId)),
  )
  if (taskEvents.length > 0 && shown.length === 0) return false
  const hasListed = shown.length > 0 || (taskEvents.length === 0 && (taskLiveness?.events.length ?? 0) > 0)
  return hasListed || taskLiveness?.stalled === true || waitReasonText(taskLiveness, now) !== undefined
}

/** Row 1256 / Row 2725: unified "Waiting for <name> (<time>) and N more" summary for the transcript Waiting row. */
function waitSummarySentence(events: readonly RoomWaitEvent[], now: number): string {
  if (events.length === 0) return "Waiting"
  const first = events[0]!
  const when = formatWaitSummaryTime(first, now)
  const suffix = when ? ` (${when})` : ""
  const label = backgroundLabel(first)
  if (events.length === 1) return `Waiting for ${label}${suffix}`
  return `Waiting for ${label}${suffix} and ${events.length - 1} more`
}

/** Row 1256 / Row 2725: the one Waiting row as the last line of the scrolling conversation inside `.agent-terminal`,
 *  styled like a running tool-call line. Holds only tasks (never `sub_agent` waits), always starts collapsed, grows
 *  naturally in the conversation when opened, and closes when leaving the pane. */
export const TranscriptWaitRow = memo(function TranscriptWaitRow({
  navigator,
  agent,
  events,
  liveness,
  goalTaskIds,
  session,
  readOnly = false,
  active = true,
  deskActive = true,
  ready = true,
}: {
  readonly navigator: Navigator
  readonly agent: AgentRef
  readonly events: readonly RoomWaitEvent[]
  readonly liveness: RoomLiveness | undefined
  readonly goalTaskIds?: readonly string[] | undefined
  readonly session: RoomSession
  readonly readOnly?: boolean
  readonly active?: boolean
  readonly deskActive?: boolean
  readonly ready?: boolean
}) {
  const [open, setOpen] = useState(false)
  const sectionRef = useRef<HTMLElement | null>(null)
  const stops = useStore(session.stops)
  const unreachable = useKernelUnreachable(navigator, agent.kernelId)
  const notifyFailure = useActionFailureNotice()
  const stopOne = useAction("waits.cancel-one", async (event: RoomWaitEvent) => {
    const result = event.cancelWakeId
      ? await session.cancelWake(event.cancelWakeId)
      : await session.cancelWait(event.taskId, event.waitStartedAtMs)
    if (!result.done) {
      reportUiError("waits.cancel-one", new Error(result.reason))
      notifyFailure?.(formatRollbackReason("Couldn’t stop wait", result.reason))
    }
  })
  // Count how many total waits (including sub-agents and cards) share each taskId@waitStartedAtMs,
  // so a wait without its own cancelWakeId never gets an X that would quietly stop another wait.
  const waitKeyCounts = new Map<string, number>()
  for (const event of events) {
    if (!event.taskId) continue
    const key = `${event.taskId}@${event.waitStartedAtMs}`
    waitKeyCounts.set(key, (waitKeyCounts.get(key) ?? 0) + 1)
  }
  // Row 2725: filter out sub-agent waits strictly by kind (`"sub_agent"`), never by label prefix.
  const taskEvents = events.filter(event => !isSubAgentWait(event))
  const taskLiveness = livenessWithoutSubAgents(liveness)
  const shown = taskEvents.filter(event =>
    !stops.waits.includes(`${event.taskId}@${event.waitStartedAtMs}`)
    && !(event.cancelWakeId !== undefined && stops.wakes.includes(event.cancelWakeId)),
  )
  // Optimistic removal (UI-OPTIMISTIC-01): when the person stopped every task event in `taskEvents`, do not fall back to stale `liveness.events`.
  const allStoppedOptimistically = taskEvents.length > 0 && shown.length === 0
  const fallbackEvents: readonly RoomWaitEvent[] = taskEvents.length === 0 && taskLiveness?.events.length
    ? taskLiveness.events.map((event, index) => ({ id: event.id ?? `liveness-${index}:${event.kind}:${event.label}:${event.sinceMs}`, label: event.label, kind: event.kind, sinceMs: event.sinceMs, ...(event.dueAtMs !== undefined ? { dueAtMs: event.dueAtMs } : {}), taskId: "", waitStartedAtMs: 0 }))
    : []
  const listed = shown.length > 0 ? shown : fallbackEvents
  const needsClock = !allStoppedOptimistically && (shown.some(event => event.dueAtMs === undefined && event.sinceMs !== undefined) || livenessNeedsClock(taskLiveness))
  const now = usePaneNow(needsClock)
  // A silent tool call has a reason only once it is quiet for long enough, so this asks with the present time.
  const activeWait = !allStoppedOptimistically && (listed.length > 0 || taskLiveness?.stalled === true || waitReasonText(taskLiveness, now) !== undefined)
  const paneVisible = active && deskActive
  const seenWaitKeysRef = useRef<Set<string>>(new Set())
  const currentWaitKeys = listed.map(event => event.id || `${event.taskId}@${event.waitStartedAtMs}:${event.label}`)
  const waitKeysSig = currentWaitKeys.join("\0")
  // Always collapse when waits end, when a new wait arrives, when leaving the pane, switching agents/Rooms, or reconnecting.
  useEffect(() => {
    const prev = seenWaitKeysRef.current
    const hasNewWait = currentWaitKeys.some(key => !prev.has(key))
    seenWaitKeysRef.current = new Set(currentWaitKeys)
    if (hasNewWait) {
      setOpen(false)
    }
  }, [waitKeysSig])
  const canExpand = listed.length > 1
  useEffect(() => {
    if (!activeWait || !paneVisible || !ready || unreachable || !canExpand) {
      setOpen(false)
    }
  }, [activeWait, paneVisible, ready, unreachable, canExpand])
  useEffect(() => {
    seenWaitKeysRef.current = new Set()
    setOpen(false)
  }, [agent.kernelId, agent.sessionId, agent.agentId])
  useEffect(() => {
    if (!open) return
    const doc = sectionRef.current?.ownerDocument ?? (typeof document !== "undefined" ? document : null)
    if (!doc) return
    const onVisibility = () => {
      if (doc.hidden) {
        setOpen(false)
      }
    }
    doc.addEventListener("visibilitychange", onVisibility)
    return () => doc.removeEventListener("visibilitychange", onVisibility)
  }, [open])
  if (!activeWait) return null
  const stalledOnly = listed.length === 0 && taskLiveness?.stalled === true
  const summary = stalledOnly
    ? (waitReasonText(taskLiveness, now) ?? "stalled: no provider activity")
    : listed.length > 0
      ? waitSummarySentence(listed, now)
      : (waitReasonText(taskLiveness, now) ?? "Waiting")
  // Only show an X when that wait can be stopped by itself (never a card, goal, liveness-only fallback, or shared wait without cancelWakeId).
  const canStopAlone = (event: RoomWaitEvent): boolean => {
    if (readOnly || unreachable) return false
    if (event.kind === "card") return false
    if (event.taskId && goalTaskIds?.includes(event.taskId)) return false
    if (event.cancelWakeId) return true
    if (!event.taskId || event.sharesWaitWithCard) return false
    return (waitKeyCounts.get(`${event.taskId}@${event.waitStartedAtMs}`) ?? 0) === 1
  }
  const firstWait = !stalledOnly && listed.length > 0 ? listed[0]! : null
  const firstWaitTime = firstWait ? formatWaitSummaryTime(firstWait, now) : null
  const moreCount = firstWait && listed.length > 1 ? listed.length - 1 : 0
  const singleStoppable = !canExpand && firstWait !== null && canStopAlone(firstWait) ? firstWait : null
  const singleStopName = singleStoppable ? waitTaskDisplayName({ kind: singleStoppable.kind ?? "source", label: singleStoppable.label }) : ""
  return (
    <section ref={sectionRef} className={`ap-step ap-wait ap-wait-row${stalledOnly ? " ap-wait-stalled" : " live"}`} data-wait-row data-wait-reason={stalledOnly ? "stalled" : "waiting"}>
      <div className="ap-step-row" role={canExpand ? undefined : "status"}>
        {canExpand ? (
          <OpenArea className="ap-wait-toggle" aria-expanded={open} onClick={() => setOpen(value => !value)}>
            {firstWait ? (
              <span className="ap-what ap-wait-summary" title={summary}>
                <span className="ap-wait-primary">{`Waiting for ${backgroundLabel(firstWait)}`}</span>
                {firstWaitTime ? <span className={`ap-wait-due${moreCount > 0 ? " ap-wait-due-optional" : ""}`}>{` (${firstWaitTime})`}</span> : null}
                {moreCount > 0 ? <span className="ap-wait-more">{` and ${moreCount} more`}</span> : null}
              </span>
            ) : (
              <span className="ap-what" title={summary}>{summary}</span>
            )}
            <Icon name="chevron" />
          </OpenArea>
        ) : firstWait ? (
          <span className="ap-what ap-wait-summary" title={summary}>
            <span className="ap-wait-primary">{`Waiting for ${backgroundLabel(firstWait)}`}</span>
            {firstWaitTime ? <span className="ap-wait-due">{` (${firstWaitTime})`}</span> : null}
          </span>
        ) : (
          <span className="ap-what" title={summary}>{summary}</span>
        )}
        {singleStoppable ? (
          <ActionControl action="agent.wait_cancel">
            <ToolbarButton className="work-icon-action work-delete ap-wait-stop" data-action="cancel-wait-event" label={`Stop ${singleStopName}`} data-tooltip="Stop this wait" disabled={stopOne.busy} onClick={event => { event.stopPropagation(); void stopOne.run(singleStoppable) }}>
              <Icon name="close" />
            </ToolbarButton>
          </ActionControl>
        ) : null}
      </div>
      {canExpand && open ? (
        <div className="ap-steps ap-wait-events">
          {listed.map(event => {
            const displayName = waitTaskDisplayName({ kind: event.kind ?? "source", label: event.label })
            const timeText = formatWaitItemTime(event, now)
            const goalOwned = Boolean(event.taskId && goalTaskIds?.includes(event.taskId))
            const stoppable = canStopAlone(event)
            const why = !stoppable
              ? (goalOwned ? "stop the goal to end" : "ends when it finishes")
              : null
            const meta = [timeText, why].filter(Boolean).join(" · ")
            return (
              <div key={event.id} className="ap-wait-item" data-wait-event={event.id}>
                <span className="ap-wait-item-main">
                  <span className="ap-wait-item-label" title={displayName}>{displayName}</span>
                  {meta ? <span className="ap-wait-item-time">{meta}</span> : null}
                </span>
                {stoppable ? (
                  <ActionControl action="agent.wait_cancel">
                    <ToolbarButton className="work-icon-action work-delete ap-wait-stop" data-action="cancel-wait-event" label={`Stop ${displayName}`} data-tooltip="Stop this wait" disabled={stopOne.busy} onClick={() => { void stopOne.run(event) }}>
                      <Icon name="close" />
                    </ToolbarButton>
                  </ActionControl>
                ) : (
                  <span className="ap-wait-stop-spacer" aria-hidden="true" />
                )}
              </div>
            )
          })}
        </div>
      ) : null}
    </section>
  )
})

/** An x that asks first: removing a wait, or one event of it, ends it in the kernel. */
const RemoveX = memo(function RemoveX({ question, reason, action, onConfirm }: { readonly question: string; readonly reason: string; readonly action: string; readonly onConfirm: () => void }) {
  const compact = useCompact()
  const [confirming, setConfirming] = useState(false)
  return <>
    <ActionControl action="agent.wait_cancel"><ToolbarButton className="work-icon-action ap-wait-stop" data-action={action} label={`Remove: ${reason}`} data-tooltip="Remove" onClick={event => { event.stopPropagation(); setConfirming(true) }}><Icon name="close" /></ToolbarButton></ActionControl>
    {confirming ? <Overlay label="Remove wait" className="app-popup window-close-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={() => setConfirming(false)}>
      <div className="app-popup-body" data-wait-removal>
        <p>{question} {reason}</p>
        <div className="dialog-actions">
          <ActionControl action="agent.wait_cancel"><ActionButton kind="secondary" data-autofocus data-action="keep-wait" onClick={() => setConfirming(false)}>Cancel</ActionButton></ActionControl>
          <ActionControl action="agent.wait_cancel"><ActionButton kind="danger" data-solid="true" data-action="remove-wait" onClick={() => { setConfirming(false); onConfirm() }}>Remove</ActionButton></ActionControl>
        </div>
      </div>
    </Overlay> : null}
  </>
})

/**
 * The kernel's row for an agent's wait: one plain line saying what would wake the agent, and an x where a call has its
 * chevron that removes the whole wait. A goal wait keeps its details available down to its last event. The kernel names which events can be removed independently.
 * It is no tool call: nothing in it is a tool's output.
 */
export const WaitLine = memo(function WaitLine({ title, hint, status: reported, events: rawEvents, goalOwned, onRemoveAll, onRemoveEvent }: { readonly title: string; readonly hint?: string | undefined; readonly status: ActivityStatus; readonly events: readonly RoomWaitEvent[]; readonly goalOwned: boolean; readonly onRemoveAll?: () => void; readonly onRemoveEvent?: (event: RoomWaitEvent) => void }) {
  const events = rawEvents.filter(event => !isSubAgentWait(event))
  const subAgentOnly = rawEvents.length > 0 && events.length === 0
  const status = useSteadyStatus(reported)
  const root = useContext(PaneWorkspaceContext)
  const [open, setOpen] = useState(false)
  const running = status === "running" && !subAgentOnly
  const now = usePaneNow(running && events.length > 0)
  const words = running && events.length > 0 ? waitSentence(events, now) : workspaceRelative(title, root)
  const phone = useCompact()
  // Row 2725: never expand a 1-task wait (including on phone width) and never render a row for sub-agent-only waits.
  const listed = running && (goalOwned || events.length > 1)
  const waitKeysSig = events.map(event => event.id).join("\0")
  useEffect(() => {
    setOpen(false)
  }, [listed, waitKeysSig])
  const stop = !goalOwned && onRemoveAll && running ? <RemoveX question="Remove this wait?" reason={words} action="cancel-wait" onConfirm={onRemoveAll} /> : null
  const list = events.length > 0 && <ul className="ap-wait-events">{events.map(event => <li key={event.id} className="ap-step-row" data-wait-event={event.id}>
    <span className="ap-what">{event.label}</span>
    {event.cancelWakeId && onRemoveEvent ? <RemoveX question="Remove this event?" reason={event.label} action="cancel-wait-event" onConfirm={() => onRemoveEvent(event)} /> : !goalOwned && <span className="ap-wait-why">Ends when it finishes, or with the whole wait</span>}
  </li>)}</ul>
  const detail = <>{list}{goalOwned && <p className="ap-wait-why">Stop the goal to end this wait.</p>}</>
  const section = useRef<HTMLElement | null>(null)
  useAgentPaneCommands(section, envelope => {
    if (!listed || envelope.command.kind !== "disclosure" || envelope.handled) return
    if (envelope.command.target && !words.toLowerCase().includes(envelope.command.target.toLowerCase())) return
    // Row 2725: nothing but the person's own click opens a Waiting list; commands may only collapse it.
    if (envelope.command.action !== "collapse") return
    setOpen(false)
    envelope.handled = true
    envelope.detail = { expanded: false, target: words }
  })
  if (subAgentOnly) return null
  return <section ref={section} className="ap-step ap-wait">
    <div className="ap-step-row">
      {listed
        ? <ActionControl action="pane.disclosure"><button type="button" className="ap-what ap-wait-what" aria-expanded={open} title={hintTitle(hint, words, root)} onClick={() => setOpen(!open)}>{words}</button></ActionControl>
        : <span className="ap-what" title={hintTitle(hint, words, root)}>{words}</span>}
      {(!phone || !listed) && stop}
    </div>
    {listed && open && (phone
      ? <Overlay label="Wait" className="app-popup work-editor-popup" layer="app-popup-layer" deferFocus="after-transition" onClose={() => setOpen(false)}>
          <div className="app-popup-body" data-wait-detail><p>{words}</p>{detail}{stop}</div>
        </Overlay>
      : detail)}
  </section>
})

export const CallRow = memo(function CallRow({ id, title, note, hint, status: reported, time, onOpen, always, children }: { readonly id: string; readonly title: string; readonly note?: string | undefined; readonly hint?: string | undefined; readonly status: ActivityStatus; readonly time?: RunTime; readonly onOpen?: () => void; readonly always?: ReactNode; readonly children: ReactNode }) {
  const status = useSteadyStatus(reported)
  const root = useContext(PaneWorkspaceContext)
  const { liveness } = useContext(PaneWaitContext)
  const [open, setOpen] = useOpenRow(id)
  const elapsed = useLineTime(status, time, open)
  const waiting = reported === "running" && liveness !== undefined
  const stepNow = usePaneNow(waiting)
  const waitNote = waiting ? runningStepWaitNote(liveness, stepNow) : undefined
  const loadable = onOpen !== undefined
  const shown = workspaceRelative(title, root)
  const section = useRef<HTMLElement | null>(null)
  useEffect(() => { if (open) onOpen?.() }, [open, loadable])
  useAgentPaneCommands(section, envelope => {
    if (envelope.command.kind !== "disclosure" || envelope.handled) return
    if (envelope.command.target && envelope.command.target !== id && !title.toLowerCase().includes(envelope.command.target.toLowerCase())) return
    const next = envelope.command.action === "expand" ? true : envelope.command.action === "collapse" ? false : !open
    setOpen(next)
    envelope.handled = true
    envelope.detail = { id, expanded: next }
  })
  return <section ref={section} className={`ap-step${stateClass(status)}`}>
    <ActionControl action="pane.disclosure"><OpenArea className="ap-step-row" aria-expanded={open} onClick={event => { disclose(event.currentTarget); setOpen(!open) }}>
      <span className="ap-what" title={hintTitle(hint, shown, root)}>{shown}{status === "failed" || status === "stopped" ? <span className="sr-only"> ({status})</span> : null}</span>
      {elapsed !== null ? <span className="ap-clock-time">{elapsed}</span> : null}
      {waitNote ? <span className="ap-meta-text" data-step-wait>{waitNote}</span> : null}
      {note ? <span className="ap-meta-text">{note}</span> : null}
      <Icon name="chevron" />
    </OpenArea></ActionControl>
    {open || always ? <div className="ap-step-body">{open ? children : null}{always}</div> : null}
  </section>
})

/**
 * Consecutive tool calls. Several are one line that says in words what they did, and while one runs which; a click lists their titles.
 * One call is just its own row. The calls keep their place in the page as the run grows, and a call opened before the run formed keeps it open.
 */
export const CallRun = memo(function CallRun({ id, label, status: reported, since, calls, children }: { readonly id: string; readonly label: string | null; readonly status: ActivityStatus; /** When its earliest running call started. */ readonly since?: number | undefined; readonly calls: readonly string[]; readonly children: ReactNode }) {
  const status = useSteadyStatus(reported)
  const { liveness } = useContext(PaneWaitContext)
  const elapsed = useLineTime(status, { since, until: undefined }, false)
  const waiting = reported === "running" && liveness !== undefined
  const stepNow = usePaneNow(waiting)
  const waitNote = waiting ? runningStepWaitNote(liveness, stepNow) : undefined
  const rows = useOpenRows()
  const [open, setOpen] = useOpenRow(id)
  const grouped = label !== null
  const [wasGrouped, setWasGrouped] = useState(grouped)
  if (grouped !== wasGrouped) {
    setWasGrouped(grouped)
    if (grouped && calls.some(call => rows?.has(call))) setOpen(true)
  }
  const what = useWorkspaceRelative(label ?? "")
  const section = useRef<HTMLElement | null>(null)
  useAgentPaneCommands(section, envelope => {
    if (!grouped || envelope.command.kind !== "disclosure" || envelope.handled) return
    if (envelope.command.target && envelope.command.target !== id && !what.toLowerCase().includes(envelope.command.target.toLowerCase())) return
    const next = envelope.command.action === "expand" ? true : envelope.command.action === "collapse" ? false : !open
    setOpen(next)
    envelope.handled = true
    envelope.detail = { id, expanded: next }
  })
  return <section ref={section} className={grouped ? `ap-step ap-run${stateClass(status)}` : "ap-call"}>
    {grouped ? <ActionControl action="pane.disclosure"><OpenArea className="ap-step-row" aria-expanded={open} onClick={event => { disclose(event.currentTarget); setOpen(!open) }}>
      <span className="ap-what">{what}{status === "failed" || status === "stopped" ? <span className="sr-only"> ({status})</span> : null}</span>
      {elapsed !== null ? <span className="ap-clock-time">{elapsed}</span> : null}
      {waitNote ? <span className="ap-meta-text" data-step-wait>{waitNote}</span> : null}
      <Icon name="chevron" />
    </OpenArea></ActionControl> : null}
    {grouped && !open ? null : <div className="ap-steps">{children}</div>}
  </section>
})
