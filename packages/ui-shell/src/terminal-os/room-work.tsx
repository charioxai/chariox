// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The stripes at the bottom of an agent pane: its queued prompts, goal, /waits
// and the other work the kernel holds for it. A queued prompt can be edited or
// cancelled; the kernel owns the rest, so those stripes only show it.
import { useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react"
import { reportUiError } from "./ui-error.js"
import { MachineContributionsContext } from "./machine-contributions.js"
import { formatSentAt, type AgentRef, type Navigator, type RoomBanner, type RoomSession, type RoomSudoWindow, type RoomWaitEvent } from "@chariox/terminal-domain"
import { useSessionProcessActions } from "./data/use-remote-jobs.js"
import { useAgentTriggers } from "./data/use-agent-triggers.js"
import { useActionFailureNotice } from "./data/data-context.js"
import { formatRollbackReason, useAction } from "./data/use-action.js"

import type { PasskeyPopupEntry } from "@chariox/terminal-domain"
import { Icon } from "./icon.js"
import { NoticeRow } from "./lazy-surfaces.js"
import { useAgentNotices } from "./data/person-notices.js"
import { InteractionStripes, type InteractionActions } from "./interaction-stripes.js"
import { cancelPhoneField } from "./phone-sheet.js"
import { useCompact } from "./use-compact.js"
import { Overlay } from "./overlay.js"
import { CancelAllConfirmation, SubAgentsStripe } from "./sub-agents-stripe.js"
import type { AgentTree } from "./sub-agent-tree.js"
import { useWorkRowMotion } from "./use-work-row-motion.js"
import { useStore } from "./use-store.js"
import { OpenMachinesRowContext } from "./pane-turn-info.js"
import { usePaneNow } from "./pane-tick.js"
import { useKernelUnreachable } from "./kernel-unreachable.js"

/** A command waiting longer than this shows a chip that opens its row in Machines. */
const LONG_WAIT_MS = 120_000

/** "/goal · PAUSED" reads as the kind "/goal" with the detail "PAUSED". */
function kindAndDetail(label: string): { readonly kind: string; readonly detail: string } {
  const [head = label, ...rest] = label.split(" · ")
  if (rest.length > 0) return { kind: head, detail: rest.join(" · ") }
  const [first = head, ...more] = head.split(" ")
  return { kind: first, detail: more.join(" ") }
}

export function RoomWork({ deskActive = true, navigator, agent, name, banners, requests = null, usageLimit = null, sudoWindows = [], passkeys = [], interactionActions, subAgents, waits, revokeSudo, readOnly = false, canControlGoal = false }: { /** What the agent's waiting work yields on, as the machine lists it (its waiting events), and the Room that ends a wait. */ readonly waits?: { readonly events: readonly RoomWaitEvent[]; readonly session: RoomSession }; /** A pane the person only reads: its rows show, and none of them can be edited, sent, stopped or revoked. */ readonly readOnly?: boolean; /** Only the Room's owner controls a goal; collaborators read its state and reason without action buttons. */ readonly canControlGoal?: boolean; /** The request stripes of this agent: every question or permission the pane waits on. */ readonly requests?: ReactNode; /** The stripe of a usage limit that stopped the agent. */ readonly usageLimit?: ReactNode; readonly deskActive?: boolean; readonly revokeSudo?: (id: string) => Promise<void>; readonly navigator: Navigator; readonly agent: AgentRef; readonly name: string; readonly banners: readonly RoomBanner[]; readonly sudoWindows?: readonly RoomSudoWindow[]; readonly passkeys?: readonly PasskeyPopupEntry[]; readonly interactionActions?: InteractionActions; /** The room agent's sub-agents and what a click on one does; the stripe shows only in the panel of the tree's root agent. */ readonly subAgents?: { readonly tree: AgentTree; readonly open: (agentId: string) => void } }) {
  const phone = useCompact()
  const [inspecting, inspect] = useState<string | null>(null)
  const notices = useAgentNotices(agent.kernelId, agent.sessionId, agent.agentId)
  const [editing, setEditing] = useState<RoomBanner | null>(null)
  const [editingGoal, setEditingGoal] = useState<RoomBanner | null>(null)
  const notifyFailure = useActionFailureNotice()
  const processes = useSessionProcessActions(navigator, agent)
  const triggers = useAgentTriggers(navigator, agent, banners)
  const machines = useContext(MachineContributionsContext)
  const openMachinesRow = useContext(OpenMachinesRowContext)
  useEffect(() => { if (!deskActive) { setEditing(null); setEditingGoal(null) } }, [deskActive])
  const stack = useRef<HTMLElement | null>(null)
  // A prompt still on its way to the kernel's queue is a queue row already (`queue:` id): the same element, without the controls the kernel's id gives it.
  const inQueue = (banner: RoomBanner) => banner.queuedPromptId !== undefined || banner.id.startsWith("queue:")
  // Queue changes show at once (UI-OPTIMISTIC-01): a removed or steered prompt leaves its row, an edited one shows its new text.
  const queueChanges = useStore(navigator.prompts.queueChanges)
  const shown = useMemo(() => triggers.banners.flatMap(banner => {
    const change = banner.queuedPromptId ? queueChanges.find(row => row.promptId === banner.queuedPromptId && row.agent.kernelId === agent.kernelId && row.agent.sessionId === agent.sessionId && row.agent.agentId === agent.agentId) : undefined
    return !change ? [banner] : change.kind === "edit" ? [{ ...banner, text: change.prompt ?? banner.text }] : []
  }), [triggers.banners, queueChanges, agent.kernelId, agent.sessionId, agent.agentId])
  const [deadlineNow, setDeadlineNow] = useState(Date.now)
  const ticking = shown.some(banner => banner.nextRunAtMs !== undefined || banner.expiresAtMs !== undefined || banner.waitingSinceMs !== undefined)
  const paneNow = usePaneNow(ticking)
  const now = ticking ? Math.max(paneNow, deadlineNow) : deadlineNow
  // A wait whose deadline has passed is over: its row leaves then, without waiting for the kernel's next report.
  const passed = shown.filter(banner => banner.untilMs !== undefined && banner.untilMs <= now).map(banner => banner.id).join("\n")
  const nextEnd = Math.min(...shown.flatMap(banner => banner.untilMs !== undefined && banner.untilMs > now ? [banner.untilMs] : []))
  useEffect(() => { if (!Number.isFinite(nextEnd)) return; const timer = setTimeout(() => setDeadlineNow(Date.now()), Math.min(2 ** 31 - 1, nextEnd - Date.now() + 50)); return () => clearTimeout(timer) }, [nextEnd])
  const current = useMemo(() => { const gone = new Set(passed.split("\n")); return shown.filter(banner => !gone.has(banner.id)) }, [shown, passed])
  const settled = useSettledQueue(current, banner => banner.id.startsWith("queue:local:"))
  const ordered = useMemo(() => [...settled.filter(banner => banner.processId), ...settled.filter(banner => !banner.processId && !inQueue(banner)), ...settled.filter(inQueue)], [settled])
  const rows = useWorkRowMotion(stack, ordered)
  const run = async (action: () => Promise<void>) => {
    try { await action(); setEditing(null) } catch (error) { reportUiError("room-work", error) }
  }
  const goalAction = useAction("goal.control", async (verb: string, action: () => Promise<void>) => {
    try {
      await action()
      setEditingGoal(null)
    } catch (error) {
      reportUiError("room-work", error)
      notifyFailure?.(formatRollbackReason(`Couldn’t ${verb} goal`, error instanceof Error ? error.message : String(error)))
    }
  })
  const selected = deskActive ? current.find(banner => banner.id === inspecting && (phone || banner.goal !== undefined)) : undefined
  useEffect(() => {
    if (!selected) { inspect(null); if (phone) { setEditing(null); setEditingGoal(null) } }
  }, [phone, selected])
  const isUnfinishedGoal = (goal: RoomBanner["goal"]) => goal !== undefined && goal.state !== "completed" && goal.state !== "cancelled"
  const workActions = (banner: RoomBanner) => {
    const queued = banner.queuedPromptId
    const deadline = banner.expiresAtMs ?? banner.nextRunAtMs
    const activeGoal = isUnfinishedGoal(banner.goal) ? banner.goal : undefined
    return (
        <span className="work-actions">
          {banner.launchWait ? <span className="work-countdown">{banner.launchWait}</span> : null}
          {banner.estimate && banner.remoteAvailable ? machines?.renderEstimate(banner.estimate) : null}
          {banner.notificationOffline ? <span className="work-countdown">offline</span> : null}
          {banner.outcome ? <span className="work-countdown">{banner.outcome}</span> : null}
          {banner.untilMs !== undefined ? <span className="work-countdown">until {formatSentAt(banner.untilMs, now)}</span> : null}
          {deadline !== undefined ? <span className="work-countdown" title={`${banner.expiresAtMs !== undefined ? "Grant ends" : "Next run"} at ${new Date(deadline).toLocaleTimeString()}`}>{Math.floor(Math.max(0, deadline - now) / 60000)}:{String(Math.floor(Math.max(0, deadline - now) / 1000) % 60).padStart(2, "0")}</span> : null}
          {!readOnly && canControlGoal && activeGoal && (activeGoal.state === "blocked" || activeGoal.paused) ? <button type="button" className="button-ghost button-compact" data-action="resume-goal" aria-label={`Resume ${banner.label}`} disabled={goalAction.busy} onClick={() => { void goalAction.run("resume", () => navigator.prompts.resumeGoal(agent, activeGoal)) }}>Resume</button> : null}
          {!readOnly && canControlGoal && activeGoal && !activeGoal.paused && activeGoal.state !== "blocked" ? <button type="button" className="button-ghost button-compact" data-action="pause-goal" aria-label={`Pause ${banner.label}`} disabled={goalAction.busy} onClick={() => { void goalAction.run("pause", () => navigator.prompts.pauseGoal(agent, activeGoal)) }}>Pause</button> : null}
          {!readOnly && canControlGoal && activeGoal ? <><button type="button" className="button-ghost button-compact" data-action="edit-goal" aria-label={`Edit ${banner.label}`} disabled={goalAction.busy} onClick={() => setEditingGoal(banner)}>Edit</button><button type="button" className="button-ghost button-compact" data-action="cancel-goal" aria-label={`Cancel ${banner.label}`} disabled={goalAction.busy} onClick={() => { void goalAction.run("cancel", () => navigator.prompts.cancelGoal(agent, activeGoal)) }}>Cancel</button></> : null}
          {!readOnly && queued && banner.canSteer ? <button type="button" className="button-ghost button-compact" data-action="send-queued-prompt" aria-label={`Steer ${banner.label}`} onClick={() => { void run(() => navigator.prompts.sendQueued(agent, queued)) }}>Steer</button> : null}
          {!readOnly && queued && banner.canCancel !== false ? <button type="button" className="work-icon-action work-delete" data-action="cancel-queued-prompt" aria-label={`Remove ${banner.label} from the queue`} data-tooltip="Remove from queue" onClick={() => { void run(() => navigator.prompts.cancelQueued(agent, queued)) }}><Icon name="close" /></button> : null}
          {banner.counts ? <span className="work-countdown">{banner.counts}</span> : null}
          {banner.triggerId ? <span className="work-state" data-trigger-state>{banner.triggerEnabled ? "On" : "Off"}</span> : null}
          {!readOnly && banner.triggerId ? <><button type="button" className="button-ghost button-compact" data-action="toggle-trigger" aria-label={`${banner.triggerEnabled ? "Turn off" : "Turn on"} ${banner.label} ${banner.text}`} onClick={() => { void triggers.toggle(banner.triggerId!, !banner.triggerEnabled) }}>{banner.triggerEnabled ? "Turn off" : "Turn on"}</button><button type="button" className="work-icon-action work-delete" data-action="delete-trigger" aria-label={`Delete ${banner.label} ${banner.text}`} onClick={() => { void triggers.remove(banner.triggerId!) }}><Icon name="trash" /></button></> : null}
          {banner.processId && banner.waitingSinceMs !== undefined && openMachinesRow && now - banner.waitingSinceMs >= LONG_WAIT_MS ? <><span className="work-countdown">{Math.floor((now - banner.waitingSinceMs) / 60000)} min</span><button type="button" className="work-icon-action" data-action="open-machines-row" aria-label={`Waiting ${Math.floor((now - banner.waitingSinceMs) / 60000)} min: show in Machines`} title="Show in Machines" onClick={() => openMachinesRow(banner.processId!)}><Icon name="desktop" /></button></> : null}
          {!readOnly && banner.processId && banner.remoteAvailable && processes.available ? <button type="button" className="work-icon-action" data-action="run-queued-job-remotely" aria-label={`Run on a VM now: ${banner.text}`} title="Run it on a VM" disabled={processes.remote.busy} onClick={() => { void processes.remote.run(banner.processId!) }}><Icon name="cloud" /></button> : null}
          {!readOnly && banner.processId ? <button type="button" className="work-icon-action work-delete" data-action="stop-queued-job" aria-label={`Stop ${banner.text}`} title="Stop" onClick={() => { void processes.stop.run(banner.processId!) }}><Icon name="trash" /></button> : null}
          {!readOnly && banner.revokeId && revokeSudo ? <button type="button" className="work-icon-action work-delete" aria-label="Revoke task machine access" title="Delete revokes machine access" onClick={() => { void run(() => revokeSudo(banner.revokeId!)) }}><Icon name="trash" /></button> : null}
        </span>
    )
  }
  const renderRow = ({ banner, leaving }: typeof rows[number]) => {
    const { kind, detail } = kindAndDetail(banner.label)
    const queued = banner.queuedPromptId
    return (
      <div role="status" key={banner.id} className={`pane-work-status ${leaving ? "ap-leave" : "ap-enter"}`} inert={leaving} data-banner-id={banner.id}>
        <span className="work-kind" data-tooltip={kind !== banner.label ? banner.label : undefined}>{kind}</span>
        {phone ? (
          <button type="button" className="work-copy" data-action="inspect-work" aria-haspopup="dialog" aria-label={`${banner.label}: ${banner.text}`} onClick={event => { event.currentTarget.focus(); inspect(banner.id) }}><span>{banner.text}</span></button>
        ) : banner.goal ? (
          <button type="button" className="work-copy" data-action="inspect-work" aria-haspopup="dialog" aria-label={`Open ${banner.label}: ${banner.text}`} title={banner.need ?? banner.text} onClick={event => { event.currentTarget.focus(); inspect(banner.id) }}>
            <span>
              {detail && banner.nextRunAtMs === undefined ? `${detail}: ${banner.text}` : banner.text}
              {banner.goal.state === "blocked" && banner.goal.reason ? <span className="work-goal-reason" data-goal-reason> — {banner.goal.reason}</span> : null}
            </span>
          </button>
        ) : queued && !readOnly ? (
          <button type="button" className="work-copy" data-action="edit-queued-prompt" aria-label={`Edit ${banner.label}: ${banner.text}`} data-tooltip="Edit" onClick={() => setEditing(banner)}><span>{banner.text}</span></button>
        ) : inQueue(banner) ? (
          <button type="button" className="work-copy" disabled aria-label={`${banner.label}: ${banner.text}`}><span>{banner.text}</span></button>
        ) : (
          <span className="work-copy" title={banner.need} data-tooltip={banner.need ? undefined : (detail && banner.nextRunAtMs === undefined ? `${detail}: ${banner.text}` : banner.text)} data-tooltip-overflow={banner.need ? undefined : "span"}><span>{detail && banner.nextRunAtMs === undefined ? `${detail}: ${banner.text}` : banner.text}</span></span>
        )}
        {!phone && workActions(banner)}
      </div>
    )
  }
  const subAgentTree = subAgents && subAgents.tree.root === agent.agentId && subAgents.tree.nodes.length > 0 ? subAgents : null
  const waiting = waits && waits.events.length > 0 ? waits : null
  const hasDecisionCard = Boolean(requests) || (Boolean(interactionActions) && passkeys.length > 0)
  if (rows.length === 0 && sudoWindows.length === 0 && passkeys.length === 0 && !subAgentTree && !waiting && !requests && !usageLimit && notices.entries.length === 0) return null
  return (
    <>
      <section ref={stack} className="agent-work-stack" data-agent-work-stack aria-label={name ? `Work for ${name}` : "Work"} tabIndex={0}>
        {rows.filter(row => row.banner.processId).map(renderRow)}
        {subAgentTree ? <SubAgentsStripe navigator={navigator} room={agent} tree={subAgentTree.tree} onOpenSubAgent={subAgentTree.open} readOnly={readOnly} /> : null}
        {waiting ? <WaitsStripe navigator={navigator} agent={agent} events={waiting.events} session={waiting.session} readOnly={readOnly} /> : null}
        {requests}
        {usageLimit}
        {interactionActions ? <InteractionStripes sudoWindows={sudoWindows} passkeys={passkeys} actions={interactionActions} /> : null}
        {!hasDecisionCard ? notices.entries.map(entry => entry.card.kind === "notice" ? <NoticeRow key={entry.key} cardId={entry.card.cardId} notice={entry.card.notice} origin={null} held={!entry.answerable} onOpenLink={() => notices.dismiss(entry)} onDismiss={() => notices.dismiss(entry)} /> : null) : null}
        {rows.filter(row => !row.banner.processId).map(renderRow)}
      </section>
      {selected && <Overlay label={selected.label} className="app-popup work-editor-popup" layer="app-popup-layer" onClose={() => inspect(null)}>
        <div className="app-popup-body" data-work-detail={selected.id}>
          <div className="work-kind">{selected.label}</div>
          <p data-goal-full-objective={selected.goal ? selected.goal.id : undefined}>{selected.text}</p>
          {selected.goal?.state === "blocked" && selected.goal.reason
            ? <p data-goal-reason>{selected.goal.reason}</p>
            : selected.need && selected.need !== selected.text ? <p>{selected.need}</p> : null}
          {selected.queuedPromptId && !readOnly && <button type="button" className="work-icon-action" data-action="edit-queued-prompt" onClick={() => setEditing(selected)}>Edit</button>}
          {workActions(selected)}
        </div>
      </Overlay>}
      {deskActive && editing?.queuedPromptId && (!phone || selected?.id === editing.id) ? <QueuedPromptEditor banner={editing} queuedId={editing.queuedPromptId} onSave={prompt => run(() => navigator.prompts.updateQueued(agent, editing.queuedPromptId!, prompt))} onDelete={() => run(() => navigator.prompts.cancelQueued(agent, editing.queuedPromptId!))} onClose={() => setEditing(null)} /> : null}
      {deskActive && editingGoal?.goal && (!phone || selected?.id === editingGoal.id) ? <GoalObjectiveEditor banner={editingGoal} goalId={editingGoal.goal.id} busy={goalAction.busy} onSave={async objective => { await goalAction.run("edit", () => navigator.prompts.editGoal(agent, editingGoal.goal!, objective)) }} onClose={() => setEditingGoal(null)} /> : null}
    </>
  )
}

/** How long a prompt that joins the queue waits before its row shows. */
const QUEUE_HOLD_MS = 250

/**
 * The banners to show: the person's own prompt that joins the queue after the first frame shows once it has waited QUEUE_HOLD_MS, so a
 * prompt the kernel starts at once (its agent was just finishing) goes straight to its turn instead of flashing in the queue. Rows there
 * at first, and the kernel's queue as the Room lists it, show at once.
 */
function useSettledQueue(banners: readonly RoomBanner[], held: (banner: RoomBanner) => boolean): readonly RoomBanner[] {
  const [, wake] = useState(0)
  const since = useRef<Map<string, number> | null>(null)
  const now = Date.now()
  since.current ??= new Map(banners.filter(held).map(banner => [banner.id, -Infinity]))
  for (const banner of banners) if (held(banner) && !since.current.has(banner.id)) since.current.set(banner.id, now)
  for (const id of [...since.current.keys()]) if (!banners.some(banner => banner.id === id)) since.current.delete(id)
  const waiting = [...since.current.values()].filter(at => now - at < QUEUE_HOLD_MS)
  const next = waiting.length ? QUEUE_HOLD_MS - (now - Math.min(...waiting)) : null
  useEffect(() => { if (next === null) return; const timer = setTimeout(() => wake(count => count + 1), next); return () => clearTimeout(timer) }, [next])
  const key = banners.filter(banner => !held(banner) || now - since.current!.get(banner.id)! >= QUEUE_HOLD_MS).map(banner => banner.id).join("\n")
  return useMemo(() => { const shown = new Set(key.split("\n")); return banners.filter(banner => shown.has(banner.id)) }, [banners, key])
}

function QueuedPromptEditor({ banner, queuedId, onSave, onDelete, onClose }: { readonly banner: RoomBanner; readonly queuedId: string; readonly onSave: (prompt: string) => Promise<void>; readonly onDelete: () => Promise<void>; readonly onClose: () => void }) {
  const [prompt, setPrompt] = useState(banner.text)
  return (
    <Overlay label={banner.label} className="app-popup work-editor-popup" layer="app-popup-layer" onClose={onClose}>
      <div data-queued-prompt={queuedId}>
        <div className="app-popup-body">
          <label className="work-editor-field"><span>Prompt</span><textarea className="ui-textarea" rows={7} onKeyDown={event => { cancelPhoneField(event, () => setPrompt(banner.text)) }} value={prompt} required autoFocus aria-label={`Queued prompt ${queuedId}`} onInput={event => setPrompt(event.currentTarget.value)} /></label>
          <footer className="dialog-actions">
            {banner.canCancel !== false ? <button type="button" className="button-danger dialog-actions-lead" onClick={() => { void onDelete() }}><Icon name="trash" /> Delete</button> : null}
            <button type="button" className="button-inverted" disabled={!prompt.trim()} onClick={() => { void onSave(prompt) }}>Save</button>
          </footer>
        </div>
      </div>
    </Overlay>
  )
}

/** The agent's waits in one row: what its waiting work yields on (watched processes, jobs, timers, sub-agents, followed
 * agents), in the kernel's words, and how many. Its × asks first, then ends each wait through the owner's wait cancel; the
 * kernel stops the wait's sources and does not wake the agent. A wait the person already ended leaves the row at once. */
function WaitsStripe({ navigator, agent, events, session, readOnly }: { readonly navigator: Navigator; readonly agent: AgentRef; readonly events: readonly RoomWaitEvent[]; readonly session: RoomSession; readonly readOnly: boolean }) {
  // The waits the × counted when it was clicked, in their Room: a wait that replaced one while the confirmation was open is not ended.
  const [confirming, setConfirming] = useState<{ readonly session: RoomSession; readonly waits: readonly RoomWaitEvent[] } | null>(null)
  const stops = useStore(session.stops)
  const unreachable = useKernelUnreachable(navigator, agent.kernelId)
  const notifyFailure = useActionFailureNotice()
  const cancel = useAction("waits.cancel", async (counted: { readonly session: RoomSession; readonly waits: readonly RoomWaitEvent[] }) => {
    const waitsOf = new Map(counted.waits.map(event => [`${event.taskId}@${event.waitStartedAtMs}`, event]))
    const results = await Promise.all([...waitsOf.values()].map(event => counted.session.cancelWait(event.taskId, event.waitStartedAtMs)))
    for (const result of results) if (!result.done) {
      reportUiError("waits.cancel", new Error(result.reason))
      notifyFailure?.(formatRollbackReason("Couldn’t cancel wait", result.reason))
    }
  })
  const shown = events.filter(event => !stops.waits.includes(`${event.taskId}@${event.waitStartedAtMs}`))
  if (shown.length === 0) return null
  const text = shown.map(event => event.label).join(" · ")
  const count = `${shown.length} waiting`
  return (
    <>
      <article className="agent-work-item ap-enter" data-waits-stripe>
        <span className="work-kind">Waiting</span>
        <span className="work-copy" data-tooltip={text} data-tooltip-overflow="span"><span>{text}</span></span>
        <span className="work-actions">
          <span className="work-countdown">{count}</span>
          {!readOnly && !unreachable ? <button type="button" className="work-icon-action work-delete" data-action="cancel-waits" aria-label={`Cancel ${count}`} data-tooltip="Cancel all" aria-haspopup="dialog" disabled={cancel.busy} onClick={() => setConfirming({ session, waits: shown })}><Icon name="close" /></button> : null}
        </span>
      </article>
      {confirming ? <CancelAllConfirmation label="Cancel waits" action="waits" question="Are you sure you want to cancel everything this agent is waiting on?" keep="Keep waiting"
        onClose={() => setConfirming(null)} onConfirm={() => { setConfirming(null); void cancel.run(confirming) }} /> : null}
    </>
  )
}

function GoalObjectiveEditor({ banner, goalId, busy, onSave, onClose }: { readonly banner: RoomBanner; readonly goalId: string; readonly busy: boolean; readonly onSave: (objective: string) => Promise<void>; readonly onClose: () => void }) {
  const [objective, setObjective] = useState(banner.text)
  return (
    <Overlay label="Edit goal" className="app-popup work-editor-popup" layer="app-popup-layer" onClose={onClose}>
      <div data-goal-editor={goalId}>
        <div className="app-popup-body">
          <label className="work-editor-field"><span>Objective</span><textarea className="ui-textarea" rows={6} onKeyDown={event => { cancelPhoneField(event, () => setObjective(banner.text)) }} value={objective} required autoFocus aria-label="Goal objective" onInput={event => setObjective(event.currentTarget.value)} /></label>
          <footer className="dialog-actions">
            <button type="button" className="button-ghost" onClick={onClose}>Cancel</button>
            <button type="button" className="button-inverted" data-action="save-goal-edit" disabled={busy || !objective.trim()} onClick={() => { void onSave(objective) }}>Save</button>
          </footer>
        </div>
      </div>
    </Overlay>
  )
}
