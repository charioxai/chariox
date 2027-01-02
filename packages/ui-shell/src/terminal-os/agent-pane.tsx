// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { KioskLinkContext } from "./shell-link.js"
import { useAction } from "./data/use-action.js"
import { OperationStatusLines } from "./operation-status-lines.js"
// The same live agent pane renders on a Room canvas and in the carried portal.
import { memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type PointerEventHandler, type ReactNode } from "react"
import { reportUiError } from "./ui-error.js"
import { type KernelId, type Navigator, type PendingUserPrompt, type RoomAgent, type RoomBanner, type RoomDecision, type RoomInteraction, type RoomLiveness, type RoomSession, type RoomTranscript as Transcript, type RoomUsageLimit, type SessionHistoryOutlineTurn, decisionAsRequest } from "@chariox/terminal-domain"
import type { WindowTab } from "@chariox/terminal-os-model"
import { AgentDot } from "./agent-dot.js"
import { ActionControl } from "./action-control.js"
import { useAgentPaneCommands } from "./agent-pane-commands.js"
import { AgentConfig, SubAgentConfig } from "./agent-config.js"
import { AgentPath } from "./agent-path.js"
import type { AgentPathStep } from "./sub-agent-path.js"
import { SettingRefusal, type ReportedSettings } from "./agent-settings.js"
import { Icon } from "./icon.js"
import { useCarryAgent } from "./carry-state.js"
import { WAIT_ALREADY_ENDED, fullReplyPending, launchOf, livenessWithoutShownCards, livenessWithoutSubAgents, longMessages, savingStopped, savingStoppedAdvice, savingStoppedForGuest, stopTurnOf, turnOutcomeFailed, waitReasonText, withRunningTurn } from "@chariox/terminal-domain"
import { hasStoredAnswer, ReadOnlyUsageLimitCard, RoomTranscript, supersededTurnOutcomes, turnFailureMatchesText } from "./room-transcript.js"
import { PaneFind, PromptFailures, RoomWork } from "./lazy-surfaces.js"
import { useAgentNotices } from "./data/person-notices.js"
import { PanePlanContext } from "./pane-plan.js"
import { PaneWaitContext, PaneWorkspaceContext, TranscriptWaitRow, executeStopWaitsPlan, planStoppableWaits, transcriptWaitActive } from "./pane-activity.js"
import { usePaneNow } from "./pane-tick.js"
import { ContinuingClock } from "./pane-turn-info.js"

import { PendingPrompts, placePendingPrompts, type PendingSeen } from "./pending-prompts.js"
import type { AgentTree } from "./sub-agent-tree.js"
import { TAIL_BUFFER } from "./use-turn-window.js"
import { usePaneSelection } from "./use-pane-selection.js"
import { usePaneScroll } from "./use-pane-scroll.js"
import { RoomSetupRows } from "./room-setup.js"
import { usePanePlace } from "./use-pane-place.js"
import { useOutputPresentation } from "./use-output-presentation.js"
import type { Mentioned } from "./pane-references.js"
import { useRoomState, type RoomState } from "./use-room-state.js"
import { useFilteredStore } from "./use-store.js"
import { createStore } from "@chariox/terminal-domain"
import { usePasskeyHub } from "./passkey-context.js"
import { useCancelCreatingMachine } from "./creating-machine-context.js"
import { MachineContributionsContext } from "./machine-contributions.js"
import type { InteractionActions } from "./interaction-stripes.js"
import { InteractionCards } from "./lazy-surfaces.js"
import type { OfferNotice } from "./app-offers.js"
import { keepNotice, offerActions } from "./offer-actions.js"
import { OfferNotices, UsageLimitStripe } from "./lazy-surfaces.js"
import type { PasskeyPopupState } from "@chariox/terminal-domain"
import { unreachableNotice, useKernelRestarted } from "./kernel-unreachable.js"
import { roomOpenFailureText } from "./room-open-failure.js"

const idlePasskeys = createStore<PasskeyPopupState>({ entries: [], focus: null })
const EMPTY_PASSKEYS: readonly PasskeyPopupState["entries"][number][] = []
const EMPTY_OPERATIONS: readonly RoomInteraction[] = []
const EMPTY_QUEUED_BANNERS: readonly { readonly id: string; readonly text: string }[] = []

/** Structural JSON equality, scanning arrays from the tail so streamed turn appends short-circuit in O(1) without stringifying the turn. */
export function sameJsonValue(a: unknown, b: unknown): boolean {
  if (a === b || (a !== a && b !== b)) return true
  if (typeof a !== "object" || a === null || typeof b !== "object" || b === null) return false
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false
    for (let index = a.length - 1; index >= 0; index -= 1) if (!sameJsonValue(a[index], b[index])) return false
    return true
  }
  const left = a as Record<string, unknown>, right = b as Record<string, unknown>
  let leftCount = 0
  for (const key of Object.keys(left)) {
    const value = left[key]
    if (value === undefined) continue
    leftCount += 1
    if (!Object.prototype.hasOwnProperty.call(right, key) || !sameJsonValue(value, right[key])) return false
  }
  let rightCount = 0
  for (const key of Object.keys(right)) if (right[key] !== undefined) rightCount += 1
  return leftCount === rightCount
}

function useOutputRevision(latestTurn: SessionHistoryOutlineTurn | undefined, mine: readonly RoomInteraction[]): string {
  const committed = useRef<{ turn: SessionHistoryOutlineTurn | undefined; mine: readonly RoomInteraction[]; revision: number }>({
    turn: latestTurn,
    mine,
    revision: 0,
  })
  const changed = !sameJsonValue(committed.current.turn, latestTurn) || !sameJsonValue(committed.current.mine, mine)
  const nextRevision = committed.current.revision + (changed ? 1 : 0)
  useLayoutEffect(() => {
    committed.current = { turn: latestTurn, mine, revision: nextRevision }
  }, [latestTurn, mine, nextRevision])
  return String(nextRevision)
}

/** How long a followed turn may run on after its work ended, while the kernel's history still names the end it had before. */
const FOLLOWED_END_MS = 2_000

/**
 * The prompt whose turn the agent goes on with. The Room says that this work is over a moment before the history says how it ended,
 * so the turn runs until it does and never shows its earlier end in between. A goal that was paused or stopped ends at once.
 */
