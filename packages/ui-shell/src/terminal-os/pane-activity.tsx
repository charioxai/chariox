// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react"
import { useCompact } from "./use-compact.js"
import { ActionControl } from "./action-control.js"
import { useAgentPaneCommands } from "./agent-pane-commands.js"
import { Icon } from "./icon.js"
import { Overlay } from "./overlay.js"
import { formatWaitAge, runningStepWaitNote, waitReasonText, type RoomAgent, type RoomLiveness, type RoomWaitEvent } from "@chariox/terminal-domain"
import type { ActivityStatus } from "./activity-run.js"
import { disclose } from "./use-pane-scroll.js"
import { formatElapsed, usePaneNow, type RunTime } from "./pane-tick.js"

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
export function ActivityRow({ title, hint, status: reported, onShow, children }: { readonly title: string; readonly hint?: string | undefined; readonly status: ActivityStatus; readonly onShow?: () => void; readonly children?: ReactNode }) {
  const status = useSteadyStatus(reported)
  const root = useContext(PaneWorkspaceContext)
  const shown = workspaceRelative(title, root)
  const loadable = onShow !== undefined
  useEffect(() => { onShow?.() }, [loadable])
  return <section className={`ap-step${stateClass(status)}`}>
    <div className="ap-step-row">
      <span className="ap-what" title={hintTitle(hint, shown, root)}>{shown}{status === "failed" || status === "stopped" ? <span className="sr-only"> ({status})</span> : null}</span>
    </div>
    {children ? <div className="ap-step-body">{children}</div> : null}
  </section>
}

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

/** What the agent waits on, in the kernel's words: "Waiting on sub-agent sub-agent-1 (12 min) and 10 other events". The age shows when the kernel gave the event's start. */
export function waitSentence(events: readonly RoomWaitEvent[], now?: number): string {
  if (events.length === 0) return "Waiting"
  const first = events[0]!
  const age = now !== undefined && first.sinceMs !== undefined ? ` (${formatWaitAge(now - first.sinceMs)})` : ""
  const label = backgroundLabel(first)
  if (events.length === 1) return `Waiting on ${label}${age}`
  return `Waiting on ${label}${age} and ${events.length - 1} other ${events.length === 2 ? "event" : "events"}`
}

/** A command or process the agent yielded on runs beside it: the line says so, so it never reads as the agent's own foreground command stuck for that long (row 1282). */
function backgroundLabel(event: RoomWaitEvent): string {
  if (event.kind !== "background_command") return event.label
  const command = event.label.replace(/^(?:command|terminal) /, "")
  return `${command}, in background`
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

/** Bottom of the pane: the current kernel wait summary opens every current event, including its full label. */
export function WaitReasonLine({ liveness }: { readonly liveness: RoomLiveness | undefined }) {
  const now = usePaneNow(livenessNeedsClock(liveness))
  const text = waitReasonText(liveness, now)
  if (text === undefined) return null
  const kind = liveness!.stalled ? "stalled" : "waiting"
  if (!liveness!.events.length) return <p className="ap-wait-reason" role="status" data-wait-reason={kind}>{text}</p>
  return <details className="ap-wait-reason" data-wait-reason={kind}>
    <summary><span role="status">{text}</span></summary>
    <ul>{liveness!.events.map((event, index) => <li key={index}>{event.label} ({formatWaitAge(now - event.sinceMs)})</li>)}</ul>
  </details>
}

/** An x that asks first: removing a wait, or one event of it, ends it in the kernel. */
function RemoveX({ question, reason, action, onConfirm }: { readonly question: string; readonly reason: string; readonly action: string; readonly onConfirm: () => void }) {
  const [confirming, setConfirming] = useState(false)
  return <>
    <ActionControl action="agent.wait_cancel"><button type="button" className="work-icon-action ap-wait-stop" data-action={action} aria-label={`Remove: ${reason}`} data-tooltip="Remove" onClick={event => { event.stopPropagation(); setConfirming(true) }}><Icon name="close" /></button></ActionControl>
    {confirming ? <Overlay label="Remove wait" className="app-popup window-close-popup" layer="app-popup-layer" onClose={() => setConfirming(false)}>
      <div className="app-popup-body" data-wait-removal>
        <p>{question} {reason}</p>
        <div className="dialog-actions">
          <ActionControl action="agent.wait_cancel"><button type="button" className="button-secondary" data-autofocus data-action="keep-wait" onClick={() => setConfirming(false)}>Cancel</button></ActionControl>
          <ActionControl action="agent.wait_cancel"><button type="button" className="button-danger" data-solid="true" data-action="remove-wait" onClick={() => { setConfirming(false); onConfirm() }}>Remove</button></ActionControl>
        </div>
      </div>
    </Overlay> : null}
  </>
}

/**
 * The kernel's row for an agent's wait: one plain line saying what would wake the agent, and an x where a call has its
 * chevron that removes the whole wait. A goal wait keeps its details available down to its last event. The kernel names which events can be removed independently.
 * It is no tool call: nothing in it is a tool's output.
 */
export function WaitLine({ title, hint, status: reported, events, goalOwned, onRemoveAll, onRemoveEvent }: { readonly title: string; readonly hint?: string | undefined; readonly status: ActivityStatus; readonly events: readonly RoomWaitEvent[]; readonly goalOwned: boolean; readonly onRemoveAll?: () => void; readonly onRemoveEvent?: (event: RoomWaitEvent) => void }) {
  const status = useSteadyStatus(reported)
  const root = useContext(PaneWorkspaceContext)
  const [open, setOpen] = useState(false)
  const running = status === "running"
  const now = usePaneNow(running && events.length > 0)
  const words = running && events.length > 0 ? waitSentence(events, now) : workspaceRelative(title, root)
  const phone = useCompact()
  const listed = running && (phone || goalOwned || events.length > 1)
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
    const next = envelope.command.action === "expand" ? true : envelope.command.action === "collapse" ? false : !open
    setOpen(next)
    envelope.handled = true
    envelope.detail = { expanded: next, target: words }
  })
  return <section ref={section} className="ap-step ap-wait">
    <div className="ap-step-row">
      {listed
        ? <ActionControl action="pane.disclosure"><button type="button" className="ap-what ap-wait-what" aria-expanded={open} title={hintTitle(hint, words, root)} onClick={() => setOpen(!open)}>{words}</button></ActionControl>
        : <span className="ap-what" title={hintTitle(hint, words, root)}>{words}</span>}
      {!phone && stop}
    </div>
    {listed && open && (phone
      ? <Overlay label="Wait" className="app-popup work-editor-popup" layer="app-popup-layer" onClose={() => setOpen(false)}>
          <div className="app-popup-body" data-wait-detail><p>{words}</p>{detail}{stop}</div>
        </Overlay>
      : detail)}
  </section>
}

