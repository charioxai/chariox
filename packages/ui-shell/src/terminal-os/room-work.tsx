// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The stripes at the bottom of an agent pane: its queued prompts, goal, /waits
// and the other work the kernel holds for it. A queued prompt can be edited or
// cancelled; the kernel owns the rest, so those stripes only show it.
import { memo, useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react"
import { reportUiError } from "./ui-error.js"
import { useActionFailureNotice } from "./data/data-context.js"
import { formatRollbackReason, useAction } from "./data/use-action.js"
import { MachineContributionsContext } from "./machine-contributions.js"
import { createStore, formatSentAt, machineOpensAddresses, type AgentRef, type Navigator, type RoomBanner, type RoomSudoWindow, type VisitorPermission } from "@chariox/terminal-domain"
import { useSessionProcessActions } from "./data/use-remote-jobs.js"
import { useAgentTriggers } from "./data/use-agent-triggers.js"

import type { PasskeyPopupEntry } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { PhoneLocalButton } from "./phone-local-button.js"
import { Icon } from "./icon.js"
import { AddressVisitors, AddressVisitorsMenu, NoticeRow } from "./lazy-surfaces.js"
import { useAgentNotices } from "./data/person-notices.js"
import { InteractionStripes, type InteractionActions } from "./interaction-stripes.js"
import { cancelPhoneField } from "./phone-sheet.js"
import { useCompact } from "./use-compact.js"
import { Overlay } from "./overlay.js"
import { SubAgentsStripe } from "./sub-agents-stripe.js"
import { subAgentStripe } from "./sub-agent-list.js"
import type { AgentTree } from "./sub-agent-tree.js"
import { useWorkRowMotion } from "./use-work-row-motion.js"
import { formatLocaleTime } from "./locale-format.js"
import { useFilteredStore } from "./use-store.js"
import { OpenMachinesRowContext } from "./pane-turn-info.js"
import { usePaneNow } from "./pane-tick.js"
import { useQuarterMinuteNow } from "./minute-tick.js"

/** A command waiting longer than this shows a chip that opens its row in Machines. */
const LONG_WAIT_MS = 120_000

/** How long a refused steer keeps its plain explanation on the queued row before returning to Edit/Steer/Remove. */
export const STEER_REFUSAL_HOLD_MS = 3200

type SettingRefusalRow = ReturnType<Navigator["prompts"]["settingRefusals"]["get"]>[number]
const EMPTY_SETTING_REFUSALS = createStore<readonly SettingRefusalRow[]>([])
/** Per-refusal hold expiry across RoomWork remounts so an old refusal never replays when returning to Agents. */
const steerRefusalExpiry = new WeakMap<object, number>()

function steerRefusalSentence(stays: string): string {
  return stays === "steer"
    ? "Delivery wasn’t confirmed; it stays in the queue."
    : "Couldn’t send now; it stays in the queue."
}

/** "/goal · PAUSED" reads as the kind "/goal" with the detail "PAUSED". */
function kindAndDetail(label: string): { readonly kind: string; readonly detail: string } {
  const [head = label, ...rest] = label.split(" · ")
  if (rest.length > 0) return { kind: head, detail: rest.join(" · ") }
  const [first = head, ...more] = head.split(" ")
  return { kind: first, detail: more.join(" ") }
}

export const RoomWork = memo(function RoomWork({ deskActive = true, navigator, agent, name, banners, requests = null, hasWorkChoice = false, usageLimit = null, limitedPrompt, sudoWindows = [], passkeys = [], interactionActions, subAgents, revokeSudo, readOnly = false, disabled = false, canControlGoal = false }: { /** A pane the person only reads: its rows show, and none of them can be edited, sent, stopped or revoked. */ readonly readOnly?: boolean; /** Actions stay visible in the disabled state when the local Chariox session ended after restart. */ readonly disabled?: boolean; /** Only the Room's owner controls a goal; collaborators read its state and reason without action buttons. */ readonly canControlGoal?: boolean; /** The request stripes of this agent: every question or permission the pane waits on. */ readonly requests?: ReactNode; /** Whether `requests` renders a `.work-choice` action row so the stack can drop CSS `:has(.work-choice)`. */ readonly hasWorkChoice?: boolean; /** The stripe of a usage limit that stopped the agent. */ readonly usageLimit?: ReactNode; /** The turn that limit stopped: its own notice stays away while the stripe shows. */ readonly limitedPrompt?: string; readonly deskActive?: boolean; readonly revokeSudo?: (id: string) => Promise<void>; readonly navigator: Navigator; readonly agent: AgentRef; readonly name: string; readonly banners: readonly RoomBanner[]; readonly sudoWindows?: readonly RoomSudoWindow[]; readonly passkeys?: readonly PasskeyPopupEntry[]; readonly interactionActions?: InteractionActions; /** The room agent's sub-agents and what a click on one does; the stripe shows only in the panel of the tree's root agent. */ readonly subAgents?: { readonly tree: AgentTree; readonly open: (agentId: string) => void } }) {
  const phone = useCompact()
  const [inspecting, inspect] = useState<string | null>(null)
  const [visitorsOf, setVisitorsOf] = useState<{ readonly triggerId: string; readonly anchor: HTMLElement } | null>(null)
  const notices = useAgentNotices(agent.kernelId, agent.sessionId, agent.agentId, limitedPrompt)
  const [editing, setEditing] = useState<RoomBanner | null>(null)
  const [editingGoal, setEditingGoal] = useState<RoomBanner | null>(null)
  const notifyFailure = useActionFailureNotice()
  const processes = useSessionProcessActions(navigator, agent)
  const triggers = useAgentTriggers(navigator, agent, banners)
  const machines = useContext(MachineContributionsContext)
  const openMachinesRow = useContext(OpenMachinesRowContext)
  useEffect(() => { if (!deskActive) { setEditing(null); setEditingGoal(null); setVisitorsOf(null) } }, [deskActive])
  const stack = useRef<HTMLElement | null>(null)
  // A prompt still on its way to the kernel's queue is a queue row already (`queue:` id): the same element, without the controls the kernel's id gives it.
  const inQueue = (banner: RoomBanner) => banner.queuedPromptId !== undefined || banner.id.startsWith("queue:")
  // Queue changes show at once (UI-OPTIMISTIC-01): a removed prompt leaves its row, a steered one says it is being sent, an edited one shows its new text.
  const queueChanges = useFilteredStore(
    navigator.prompts.queueChanges,
    `${agent.kernelId}\0${agent.sessionId}\0${agent.agentId}`,
    row => row.agent.kernelId === agent.kernelId && row.agent.sessionId === agent.sessionId && row.agent.agentId === agent.agentId,
  )
  const queueRefusals = useFilteredStore(
    navigator.prompts.settingRefusals ?? EMPTY_SETTING_REFUSALS,
    `${agent.kernelId}\0${agent.sessionId}\0${agent.agentId}`,
    row => row.field === "queue" && (row.stays === "deferred" || row.stays === "steer") && row.agent.kernelId === agent.kernelId && row.agent.sessionId === agent.sessionId && row.agent.agentId === agent.agentId,
  )
  const lastSteeredPromptId = useRef<string | null>(null)
  const seenRefusals = useRef(new WeakSet<object>())
  const refusalTimers = useRef(new Map<string, ReturnType<typeof setTimeout>>())
  const [steerRefusals, setSteerRefusals] = useState<Readonly<Record<string, string>>>({})
  const clearSteerRefusal = (promptId: string) => {
    const timer = refusalTimers.current.get(promptId)
    if (timer !== undefined) { clearTimeout(timer); refusalTimers.current.delete(promptId) }
    setSteerRefusals(current => {
      if (!(promptId in current)) return current
      const next = { ...current }
      delete next[promptId]
      return next
    })
  }
  const showSteerRefusal = (promptId: string, sentence: string, durationMs = STEER_REFUSAL_HOLD_MS, refusal?: object) => {
    const prev = refusalTimers.current.get(promptId)
    if (prev !== undefined) clearTimeout(prev)
    setSteerRefusals(current => current[promptId] === sentence ? current : { ...current, [promptId]: sentence })
    const timer = setTimeout(() => {
      refusalTimers.current.delete(promptId)
      if (refusal) steerRefusalExpiry.set(refusal, 0)
      setSteerRefusals(current => {
        if (!(promptId in current)) return current
        const next = { ...current }
        delete next[promptId]
        return next
      })
    }, durationMs)
    refusalTimers.current.set(promptId, timer)
  }
  useEffect(() => () => {
    for (const timer of refusalTimers.current.values()) clearTimeout(timer)
    refusalTimers.current.clear()
  }, [])
  useEffect(() => {
    const steering = queueChanges.find(row => row.kind === "steer" && !row.answered)
    if (steering) lastSteeredPromptId.current = steering.promptId
  }, [queueChanges])
  useEffect(() => {
    const nowMs = Date.now()
    for (const refusal of queueRefusals) {
      if (seenRefusals.current.has(refusal)) continue
      const targetId = ("promptId" in refusal ? refusal.promptId : undefined) ?? lastSteeredPromptId.current
      if (!targetId) continue
      if (!triggers.banners.some(banner => banner.queuedPromptId === targetId)) continue
      if (queueChanges.some(row => row.kind === "steer" && !row.answered && row.promptId === targetId)) continue
      const existingExpiry = steerRefusalExpiry.get(refusal)
      if (existingExpiry !== undefined) {
        const remaining = existingExpiry - nowMs
        seenRefusals.current.add(refusal)
        if (remaining > 0) showSteerRefusal(targetId, steerRefusalSentence(refusal.stays), remaining, refusal)
        continue
      }
      steerRefusalExpiry.set(refusal, nowMs + STEER_REFUSAL_HOLD_MS)
      seenRefusals.current.add(refusal)
      showSteerRefusal(targetId, steerRefusalSentence(refusal.stays), STEER_REFUSAL_HOLD_MS, refusal)
    }
  }, [queueRefusals, triggers.banners, queueChanges])
  useEffect(() => {
    for (const promptId of Object.keys(steerRefusals)) {
      if (!triggers.banners.some(banner => banner.queuedPromptId === promptId)) clearSteerRefusal(promptId)
    }
  }, [steerRefusals, triggers.banners])
  const shown = useMemo(() => triggers.banners.flatMap((banner): readonly RoomBanner[] => {
    const change = banner.queuedPromptId ? queueChanges.find(row => row.promptId === banner.queuedPromptId && row.agent.kernelId === agent.kernelId && row.agent.sessionId === agent.sessionId && row.agent.agentId === agent.agentId) : undefined
    // A steered prompt keeps its row until the machine says the agent has it: it is still in the queue, and may stay there.
    if (change?.kind === "steer" && !change.answered) return [{ ...banner, queuedPromptId: undefined, outcome: "Sending…" }]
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
    if (disabled) return
    try { await action(); setEditing(null) } catch (error) { reportUiError("room-work", error) }
  }
  // On the phone the goal's sheet covers the shell notice, so a refusal is said on the sheet, below the buttons, which stay in place.
  const [goalProblem, setGoalProblem] = useState<string | null>(null)
  const goalSheetOpen = useRef(false)

  const steerQueued = async (promptId: string) => {
    lastSteeredPromptId.current = promptId
    clearSteerRefusal(promptId)
    // On the phone, close the detail sheet at once so the conversation and Stop stay unobstructed while the row reports progress.
    if (phone) inspect(null)
    try {
      await navigator.prompts.sendQueued(agent, promptId)
      setEditing(null)
    } catch (error) {
      reportUiError("room-work", error)
      const superseded = (navigator.prompts.queueChanges.get() ?? []).some(
        row => row.agent.kernelId === agent.kernelId && row.agent.sessionId === agent.sessionId && row.agent.agentId === agent.agentId && row.promptId === promptId,
      )
      if (superseded) return
      const matchingRefusal = (navigator.prompts.settingRefusals?.get() ?? []).find(
        row => row.field === "queue" && (row.stays === "deferred" || row.stays === "steer") && row.agent.kernelId === agent.kernelId && row.agent.sessionId === agent.sessionId && row.agent.agentId === agent.agentId && (!("promptId" in row) || row.promptId === promptId),
      )
      if (matchingRefusal) {
        steerRefusalExpiry.set(matchingRefusal, Date.now() + STEER_REFUSAL_HOLD_MS)
        seenRefusals.current.add(matchingRefusal)
      }
      showSteerRefusal(promptId, steerRefusalSentence(matchingRefusal?.stays ?? "steer"), STEER_REFUSAL_HOLD_MS, matchingRefusal)
    }
  }

  const copyAddress = async (address: string) => {
    try { await window.navigator.clipboard.writeText(address) } catch (error) {
      reportUiError("room-work", error)
      notifyFailure?.("Couldn’t copy the address")
    }
  }
  const goalAction = useAction("goal.control", async (verb: string, action: () => Promise<void>) => {
    setGoalProblem(null)
    try {
      await action()
      setEditingGoal(null)
    } catch (error) {
      reportUiError("room-work", error)
      const problem = formatRollbackReason(`Couldn’t ${verb} goal`, error instanceof Error ? error.message : String(error))
      if (goalSheetOpen.current) setGoalProblem(problem)
      else notifyFailure?.(problem)
    }
  })
  const selected = deskActive ? current.find(banner => banner.id === inspecting && ((phone && banner.outcome !== "Sending…" && !(banner.queuedPromptId && banner.queuedPromptId in steerRefusals)) || banner.goal !== undefined)) : undefined
  goalSheetOpen.current = phone && selected?.goal !== undefined
  useEffect(() => { setGoalProblem(null) }, [selected?.id, editingGoal?.id])
  useEffect(() => {
    if (!selected) { inspect(null); if (phone) { setEditing(null); setEditingGoal(null) } }
  }, [phone, selected])
  const address = !phone && !readOnly && visitorsOf ? current.find(banner => banner.triggerId === visitorsOf.triggerId && banner.visitorAccess) : undefined
  useEffect(() => { if (visitorsOf && !address) setVisitorsOf(null) }, [visitorsOf, address])
  const visitors = (banner: RoomBanner) => ({ agent, ask: (request: Record<string, unknown>) => navigator.requestKernel(agent.kernelId, request), access: banner.visitorAccess!, allow: (permission: VisitorPermission, on: boolean) => { void triggers.allow(banner.triggerId!, permission, on) }, publicAddress: machineOpensAddresses(navigator.kernels?.get().byId[agent.kernelId]) ? banner.publicAddress : undefined, openToEverybody: (open: boolean) => { void triggers.openToEverybody(banner.triggerId!, open) } })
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
          {deadline !== undefined ? <span className="work-countdown" title={`${banner.expiresAtMs !== undefined ? "Grant ends" : "Next run"} at ${formatLocaleTime(deadline)}`}>{Math.floor(Math.max(0, deadline - now) / 60000)}:{String(Math.floor(Math.max(0, deadline - now) / 1000) % 60).padStart(2, "0")}</span> : null}
          {!readOnly && canControlGoal && activeGoal && (activeGoal.state === "blocked" || activeGoal.paused) ? <button type="button" className="button-ghost button-compact" data-action="resume-goal" aria-label={`Resume ${banner.label}`} disabled={disabled || goalAction.busy} onClick={() => { if (!disabled) void goalAction.run("resume", () => navigator.prompts.resumeGoal(agent, activeGoal)) }}>Resume</button> : null}
          {!readOnly && canControlGoal && activeGoal && !activeGoal.paused && activeGoal.state !== "blocked" ? <button type="button" className="button-ghost button-compact" data-action="pause-goal" aria-label={`Pause ${banner.label}`} disabled={disabled || goalAction.busy} onClick={() => { if (!disabled) void goalAction.run("pause", () => navigator.prompts.pauseGoal(agent, activeGoal)) }}>Pause</button> : null}
          {!readOnly && canControlGoal && activeGoal ? <><button type="button" className="button-ghost button-compact" data-action="edit-goal" aria-label={`Edit ${banner.label}`} disabled={disabled || goalAction.busy} onClick={() => { if (!disabled) setEditingGoal(banner) }}>Edit</button><button type="button" className="button-ghost button-compact" data-action="cancel-goal" aria-label={`Cancel ${banner.label}`} disabled={disabled || goalAction.busy} onClick={() => { if (!disabled) void goalAction.run("cancel", () => navigator.prompts.cancelGoal(agent, activeGoal)) }}>Cancel</button></> : null}
          {!readOnly && queued && banner.canSteer ? <ActionControl action="agent.queue"><button type="button" className="button-ghost button-compact" data-action="send-queued-prompt" aria-label={`Steer ${banner.label}`} disabled={disabled} onClick={() => { void steerQueued(queued) }}>Steer</button></ActionControl> : null}
          {!readOnly && queued && banner.canCancel !== false ? <ActionControl action="agent.queue"><button type="button" className="work-icon-action work-delete" data-action="cancel-queued-prompt" aria-label={`Remove ${banner.label} from the queue`} data-tooltip="Remove from queue" disabled={disabled} onClick={() => { void run(() => navigator.prompts.cancelQueued(agent, queued)) }}><Icon name="close" /></button></ActionControl> : null}
          {banner.counts ? <span className="work-countdown">{banner.counts}</span> : null}
          {banner.address ? <PhoneLocalButton data-phone-local="copy-trigger-address" type="button" className="button-ghost button-compact" data-action="copy-trigger-address" aria-label={`Copy the address of ${banner.label} ${banner.text}`} data-tooltip="Whoever has the address can use it" onClick={() => { void copyAddress(banner.address!) }}>Copy address</PhoneLocalButton> : null}
          {!readOnly && banner.address ? <ActionControl action="agent.trigger"><button type="button" className="button-ghost button-compact" data-action="new-trigger-key" aria-label={`New key for ${banner.label} ${banner.text}`} data-tooltip="Make a new address; the old one stops working" onClick={() => { void triggers.newKey(banner.triggerId!) }}>New key</button></ActionControl> : null}
          {banner.triggerId ? <span className="work-state" data-trigger-state>{banner.triggerEnabled ? "On" : "Off"}</span> : null}
          {!readOnly && !phone && banner.visitorAccess ? <ActionControl action="agent.trigger"><button type="button" className="button-ghost button-compact" data-action="address-visitors" aria-haspopup="dialog" aria-expanded={address?.id === banner.id} aria-label={`Visitors of ${banner.text}`} onClick={event => { const anchor = event.currentTarget; setVisitorsOf(open => open?.triggerId === banner.triggerId ? null : { triggerId: banner.triggerId!, anchor }) }}>Visitors</button></ActionControl> : null}
          {!readOnly && banner.triggerId ? <><ActionControl action="agent.trigger"><button type="button" className="button-ghost button-compact" data-action="toggle-trigger" aria-label={`${banner.triggerEnabled ? "Turn off" : "Turn on"} ${banner.label} ${banner.text}`} disabled={disabled} onClick={() => { if (!disabled) void triggers.toggle(banner.triggerId!, !banner.triggerEnabled) }}>{banner.triggerEnabled ? "Turn off" : "Turn on"}</button></ActionControl><ActionControl action="agent.trigger"><button type="button" className="work-icon-action work-delete" data-action="delete-trigger" aria-label={`Delete ${banner.label} ${banner.text}`} disabled={disabled} onClick={() => { if (!disabled) void triggers.remove(banner.triggerId!) }}><Icon name="trash" /></button></ActionControl></> : null}
          {banner.processId && banner.waitingSinceMs !== undefined && openMachinesRow && now - banner.waitingSinceMs >= LONG_WAIT_MS ? <><span className="work-countdown">{Math.floor((now - banner.waitingSinceMs) / 60000)} min</span><ActionControl action="room.job"><button type="button" className="work-icon-action" data-action="open-machines-row" aria-label={`Waiting ${Math.floor((now - banner.waitingSinceMs) / 60000)} min: show in Machines`} title="Show in Machines" onClick={() => openMachinesRow(banner.processId!)}><Icon name="desktop" /></button></ActionControl></> : null}
          {!readOnly && banner.processId && banner.remoteAvailable && processes.available ? <ActionControl action="machine.acquire"><button type="button" className="work-icon-action" data-action="run-queued-job-remotely" aria-label={`Run on a VM now: ${banner.text}`} title="Run it on a VM" disabled={disabled || processes.remote.busy} onClick={() => { if (!disabled) void processes.remote.run(banner.processId!) }}><Icon name="cloud" /></button></ActionControl> : null}
          {!readOnly && banner.processId ? <ActionControl action="room.job"><button type="button" className="work-icon-action work-delete" data-action="stop-queued-job" aria-label={`Stop ${banner.text}`} title="Stop" disabled={disabled} onClick={() => { if (!disabled) void processes.stop.run(banner.processId!) }}><Icon name="trash" /></button></ActionControl> : null}
          {!readOnly && banner.revokeId && revokeSudo ? <ActionControl action="room.sudo"><button type="button" className="work-icon-action work-delete" aria-label="Revoke task machine access" title="Delete revokes machine access" disabled={disabled} onClick={() => { void run(() => revokeSudo(banner.revokeId!)) }}><Icon name="trash" /></button></ActionControl> : null}
        </span>
    )
  }
  const renderRow = ({ banner, leaving }: typeof rows[number]) => {
    const { kind, detail } = kindAndDetail(banner.label)
    const queued = banner.queuedPromptId
    const sending = banner.outcome === "Sending…"
    const refusalNote = !sending && queued ? steerRefusals[queued] : undefined
    const inspectProps = { type: "button" as const, className: "work-copy", "data-action": "inspect-work", "aria-haspopup": "dialog" as const, "aria-label": `${banner.label}: ${banner.text}`, onClick: (event: React.MouseEvent<HTMLButtonElement>) => { event.currentTarget.focus(); inspect(banner.id) } }
    return (
      <div role="status" key={banner.id} className={`pane-work-status ${leaving ? "ap-leave" : "ap-enter"}`} inert={leaving} data-banner-id={banner.id} data-trigger-row={banner.triggerId ? "true" : undefined} data-sending={sending ? "true" : undefined} data-steer-refused={refusalNote ? "true" : undefined}>
        {sending || refusalNote ? null : <span className="work-kind" data-tooltip={kind !== banner.label ? banner.label : undefined}>{kind}</span>}
        {refusalNote ? (
          <div className="work-copy work-steer-refusal">
            <span className="work-steer-prompt">{banner.text}</span>
            <span className="work-steer-note" data-steer-refusal-note>{refusalNote}</span>
          </div>
        ) : phone ? (
          sending ? <span className="work-copy"><span>{banner.text}</span></span>
            : queued || inQueue(banner) ? <ActionControl action="agent.queue"><button {...inspectProps}><span>{banner.text}</span><Icon name="chevron" /></button></ActionControl>
            : banner.triggerId ? <ActionControl action="agent.trigger"><button {...inspectProps}><span>{banner.text}</span><Icon name="chevron" /></button></ActionControl>
            : banner.processId ? <ActionControl action="room.job"><button {...inspectProps}><span>{banner.text}</span><Icon name="chevron" /></button></ActionControl>
            : banner.revokeId ? <ActionControl action="room.sudo"><button {...inspectProps}><span>{banner.text}</span><Icon name="chevron" /></button></ActionControl>
            : <PhoneLocalButton data-phone-local="work-inspect" {...inspectProps}><span>{detail && banner.id.startsWith("audit:") ? `${detail}: ${banner.text}` : banner.text}</span><Icon name="chevron" /></PhoneLocalButton>
        ) : banner.goal ? (
          <button type="button" className="work-copy" data-action="inspect-work" aria-haspopup="dialog" aria-label={`Open ${banner.label}: ${banner.text}`} title={banner.need ?? banner.text} onClick={event => { event.currentTarget.focus(); inspect(banner.id) }}>
            <span>
              {detail && banner.nextRunAtMs === undefined ? `${detail}: ${banner.text}` : banner.text}
              {banner.goal.state === "blocked" && banner.goal.reason ? <span className="work-goal-reason" data-goal-reason> — {banner.goal.reason}</span> : null}
            </span>
          </button>
        ) : queued && !readOnly ? (
          <ActionControl action="agent.queue"><button type="button" className="work-copy" data-action="edit-queued-prompt" aria-label={`Edit ${banner.label}: ${banner.text}`} data-tooltip="Edit" disabled={disabled} onClick={() => { if (!disabled) setEditing(banner) }}><span>{banner.text}</span></button></ActionControl>
        ) : inQueue(banner) ? (
          <ActionControl action="agent.queue"><button type="button" className="work-copy" disabled aria-label={`${banner.label}: ${banner.text}`}><span>{banner.text}</span></button></ActionControl>
        ) : (
          <span className="work-copy" title={banner.need} data-tooltip={banner.need ? undefined : (detail && banner.nextRunAtMs === undefined ? `${detail}: ${banner.text}` : banner.text)} data-tooltip-overflow={banner.need ? undefined : "span"}><span>{detail && banner.nextRunAtMs === undefined ? `${detail}: ${banner.text}` : banner.text}</span></span>
        )}
        {refusalNote ? null : !phone ? workActions(banner) : sending ? <span className="work-actions"><span className="work-countdown">{banner.outcome}</span></span> : null}
        {phone && banner.launchWait ? <span className="work-wait">{banner.launchWait}</span> : null}
        {banner.notice ? <span className="work-notice" data-trigger-notice>{banner.notice}</span> : null}
      </div>
    )
  }
  const sudoNow = useQuarterMinuteNow(Boolean(interactionActions) && sudoWindows.length > 0)
  const hasLiveSudo = Boolean(interactionActions) && sudoWindows.some(window => window.expiresAtMs > sudoNow)
  const stackHasWorkChoice = hasWorkChoice || (Boolean(interactionActions) && passkeys.length > 0) || hasLiveSudo
  const subAgentTree = subAgents && subAgents.tree.root === agent.agentId && subAgentStripe(subAgents.tree) !== null ? subAgents : null
  const hasDecisionCard = Boolean(requests) || (Boolean(interactionActions) && passkeys.length > 0)
  if (rows.length === 0 && sudoWindows.length === 0 && passkeys.length === 0 && !subAgentTree && !requests && !usageLimit && notices.entries.length === 0) return null
  return (
    <>
      <section ref={stack} className="agent-work-stack" data-agent-work-stack data-has-work-choice={stackHasWorkChoice ? "true" : undefined} aria-label={name ? `Work for ${name}` : "Work"} tabIndex={0}>
        {rows.filter(row => row.banner.processId).map(renderRow)}
        {subAgentTree ? <SubAgentsStripe navigator={navigator} room={agent} tree={subAgentTree.tree} onOpenSubAgent={subAgentTree.open} readOnly={readOnly} /> : null}
        {requests}
        {usageLimit}
        {interactionActions ? <InteractionStripes sudoWindows={sudoWindows} passkeys={passkeys} actions={interactionActions} /> : null}
        {!hasDecisionCard ? notices.entries.map(entry => entry.card.kind === "notice" ? <NoticeRow key={entry.key} cardId={entry.card.cardId} notice={entry.card.notice} origin={null} held={!entry.answerable} onOpenLink={() => notices.dismiss(entry)} onDismiss={() => notices.dismiss(entry)} /> : null) : null}
        {rows.filter(row => !row.banner.processId).map(renderRow)}
      </section>
      {selected && <Overlay label={selected.label} className="app-popup work-editor-popup" layer="app-popup-layer" deferFocus={phone ? "after-transition" : false} onClose={() => inspect(null)}>
        <div className="app-popup-body" data-work-detail={selected.id}>
          <div className="work-kind">{selected.label}</div>
          <p data-goal-full-objective={selected.goal ? selected.goal.id : undefined}>{selected.text}</p>
          {selected.notice ? <p data-trigger-notice>{selected.notice}</p> : null}
          {selected.goal?.state === "blocked" && selected.goal.reason
            ? <p data-goal-reason>{selected.goal.reason}</p>
            : selected.need && selected.need !== selected.text ? <p>{selected.need}</p> : null}
          {selected.queuedPromptId && !readOnly && <ActionControl action="agent.queue"><button type="button" className="work-icon-action" data-action="edit-queued-prompt" disabled={disabled} onClick={() => { if (!disabled) setEditing(selected) }}>Edit</button></ActionControl>}
          {workActions(selected)}
          {goalProblem ? <p className="ap-error-final" role="alert" data-goal-problem>{goalProblem}</p> : null}
          {phone && !readOnly && selected.visitorAccess ? <AddressVisitors {...visitors(selected)} /> : null}
        </div>
      </Overlay>}
      {address && visitorsOf ? <AddressVisitorsMenu {...visitors(address)} anchor={visitorsOf.anchor} address={address.text} close={() => setVisitorsOf(null)} /> : null}
      {deskActive && editing?.queuedPromptId && (!phone || selected?.id === editing.id) ? <QueuedPromptEditor banner={editing} queuedId={editing.queuedPromptId} onSave={prompt => run(() => navigator.prompts.updateQueued(agent, editing.queuedPromptId!, prompt))} onDelete={() => run(() => navigator.prompts.cancelQueued(agent, editing.queuedPromptId!))} onClose={() => setEditing(null)} /> : null}
      {deskActive && editingGoal?.goal && (!phone || selected?.id === editingGoal.id) ? <GoalObjectiveEditor banner={editingGoal} goalId={editingGoal.goal.id} busy={goalAction.busy} problem={goalProblem} onSave={async objective => { await goalAction.run("edit", () => navigator.prompts.editGoal(agent, editingGoal.goal!, objective)) }} onClose={() => setEditingGoal(null)} /> : null}
    </>
  )
})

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
            {banner.canCancel !== false ? <ActionControl action="agent.queue"><button type="button" className="button-danger dialog-actions-lead" onClick={() => { void onDelete() }}><Icon name="trash" /> Delete</button></ActionControl> : null}
            <ActionControl action="agent.queue"><button type="button" className="button-inverted" disabled={!prompt.trim()} onClick={() => { void onSave(prompt) }}>Save</button></ActionControl>
          </footer>
        </div>
      </div>
    </Overlay>
  )
}

function GoalObjectiveEditor({ banner, goalId, busy, problem, onSave, onClose }: { readonly banner: RoomBanner; readonly goalId: string; readonly busy: boolean; readonly problem: string | null; readonly onSave: (objective: string) => Promise<void>; readonly onClose: () => void }) {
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
          {problem ? <p className="ap-error-final" role="alert" data-goal-problem>{problem}</p> : null}
        </div>
      </div>
    </Overlay>
  )
}