function useFollowedPrompt(agent: RoomAgent, history: Transcript | undefined): string | undefined {
  const last = useRef<string | undefined>(undefined)
  const [over, setOver] = useState<string | undefined>(undefined)
  const now = agent.followsPromptId
  const goal = agent.banners.find(banner => banner.goal?.id === `goal:${last.current}`)?.goal
  const settling = now === undefined && last.current !== undefined && over !== last.current
    && goal !== undefined && !goal.paused && goal.state !== "blocked" && goal.state !== "cancelled"
    && history?.turns.find(turn => (turn.prompt_id ?? turn.turn_id) === last.current)?.lifecycle !== "completed"
  useLayoutEffect(() => {
    if (now !== undefined) { last.current = now; setOver(undefined); return }
    if (!settling) { last.current = undefined; return }
    const timer = setTimeout(() => setOver(last.current), FOLLOWED_END_MS)
    return () => clearTimeout(timer)
  }, [now, settling])
  return now ?? (settling ? last.current : undefined)
}

export interface CarriedPaneView {
  readonly style: CSSProperties
  readonly className: string
  readonly actions: ReactNode
  readonly handles: ReactNode
  readonly drag: PointerEventHandler<HTMLElement>
}
export { AgentDot }

/** True when the pane's loaded conversation already renders a non-superseded failure card showing this stopped-task prompt's reason, so the bottom stripe would say it twice. */
export function stoppedBannerShownInConversation(
  banner: RoomBanner,
  turns: readonly SessionHistoryOutlineTurn[] | undefined,
  supersededOutcomes?: ReadonlySet<string>,
): boolean {
  const promptId = banner.stoppedPromptId?.trim()
  if (!promptId || !turns || turns.length === 0) return false
  const hidden = supersededOutcomes ?? supersededTurnOutcomes(turns).supersededOutcomes
  const bannerReason = banner.text.trim()
  return turns.some(turn => {
    if (turn.prompt_id !== promptId && turn.turn_id !== promptId) return false
    if (turn.lifecycle === "open" || !turn.outcome || !turnOutcomeFailed(turn.outcome)) return false
    if (hidden.has(turn.turn_id)) return false
    if (!bannerReason) return true
    return turnFailureMatchesText(turn.outcome, bannerReason, turn.completed_at_ms ?? turn.started_at_ms, true)
  })
}

export interface CrossRoomSubAgentPaneRow {
  readonly id: string
  readonly name: string
  readonly roomId?: string
  readonly roomName?: string
  readonly startedBy?: string
  readonly word: string
  readonly usageLimit?: RoomUsageLimit
  readonly reason?: string
}

/** Read-only pane for a sub-agent running in another Room or on another machine, showing one calm usage-limit card without buttons. */
export const CrossRoomSubAgentPane = memo(function CrossRoomSubAgentPane({
  row,
  unreachable,
  active,
  onSelect,
}: {
  readonly row: CrossRoomSubAgentPaneRow
  readonly unreachable: boolean
  readonly active: boolean
  readonly onSelect: () => void
}) {
  return (
    <article className={`agent-pane${active ? " pane-active" : ""}`} data-sub-agent-pane={row.id} tabIndex={0} onPointerDown={onSelect} onFocus={onSelect}>
      <header className="agent-head">
        <strong>{row.name}</strong>
        {row.startedBy ? <span>Started by {row.startedBy}</span> : null}
        <span>{row.roomName ?? row.roomId}</span>
        <span>{unreachable ? "Not reachable" : row.word}</span>
      </header>
      {unreachable ? <p>{unreachableNotice}</p> : row.usageLimit ? <ReadOnlyUsageLimitCard limit={row.usageLimit} /> : row.reason ? <div className="ap-error-final" role="alert" data-sub-agent-failure-reason><p>{row.reason}</p></div> : null}
    </article>
  )
})

/** A sub-agent's pane is read: its transcript and header, with the path down from the Room agent. The person steers it through its parent, so nothing here sends to it. */
export interface SubAgentView { readonly path: readonly AgentPathStep[]; readonly open: (agentId: string) => void; readonly settings: ReportedSettings; /** What the child waits on, from its node of the kernel's tree. */ readonly liveness?: RoomLiveness | undefined; /** Active usage-limit stop on the sub-agent so its read-only pane shows the calm card without buttons. */ readonly usageLimit?: RoomUsageLimit | undefined; /** Public failure reason from the agent tree when the sub-agent failed before or without a failed turn in its transcript. */ readonly reason?: string | undefined }

/** The parts of a Room that its agents' panes show: a pane is drawn again when one of these changes, not with every change of the Room. */
const paneRoom = ({ interactions, sudoWindows, operationStatuses, setup, connectionLost, manualRetry, roomNotices, title, phase, error, agents }: RoomState, agentId: string) => ({
  interactions, sudoWindows, operationStatuses, setup, connectionLost, manualRetry, roomNotices, title, phase, error,
  firstAgentId: agents[0]?.id, own: agents.find(agent => agent.id === agentId),
})