export function CallRow({ id, title, note, hint, status: reported, time, onOpen, always, children }: { readonly id: string; readonly title: string; readonly note?: string | undefined; readonly hint?: string | undefined; readonly status: ActivityStatus; readonly time?: RunTime; readonly onOpen?: () => void; readonly always?: ReactNode; readonly children: ReactNode }) {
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
    <ActionControl action="pane.disclosure"><button type="button" className="ap-step-row" aria-expanded={open} onClick={event => { disclose(event.currentTarget); setOpen(!open) }}>
      <span className="ap-what" title={hintTitle(hint, shown, root)}>{shown}{status === "failed" || status === "stopped" ? <span className="sr-only"> ({status})</span> : null}</span>
      {elapsed !== null ? <span className="ap-clock-time">{elapsed}</span> : null}
      {waitNote ? <span className="ap-meta-text" data-step-wait>{waitNote}</span> : null}
      {note ? <span className="ap-meta-text">{note}</span> : null}
      <Icon name="chevron" />
    </button></ActionControl>
    {open || always ? <div className="ap-step-body">{open ? children : null}{always}</div> : null}
  </section>
}

/**
 * Consecutive tool calls. Several are one line that says in words what they did, and while one runs which; a click lists their titles.
 * One call is just its own row. The calls keep their place in the page as the run grows, and a call opened before the run formed keeps it open.
 */
export function CallRun({ id, label, status: reported, since, calls, children }: { readonly id: string; readonly label: string | null; readonly status: ActivityStatus; /** When its earliest running call started. */ readonly since?: number | undefined; readonly calls: readonly string[]; readonly children: ReactNode }) {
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
    {grouped ? <ActionControl action="pane.disclosure"><button type="button" className="ap-step-row" aria-expanded={open} onClick={event => { disclose(event.currentTarget); setOpen(!open) }}>
      <span className="ap-what">{what}{status === "failed" || status === "stopped" ? <span className="sr-only"> ({status})</span> : null}</span>
      {elapsed !== null ? <span className="ap-clock-time">{elapsed}</span> : null}
      {waitNote ? <span className="ap-meta-text" data-step-wait>{waitNote}</span> : null}
      <Icon name="chevron" />
    </button></ActionControl> : null}
    {grouped && !open ? null : <div className="ap-steps">{children}</div>}
  </section>
}