export const AgentPane = memo(function AgentPane({ subAgent, interactionBrowser, creation, floating, windowTab, navigator, kernelId, roomId, agent, mentions = [agent], onMention, decisions = [], subAgents, showPage, transcript: history, session, active, focused, ready, deskActive = true, initialTranscriptParts, onHide, holdDone = false, onFocus, canControlGoal = false }: { readonly subAgent?: SubAgentView; readonly deskActive?: boolean; readonly initialTranscriptParts?: number | undefined; readonly onHide?: (agent: RoomAgent) => void; readonly holdDone?: boolean; readonly canControlGoal?: boolean; readonly creation?: import("@chariox/terminal-os-model").CreatingRoom | null; readonly mentions?: readonly Mentioned[]; readonly onMention?: (id: string) => void; readonly decisions?: readonly RoomDecision[]; readonly subAgents?: { readonly tree: AgentTree; readonly open: (agentId: string) => void }; readonly showPage?: InteractionActions["showPage"]; readonly interactionBrowser?: InteractionActions["browser"]; readonly floating?: CarriedPaneView; /** The tab this pane belongs to, asked for when the agent is taken along from it. */ readonly windowTab: () => WindowTab;
  readonly navigator: Navigator; readonly kernelId: KernelId; readonly roomId: string; readonly agent: RoomAgent; readonly transcript: Transcript | undefined
  readonly session: RoomSession; readonly active: boolean; readonly focused: boolean; readonly ready: boolean; readonly onFocus?: (agentId: string) => void
}) {
  // Work that goes on under an earlier message (a resumed goal) makes that message's turn run again, everywhere in this pane.
  const followed = useFollowedPrompt(agent, history)
  const transcript = useMemo(() => history && withRunningTurn(history, followed), [history, followed])
  const kioskLink = useContext(KioskLinkContext)
  const carry = useCarryAgent()
  const cancelCreatingMachine = useCancelCreatingMachine()
  const machines = useContext(MachineContributionsContext)
  const Frame = floating ? "section" : "article"
  const scroll = useRef<HTMLDivElement | null>(null)
  const tail = useRef<HTMLDivElement | null>(null)
  // Find in thread: Ctrl/Cmd+F in the pane opens it (again: back into its field); Esc gives focus back to where it was.
  const [finding, setFinding] = useState(0)
  const [findQuery, setFindQuery] = useState<{ readonly text: string; readonly seq: number }>({ text: "", seq: 0 })
  const [findStep, setFindStep] = useState<{ readonly seq: number; readonly by: 1 | -1 } | null>(null)
  // What an App's offer left behind when the browser could not carry it out (the kernel closes the card when it hands the offer over).
  const [offerNotices, setOfferNotices] = useState<readonly OfferNotice[]>([])
  const findFrom = useRef<HTMLElement | null>(null)
  const hasLongAnswers = useMemo(() => transcript?.turns.some(hasStoredAnswer) ?? false, [transcript?.turns])
  const needsFullPane = hasLongAnswers || (transcript?.turns.length ?? 0) > TAIL_BUFFER + 1
  const selection = usePaneSelection(scroll, agent.id, session, needsFullPane)
  const find = (event: { target: EventTarget; key: string; ctrlKey: boolean; metaKey: boolean; altKey: boolean; shiftKey: boolean; preventDefault(): void; stopPropagation(): void }) => {
    if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) return
    if (event.key.toLowerCase() === "a" && scroll.current?.contains(event.target as Node)
        && !(event.target as Element).closest("input, textarea, select, [contenteditable]:not([contenteditable=false]), [role=dialog]")) {
      event.preventDefault(); event.stopPropagation()
      selection.selectAll()
      return
    }
    if (event.key.toLowerCase() !== "f") return
    event.preventDefault(); event.stopPropagation()
    if (!finding) { const active = scroll.current?.ownerDocument.activeElement; findFrom.current = active instanceof scroll.current!.ownerDocument.defaultView!.HTMLElement ? active : null }
    setFinding(request => request + 1)
  }
  // Implement: the agent leaves plan mode and gets the plan as its next prompt.
  const plans = useMemo(() => ({
    planning: !subAgent && agent.mode === "plan",
    implement: async (plan: string) => {
      const target = { kernelId, sessionId: roomId, agentId: agent.id }
      await navigator.prompts.setConfiguration(target, "build", undefined)
      await navigator.prompts.submit({ kind: "agent", agent: target, source: "explicit" }, `Implement this plan.\n\n${plan}`, [])
    },
  }), [navigator, kernelId, roomId, agent.id, agent.mode])
  const closeFind = () => { setFinding(0); const back = findFrom.current?.isConnected ? findFrom.current : scroll.current; back?.focus({ preventScroll: true }) }
  const room = useRoomState(session, useCallback((state: RoomState) => paneRoom(state, agent.id), [agent.id]))
  const focus = onFocus && (() => onFocus(agent.id))
  const retryRoom = useAction("room.retry", () => session.refresh())
  // A sub-agent's card shows in its room agent's pane and in its own read-only pane; the first answer in either closes it.
  const subAgentPane = subAgent !== undefined
  const mine = useMemo(() => room.interactions.filter(interaction => interaction.shownInAgentId === agent.id || (subAgentPane && interaction.agentId === agent.id)), [room.interactions, agent.id, subAgentPane])
  // The same rule as the terminal client: a decision shown here for another agent names the agent that asks, by the name the kernel gives with the card.
  const askedBy = (interaction: RoomInteraction) => interaction.agentId !== agent.id ? interaction.askerName : null
  // The kernel's own decisions for this agent (a blocked task, a login) ask like any other question, in the same stripes.
  const requests = useMemo(() => [...mine, ...decisions.map(decision => decisionAsRequest(decision, agent.id))], [mine, decisions, agent.id])
  const sudo = useMemo(() => room.sudoWindows.filter(window => window.agentId === agent.id), [room.sudoWindows, agent.id])
  // A sub-agent's usage limit shows as an interactive stripe in its parent's pane and as a read-only card (no buttons) in its own pane;
  // a Room agent's own stop lives solely on its conversation card.
  const ownUsageLimit = subAgent ? (subAgent.usageLimit ?? room.own?.usageLimit) : room.own?.usageLimit
  const limited = useMemo(() => {
    if (subAgent) return []
    return (subAgents?.tree.nodes ?? []).flatMap(node => node.usageLimit ? [{ id: node.agent_id, sessionId: node.room_id ?? roomId, name: node.alias, model: node.model, limit: node.usageLimit }] : [])
  }, [subAgent, roomId, subAgents?.tree.nodes])
  // While this agent's own usage-limit stop stands, its conversation card is the one place for it: its stopped-prompt receipt stays away.
  const limitedPrompt = ownUsageLimit?.promptId
  // Inline preview confirmations (e.g. mail_send) already state what waits with direct Send/Cancel right below the transcript; skip the extra "Waiting for your answer" clock row.
  const inlineConfirmOnly = mine.length > 0 && mine.every(interaction => interaction.appConfirmation)
  // The running turn names what its card below waits on, so the work and the decision read as one.
  const awaiting = inlineConfirmOnly ? undefined : mine.some(interaction => interaction.kind === "permission") ? "Waiting for your approval" : mine.length > 0 ? "Waiting for your answer" : undefined
  // The wait counts from the first card that holds the turn, not from the turn's start.
  const awaitingSince = !inlineConfirmOnly && mine.length > 0 ? Math.min(...mine.map(interaction => interaction.requestedAtMs)) : undefined
  // A Stop in progress is said by the turn it stops, in its status, from the click until the turn has ended: no row comes and goes.
  const stopOpen = useSyncExternalStore(
    navigator.stops.turns.subscribe,
    () => stopTurnOf(navigator.stops.turns.get(), { kernelId, sessionId: roomId, agentId: agent.id }) !== undefined,
  )
  const hub = usePasskeyHub()
  const passkeyStore = hub?.state ?? idlePasskeys
  // A critical choice of a request card opens its own prompt; the rest (sudo, access) would otherwise have no way back once closed.
  // A kernel-scoped access request (routing id "kernel-access") or a detached user-domain one (no session) belongs to no Room, so each Room of that kernel holds a stripe for it.
  const isPrimaryAgent = agent.id === room.firstAgentId
  const passkeyScope = `${isPrimaryAgent ? "1" : "0"}\0${kernelId}\0${roomId}`
  const passkeyCache = useRef<{ source: PasskeyPopupState | null; scope: string; result: PasskeyPopupState["entries"] }>({ source: null, scope: passkeyScope, result: EMPTY_PASSKEYS })
  const roomPasskeys = useSyncExternalStore(passkeyStore.subscribe, () => {
    const source = passkeyStore.get()
    if (source === passkeyCache.current.source && passkeyScope === passkeyCache.current.scope) return passkeyCache.current.result
    let next: PasskeyPopupState["entries"][number][] | null = null
    if (isPrimaryAgent && source.entries.length > 0) {
      for (let i = 0; i < source.entries.length; i++) {
        const entry = source.entries[i]!
        if (entry.origin === kernelId && (entry.prompt.sessionId === roomId || entry.prompt.kernelScopedAccess || entry.prompt.sessionId === "")) {
          if (!next) next = []
          next.push(entry)
        }
      }
    }
    const prev = passkeyCache.current.result
    const result = !next
      ? EMPTY_PASSKEYS
      : next.length === prev.length && next.every((item, index) => item === prev[index])
        ? prev
        : next
    passkeyCache.current = { source, scope: passkeyScope, result }
    return result
  })
  const passkeyStripes = useMemo(() => {
    if (roomPasskeys.length === 0) return EMPTY_PASSKEYS
    const filtered = roomPasskeys.filter(entry => !room.interactions.some(interaction => interaction.id === entry.prompt.interactionId))
    return filtered.length > 0 ? filtered : EMPTY_PASSKEYS
  }, [roomPasskeys, room.interactions])
  const catalog = useSyncExternalStore(navigator.launch.subscribe, () => launchOf(navigator.launch.get(), kernelId).catalog?.catalog)
  const operationStatuses = useMemo(() => {
    const all = room.operationStatuses
    if (!all || all.length === 0) return EMPTY_OPERATIONS
    const filtered = all.filter(status => status.shownInAgentId === agent.id)
    return filtered.length > 0 ? filtered : EMPTY_OPERATIONS
  }, [room.operationStatuses, agent.id])
  const interactionActions: InteractionActions = useMemo(() => ({
    browser: interactionBrowser,
    answer: async (interaction, choiceId, reply, files, username) => {
      // A kernel decision is answered by its own rules (a typed reply is checked against its limits first).
      if (decisions.some(decision => decision.id === interaction.id) || room.operationStatuses?.some(status => status.id === interaction.id)) { await session.respondToInteraction(interaction.id, interaction.customChoice?.id === choiceId ? { choiceId, reply: reply ?? "", ...(username ? { username } : {}) } : { choiceId, ...(files ? { files } : {}) }); return }
      const result = await session.answerInteraction(interaction.id, choiceId, reply, files, username); if (!result.answered && !result.closed) throw new Error(result.reason)
    },
    ...offerActions({
      kioskLink,
      grant: (operationId, files) => session.grantAppFile(operationId, files),
      take: operationId => session.acceptAppHostAction(operationId),
      takeFile: operationId => session.saveAppFileExport(operationId),
      keep: notice => setOfferNotices(keepNotice(notice)),
      done: async () => { await session.refresh() },
    }),
    inspectConfirmationInput: interaction => session.inspectAppConfirmationInput(interaction.id),
    sudo: async (entryId, action) => { const result = await session.controlSudo(entryId, action); if (!result.done) throw new Error(result.reason) },
    passkey: (sessionId, interactionId) => hub?.show(sessionId, interactionId, kernelId) ?? false,
    ...(showPage ? { showPage } : {}),
  }), [session, hub, kernelId, showPage, interactionBrowser, decisions, room.operationStatuses, kioskLink])
  // Tail following is local to each pane. Paging and scrolling never pull a
  // person away from the earlier output they chose to read.
  const latestTurn = transcript?.turns.at(-1)
  const runningTurn = latestTurn?.lifecycle === "open" ? latestTurn : undefined
  // The Stop is for the turn that ran at the click: a queued prompt's turn that starts right after it is not the one stopping.
  const stoppedTurn = useRef<string | undefined>(undefined)
  if (!stopOpen) stoppedTurn.current = runningTurn?.turn_id
  const stopping = stopOpen && (stoppedTurn.current === undefined || stoppedTurn.current === latestTurn?.turn_id)
  const output = useOutputRevision(latestTurn, mine)
  const turnIdsKey = useMemo(() => transcript?.turns.map(turn => turn.turn_id).join() ?? "", [transcript])
  const follow = usePaneScroll(scroll, transcript?.revision ?? "", latestTurn?.turn_id, latestTurn?.lifecycle === "open", output, transcript?.turns.length === 1 && !transcript.cursor, readBack, !floating)
  // The place the reader left comes back after a reload or when the Room returns; older turns are read until the place's turn is there.
  const { restoring, hidden: placing } = usePanePlace(scroll, follow.place, follow.moved, floating ? undefined : { kernelId, roomId, agentId: agent.id }, follow.laidOut, turnIdsKey, !transcript || !ready ? "loading" : transcript.error ? "whole" : transcript.paging ? "paging" : transcript.cursor ? "older" : "whole", () => void session.pageOlder(agent.id, "ahead"), turnId => { const turn = transcript?.turns.find(candidate => candidate.turn_id === turnId); return turn !== undefined && longMessages(turn, transcript!).every(message => message.complete) })
  // A reader who has left the end keeps the turns they read, also when many new ones begin while the page is away.
  const readsBack = !floating && !follow.following
  useEffect(() => readsBack ? session.holdPlace(agent.id) : undefined, [session, agent.id, readsBack])
  // Start on the first upward input, even inside a single answer many screens tall.
  // After that, refill only the stretch just above the reader.
  const readingBack = useRef(false)
  useEffect(() => { if (follow.following) readingBack.current = false }, [follow.following, agent.id])
  function readBack(top: number): void {
    if (restoring || !transcript?.cursor) return
    const first = !readingBack.current
    readingBack.current = true
    if (top <= 0) void session.pageOlder(agent.id, "boundary")
    else if (first) void session.pageOlder(agent.id, "ahead")
    else page()
  }
  // A prompt the kernel just started has its turn open in the kernel's history at once; the Room only learns of it by asking.
  const creationIssueKey = useMemo(() => JSON.stringify([kernelId, roomId]), [kernelId, roomId])
  const creationIssue = useSyncExternalStore(
    navigator.prompts.creationIssues.subscribe,
    () => navigator.prompts.creationIssues.get()[creationIssueKey],
  )
  useEffect(() => { if (creationIssue) reportUiError("room.creation", creationIssue) }, [creationIssue])
  const agentPending = useFilteredStore(
    navigator.prompts.pending,
    `${kernelId}\0${roomId}\0${agent.id}`,
    row => row.agent.kernelId === kernelId && row.agent.sessionId === roomId && row.agent.agentId === agent.id,
  )
  // A request the kernel did not take (send, stop, settings) is only logged; the pane's own dot turns to its error state for as long as the failure holds.
  // Client-side send refusals before anything reaches the agent (oversized files or full browser storage) are not faults of the agent.
  const requestFailed = useSyncExternalStore(
    navigator.prompts.failures.subscribe,
    () => navigator.prompts.failures.get().some(failure =>
      failure.agent.kernelId === kernelId
      && failure.agent.sessionId === roomId
      && failure.agent.agentId === agent.id
      && failure.cause.kind !== "too-large"
      && failure.cause.kind !== "unsaved"),
  )
  const continuing = agentPending.length > 0
  const canContinue = !subAgent && ready && agent.status !== "working" && !continuing
  const continueTurn = useMemo(() => canContinue ? async () => {
    await navigator.prompts.submit({ kind: "agent", source: "explicit", agent: { kernelId, sessionId: roomId, agentId: agent.id } }, "Continue", [])
    await session.refreshHistory()
  } : undefined, [canContinue, navigator, session, kernelId, roomId, agent.id])
  const acceptedHere = agentPending.length > 0 ? agentPending.filter(row => row.state === "accepted").map(row => row.id).join() : ""
  const seenAccepted = useRef(new Set(acceptedHere ? acceptedHere.split(",") : []))
  useEffect(() => {
    const now = acceptedHere ? acceptedHere.split(",") : []
    if (now.some(id => !seenAccepted.current.has(id))) void session.refreshHistory()
    seenAccepted.current = new Set(now)
  }, [acceptedHere, session])
  // The person's pending prompts show where the kernel will put them, from the first frame: the turn they start, or the queue.
  const shownTurns = useMemo(() => transcript?.turns.map(turn => ({ id: turn.turn_id, promptId: turn.prompt_id ?? undefined, text: shownPromptText(turn) })) ?? [], [transcript])
  // The transcript can show a queued prompt's turn before the Room's list lets go of its queue entry: a prompt that runs is no longer queued.
  const runningIds = runningTurn ? `${runningTurn.turn_id}\0${runningTurn.prompt_id ?? ""}` : ""
  const agentBanners = useMemo(() => {
    const ids = runningIds.split("\0")
    const started = (banner: RoomBanner) => banner.queuedPromptId !== undefined && ids.includes(banner.queuedPromptId)
    return agent.banners.some(started) ? agent.banners.filter(banner => !started(banner)) : agent.banners
  }, [agent.banners, runningIds])
  const queuedBanners = useMemo(() => {
    if (agentBanners.length === 0) return EMPTY_QUEUED_BANNERS
    const queued: { readonly id: string; readonly text: string }[] = []
    for (const banner of agentBanners) if (banner.queuedPromptId) queued.push({ id: banner.queuedPromptId, text: banner.text })
    return queued.length > 0 ? queued : EMPTY_QUEUED_BANNERS
  }, [agentBanners])
  const pendingSeen = useRef(new Map<string, PendingSeen>())
  const placed = placePendingPrompts(agentPending, shownTurns, queuedBanners, (agent.status === "working" && !agent.starting) || latestTurn?.lifecycle === "open", pendingSeen.current, Date.now())
  const handedOff = placed.shown.join()
  // A held hand-off happens on its own once the hold is over.
  const [, release] = useState(0)
  useEffect(() => {
    if (placed.holdUntil === null) return
    const timer = setTimeout(() => release(value => value + 1), Math.max(0, placed.holdUntil - Date.now()))
    return () => clearTimeout(timer)
  }, [placed.holdUntil])
  const held = placed.held.join()
  const shownTranscript = useMemo(() => transcript && held ? { ...transcript, turns: transcript.turns.filter(turn => !held.split(",").includes(turn.turn_id)) } : transcript, [transcript, held])
  const supersededOutcomes = useMemo(
    () => shownTranscript ? supersededTurnOutcomes(shownTranscript.turns).supersededOutcomes : undefined,
    [shownTranscript],
  )
  useEffect(() => { if (handedOff) navigator.prompts.shown(handedOff.split(",")) }, [handedOff, navigator])
  // A queue entry keeps the key it had while it was only the person's, so it does not leave and enter again when the Room lists it.
  const queueKeys = useRef(new Map<string, string>())
  for (const row of placed.queue) if (row.promptId) queueKeys.current.set(row.promptId, `queue:local:${row.id}`)
  const kernelRestarted = useKernelRestarted(navigator, kernelId)
  const openFailure = transcript ? null : roomOpenFailureText(room.phase, room.error)
  const banners = [...agentBanners.filter(banner => (!limitedPrompt || banner.stoppedPromptId !== limitedPrompt) && !stoppedBannerShownInConversation(banner, shownTranscript?.turns, supersededOutcomes)).map(banner => banner.queuedPromptId && queueKeys.current.has(banner.queuedPromptId) ? { ...banner, id: queueKeys.current.get(banner.queuedPromptId)! } : banner), ...placed.queue.map(row => ({ id: `queue:local:${row.id}`, label: "Queued prompt", text: row.text })), ...agent.status === "unreachable" && !kernelRestarted && (transcript || !openFailure) ? [{ id: "kernel-unreachable", label: "Not reachable", text: unreachableNotice }] : []]
  const agentNotices = useAgentNotices(kernelId, roomId, agent.id)
  const hasVisibleSubAgents = subAgents !== undefined && subAgents.tree.nodes.some(node => node.hidden !== true)
  const hasRoomWork = banners.length > 0 || requests.length > 0 || offerNotices.length > 0 || limited.length > 0 || sudo.length > 0 || passkeyStripes.length > 0 || hasVisibleSubAgents || agentNotices.entries.length > 0
  useOutputPresentation({ session, agentId: agent.id, revision: transcript?.revision ?? "", unread: agent.unread, focused: focused && !holdDone && (!agent.unread || !fullReplyPending(transcript)), tail })
  // Older turns load as the person reads back to the top of the pane.
  const olderAt = transcript?.cursor && !transcript.paging
  const page = () => {
    const element = scroll.current
    if (!transcript?.cursor || !element || restoring || transcript.error) return
    if (readingBack.current && element.scrollTop < element.clientHeight * 120) void session.pageOlder(agent.id, "refill")
    else if (olderAt && element.scrollTop < 40) void session.pageOlder(agent.id)
  }
  useEffect(() => {
    if (readingBack.current && ready && follow.laidOut) page()
  }, [ready, follow.laidOut, olderAt, transcript?.cursor])
  // A pane whose turns fit has nothing to scroll, so reading back could never reach the earlier ones: fill it until it scrolls or the history ends.
  // It stays hidden while it fills, so the earlier turns never push the later ones down in front of the person.
  // A failed page stops the filling; scrolling to the top retries it.
  const [filling, setFilling] = useState(false)
  useLayoutEffect(() => {
    const element = scroll.current
    const view = element?.ownerDocument.defaultView
    if (!element || !view || !ready || !transcript?.cursor || transcript.error) { setFilling(false); return }
    if (!olderAt) return
    const fill = () => {
      if (element.ownerDocument.hidden || element.closest("[hidden]") || element.clientHeight <= 0) return
      const fits = element.scrollHeight <= element.clientHeight + 1
      setFilling(fits)
      if (fits) void session.pageOlder(agent.id)
      // A saved place may be only one gesture from the oldest loaded turn.
      // Give it the same head start as a short tail before the first gesture.
      else if (!restoring && element.scrollTop < element.clientHeight * 48) void session.pageOlder(agent.id, "refill")
    }
    // In a real browser, ResizeObserver delivers after the frame's natural layout before paint,
    // avoiding a synchronous forced clientHeight/scrollHeight layout inside the open click task.
    const resize = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(fill) : null
    if (resize) {
      resize.observe(element)
      return () => resize.disconnect()
    }
    fill()
  }, [session, agent.id, ready, olderAt, transcript?.error, transcript?.turns.length, restoring])
  // A remembered outline can win the race with its newest reply even after the
  // Room is ready. Hold only the opening picture, never a later streaming turn.
  const [opened, setOpened] = useState(false)
  const latest = transcript?.turns.at(-1)
  const openingReply = !opened && room.phase !== "offline" && !room.connectionLost && !room.error
    && latest?.lifecycle === "completed" && !transcript?.error && fullReplyPending(transcript)
  useEffect(() => {
    if (opened || !latest) return
    if (!openingReply) { if (ready && follow.laidOut) setOpened(true); return }
    // As with the initial session read, a slow or unavailable reply must not hide the history indefinitely.
    const timer = setTimeout(() => setOpened(true), 1_500)
    return () => clearTimeout(timer)
  }, [opened, openingReply, latest?.turn_id, ready, follow.laidOut])
  const showRememberedStripe = subAgentPane && !ready && Boolean(transcript?.turns.length)
  const paneHidden = filling || openingReply || (placing && !showRememberedStripe)
  const wasPaneHidden = useRef(paneHidden)
  useLayoutEffect(() => {
    const revealed = wasPaneHidden.current && !paneHidden
    wasPaneHidden.current = paneHidden
    if (!revealed) return
    const pane = scroll.current
    if (pane && follow.following && pane.clientHeight > 0) pane.scrollTop = pane.scrollHeight
  }, [paneHidden, follow.following])
  const liveness = subAgent ? subAgent.liveness : agent.liveness
  // Omit cards already rendered in this pane's InteractionCards from WaitReasonLine so one pending card never repeats as stacked "Waiting …" rows.
  const shownCardIds = useMemo(() => new Set(requests.map(interaction => interaction.id)), [requests])
  const paneLiveness = useMemo(() => livenessWithoutShownCards(liveness, shownCardIds), [liveness, shownCardIds])
  // Row 2725: sub-agent waits belong in the Agents stripe only, never in the Waiting row, WaitLine, or TurnClock.
  // Keep raw waitEvents in PaneWaitContext so StoppableWait can detect sub_agent-only waits and avoid cancelWait on shared work_ids.
  const tasksOnlyLiveness = useMemo(() => livenessWithoutSubAgents(paneLiveness), [paneLiveness])
  const paneWait = useMemo(() => (subAgent ? { waitEvents: agent.waitEvents, goalTaskIds: agent.goalTaskIds, liveness: tasksOnlyLiveness } : { ...agent, liveness: tasksOnlyLiveness }), [subAgent, agent, tasksOnlyLiveness])
  // Running tool activity belongs inside the open turn's transcript (with elapsed time), never duplicated below the goal stripe.
  const footerLiveness = useMemo(() => {
    if (latestTurn?.lifecycle === "open" && tasksOnlyLiveness && !tasksOnlyLiveness.stalled && tasksOnlyLiveness.events.length === 0 && tasksOnlyLiveness.waitingOn?.kind === "tool") {
      return undefined
    }
    return tasksOnlyLiveness
  }, [latestTurn?.lifecycle, tasksOnlyLiveness])
  // Whether the Waiting row shows (shared with TranscriptWaitRow so the TurnClock pill never doubles above it).
  const stops = useSyncExternalStore(session.stops.subscribe, session.stops.get)
  const waitNow = usePaneNow(footerLiveness?.waitingOn?.kind === "tool")
  const waitShown = transcriptWaitActive(agent.waitEvents ?? [], footerLiveness, stops, waitNow)
  useAgentPaneCommands(scroll, envelope => {
    const cmd = envelope.command
    if (cmd.kind === "retryConnection") {
      envelope.handled = true
      if (!room.connectionLost || !room.manualRetry) { envelope.code = "not_disconnected"; envelope.message = "This Room is not waiting for a manual reconnect."; return }
      void retryRoom.run()
      envelope.detail = { retrying: true }
    } else if (cmd.kind === "scroll") {
      envelope.handled = true
      if (cmd.to === "latest") follow.latest()
      else follow.previousPrompt()
      envelope.detail = { to: cmd.to }
    } else if (cmd.kind === "continueTurn") {
      envelope.handled = true
      if (!continueTurn) { envelope.code = "cannot_continue"; envelope.message = "This agent has no retryable failed turn to continue."; return }
      envelope.pending = continueTurn().then(() => { envelope.detail = { continued: true } }, error => { envelope.code = "continue_failed"; envelope.message = error instanceof Error ? error.message : String(error) })
    } else if (cmd.kind === "offer") {
      envelope.handled = true
      const notice = cmd.notice ? offerNotices.find(item => item.id === cmd.notice) : offerNotices[0]
      if (!notice) { envelope.code = "no_offer"; envelope.message = "No App offer notice is currently shown in this pane."; return }
      if (cmd.action === "copy") {
        if (notice.kind !== "clipboard_write") { envelope.code = "not_clipboard_offer"; envelope.message = "That App offer notice is not clipboard text."; return }
        void window.navigator.clipboard?.writeText(notice.text)
      } else {
        setOfferNotices(current => current.filter(item => item.id !== notice.id))
      }
      envelope.detail = { action: cmd.action, notice: notice.id }
    } else if (cmd.kind === "find") {
      envelope.handled = true
      if (cmd.action === "close") {
        closeFind()
        envelope.detail = { open: false }
      } else {
        if (!finding) setFinding(request => request + 1)
        if (cmd.query !== undefined) setFindQuery(previous => ({ text: cmd.query!, seq: previous.seq + 1 }))
        if (cmd.action === "next" || cmd.action === "previous") setFindStep(previous => ({ seq: (previous?.seq ?? 0) + 1, by: cmd.action === "next" ? 1 : -1 }))
        envelope.detail = { open: true, ...(cmd.query !== undefined ? { query: cmd.query } : {}), ...(cmd.action ? { action: cmd.action } : {}) }
      }
    } else if (cmd.kind === "cancelWait") {
      envelope.handled = true
      if (cmd.all) {
        const plan = planStoppableWaits({
          events: agent.waitEvents ?? [],
          stops: session.stops.get(),
          goalTaskIds: agent.goalTaskIds,
          readOnly: subAgent !== undefined,
          unreachable: agent.status === "unreachable",
        })
        if (plan.stoppable.length === 0) {
          envelope.detail = { stopped: 0, skipped: plan.skipped }
        } else {
          envelope.pending = executeStopWaitsPlan(session, plan).then(outcome => {
            if (outcome.failed.length > 0 && outcome.stopped === 0) {
              envelope.code = "wait_cancel_failed"
              envelope.message = outcome.failed[0]!.reason
            } else {
              envelope.detail = { stopped: outcome.stopped, skipped: plan.skipped + outcome.failed.length }
            }
          })
        }
      } else {
        const work = cmd.wakeId ? session.cancelWake(cmd.wakeId) : session.cancelWait(cmd.taskId!, cmd.startedAtMs!)
        envelope.pending = work.then(result => {
          if (!result.done && result.code !== WAIT_ALREADY_ENDED) { envelope.code = "wait_cancel_failed"; envelope.message = result.reason }
          else envelope.detail = cmd.wakeId ? { wake_id: cmd.wakeId } : { task_id: cmd.taskId, started_at_ms: cmd.startedAtMs }
        })
      }
    }
  })
  const content = (
    <>
      <header className={`agent-head${floating ? " carry-panel-head" : ""}${finding ? " finding" : ""}`} onPointerDown={floating?.drag}>
        {subAgent ? <AgentPath path={subAgent.path} open={subAgent.open} /> : agent.name ? <strong data-tooltip={agent.name} data-tooltip-overflow data-tooltip-placement="bottom">{agent.name}</strong> : <strong className="agent-inline-pending" aria-hidden="true">reviewer</strong>}
        {agent.startedBy ? <span>Started by {agent.startedBy}</span> : null}
        {finding ? <PaneFind scroll={scroll} request={finding} initialQuery={findQuery.text} querySeq={findQuery.seq} stepRequest={findStep} close={closeFind} /> : null}
        {subAgent
          ? <SubAgentConfig deskActive={deskActive} name={agent.name} settings={subAgent.settings} idle={agent.status === "idle"} status={<AgentDot status={agent.status} label={agent.status === "error" && (ownUsageLimit !== undefined || agent.outcome?.kind === "usage_limit") ? "Usage over" : true} />} />
          : <AgentConfig ready={ready} deskActive={deskActive} navigator={navigator} target={{ kernelId, sessionId: roomId, agentId: agent.id }} agent={agent} session={session} idle={!(requestFailed && agent.status !== "unreachable") && agent.status === "idle"} status={<AgentDot status={requestFailed && agent.status !== "unreachable" ? "error" : agent.status} label={!requestFailed && agent.status === "error" && (ownUsageLimit !== undefined || agent.outcome?.kind === "usage_limit") ? "Usage over" : true} />} />}
        <span className="pane-actions">
          {floating ? floating.actions : subAgent ? null : <>
          <ActionControl action="agent.carry"><button type="button" className={`pane-action carry-agent-action${carry?.carried?.target.agentId === agent.id && carry.carried.target.sessionId === roomId && carry.carried.target.kernelId === kernelId ? " active" : ""}`} data-pane-action="carry" data-tooltip-shortcut="carryAgent" data-tooltip="Carry agent with you" aria-label={`Carry ${agent.name} with you`} onClick={() => carry?.start({ kernelId, sessionId: roomId, agentId: agent.id }, windowTab(), session, interactionBrowser, canControlGoal)}><Icon name="carry" /></button></ActionControl>
          {onHide ? <ActionControl action="room.pane_hide"><button type="button" className="pane-action" data-pane-action="hide" data-tooltip-shortcut="hidePane" data-tooltip="Hide" aria-label={`Hide ${agent.name}`} onClick={() => onHide(agent)}><Icon name="minus" /></button></ActionControl> : null}
          </>}
        </span>
      </header>
      {/* Above the conversation, not in it: a question that waits stays in sight wherever the person reads. */}
      <OperationStatusLines statuses={operationStatuses} actions={interactionActions} disabled={!ready} />
      <div ref={scroll} data-pane-anchor={needsFullPane || !!transcript?.cursor || undefined} className={`agent-terminal ap ap-column${paneHidden ? " filling" : ""}`} role="log" aria-live="off" tabIndex={0} aria-label={`${agent.name} transcript`} {...follow.events} onScroll={() => { follow.events.onScroll(); page() }}>
        {agent.id === room.firstAgentId ? <RoomSetupRows steps={room.setup} retry={() => { void session.retrySetup().catch(error => reportUiError("room-setup.retry", error)) }} dismiss={() => { void session.dismissSetup().catch(error => reportUiError("room-setup.dismiss", error)) }} /> : null}
        {room.connectionLost && !kernelRestarted ? <p className="pane-transcript-progress" role="status" data-connection-lost>Connection lost{room.manualRetry ? <> <ActionControl action="room.retry"><button type="button" className="button-secondary button-compact" disabled={retryRoom.busy} onClick={() => { void retryRoom.run() }}>Retry</button></ActionControl></> : null}</p> : null}
        {agent.subscriptionErrors?.map(id => <p key={id} className="pane-transcript-progress" role="alert" data-subscription-error={id}>Subscription stopped</p>)}
        {creation?.machine ? machines?.renderProgress(creation.machine,
          cancelCreatingMachine ? () => { void cancelCreatingMachine(creation.id) } : undefined) : null}
        {creation?.progress ? <p className="pane-transcript-progress" role="status">{creation.progress}</p> : null}
        {transcript ? <PaneWorkspaceContext.Provider value={agent.workspace?.id}><PaneWaitContext.Provider value={paneWait}><PanePlanContext.Provider value={plans}><RoomTranscript progressive={!restoring} wholeAnswers={restoring || finding > 0 || selection.active} initialParts={initialTranscriptParts} readOnly={subAgentPane} suppressLiveWait onContinue={continueTurn} status={stopping ? "Stopping…" : awaiting} statusSinceMs={stopping ? undefined : awaitingSince} liveness={tasksOnlyLiveness} hideClock={agent.status === "unreachable" || (!stopping && (inlineConfirmOnly || (!awaiting && waitShown)))} agentWorking={agent.status === "working"} usageLimit={ownUsageLimit} usageLimitControls={subAgentPane ? undefined : { navigator, model: agent.model }} agentId={agent.id} transcript={shownTranscript!} roomNotices={agent.id === room.firstAgentId ? room.roomNotices : undefined} session={session} catalog={catalog} mentions={mentions} onMention={onMention} /></PanePlanContext.Provider></PaneWaitContext.Provider></PaneWorkspaceContext.Provider> : savingStopped(room.error) ? <div className="ap-error-final" role="alert" data-saving-stopped><p>This machine can no longer save, so this Room cannot be opened.</p><p className="ap-why">{savingStoppedAdvice(savingStoppedForGuest(room.error))}</p></div>
          : openFailure ? <p className="pane-transcript-progress" role="alert" data-room-open-error>{openFailure}</p>
          : <div className="ap-skeleton" role="status" aria-label="Loading conversation"><i /><b /><b /></div>}
        {!transcript && subAgent && ownUsageLimit && !savingStopped(room.error) ? <ReadOnlyUsageLimitCard limit={ownUsageLimit} /> : null}
        {subAgent?.reason && !ownUsageLimit && !(shownTranscript?.turns.at(-1)?.outcome && turnOutcomeFailed(shownTranscript.turns.at(-1)!.outcome!)) ? <div className="ap-error-final" role="alert" data-sub-agent-failure-reason><p>{subAgent.reason}</p></div> : null}
        <PendingPrompts rows={placed.turn} starting={agent.starting === true} stopping={stopping} />
        {agent.status === "working" && !agent.starting && latestTurn?.lifecycle !== "open" && placed.turn.length === 0 && !stopping && !subAgentPane && !inlineConfirmOnly && !waitShown ? <ContinuingClock sinceMs={liveness?.waitingOn?.sinceMs ?? liveness?.lastActivityAtMs} /> : null}
        <PromptFailures prompts={navigator.prompts} agent={{ kernelId, sessionId: roomId, agentId: agent.id }} />
        <SettingRefusal navigator={navigator} agent={{ kernelId, sessionId: roomId, agentId: agent.id }} />
        <TranscriptWaitRow navigator={navigator} agent={{ kernelId, sessionId: roomId, agentId: agent.id }} events={agent.waitEvents ?? []} liveness={footerLiveness} goalTaskIds={agent.goalTaskIds} session={session} readOnly={subAgent !== undefined} active={active} deskActive={deskActive} ready={ready && !room.connectionLost} />
        <div className="ap-reserve" aria-hidden="true" />
        <div ref={tail} className="terminal-os-output-tail" aria-hidden="true" />
        {follow.away ? <ActionControl action="agent.scroll"><button type="button" className={`ap-jump shown${follow.unread ? " fresh" : ""}`} aria-label="Jump to latest" data-tooltip="Jump to latest · End" onClick={follow.latest}><Icon name="down" /></button></ActionControl> : null}
        {follow.awayStart ? <ActionControl action="agent.scroll"><button type="button" className="ap-jump ap-jump-up shown" aria-label="Previous prompt" data-tooltip="Previous prompt · ⌥↑" onClick={follow.previousPrompt}><Icon name="down" /></button></ActionControl> : null}
      </div>
      {hasRoomWork ? <RoomWork deskActive={deskActive} navigator={navigator} agent={{ kernelId, sessionId: roomId, agentId: agent.id }} name={agent.name} revokeSudo={id => session.revokeSudo(id)} banners={banners} requests={requests.length > 0 || offerNotices.length > 0 ? <>{offerNotices.length > 0 ? <OfferNotices notices={offerNotices} onDismiss={id => setOfferNotices(current => current.filter(item => item.id !== id))} copy={text => { void window.navigator.clipboard?.writeText(text) }} /> : null}{requests.length > 0 ? <InteractionCards roomId={roomId} interactions={requests} actions={interactionActions} askedBy={askedBy} agentName={agent.name} roomTitle={room.title} /> : null}</> : null} hasWorkChoice={offerNotices.length > 0 || requests.some(interaction => !interaction.appConfirmation || interaction.choices.length > 0 || Boolean((interaction.filePick && interactionActions.grantFiles) || interaction.fileRequest) || Boolean(interaction.customChoice) || Boolean(interaction.kind === "choice" && (interaction.browserTabId ?? interaction.browserRegion?.tab_id) && interactionActions.showPage))} usageLimit={limited.length > 0 ? <>{limited.map(entry => <UsageLimitStripe key={entry.id} navigator={navigator} session={session} agent={{ kernelId, sessionId: entry.sessionId, agentId: entry.id }} model={entry.model} limit={entry.limit} askedBy={entry.name} />)}</> : null} sudoWindows={sudo} passkeys={passkeyStripes} interactionActions={interactionActions} subAgents={subAgents} readOnly={subAgent !== undefined} disabled={kernelRestarted} canControlGoal={canControlGoal && subAgent === undefined} /> : null}
    </>
  )
  return (
    <Frame style={floating?.style} className={floating ? floating.className : `agent-pane${active ? " pane-active" : ""}`} data-room-pane={floating || subAgent ? undefined : agent.id} data-sub-agent-pane={subAgent ? agent.id : undefined} tabIndex={subAgent ? 0 : undefined} data-carried-agent={floating ? agent.id : undefined} onPointerDown={focus} onFocus={focus} onKeyDown={find}>
      {floating ? <div className="carry-panel-content">{content}</div> : content}
      {floating?.handles}
    </Frame>
  )
})

/** A turn's prompt as the person wrote it. */
function shownPromptText(turn: SessionHistoryOutlineTurn): string {
  const prompt = turn.user_prompt as { readonly entry?: { readonly text?: unknown } } | null
  return typeof prompt?.entry?.text === "string" ? prompt.entry.text : ""
}
