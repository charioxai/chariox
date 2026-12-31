// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The classic headless renderer supplies markdown, tool-display and diffs.
// React owns the turns and paging; no classic pane controller or DOM is reused.
import { PaneButton } from "../design-system/PaneButton.js"
import { memo, startTransition, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react"
import { flushSync } from "react-dom"
import { reportUiError } from "./ui-error.js"
import { clockTime, dayAndClockTime, formatLocalClockOrDay, isSubAgentWait, providerRegistryVersion, subscribeProviderRegistry, type AgentRef, type Navigator, type ProviderCatalog, type RoomLiveness, noteOnlyPrompt, parseContextCompaction, turnOutcomeExplanation, turnOutcomeFailed, type TurnOutcome, longMessages, turnRows, type LongMessage, type RoomAgent, type RoomSession, type RoomTranscript as Transcript, type RoomUsageLimit, type SessionHistoryOutlineTurn, type SessionHistoryPageEntry, type KernelId, usageLimitAccountLabel, type UsageLimitAction } from "@chariox/terminal-domain"
import { mergeTerminalToolCallAndOutputSnapshots, parseToolSnapshotRecord, readNonEmptyString } from "@chariox/terminal-domain/dist/transcript/tool-call-records.js"
import { parseToolDisplay } from "@chariox/terminal-domain/dist/transcript/tool-display.js"
import { agentMessageDisplay, renderFreeformTranscriptEntry, steeredTag } from "../transcript/freeform-transcript-renderer.js"
import { projectTerminalHistoryEntry } from "../transcript/history-output-records.js"
import { entryHistorySequences, mergeTerminalOutputEntry } from "../transcript/output-entry-state.js"
import type { TerminalOutputEntry } from "../transcript/runtime-state.js"
import { Markup } from "./markup.js"
import { Icon } from "./icon.js"
import { OpenAccountsContext, PaneTurnInfo, TurnClock } from "./pane-turn-info.js"
import { PaneCode, PaneMarkdown, PaneMentionContext, PaneStreamingContext } from "./pane-content.js"
import { useMarkdownLibrary } from "./markdown-library-chunk.js"
import { type Mentioned, PaneOpenFileContext } from "./pane-references.js"
import { PaneTool, PhoneCallRow, toolRow, toolHasContent, toolHasDetails, ToolBody, type BackgroundCall, type PhoneCallRef, type ToolTiming } from "./pane-tool.js"
import { ActionControl } from "./action-control.js"
import { ActivityRow, CallRow, CallRun, PaneOpenRowsContext, PaneWaitContext, WaitLine } from "./pane-activity.js"
import { observeRunTime, type RunTime } from "./pane-tick.js"
import { stepTense } from "./step-tense.js"
import { exitPlanModePlan, PanePlanContext, PlanCard, proposedPlan } from "./pane-plan.js"
import { offerInterruptedPrompt, recallPrompt } from "./prompt-recall.js"
import { activityRunLabel, partitionActivity, thoughtMember, type ActivityMember } from "./activity-run.js"
import { PaneImage } from "./pane-images.js"
import { HtmlVisual, isVisualShow, shownVisual } from "./pane-visual.js"
import { completePane, PANE_COMPLETE, PANE_NAVIGATE } from "./use-pane-scroll.js"
import { useUsageLimitAlternatives, useUsageLimitDecision } from "./data/use-usage-limit.js"

/** Actions for the agent's own usage-limit card inside its conversation. */
export type UsageLimitCardControls = { readonly navigator: Navigator; readonly model: RoomAgent["model"] }

/** A newly opened pane's first commit draws this many parts from the end (a turn's prompt counts as one): its newest turn's tail. */
const FIRST_PARTS = 12
/** Each later frame draws as many more parts as fit in about this long, measured from the frame before. */
const CHUNK_MS = 8

export const hasStoredAnswer = (turn: SessionHistoryOutlineTurn) => turn.blobs?.some(blob => blob.kind === "provider_output") === true

export const RoomTranscript = memo(function RoomTranscript({ agentId, transcript, roomNotices, session, catalog, mentions, onMention, onContinue, status, statusSinceMs, liveness, hideClock = false, usageLimit, usageLimitControls, agentWorking = false, readOnly = false, progressive = false, initialParts = FIRST_PARTS, suppressLiveWait = false, wholeAnswers = true }: { /** Show older answers in full for find, restoration and non-pane readers. */ readonly wholeAnswers?: boolean; /** The agent's liveness, passed only to the newest turn's clock so settled turns stay memoized. */ readonly liveness?: RoomLiveness | undefined; /** The agent's active usage-limit stop so the stopped turn's card reflects the newest known reset time or manual-wait state. */ readonly usageLimit?: RoomUsageLimit | null | undefined; /** When set, the stopped turn's usage-limit card carries the Cancel / Resume control on its right end. */ readonly usageLimitControls?: UsageLimitCardControls | undefined; /** True while the agent is actively working on a turn (including a usage-limit retry before its outline turn arrives). */ readonly agentWorking?: boolean; /** Draw the newest turn's tail first and the rest in later frames (a pane that opens); off for a pane restoring a saved place. */ readonly progressive?: boolean; readonly initialParts?: number | undefined; readonly readOnly?: boolean; /** Row 1256: true inside AgentPane where TranscriptWaitRow owns the active wait at the end of the transcript. */ readonly suppressLiveWait?: boolean; readonly statusSinceMs?: number | undefined; /** Suppress the bottom TurnClock while an inline confirmation card sits right below the transcript. */ readonly hideClock?: boolean; readonly onContinue?: () => Promise<void>; /** What the running turn says instead of its step: a Stop in progress, or what a stripe of this agent waits on the person for. */ readonly status?: string; readonly agentId: string; readonly transcript: Transcript; readonly roomNotices?: readonly SessionHistoryPageEntry[] | undefined; readonly session: RoomSession; readonly catalog?: ProviderCatalog | null | undefined; readonly mentions?: readonly Mentioned[]; readonly onMention?: (id: string) => void }) {
  // Stable per agent, so a re-render does not read the same image again.
  const readImage = useCallback((path: string) => session.readImage(agentId, path), [session, agentId])
  const readVisual = useCallback((path: string) => session.readVisual(agentId, path), [session, agentId])
  useEffect(() => { if (transcript.error) reportUiError("transcript", transcript.error) }, [transcript.error])
  useEffect(() => { for (const [blobId, error] of Object.entries(transcript.blobErrors)) reportUiError(`transcript.blob ${blobId}`, error) }, [transcript.blobErrors])
  // Every Room update renders the transcript; the context keeps its identity so its many readers are not rendered again with it.
  // Without a Room to show the Files view in, paths stay plain text.
  const openInRoom = useContext(PaneOpenFileContext)
  const latest = useRef({ openInRoom, onMention }); latest.current = { openInRoom, onMention }
  const locateFile = openInRoom?.locate
  const context = useMemo(() => ({
    kernelId: session.kernelId, roomId: session.roomId,
    agents: mentions ?? [], go: (id: string) => latest.current.onMention?.(id), readImage, readVisual,
    ...(locateFile ? { openFile: (path: string) => latest.current.openInRoom?.open(agentId, path), locateFile: (path: string) => locateFile(agentId, path) } : {}),
  }), [session.kernelId, session.roomId, mentions, agentId, locateFile, readImage, readVisual])
  // B' PROGRESSIVE DRAW: a pane that opens draws `budget` parts from the end, its newest turn's tail, and more each frame, above the
  // viewport, until the whole transcript is drawn; it never draws less again. Find, keys and copy ask for the whole of it at once.
  const [budget, setBudget] = useState(initialParts)
  // Once drawn whole (a pane that restored a place, then settled), it stays whole: nothing drawn is ever taken away.
  const wasWhole = useRef(false)
  if (!progressive || budget === Infinity) wasWhole.current = true
  const whole = wasWhole.current
  const counts = useRef(new Map<string, number>())
  const chunk = useRef(initialParts)
  const renderedAt = useRef(0)
  const mark = useRef<HTMLSpanElement | null>(null)
  renderedAt.current = performance.now()
  // The turns drawn now, newest first; a turn the budget covers whole gets no limit, so its props are those of a whole transcript and a
  // later chunk does not draw it again (RoomTurn is memoized). On frame 1 before RoomTurn reports measured part counts, estimate from the
  // turn outline so short multi-turn conversations paint whole on frame 1 without a 2-frame vertical shift.
  const limits = new Map<string, number | undefined>()
  if (!whole) {
    let left = budget
    for (const turn of [...transcript.turns].reverse()) {
      if (left <= 0) break
      const measured = counts.current.get(turn.turn_id)
      const parts = measured ?? Math.max(1, (turn.user_prompt ? 1 : 0) + turnRows(turn).length + (turn.blobs?.length ?? 0))
      limits.set(turn.turn_id, left >= parts ? undefined : left)
      left -= parts
    }
  }
  // What is drawn stays drawn (review c#754): a turn drawn once keeps rendering when the budget moves to a newer turn (limit 0 draws what it
  // already showed; RoomTurn keeps its own boundary as output grows).
  const drawnTurns = useRef(new Set<string>())
  if (!whole) {
    for (const turnId of drawnTurns.current) if (!limits.has(turnId)) limits.set(turnId, 0)
    for (const turnId of limits.keys()) drawnTurns.current.add(turnId)
  }
  const onParts = useCallback((turnId: string, parts: number) => { counts.current.set(turnId, parts) }, [])
  useLayoutEffect(() => {
    if (whole || transcript.turns.length === 0) return
    const total = transcript.turns.reduce((sum, turn) => sum + (counts.current.get(turn.turn_id) ?? Infinity), 0)
    // Everything is drawn: the transcript is whole from now on, without drawing it again for that (a short one is whole in its first commit).
    if (total <= budget) { wasWhole.current = true; return }
    chunk.current = Math.max(2, Math.min(64, Math.round(chunk.current * CHUNK_MS / Math.max(performance.now() - renderedAt.current, 0.5))))
    const view = mark.current?.ownerDocument.defaultView
    if (!view) return
    const frame = view.requestAnimationFrame(() => setBudget(drawn => drawn === Infinity ? drawn : drawn + chunk.current))
    return () => view.cancelAnimationFrame(frame)
  })
  useLayoutEffect(() => {
    if (whole) return
    const own = mark.current, host = own?.closest<HTMLElement>(".agent-terminal") ?? own?.parentElement
    if (!host) return
    const all = (event: Event) => { if ((event as CustomEvent<{ sync?: boolean }>).detail?.sync === false) setBudget(Infinity); else flushSync(() => setBudget(Infinity)) }
    host.addEventListener(PANE_COMPLETE, all)
    host.addEventListener("copy", all, true)
    return () => { host.removeEventListener(PANE_COMPLETE, all); host.removeEventListener("copy", all, true) }
  }, [whole])
  const showStart = !transcript.cursor && !transcript.partial
  const leadingNotices = useMemo(() => {
    const byIndex = new Map<number, SessionHistoryPageEntry>()
    for (const notice of roomNotices ?? []) byIndex.set(notice.entry_index, notice)
    if (showStart) {
      for (const notice of transcript.notices ?? []) byIndex.set(notice.entry_index, notice)
    }
    if (byIndex.size === 0) return []
    const ordered = [...byIndex.values()].sort((a, b) => a.entry_index - b.entry_index)
    return historyEntries(ordered, agentId, "room-notices", catalog)
  }, [agentId, catalog, roomNotices, showStart, transcript.notices])
  // Hide stale usage cards once work moved on (any later answer, newer usage stop, or non-usage end),
  // and hide transient error cards/notices when Chariox itself retried/resumed without a new person message
  // and a later auto-continuation turn produced a real answer. Stored history is never mutated.
  const { supersededOutcomes, recoveredErrorTurns } = useMemo(
    () => supersededTurnOutcomes(transcript.turns, agentWorking),
    [transcript.turns, agentWorking],
  )
  const activeUsageTurnId = useMemo(() => {
    if (!usageLimit) return undefined
    const matched = transcript.turns.find(turn => turn.outcome?.kind === "usage_limit" && turn.prompt_id === usageLimit.promptId)
    if (matched && !supersededOutcomes.has(matched.turn_id)) return matched.turn_id
    for (let i = transcript.turns.length - 1; i >= 0; i--) {
      const turn = transcript.turns[i]!
      if (turn.outcome?.kind === "usage_limit" && !supersededOutcomes.has(turn.turn_id)) return turn.turn_id
      if (turn.lifecycle !== "open") break
    }
    return undefined
  }, [supersededOutcomes, transcript.turns, usageLimit])
  const usageLimitSuperseded = useMemo(() => {
    if (!usageLimit) return false
    return transcript.turns.some(turn => turn.prompt_id === usageLimit.promptId && supersededOutcomes.has(turn.turn_id))
  }, [supersededOutcomes, transcript.turns, usageLimit])
  const ownUsageControls = readOnly ? undefined : usageLimitControls
  return <PaneMentionContext.Provider value={context}><PaneOpenRowsContext.Provider value={session}>
    {transcript.paging ? <div className="ap-skeleton" role="status" aria-label="Loading earlier turns"><i /><b /><b /></div> : showStart ? <p className="ap-start">Start of conversation{transcript.turns.length > 0 ? ` · ${dayAndClockTime(transcript.turns[0]!.started_at_ms)}` : ""}</p> : null}
    {leadingNotices.length > 0 ? <div className="ap-notices" data-room-notices>{leadingNotices.map(entry => entry.role === "error" ? <div key={entry.key} data-entry-key={entry.key} className="ap-error-final" role="alert"><p>{entry.text}</p></div> : <TranscriptEntry key={entry.key} entry={entry} />)}</div> : null}
    {whole ? null : <span hidden ref={mark} data-transcript-progress />}
    {transcript.turns.map(turn => {
      if (!whole && !limits.has(turn.turn_id)) return null
      const isLatest = transcript.turns.at(-1)?.turn_id === turn.turn_id
      const isUsageTurn = turn.turn_id === activeUsageTurnId
      const Turn = !readOnly && hasStoredAnswer(turn) ? LongAnswerTurn : RoomTurn
      return <Turn key={turn.turn_id} {...whole ? {} : { limit: limits.get(turn.turn_id), onParts }} latest={isLatest} onContinue={isLatest ? onContinue : undefined} status={isLatest ? status : undefined} statusSinceMs={isLatest ? statusSinceMs : undefined} liveness={isLatest ? liveness : undefined} hideClock={isLatest && hideClock} hideOutcome={supersededOutcomes.has(turn.turn_id)} hideErrorNotices={recoveredErrorTurns.has(turn.turn_id)} usageLimit={isUsageTurn ? usageLimit : undefined} usageLimitControls={isUsageTurn ? ownUsageControls : undefined} turn={turn} agentId={agentId} transcript={transcript} session={session} catalog={catalog} readOnly={readOnly} suppressLiveWait={suppressLiveWait} {...turn.blobs?.length ? { wholeAnswers } : {}} />
    })}
    {!agentWorking && usageLimit && !activeUsageTurnId && !usageLimitSuperseded ? <TurnFailure outcome={{ kind: "usage_limit", retryable: true, reason: "" }} kernelId={session.kernelId} agentId={agentId} session={session} usageLimit={usageLimit} usageLimitControls={ownUsageControls} /> : null}
  </PaneOpenRowsContext.Provider></PaneMentionContext.Provider>
})

const record = (value: unknown): Record<string, unknown> | undefined => value && typeof value === "object" ? value as Record<string, unknown> : undefined

type Blob = NonNullable<SessionHistoryOutlineTurn["blobs"]>[number]
type FlowItem = ReturnType<typeof turnContent>["content"][number]

type RoomTurnProps = {
  /** Parts to draw from the end (the prompt counts as one); all when absent. */
  readonly limit?: number | undefined
  readonly onParts?: (turnId: string, parts: number) => void
  readonly readOnly: boolean
  readonly suppressLiveWait: boolean
  readonly wholeAnswers?: boolean
  readonly comeNear?: (article: HTMLElement) => void
  readonly statusSinceMs?: number | undefined
  readonly liveness?: RoomLiveness | undefined
  readonly hideClock?: boolean
  readonly hideOutcome?: boolean
  readonly hideErrorNotices?: boolean
  readonly usageLimit?: RoomUsageLimit | null | undefined
  readonly usageLimitControls?: UsageLimitCardControls | undefined
  readonly latest: boolean
  readonly onContinue?: () => Promise<void>
  readonly status?: string
  readonly turn: SessionHistoryOutlineTurn
  readonly agentId: string
  readonly transcript: Transcript
  readonly session: RoomSession
  readonly catalog?: ProviderCatalog | null | undefined
  readonly waitingSince?: number
}

// A transcript gets a new object reference on every streamed chunk or unrelated blob load;
// a historical turn only depends on its own turn object and its own blobs/blobErrors.
function roomTurnPropsEqual(previous: RoomTurnProps, next: RoomTurnProps): boolean {
  if (
    previous.turn !== next.turn ||
    previous.latest !== next.latest ||
    previous.agentId !== next.agentId ||
    previous.session !== next.session ||
    previous.catalog !== next.catalog ||
    previous.onContinue !== next.onContinue ||
    previous.status !== next.status ||
    previous.statusSinceMs !== next.statusSinceMs ||
    previous.liveness !== next.liveness ||
    previous.hideClock !== next.hideClock ||
    previous.hideOutcome !== next.hideOutcome ||
    previous.hideErrorNotices !== next.hideErrorNotices ||
    previous.usageLimit !== next.usageLimit ||
    previous.usageLimitControls?.navigator !== next.usageLimitControls?.navigator ||
    previous.usageLimitControls?.model !== next.usageLimitControls?.model ||
    previous.readOnly !== next.readOnly ||
    previous.suppressLiveWait !== next.suppressLiveWait ||
    previous.wholeAnswers !== next.wholeAnswers ||
    previous.limit !== next.limit ||
    previous.onParts !== next.onParts ||
    previous.waitingSince !== next.waitingSince
  ) return false
  if (previous.transcript === next.transcript) return true
  const blobs = next.turn.blobs
  if (!blobs || blobs.length === 0) return true
  for (const blob of blobs) {
    if (previous.transcript.blobs[blob.blob_id] !== next.transcript.blobs[blob.blob_id]) return false
    if (previous.transcript.blobErrors[blob.blob_id] !== next.transcript.blobErrors[blob.blob_id]) return false
  }
  return true
}

// Only turns backed by output blobs need a visibility subscription. Once expanded,
// watch the article itself so a reader anywhere in a tall answer keeps its text.
const LongAnswerTurn = memo(function LongAnswerTurn(props: RoomTurnProps) {
  const [article, setArticle] = useState<HTMLElement | null>(null)
  useEffect(() => {
    if (article) return watchOutput(article, "100% 0px", near => { if (!near) setArticle(null) })
  }, [article])
  return <RoomTurn {...props} wholeAnswers={props.wholeAnswers || !!article} comeNear={setArticle} />
}, roomTurnPropsEqual)

// Memoized: a progressive chunk or streamed token changes only the affected turn.
const RoomTurn = memo(function RoomTurn({ turn, latest, agentId, transcript, session, catalog, onContinue, status, statusSinceMs, liveness, hideClock = false, hideOutcome = false, hideErrorNotices = false, usageLimit, usageLimitControls, readOnly, suppressLiveWait, wholeAnswers, comeNear, limit, onParts }: RoomTurnProps) {
  const article = useRef<HTMLElement | null>(null)
  const continuePending = useRef(false)
  const [continuing, setContinuing] = useState(false)
  const outcome = turn.lifecycle !== "open" ? turn.outcome : undefined
  const failed = outcome ? turnOutcomeFailed(outcome) : false
  useEffect(() => { if (outcome && failed) reportUiError("turn.failed", `${outcome.kind}${outcome.reason ? ` · ${outcome.reason}` : ""}`) }, [turn.turn_id, outcome?.kind, failed])
  const whole = !comeNear || wholeAnswers || latest || readOnly || turn.lifecycle === "open"
  // Every Room update renders every turn; a turn whose rows and loaded blobs are unchanged keeps its projection.
  const inputs: unknown[] = [turn, agentId, catalog, ...(turn.blobs ?? []).map(blob => transcript.blobs[blob.blob_id])]
  if (comeNear) inputs.push(whole)
  const { absorbed, entries, content } = useUnchanged(inputs, () => turnContent(turn, transcript, agentId, catalog, whole))
  const prompt = entries.find(entry => entry.role === "user")
  const usageResumePrompt = isUsageResumePrompt(turn, prompt?.sourceText ?? prompt?.text ?? "")
  const wakePrompt = prompt !== undefined && !usageResumePrompt ? visibleKernelWakePrompt(turn, prompt.sourceText ?? prompt.text) : undefined
  const hideSystemPrompt = wakePrompt === null
  const interruptedDraftReason = latest && !readOnly && prompt && turn.system_prompt !== true && !usageResumePrompt && !hideSystemPrompt && outcome?.kind === "interrupted_by_restart" && !outcome.retryable
    ? (outcome.reason.trim() || turnOutcomeExplanation(outcome).headline)
    : null
  const interruptedPromptImages = prompt?.attachments?.filter(attachment => attachment.kind === "image") ?? []
  const interruptedPromptImagesLoading = interruptedPromptImages.some(attachment => attachment.previewUrl === null)
  const interruptedPromptTextLoading = prompt !== undefined && content.some(item =>
    (item.kind === "rest" && item.message.sequence === prompt.sequence)
    || (item.kind === "blob" && item.blob.kind === "user_prompt" && item.blob.sequence_start <= prompt.sequence && prompt.sequence <= item.blob.sequence_end),
  )
  useEffect(() => {
    if (!interruptedDraftReason || !prompt || interruptedPromptImagesLoading || interruptedPromptTextLoading) return
    offerInterruptedPrompt(
      { kernelId: session.kernelId, sessionId: session.roomId, agentId },
      turn.turn_id,
      prompt.text,
      interruptedPromptImages,
      interruptedDraftReason,
    )
  }, [interruptedDraftReason, interruptedPromptImagesLoading, interruptedPromptTextLoading, session.kernelId, session.roomId, agentId, turn.turn_id, prompt])
  // Until the kernel opens the next turn, the outline can list that turn's prompt after this reply; the reply is still the answer.
  // The note that nobody confirmed a steered message is not the answer either.
  const candidate = content.filter(item => item.kind !== "rest" && !(item.kind === "entry" && deliveryNote(item.entry)) && !(item.kind === "blob" && item.blob.kind === "user_prompt") && !(item.kind === "entry" && item.entry.role === "user")).at(-1)
  const finalKey = candidate?.kind === "entry" && (candidate.entry.role === "assistant" || candidate.entry.role === "error") ? candidate.entry.key : undefined
  // In a settled turn that prompt is the next turn's, not a step of this one; a steered prompt belongs to this turn and stays where it was sent.
  const answerAt = candidate ? content.indexOf(candidate) : -1
  // In plan mode the agent's latest settled answer is the plan it proposes.
  const proposing = useContext(PanePlanContext)?.planning === true && latest && turn.lifecycle === "completed"
  const nextPrompt = (item: typeof content[number], index: number) => turn.lifecycle !== "open" && answerAt >= 0 && index > answerAt && (item.kind === "blob" && item.blob.kind === "user_prompt" || item.kind === "entry" && item.entry.role === "user" && item.entry.promptRole !== "steering")
  const hiddenWakeRest = (item: typeof content[number]) => (hideSystemPrompt || usageResumePrompt) && (item.kind === "rest" && item.message.sequence === prompt?.sequence || item.kind === "blob" && item.blob.kind === "user_prompt" && item.blob.sequence_start === prompt?.sequence)
  // That another machine has not confirmed the prompt holds only until the agent's own output follows it or the turn ends.
  const confirmedSince = (item: typeof content[number], index: number) => item.kind === "entry" && item.entry.noticeReason === "prompt_unconfirmed" && (turn.lifecycle !== "open" || content.slice(index + 1).some(later =>
    later.kind === "blob" ? later.blob.kind !== "user_prompt" && later.blob.kind !== "provider_error" : later.kind === "entry" && (later.entry.role === "assistant" || later.entry.role === "reasoning" || later.entry.role === "tool")))
  const turnTimeMs = turn.completed_at_ms ?? turn.started_at_ms
  // Inside an answered turn (or a failed turn whose marked retry answered / usage stop moved on),
  // hide only the provider's own error entries (no noticeKind). Kernel notices with noticeKind "error"
  // and delivery warnings always stay visible because the kernel already decided the person must see them.
  const suppressProviderErrors = hideErrorNotices || (turn.lifecycle === "completed" && !failed && turnHasRealAnswer(turn))
  const flow = content.filter((item, index) => !nextPrompt(item, index) && !confirmedSince(item, index) && !hiddenWakeRest(item) && (item.kind !== "entry" || item.entry.key !== prompt?.key && !(suppressProviderErrors && item.entry.role === "error" && !item.entry.noticeKind && !deliveryNote(item.entry)) && !(outcome?.reason && item.entry.role === "error" && !item.entry.noticeKind && item.entry.key === finalKey) && !(outcome && failed && duplicatesTurnFailure(item.entry, outcome, turnTimeMs))))
  // A settled turn runs nothing: a call it left running was stopped with it, except one the agent left running in the background
  // and a job, whose row the kernel ends when the job ends.
  const ended = (source: ActivitySource | null) => source && turn.lifecycle !== "open" && source.member.status === "running" && source.background === undefined && source.job === undefined ? { ...source, member: { ...source.member, status: "stopped" as const } } : source
  const isSuppressedWait = (item: FlowItem) => {
    if (item.kind === "entry") {
      if (item.entry.role !== "tool" || !(item.entry.sourceText ?? item.entry.text).includes("chariox.wait")) return false
    } else if (item.kind === "blob") {
      if (item.blob.kind !== "provider_tool" || (transcript.blobs[item.blob.blob_id] === undefined && !(item.blob.preview ?? "").includes("chariox.wait"))) return false
    } else {
      return false
    }
    const source = ended(activitySource(item, transcript, agentId, turn.turn_id))
    return source?.background?.wait === true && source.member.status === "running"
  }
  const indexedFlow = flow.map((item, index) => ({ item, index }))
  const visibleFlow = suppressLiveWait ? indexedFlow.filter(({ item }) => !isSuppressedWait(item)) : indexedFlow
  // Paint the newest output first. Add older rows across frames while retaining their keys from the complete turn.
  const rowsPerFrame = 32
  const [visibleRows, showVisibleRows] = useState(4)
  const largeReadOnlyTurn = readOnly && visibleFlow.length > rowsPerFrame
  useEffect(() => {
    const view = article.current?.ownerDocument.defaultView
    if (!largeReadOnlyTurn || !view || visibleRows >= visibleFlow.length) return
    const frame = view.requestAnimationFrame(() => startTransition(() => showVisibleRows(visibleRows + rowsPerFrame)))
    return () => view.cancelAnimationFrame(frame)
  }, [largeReadOnlyTurn, visibleRows, visibleFlow.length])
  const firstVisible = largeReadOnlyTurn ? Math.max(0, visibleFlow.length - visibleRows) : 0
  const flowItems = visibleFlow.slice(firstVisible)
    .map(({ item, index }) => ({ item, index, source: ended(activitySource(item, transcript, agentId, turn.turn_id)) }))
  const parts = partitionActivity(flowItems, ({ source }) => source !== null)
  const partIndex = (part: (typeof parts)[number]) => part.kind === "single" ? part.item.index : part.items[0]!.index
  // What the running turn does now: its running call, its reply being written, or the work between them.
  const running = turn.lifecycle === "open" ? parts.flatMap(part => part.kind === "run" ? part.items.map(({ source }) => source!) : []).filter(source => source.member.status === "running") : []
  const runningCall = running.at(-1)
  const compacting = running.some(source => source.compactionStartedAt !== undefined)
  const lastPart = parts.at(-1)
  // A call that was stopped is not going on: a resumed turn that has made no new call yet shows its clock below it.
  const lastCallStopped = lastPart?.kind === "run" && lastPart.items.at(-1)!.source!.member.status === "stopped"
  // The first unit drawn (0 is the prompt, i is parts[i - 1]). While the transcript draws progressively it never moves down: output that
  // arrives mid-draw adds parts below without taking any drawn part away (review c#754).
  const shownFrom = useRef<number | null>(null)
  let from = limit === undefined ? 0 : Math.max(0, parts.length + 1 - limit)
  if (shownFrom.current !== null) from = Math.min(from, shownFrom.current)
  shownFrom.current = from
  const head = from === 0
  const drawnParts = head ? parts : parts.slice(from - 1)
  // The work shows the running call's own row, so the clock does not name it again.
  const step = status ?? (!runningCall && lastPart?.kind === "single" && lastPart.item.item.kind === "entry" && lastPart.item.item.entry.key === finalKey ? "Writing" : "Working")
  const scrollPaneTo = (pane: HTMLElement, top: number) => {
    const view = pane.ownerDocument.defaultView
    pane.dispatchEvent(new view!.CustomEvent(PANE_NAVIGATE, { detail: top }))
    pane.scrollTo?.({ top, behavior: view?.matchMedia?.("(prefers-reduced-motion: reduce)").matches ? "instant" : "smooth" })
  }
  const navigate = (direction: number) => {
    completePane(article.current)
    const pane = article.current?.closest<HTMLElement>(".agent-terminal")
    const prompts = [...(pane?.querySelectorAll<HTMLElement>("[data-turn-prompt]") ?? [])]
    const index = prompts.findIndex(item => item.closest("[data-turn-id]") === article.current)
    const target = prompts[index + direction]
    if (target && pane) {
      scrollPaneTo(pane, pane.scrollTop + target.getBoundingClientRect().top - pane.getBoundingClientRect().top)
      target.focus({ preventScroll: true })
    }
  }
  const promptUnconfirmed = prompt?.promptRole === "steering" && followedByUnconfirmedSteer(flow, -1, transcript, agentId, turn.turn_id)
  const hiddenHead = usageResumePrompt || hideSystemPrompt
  const turnHasPrompt = prompt !== undefined && !hiddenHead
  const turnHasPromptImages = Boolean(!hiddenHead && prompt?.attachments?.some(attachment => attachment.kind === "image"))
  const showsPrompt = head && turnHasPrompt
  const showsPromptImages = head && turnHasPromptImages
  const showsTurnInfo = head && !hiddenHead
  const showsClock = turn.lifecycle === "open" && !compacting && !hideClock && (status !== undefined || !lastPart || lastCallStopped || lastPart.kind === "single" && lastPart.item.source === null)
  const showsFailure = Boolean(outcome && failed && !hideOutcome)
  const showsContinue = Boolean(showsFailure && outcome!.retryable && !(outcome!.kind === "usage_limit" && usageLimit) && onContinue)
  const turnEmpty = !turnHasPrompt && !turnHasPromptImages && parts.length === 0 && !showsClock && !showsFailure && !showsContinue
  onParts?.(turn.turn_id, turnEmpty ? 0 : parts.length + 1)
  if (turnEmpty || (!showsPrompt && !showsPromptImages && !showsTurnInfo && drawnParts.length === 0 && !showsClock && !showsFailure && !showsContinue)) return null
  return <article ref={article} className={`terminal-os-turn ap-turn${latest ? " latest" : ""}${turn.lifecycle === "open" ? " live" : ""}`} data-turn-id={turn.turn_id} data-turn-outcome={outcome?.kind} data-usage-continuation={usageResumePrompt ? "true" : undefined} aria-busy={turn.lifecycle === "open"} onKeyDown={event => { if (event.altKey && (event.key === "ArrowUp" || event.key === "ArrowDown")) { event.preventDefault(); event.stopPropagation(); navigate(event.key === "ArrowUp" ? -1 : 1) } }}>
    {showsPrompt ? <UserPrompt turnStart system={turn.system_prompt === true} unconfirmed={promptUnconfirmed} entry={{ ...prompt!, ...(wakePrompt !== undefined ? { text: wakePrompt, sourceText: wakePrompt } : {}), attachments: prompt!.attachments?.filter(attachment => attachment.kind !== "image") }} /> : null}
    {/* The person's pictures sit under their own prompt, each in its final box from the first frame: loading, then the picture. */}
    {showsPromptImages ? <div className="ap-prompt-images">{prompt!.attachments!.filter(attachment => attachment.kind === "image").map(attachment => <PaneImage key={attachment.id} src={attachment.previewUrl ?? undefined} caption={attachment.filename} showCaption={false} />)}</div> : null}
    {showsTurnInfo ? <PaneTurnInfo turn={turn} steered={prompt?.promptRole === "steering" && !promptUnconfirmed} unconfirmedSteer={promptUnconfirmed} hideFailure={hideOutcome} onEdit={prompt && turn.system_prompt !== true && turn.lifecycle !== "open" ? () => recallPrompt({ kernelId: session.kernelId, sessionId: session.roomId, agentId }, prompt.text, prompt.attachments?.filter(attachment => attachment.kind === "image") ?? []) : undefined} /> : null}
    <PaneStreamingContext.Provider value={turn.lifecycle === "open"}>{drawnParts.map(part => {
      const first = partIndex(part)
      const final = part.kind === "single" && part.item.item.kind === "entry" && part.item.item.entry.key === finalKey
      // The open turn's latest work is still going between its calls: its mark stays the spinner until something follows it.
      const working = !hideClock && turn.lifecycle === "open" && !compacting && !lastCallStopped && part === parts.at(-1)
      let body: ReactNode
      if (part.kind === "single") {
        const { item } = part.item
        const unconfirmed = item.kind === "entry" && item.entry.role === "user" && item.entry.promptRole === "steering" && followedByUnconfirmedSteer(flow, part.item.index, transcript, agentId, turn.turn_id)
        const nextUnconfirmed = item.kind === "blob" && followedByUnconfirmedSteer(flow, part.item.index, transcript, agentId, turn.turn_id)
        body = final && proposing && item.kind === "entry" && item.entry.role === "assistant" && !proposedPlan(item.entry.sourceText ?? item.entry.text) ? <div data-entry-key={item.entry.key} className="pane-transcript-reply"><PlanCard plan={(item.entry.sourceText ?? item.entry.text).trim()} /></div> : item.kind === "entry" ? <TranscriptEntry entry={item.entry} unconfirmed={unconfirmed} /> : item.kind === "rest" ? <RestOfMessage message={item.message} agentId={agentId} transcript={transcript} session={session} readOnly={readOnly && !wholeAnswers} live={turn.lifecycle === "open"} comeNear={!whole && isAnswer(item.message) ? comeNear : undefined} /> : <HistoryBlob blob={item.blob} turnId={turn.turn_id} agentId={agentId} transcript={transcript} session={session} catalog={catalog} readOnly={readOnly} nextUnconfirmed={nextUnconfirmed} />
      } else {
        // The open turn's last call keeps its spinner between calls. Consecutive calls and thoughts fold under one line that says what
        // they did; a plan or a picture is never folded and splits them.
        const sources = part.items.map(({ item, index, source }) => ({ item, at: index, source: source! }))
        const segments = partitionActivity(sources, ({ source }) => source.folds === true)
        body = <div className="ap-steps">{segments.map(segment => segment.kind === "single"
          ? <ActivityItem key={segment.item.at} id={`${agentId}:${turn.turn_id}:${segment.item.at}`} item={segment.item.item} source={segment.item.source} working={working && segment === segments.at(-1)} agentId={agentId} session={session} transcript={transcript} />
          : <ToolRun key={segment.items[0]!.at} id={`${agentId}:${turn.turn_id}:${segment.items[0]!.at}`} calls={segment.items} working={working && segment === segments.at(-1)} agentId={agentId} session={session} transcript={transcript} suppressLiveWait={suppressLiveWait} />)}</div>
      }
      // Keyed by place: a live entry that the history later stores as a blob stays the same element.
      return <div key={first} className={`ap-entry${final ? " ap-final" : " ap-work"}`}>
        <div>{body}</div>
      </div>
    })}</PaneStreamingContext.Provider>
    {/* A running line shows its own time; the turn's clock stands in only while no line runs, or to say what it waits on. */}
    {turn.lifecycle === "open" && !compacting && !hideClock && (status !== undefined || !lastPart || lastCallStopped || lastPart.kind === "single" && lastPart.item.source === null) ? <TurnClock turn={turn} step={step} sinceMs={status !== undefined ? statusSinceMs : undefined} liveness={liveness} /> : null}
    {outcome && failed && !hideOutcome ? <TurnFailure outcome={outcome} kernelId={session.kernelId} agentId={agentId} session={session} referenceMs={turnTimeMs} usageLimit={usageLimit} usageLimitControls={usageLimitControls} /> : null}
    {outcome && failed && !hideOutcome && outcome.retryable && !(outcome.kind === "usage_limit" && usageLimit) && onContinue ? <ActionControl action="agent.continue"><PaneButton disabled={continuing} onClick={() => { if (continuePending.current) return; continuePending.current = true; setContinuing(true); void onContinue().catch(error => reportUiError("turn.continue", error)).finally(() => { continuePending.current = false; setContinuing(false) }) }}>Continue</PaneButton></ActionControl> : null}
  </article>
}, roomTurnPropsEqual)

const STOPPED_STATUS_NOTICE = /^[^:\n]+ stopped:\s+(.+)$/s
const normalizeFailureSentence = (text: string): string => text.trim().replace(/[.!?]+$/g, "").replace(/\s+/g, " ").toLowerCase()
const wordCount = (text: string): number => text.split(" ").filter(Boolean).length

function stripLeadingPrefix(text: string): string | null {
  const colon = text.indexOf(": ")
  if (colon <= 0) return null
  const tail = text.slice(colon + 2).trim()
  return tail.length > 0 ? tail : null
}

const startsWithSentence = (text: string, prefix: string): boolean =>
  text.startsWith(prefix) && /^[.!?]\s/.test(text.slice(prefix.length))

function sameFailureSentence(detail: string, fragment: string, fromStoppedPrefix: boolean): boolean {
  const nd = normalizeFailureSentence(detail)
  const nf = normalizeFailureSentence(fragment)
  if (!nd || !nf) return false
  if (nd === nf) return true
  const tail = stripLeadingPrefix(detail)
  if (tail && wordCount(nf) >= 2 && normalizeFailureSentence(tail) === nf) return true
  if (fromStoppedPrefix && wordCount(nf) >= 2 && wordCount(nd) >= 2) {
    if (startsWithSentence(nd, nf) || startsWithSentence(nf, nd)) return true
  }
  return false
}

/** Failed turns whose failure card is hidden because a later turn moved on or recovered the same request. */
export function supersededTurnOutcomes(turns: readonly SessionHistoryOutlineTurn[], agentWorking = false): {
  readonly supersededOutcomes: ReadonlySet<string>
  readonly recoveredErrorTurns: ReadonlySet<string>
} {
  const outcomes = new Set<string>()
  const errors = new Set<string>()
  for (let i = 0; i < turns.length; i++) {
    const current = turns[i]!
    const outcome = current.outcome
    if (!outcome || !turnOutcomeFailed(outcome) || current.lifecycle === "open") continue
    if (outcome.kind === "usage_limit") {
      if (agentWorking || i + 1 < turns.length) {
        outcomes.add(current.turn_id)
        errors.add(current.turn_id)
      }
      continue
    }
    for (let j = i + 1; j < turns.length; j++) {
      const later = turns[j]!
      if (!isMarkedRetryOfSameRequest(current, later)) break
      if (turnHasRealAnswer(later)) {
        outcomes.add(current.turn_id)
        errors.add(current.turn_id)
        break
      }
    }
  }
  return { supersededOutcomes: outcomes, recoveredErrorTurns: errors }
}

/** True when `detail` states the same sentence shown by `outcome`'s failure card. */
export function turnFailureMatchesText(
  outcome: TurnOutcome,
  detail: string,
  referenceMs?: number,
  fromStoppedPrefix = false,
): boolean {
  const trimmed = detail.trim()
  if (!trimmed) return false
  const explanation = turnOutcomeExplanation(outcome, referenceMs)
  const fragments = [outcome.reason, explanation.reason, explanation.headline]
    .map(fragment => fragment.trim())
    .filter(fragment => fragment.length > 0)
  return fragments.some(fragment => sameFailureSentence(trimmed, fragment, fromStoppedPrefix))
}

/** Suppresses a notice inside a failed turn ONLY when it states the exact same failure as the turn's card; when in doubt, both stay visible. */
function duplicatesTurnFailure(entry: TerminalOutputEntry, outcome: TurnOutcome, referenceMs?: number): boolean {
  if (deliveryNote(entry)) return false
  if (entry.role !== "status" && !(entry.role === "error" && entry.noticeKind)) return false
  const raw = (entry.sourceText ?? entry.text).trim()
  const match = raw.match(STOPPED_STATUS_NOTICE)
  if (entry.role === "status" && !match) return false
  const detail = (match ? match[1]! : raw).trim()
  return turnFailureMatchesText(outcome, detail, referenceMs, match !== null)
}

const UsageLimitCardActions = memo(function UsageLimitCardActions({ controls, session, agent, limit }: { readonly controls: UsageLimitCardControls; readonly session: RoomSession; readonly agent: AgentRef; readonly limit: RoomUsageLimit }) {
  const decision = useUsageLimitDecision(controls.navigator, agent, session)
  const alternatives = useUsageLimitAlternatives(controls.navigator, agent, controls.model, limit)
  const button = (action: UsageLimitAction, label: string, primary = false) => (
    <ActionControl key={action.action === "continue_on" ? `continue_on:${action.account_profile}` : action.action} action="agent.usage_limit">
      <PaneButton className={primary ? "primary" : undefined} data-usage-limit-action={action.action} data-usage-limit-account={action.action === "continue_on" ? action.account_profile : undefined} disabled={decision.busy} onClick={() => { void decision.run(action) }}>{label}</PaneButton>
    </ActionControl>
  )
  return <div className="ap-usage-actions" data-usage-choices={limit.decision.state !== "armed" && alternatives.length > 0 ? "multi" : undefined}>
    {limit.decision.state === "armed"
      ? button({ action: "cancel" }, "Cancel")
      : <>
          {button({ action: "resume_when_back" }, "Resume", true)}
          {alternatives.map(account => button({ action: "continue_on", account_profile: account.profileId }, `Continue now on ${account.label}`))}
        </>}
  </div>
})

/** Plain local-time headline for an agent's active usage-limit stop card (with or without action buttons). */
export function usageLimitCardHeadline(limit: RoomUsageLimit, referenceMs?: number): string {
  return limit.decision.state === "armed" && limit.decision.atMs > 0
    ? `Usage is over on ${usageLimitAccountLabel(limit)}. ${limit.resumesAtMs === limit.decision.atMs ? "Goes on" : "Next try"} at ${formatLocalClockOrDay(limit.decision.atMs, referenceMs)}.`
    : `Usage is over on ${usageLimitAccountLabel(limit)}.`
}

/** Calm read-only usage-limit card (no buttons) for a sub-agent's own pane when no transcript TurnFailure mounts it. */
export const ReadOnlyUsageLimitCard = memo(function ReadOnlyUsageLimitCard({ limit, referenceMs }: { readonly limit: RoomUsageLimit; readonly referenceMs?: number | undefined }) {
  useSyncExternalStore(subscribeProviderRegistry, providerRegistryVersion, providerRegistryVersion)
  return <div className="ap-error-final" role="alert" data-usage-limit-card={limit.decision.state}>
    <div className="ap-usage-copy"><p>{usageLimitCardHeadline(limit, referenceMs)}</p></div>
  </div>
})

/** A failed turn ends with why, in plain words; the pane never leaves only "failed after 2s". */
const TurnFailure = memo(function TurnFailure({ outcome, kernelId, agentId, session, referenceMs, usageLimit, usageLimitControls }: { readonly outcome: TurnOutcome; readonly kernelId: KernelId; readonly agentId: string; readonly session: RoomSession; readonly referenceMs?: number | undefined; readonly usageLimit?: RoomUsageLimit | null | undefined; readonly usageLimitControls?: UsageLimitCardControls | undefined }) {
  useSyncExternalStore(subscribeProviderRegistry, providerRegistryVersion, providerRegistryVersion)
  const activeUsage = outcome.kind === "usage_limit" && usageLimit ? usageLimit : undefined
  const { headline, reason } = activeUsage
    ? { headline: usageLimitCardHeadline(activeUsage, referenceMs), reason: "" }
    : turnOutcomeExplanation(outcome, referenceMs)
  const openAccounts = useContext(OpenAccountsContext)
  if (activeUsage) {
    return <div className="ap-error-final" role="alert" data-usage-limit-card={activeUsage.decision.state}>
      <div className="ap-usage-copy"><p>{headline}</p></div>
      {usageLimitControls ? <UsageLimitCardActions controls={usageLimitControls} session={session} agent={{ kernelId, sessionId: session.roomId, agentId }} limit={activeUsage} /> : null}
    </div>
  }
  return <div className="ap-error-final" role="alert"><p>{headline}</p>{reason ? <p className="ap-why">{reason}</p> : null}
    {outcome.kind === "sign_in_required" && openAccounts ? <div className="ap-actions"><ActionControl action="settings.open"><PaneButton className="primary" onClick={() => openAccounts(kernelId)}>Sign in</PaneButton></ActionControl></div> : null}
  </div>
})

/** `folds`: a tool call whose result can wait behind its title (not a plan, not a picture, not the link to a phone call). */
/** `words`: the step in the agent's own words (a call's description, a thought's heading), which its group's line is made of. */
type ActivitySource = { readonly member: ActivityMember; readonly title: string; readonly summary: string; readonly hint?: string | undefined; readonly toolText?: string; readonly thought?: string; readonly thoughtBody?: string; readonly visual?: { readonly path: string; readonly wide: boolean }; readonly pictured?: boolean; readonly housekeeping?: true; readonly folds?: boolean; readonly timing?: ToolTiming; readonly background?: BackgroundCall; readonly words?: string; readonly job?: true; readonly phoneCall?: PhoneCallRef; readonly compactionStartedAt?: number }

// A preview describes the same work until its blob arrives, across pane mounts and partial blob reads.
const blobActivityPreviews = new WeakMap<Blob, ActivitySource>()
const activityBlob = (blob: Blob) => blob.kind === "provider_tool" || blob.kind === "provider_reasoning"

/** The tool call or thought an item stands for, or null when the item is neither. A loaded blob shows its output; until then its preview names the call. */
function activitySource(item: FlowItem, transcript: Transcript, agentId: string, turnId: string): ActivitySource | null {
  if (item.kind === "entry") {
    if (item.entry.role === "tool") return toolSource(item.entry.sourceText ?? item.entry.text)
    if (item.entry.role === "reasoning") return thoughtSource(item.entry.sourceText ?? item.entry.text)
    if (item.entry.role === "compaction") {
      const compaction = parseContextCompaction(item.entry.sourceText ?? item.entry.text)
      if (compaction.state === "running") return {
        member: { kind: "compaction", files: 0, status: "running" },
        title: "Compacting context…",
        summary: "Compaction",
        compactionStartedAt: compaction.started_at_ms,
      }
    }
    return null
  }
  if (item.kind !== "blob" || !activityBlob(item.blob)) return null
  const loaded = transcript.blobs[item.blob.blob_id]
  if (!loaded) {
    const prior = blobActivityPreviews.get(item.blob)
    if (prior) return prior
    const preview = item.blob.preview ?? ""
    const source = item.blob.kind === "provider_tool" ? toolSource(preview) : thoughtSource(preview)
    blobActivityPreviews.set(item.blob, source)
    return source
  }
  const loadedEntries = historyEntries(loaded.entries ?? [], agentId, turnId)
  if (item.blob.kind === "provider_tool") {
    const latest = joinCallRecords(loadedEntries.filter(entry => entry.role === "tool")).at(-1)
    return toolSource(latest ? latest.sourceText ?? latest.text : item.blob.preview ?? "")
  }
  return thoughtSource(loadedEntries.filter(entry => entry.role === "reasoning").map(entry => entry.sourceText ?? entry.text).join("") || item.blob.preview || "")
}

function toolSource(text: string): ActivitySource {
  const row = toolRow(text)
  // The page a show call kept is drawn where the call was made, above the reply, and splits the calls around it like a picture.
  // The call is known by its tool name, so a stored one whose outline preview has no output yet is not folded and loads on its own.
  const visual = shownVisual(text)
  const folds = exitPlanModePlan(text) === null && !row.pictured && !row.phoneCall && !isVisualShow(text)
  return { member: row.member, title: row.title, summary: row.summary, hint: row.hint, toolText: text, folds, ...row.pictured ? { pictured: true } : {}, ...row.housekeeping ? { housekeeping: true as const } : {}, ...visual ? { visual } : {}, ...row.timing ? { timing: row.timing } : {}, ...row.background ? { background: row.background } : {}, ...row.job ? { job: true } : {}, ...row.phoneCall ? { phoneCall: row.phoneCall } : {}, ...row.words ? { words: row.words } : {} }
}

// A thought folds with the calls around it. Only a Markdown heading ("## Checking the docs", or the model's bold line "**Checking the docs**")
// titles its row; what is written under it is the thought's content, and a thought that is only its heading has nothing to open to.
// Prose has no title: all of it is the content, behind the chevron.
const HEADING_LINE = /^(?:#{1,6}\s+(.+?)|(\*\*|__)((?:(?!\2).)+)\2)\s*$/
function thoughtSource(text: string): ActivitySource {
  const lines = text.split("\n")
  const at = lines.findIndex(line => line.trim() !== "")
  const match = at < 0 ? null : lines[at]!.trim().match(HEADING_LINE)
  const heading = match ? (match[1] ?? match[3]!).trim() : ""
  const thoughtBody = at < 0 ? "" : (match ? lines.slice(at + 1) : lines.slice(at)).join("\n").trim()
  return { member: thoughtMember("done"), title: heading, summary: "Thought", hint: heading, thought: text, thoughtBody, folds: true, ...heading ? { words: heading } : {} }
}

type Call = { readonly item: FlowItem; readonly at: number; readonly source: ActivitySource }

/** Consecutive tool calls: one call is its own title row; several are one row that says what they did and opens to their titles. */
const ToolRun = memo(function ToolRun({ id, calls, working, agentId, session, transcript, suppressLiveWait }: { readonly id: string; readonly calls: readonly Call[]; readonly working: boolean; readonly agentId: string; readonly session: RoomSession; readonly transcript: Transcript; readonly suppressLiveWait: boolean }) {
  // Row 2725: exclude suppressed running chariox.wait calls before grouping or deriving running status,
  // so a suppressed wait never leaves a phantom shimmering "Waiting" CallRun group in the transcript.
  const visibleCalls = suppressLiveWait
    ? calls.filter(({ source }) => !(source.background?.wait && source.member.status === "running"))
    : calls
  if (visibleCalls.length === 0) return null
  const members = visibleCalls.map(({ source }) => source.member)
  const running = [...visibleCalls].reverse().find(({ source }) => source.member.status === "running")
  const status = running || working ? "running" : members.some(member => member.status === "failed") ? "failed" : "done"
  // Every call's run time is noted here, where the run is drawn whether or not it is open.
  const times = visibleCalls.map(({ at, source }) => observeRunTime(session, `${id}:${at}`, source.member.status === "running", source.timing))
  // The active line still names the last step between calls, but only a running step has a live clock.
  const now = running ?? (working ? visibleCalls.at(-1) : undefined)
  const since = running && times[visibleCalls.indexOf(running)]?.since
  const grouped = visibleCalls.length > 1 || visibleCalls.some(({ source }) => source.housekeeping === true)
  return <CallRun id={`${id}:run`} label={grouped ? runLine(visibleCalls, now) : null} status={status} since={since} calls={visibleCalls.map(({ at }) => `${id}:${at}`)}>
    {visibleCalls.map(({ item, at, source }, index) => <ToolCall key={at} id={`${id}:${at}`} item={item} source={source} time={times[index]!} working={working && index === visibleCalls.length - 1} agentId={agentId} session={session} transcript={transcript} suppressLiveWait={suppressLiveWait} />)}
  </CallRun>
})

// A group's line in its steps' own words: the running step's, present tense ("Checking the waiters"); once all are done the first
// step's, past tense ("Checked the waiters and 3 more"). Steps with no words of their own are counted ("Ran 3 commands").
function runLine(calls: readonly Call[], now: Call | undefined): string {
  if (now) return stepTense(now.source.words ?? (now.source.thought !== undefined ? "Thinking" : now.source.housekeeping ? "Working" : now.source.summary), "present")
  const lead = calls.length > 1 ? calls.find(({ source }) => source.words && !source.housekeeping) : undefined
  return lead ? `${stepTense(lead.source.words!, "past")} and ${calls.length - 1} more` : activityRunLabel(calls.map(({ source }) => source.member))
}

// The open turn's latest call keeps running between calls.
const callStatus = (source: ActivitySource, working: boolean) => working && source.member.status === "done" ? "running" : source.member.status

/** A wait in the transcript. One the person stopped (or a timer of it) ends at once (UI-OPTIMISTIC-01); the session brings it back on a refusal. */
const StoppableWait = memo(function StoppableWait({ title, hint, status, background, session }: { readonly title: string; readonly hint: ActivitySource["hint"]; readonly status: ReturnType<typeof callStatus>; readonly background: NonNullable<ActivitySource["background"]>; readonly session: RoomSession }) {
  const { waitEvents = [], goalTaskIds } = useContext(PaneWaitContext)
  const wait = background.wait
  const waitKey = background.taskId !== undefined && background.startedAt !== undefined ? `${background.taskId}@${background.startedAt}` : null
  const allForTask = wait ? waitEvents.filter(event => event.taskId === background.taskId) : []
  const taskEvents = allForTask.filter(event => !isSubAgentWait(event))
  const stopsSig = useSyncExternalStore(session.stops.subscribe, () => {
    if (!wait) return ""
    const stops = session.stops.get()
    if (waitKey !== null && stops.waits.includes(waitKey)) return "W"
    if (taskEvents.length === 0 || stops.wakes.length === 0) return ""
    let sig = ""
    for (let i = 0; i < taskEvents.length; i++) {
      const wakeId = taskEvents[i]!.cancelWakeId
      if (wakeId !== undefined && stops.wakes.includes(wakeId)) sig += `${wakeId}\0`
    }
    return sig ? `K:${sig}` : ""
  })
  if (!wait || stopsSig === "W") return <ActivityRow title={title} hint={hint} status={status} />
  if (status === "running" && allForTask.length > 0 && taskEvents.length === 0) return null
  const goalOwned = background.taskId !== undefined && goalTaskIds?.includes(background.taskId) === true
  const stoppedWakes = stopsSig.startsWith("K:") ? new Set(stopsSig.slice(2).split("\0")) : null
  const visibleTaskEvents = stoppedWakes ? taskEvents.filter(event => !(event.cancelWakeId !== undefined && stoppedWakes.has(event.cancelWakeId))) : taskEvents
  // Row 2725: when a wait shares its taskId with a sub_agent wait, Remove All cancels only the task wake IDs and NEVER calls cancelWait.
  const hasSharedSubAgent = allForTask.some(isSubAgentWait)
  const stoppableWakeIds = [...new Set(visibleTaskEvents.map(event => event.cancelWakeId).filter((id): id is string => Boolean(id)))]
  const stop = hasSharedSubAgent
    ? (stoppableWakeIds.length > 0
      ? () => {
          void Promise.all(stoppableWakeIds.map(wakeId => session.cancelWake(wakeId))).then(results => {
            for (const result of results) if (!result.done) reportUiError("wait-row", new Error(result.reason))
          })
        }
      : undefined)
    : (background.taskId !== undefined && background.startedAt !== undefined
      ? () => { void session.cancelWait(background.taskId!, background.startedAt!).then(result => { if (!result.done) reportUiError("wait-row", new Error(result.reason)) }) }
      : undefined)
  return <WaitLine title={title} hint={hint} status={status} goalOwned={goalOwned} events={visibleTaskEvents} {...stop ? { onRemoveAll: stop } : {}} onRemoveEvent={event => { void session.cancelWake(event.cancelWakeId!).then(result => { if (!result.done) reportUiError("wait-row", new Error(result.reason)) }) }} />
})

const ToolCall = memo(function ToolCall({ id, item, source, time, working, agentId, session, transcript, suppressLiveWait }: { readonly id: string; readonly item: FlowItem; readonly source: ActivitySource; readonly time: RunTime; readonly working: boolean; readonly agentId: string; readonly session: RoomSession; readonly transcript: Transcript; readonly suppressLiveWait: boolean }) {
  const blob = item.kind === "blob" ? item.blob : undefined
  const loaded = blob ? transcript.blobs[blob.blob_id] : undefined
  const load = blob && !loaded ? () => { void session.loadBlob(agentId, blob.blob_id) } : undefined
  const status = callStatus(source, working)
  // A thought still being written reads "Thinking …", and "Thought …" once the model has moved on.
  const finished = source.background?.finishedAt !== undefined && !source.background.wait
  const title = source.thought !== undefined ? `${status === "running" ? "Thinking" : "Thought"}${source.title ? ` ${source.title}` : ""}` : finished ? `Background command completed ${source.title}` : source.title
  if (source.background?.wait) {
    if (source.member.status !== "running") return <ActivityRow title={title} hint={source.hint} status={source.member.status} />
    if (suppressLiveWait) return null
    return <StoppableWait title={title} hint={source.hint} status="running" background={source.background} session={session} />
  }
  // A loaded thought with nothing under its heading is that title alone: no chevron, nothing that opens to the same words.
  if (source.thought !== undefined && source.thoughtBody === "" && (!blob || loaded)) return <ActivityRow title={title} hint={source.hint} status={status} />
  // A loaded call that holds nothing to show is its title alone: no chevron that opens to nothing.
  if (source.thought === undefined && source.toolText !== undefined && (!blob || loaded) && !toolHasContent(source.toolText)) return <ActivityRow title={title} hint={source.hint} status={status} time={time} />
  return <CallRow id={id} title={title} note={source.background && !finished ? "View live output" : undefined} hint={source.hint} status={status} time={time} onOpen={load}>
    {blob && !loaded ? <BlobPending blob={blob} transcript={transcript} agentId={agentId} session={session} /> : source.thought !== undefined ? <PaneMarkdown text={source.thoughtBody ?? source.thought} /> : <ToolBody text={source.toolText ?? ""} />}
  </CallRow>
})

const ActivityItem = memo(function ActivityItem({ id, item, source, working, agentId, session, transcript }: { readonly id: string; readonly item: FlowItem; readonly source: ActivitySource; readonly working: boolean; readonly agentId: string; readonly session: RoomSession; readonly transcript: Transcript }) {
  const blob = item.kind === "blob" ? item.blob : undefined
  const loaded = blob ? transcript.blobs[blob.blob_id] : undefined
  const load = blob && !loaded ? () => { void session.loadBlob(agentId, blob.blob_id) } : undefined
  const plan = source.toolText === undefined ? null : exitPlanModePlan(source.toolText)
  // A show call whose record is not loaded yet is loaded without a click: its result names the page to draw.
  const pending = load !== undefined && source.toolText !== undefined && isVisualShow(source.toolText)
  useEffect(() => { if (pending) load() }, [pending])
  if (item.kind === "entry" && source.compactionStartedAt !== undefined) {
    const key = item.entry.key
    const running = source.member.status === "running"
    const time = observeRunTime(session, key, running, { startedAt: source.compactionStartedAt })
    return <div data-entry-key={key}>{running
      ? <CallRow id={key} title={source.title} status="running" time={time}><p className="ap-compaction-summary">Claude is summarising the conversation to free context.</p></CallRow>
      : <ActivityRow title="Context compaction stopped" status="stopped" />}
    </div>
  }
  if (plan) return <PlanCard plan={plan} />
  if (source.phoneCall) return <PhoneCallRow call={source.phoneCall} title={source.title} />
  if (source.visual) return <div className="ap-visual-call"><HtmlVisual path={source.visual.path} caption="Page" wide={source.visual.wide} /></div>
  const status = working && source.member.status === "done" ? "running" : source.member.status
  // A pictured call always renders its image in place while keeping raw Input/Output details folded until expanded.
  if (source.pictured && source.toolText !== undefined) {
    if (blob && !loaded) {
      return <ActivityRow title={source.title} hint={source.hint} status={status} onShow={load}>
        <BlobPending blob={blob} transcript={transcript} agentId={agentId} session={session} />
      </ActivityRow>
    }
    const images = <ToolBody text={source.toolText} part="images" />
    if (toolHasDetails(source.toolText)) {
      return <CallRow id={id} title={source.title} hint={source.hint} status={status} always={images}>
        <ToolBody text={source.toolText} part="details" />
      </CallRow>
    }
    return <ActivityRow title={source.title} hint={source.hint} status={status}>{images}</ActivityRow>
  }
  return <ActivityRow title={source.title} hint={source.hint} status={status} onShow={load}>
    {blob && !loaded ? <BlobPending blob={blob} transcript={transcript} agentId={agentId} session={session} /> : source.toolText !== undefined ? <ToolBody text={source.toolText} /> : <PaneMarkdown text={source.thought ?? ""} />}
  </ActivityRow>
})

const BlobPending = memo(function BlobPending({ blob, transcript, agentId, session }: { readonly blob: Blob; readonly transcript: Transcript; readonly agentId: string; readonly session: RoomSession }) {
  // The row is open while this is drawn. A failed read is asked again quietly, a little later each time; the attempt count re-arms the timer when the same blob fails again.
  const failed = transcript.blobErrors[blob.blob_id] !== undefined
  const [attempt, setAttempt] = useState(0)
  useEffect(() => {
    if (!failed) return
    const timer = setTimeout(() => { void session.loadBlob(agentId, blob.blob_id); setAttempt(count => count + 1) }, Math.min(2000 * 2 ** attempt, 30000))
    return () => clearTimeout(timer)
  }, [session, agentId, blob.blob_id, failed, attempt])
  return <p role="status" data-deferred-loading="true">Loading output…</p>
})

type Visibility = (near: boolean) => void
const paneWatchers = new WeakMap<Element, { observer: IntersectionObserver; targets: Map<Element, Visibility> }>()

function watchOutput(element: Element, margin: string, update: Visibility) {
  const pane = element.closest(".agent-terminal")
  const view = element.ownerDocument.defaultView
  if (!pane || !view?.IntersectionObserver) { update(true); return }
  let watcher = paneWatchers.get(pane)
  if (!watcher) {
    const targets = new Map<Element, Visibility>()
    const observer = new view.IntersectionObserver(entries => {
      for (const entry of entries) targets.get(entry.target)?.(entry.isIntersecting)
    }, { root: pane, rootMargin: margin })
    watcher = { observer, targets }
    paneWatchers.set(pane, watcher)
  }
  const { observer, targets } = watcher
  targets.set(element, update)
  observer.observe(element)
  return () => {
    observer.unobserve(element)
    targets.delete(element)
    if (!targets.size) {
      observer.disconnect()
      paneWatchers.delete(pane)
    }
  }
}

/** Read-only stripes, and older long answers, fetch the contents of stored rows as they approach the person’s viewport. */
function useVisibleOutput(waits: boolean, margin = "240px 0px") {
  const row = useRef<HTMLElement>(null)
  const [visible, setVisible] = useState(false)
  useEffect(() => {
    if (!waits || visible) return
    const element = row.current
    if (!element) { setVisible(true); return }
    return watchOutput(element, margin, near => { if (near) setVisible(true) })
  }, [waits, visible, margin])
  return { row, visible: !waits || visible }
}

/** An agent's answer; the rest of a person's long prompt is always read, since editing it or taking it back needs all of it. */
const isAnswer = (message: LongMessage) => message.blobs[0]?.kind === "provider_output"

/** How often the rest of a message is asked for: one the machine no longer finds would otherwise be asked for without end. */
const REST_ASKS = 5

const RestOfMessage = memo(function RestOfMessage({ message, agentId, transcript, session, readOnly, live, comeNear }: { readonly message: LongMessage; /** The turn is still open: its text moves on by itself, so nothing is said about a rest being read. */ readonly live: boolean; readonly agentId: string; readonly transcript: Transcript; readonly session: RoomSession; readonly readOnly: boolean; /** Set while the answer is held at its beginning: called once the reader is within a screen of its rest. */ readonly comeNear?: ((article: HTMLElement) => void) | undefined }) {
  const { row, visible } = useVisibleOutput(readOnly || comeNear !== undefined, readOnly ? undefined : "100% 0px")
  useEffect(() => {
    const article = row.current?.closest<HTMLElement>(".ap-turn")
    if (visible && article) comeNear?.(article)
  }, [visible, comeNear, row])
  const missing = message.blobs.filter(blob => !transcript.blobs[blob.blob_id])
  const key = missing.map(blob => blob.blob_id).join()
  useEffect(() => { if (visible) for (const blob of missing) void session.loadBlob(agentId, blob.blob_id) }, [session, agentId, key, visible])
  const failed = missing.filter(blob => transcript.blobErrors[blob.blob_id])
  // A failed load is asked again quietly, every few seconds and a few times; `round` re-arms the timer when the same blobs fail again.
  // Time without a connection does not count: nobody could answer.
  const [asked, setAsked] = useState({ times: 1, round: 0 })
  const ask = () => { for (const blob of failed) void session.loadBlob(agentId, blob.blob_id) }
  const gone = failed.length > 0 && asked.times > REST_ASKS
  useEffect(() => {
    if (!visible || failed.length === 0 || gone) return
    const timer = setTimeout(() => {
      const away = session.state.get().phase === "offline"
      if (!away && asked.times < REST_ASKS) ask()
      setAsked({ times: asked.times + (away ? 0 : 1), round: asked.round + 1 })
    }, 5000)
    return () => clearTimeout(timer)
  }, [session, agentId, failed.map(blob => blob.blob_id).join(), asked, gone, visible])
  const answer = isAnswer(message)
  if (gone) return <p className="pane-transcript-progress" role="status" data-answer-rest>The rest of this {answer ? "answer" : "message"} could not be loaded. <ActionControl action="pane.disclosure"><button type="button" className="button-secondary button-compact" data-action="load-message-rest" onClick={() => { setAsked({ times: 1, round: asked.round + 1 }); ask() }}>Try again</button></ActionControl></p>
  // Said in words, so a copy across an answer that is not whole yet shows where it was cut.
  if (answer && !readOnly && !live) return <span ref={row} className="pane-transcript-progress" data-answer-rest data-answer-pending>Loading the rest of this answer…</span>
  return <span ref={row} aria-hidden="true" hidden={!readOnly} data-answer-pending />
})

const HistoryBlob = memo(function HistoryBlob({ blob, turnId, agentId, transcript, session, catalog, readOnly, nextUnconfirmed = false }: { readonly blob: NonNullable<SessionHistoryOutlineTurn["blobs"]>[number]; readonly turnId: string; readonly agentId: string; readonly transcript: Transcript; readonly session: RoomSession; readonly catalog?: ProviderCatalog | null | undefined; readonly readOnly: boolean; readonly nextUnconfirmed?: boolean }) {
  const { row, visible } = useVisibleOutput(readOnly)
  const loaded = transcript.blobs[blob.blob_id]
  useEffect(() => { if (!loaded && visible) void session.loadBlob(agentId, blob.blob_id) }, [session, agentId, blob.blob_id, Boolean(loaded), visible])
  const entries = loaded ? historyEntries(loaded.entries ?? [], agentId, turnId, catalog) : null
  return <section ref={row} className="terminal-os-history-blob" data-blob-id={blob.blob_id}>
    {entries ? entries.map((entry, index) => <TranscriptEntry key={entry.key} entry={entry} unconfirmed={entry.role === "user" && entry.promptRole === "steering" && (entries[index + 1]?.noticeReason === "steer_unconfirmed" || (index === entries.length - 1 && nextUnconfirmed))} />) : <div className="ap-skeleton" role="status" aria-label="Loading output"><b /><b /></div>}
  </section>
})

const USAGE_RESUME_PROMPT_PREFIX = "usage-resume-"
const CATALOG_CONTINUATION_PROMPT_PREFIX = "task-catalog:"
const USAGE_RESUME_RAW_PREFIX = "[Chariox usage resume]"

function isUsageResumePrompt(turn: SessionHistoryOutlineTurn, rawText: string): boolean {
  if (turn.prompt_id?.startsWith(USAGE_RESUME_PROMPT_PREFIX) === true) return true
  if (turn.turn_id.startsWith(USAGE_RESUME_PROMPT_PREFIX)) return true
  return rawText.trimStart().startsWith(USAGE_RESUME_RAW_PREFIX)
}

/** Whether a turn produced a real assistant answer (summary, output entry, or output blob) without failing. */
function turnHasRealAnswer(turn: SessionHistoryOutlineTurn): boolean {
  if (turn.outcome !== undefined && turnOutcomeFailed(turn.outcome)) return false
  if (turn.lifecycle === "cancelled" || turn.lifecycle === "failed") return false
  const hasOutputEntry = (row: unknown): boolean => {
    const entry = record(record(row)?.entry)
    return entry?.kind === "provider_output" && typeof entry.text === "string" && entry.text.trim().length > 0
  }
  if (hasOutputEntry(turn.summary)) return true
  if (turn.entries?.some(hasOutputEntry)) return true
  return Boolean(turn.blobs?.some(blob => blob.kind === "provider_output"))
}

/**
 * Whether the kernel explicitly marked `later` as a new try of the same request as `failed`:
 * - `usage-resume-` (`USAGE_RESUME_PROMPT_PREFIX` in kernel `session/internal_prompts.rs`),
 * - the same `prompt_id` tried again, or
 * - `task-catalog:<source_prompt_id>` (`CATALOG_CONTINUATION_PROMPT_PREFIX` in kernel `durable_state/agent_lifecycle/goals.rs`).
 * Unmarked turns (agent-event/timer wakes, generic system_prompt turns, or empty/unloaded prompts) return false so real failures stay visible.
 */
function isMarkedRetryOfSameRequest(failed: SessionHistoryOutlineTurn, later: SessionHistoryOutlineTurn): boolean {
  if (later.prompt_origin === "schedule" || later.prompt_origin === "http" || later.prompt_origin === "notification") return false
  if (later.prompt_id?.startsWith(USAGE_RESUME_PROMPT_PREFIX) === true || later.turn_id.startsWith(USAGE_RESUME_PROMPT_PREFIX)) return true
  const sourcePromptId = failed.prompt_id?.trim()
  const laterPromptId = later.prompt_id?.trim()
  if (sourcePromptId && laterPromptId) {
    if (laterPromptId === sourcePromptId) return true
    if (laterPromptId === `${CATALOG_CONTINUATION_PROMPT_PREFIX}${sourcePromptId}`) return true
  }
  return false
}


/** True when a steered message is immediately followed by an unconfirmed-delivery note, so its heading must not claim it was steered. */
function followedByUnconfirmedSteer(items: readonly FlowItem[], index: number, transcript: Transcript, agentId: string, turnId: string): boolean {
  for (let next = index + 1; next < items.length; next++) {
    const item = items[next]!
    if (item.kind === "rest") continue
    if (item.kind === "entry") return item.entry.noticeReason === "steer_unconfirmed"
    const loaded = transcript.blobs[item.blob.blob_id]
    return loaded ? historyEntries(loaded.entries ?? [], agentId, turnId)[0]?.noticeReason === "steer_unconfirmed" : false
  }
  return false
}

const INLINE_KERNEL_WAKE = /^Inbox:\s+\d+\s+new\s+events?;\s+lines starting with > are quoted from (?:it|them)\./
const KERNEL_POINTER_WAKE = /^Inbox:\s+at least \d+\s+new\s+events?\s*\(([^)]+)\)\.\s*Read\s+(?:it|them)\s+with\s+chariox\.events\.inbox\b/m
const INLINE_EVENT_HEADER = /^Event\s+\d+\s+\(([^)]+)\)/gm
/** Kernel wake event kinds shown in conversation; every other kind (including unknown future kinds) stays hidden. */
const SHOWN_KERNEL_WAKE_KINDS: ReadonlySet<string> = new Set(["message"])

const inlineEventLabel = (parens: string): string => parens.replace(/,\s*arrived\s+.*$/i, "").trim().toLowerCase()
const pointerHasShownKind = (summary: string): boolean => summary.split(/,\s*(?=\d+\s)/).some(part => SHOWN_KERNEL_WAKE_KINDS.has(part.replace(/^\s*\d+\s+/, "").trim().toLowerCase()))

/**
 * Per-event visibility for internal kernel event wakes (display only; stored history is untouched).
 * Returns `undefined` for non-wakes or all-visible wakes, `null` when nothing is visible, or the
 * visible pieces alone when a wake mixes a shown kind (`message`) with hidden internal events.
 */
function visibleKernelWakePrompt(turn: SessionHistoryOutlineTurn, rawText: string): string | null | undefined {
  const isEventWake = turn.prompt_id?.startsWith("agent-event-") === true
  if (turn.system_prompt !== true && !isEventWake) return undefined
  const text = rawText.trim()
  if (!text) return undefined
  if (INLINE_KERNEL_WAKE.test(text)) {
    const trailing = text.match(KERNEL_POINTER_WAKE)
    const bodyText = trailing?.index !== undefined ? text.slice(0, trailing.index) : text
    const headers = [...bodyText.matchAll(INLINE_EVENT_HEADER)]
    const kept = headers.flatMap((header, index) => SHOWN_KERNEL_WAKE_KINDS.has(inlineEventLabel(header[1] ?? "")) ? [bodyText.slice(header.index!, index + 1 < headers.length ? headers[index + 1]!.index! : bodyText.length).trim()] : [])
    const tail = trailing?.index !== undefined && pointerHasShownKind(trailing[1] ?? "") ? text.slice(trailing.index).trim() : ""
    if (kept.length === 0 && !tail) return null
    return kept.length === headers.length && (!trailing || Boolean(tail)) ? undefined : [...kept, ...(tail ? [tail] : [])].join("\n\n")
  }
  const pointer = text.match(KERNEL_POINTER_WAKE)
  if (pointer && pointer.index === 0) return pointerHasShownKind(pointer[1] ?? "") ? undefined : null
  return isEventWake && text.startsWith("{") && text.endsWith("}") ? null : undefined
}

/** A person's prompt, the same bubble wherever it sits: a turn's first prompt, or one confirmed steered into the running turn (which adds the "Steered" tag). */
const UserPrompt = memo(function UserPrompt({ entry, system: systemTurn = false, turnStart = false, unconfirmed = false }: { readonly entry: TerminalOutputEntry; readonly system?: boolean; readonly turnStart?: boolean; readonly unconfirmed?: boolean }) {
  const [expanded, setExpanded] = useState(false)
  const library = useMarkdownLibrary()
  const steered = entry.promptRole === "steering" && !unconfirmed
  // A trigger's request steered into a running turn has no turn of its own that says so; its origin does.
  const system = systemTurn || entry.promptOrigin === "http"
  const note = (entry.sourceText ?? entry.text).trim() === noteOnlyPrompt && entry.attachments?.some(attachment => attachment.kind === "note")
  const shown = note ? { ...entry, text: "", sourceText: "" } : entry
  const plain = !system && !entry.attachments?.length && promptHasCode(entry.text)
  const html = plain ? "" : renderFreeformTranscriptEntry(shown, { renderTranscriptHtml: typeof library === "string" ? markdownSourceHtml(library) : library.renderTranscriptHtml, expandedEntryKeys: expanded ? new Set([entry.key]) : new Set(), ...system ? { systemPrompt: true } : {}, ...steered ? { steered: true } : {} })
  return <div className="pane-transcript-prompt" data-seq={entryHistorySequences(entry)} {...turnStart ? { "data-turn-prompt": true, tabIndex: -1 } : {}}>
    {plain
      ? <div data-entry-key={entry.key}><section className="freeform-message freeform-user-prompt">{entry.promptAuthor ? <header className="freeform-agent-message-header">Prompt from <strong>{entry.promptAuthor}</strong></header> : steered ? <header className="freeform-agent-message-header">{steeredTag}</header> : null}<PromptWithCode text={entry.text.trim()} /></section></div>
      : <Markup html={html} data-entry-key={entry.key} onClick={event => { if ((event.target as Element).closest("[data-freeform-blob-toggle]")) setExpanded(value => !value) }} />}
  </div>
})


const TranscriptEntry = memo(function TranscriptEntry({ entry, system = false, unconfirmed = false }: { readonly entry: TerminalOutputEntry; readonly system?: boolean; readonly unconfirmed?: boolean }) {
  const [expanded, setExpanded] = useState(false)
  const library = useMarkdownLibrary()
  if (entry.role === "user") return <UserPrompt entry={entry} system={system} unconfirmed={unconfirmed} />
  if (entry.role === "assistant") {
    const text = entry.sourceText ?? entry.text, proposed = proposedPlan(text)
    // A plan the reply proposes is a card with what to do with it; the words around it read as the reply.
    return <div data-entry-key={entry.key} data-seq={entryHistorySequences(entry)} className="pane-transcript-reply">{proposed ? <>{proposed.before ? <PaneMarkdown text={proposed.before} /> : null}<PlanCard plan={proposed.plan} live={!proposed.closed} />{proposed.after ? <PaneMarkdown text={proposed.after} /> : null}</> : <PaneMarkdown text={text} />}</div>
  }
  if (entry.role === "tool") return <div data-entry-key={entry.key}><PaneTool text={entry.sourceText ?? entry.text} /></div>
  // Said in full, right under the person's message: what may have happened to it, and what to do.
  if (deliveryNote(entry)) return <div data-entry-key={entry.key} className="ap-queue-notice" role="status"><Icon name="warning" /><p>{entry.text}</p></div>
  if (entry.role === "error") {
    if (!entry.noticeKind) return null
    return <div data-entry-key={entry.key} className="ap-error-final" role="alert"><p>{entry.text}</p></div>
  }
  if (entry.role === "reasoning") return <div data-entry-key={entry.key} className="ap-thought"><PaneMarkdown text={entry.sourceText ?? entry.text} /></div>
  if (entry.role === "compaction") return <CompactionRow entry={entry} />
  const html = renderFreeformTranscriptEntry(entry, { renderTranscriptHtml: typeof library === "string" ? markdownSourceHtml(library) : library.renderTranscriptHtml, expandedEntryKeys: expanded ? new Set([entry.key]) : new Set(), ...system ? { systemPrompt: true } : {} })
  return <Markup html={html} data-entry-key={entry.key} onClick={event => {
    const target = event.target as Element
    if (target.closest("[data-freeform-blob-toggle]")) setExpanded(value => !value)
  }} />
})

// The text as paragraphs while the markdown library loads; a cached view of the pane stays over it until then (PaneMarkdown).
const markdownSourceHtml = (state: "loading" | "failed") => (text: string) => `<div class="ap-md"${state === "loading" ? " data-markdown-pending" : ""}>${text.split(/\n{2,}/).map(paragraph => `<p>${escapeHtml(paragraph)}</p>`).join("")}</div>`
const escapeHtml = (value: string) => value.replace(/[&<>"']/g, character => `&#${character.charCodeAt(0)};`)


/**
 * Claude summarising the conversation to free context. Running it is a live call row, so the agent never looks stuck;
 * done it is one collapsed row, never a person's message, and opening it reads the summary; failed it says why.
 */
const CompactionRow = memo(function CompactionRow({ entry }: { readonly entry: TerminalOutputEntry }) {
  const compaction = parseContextCompaction(entry.sourceText ?? entry.text)
  if (compaction.state === "running") return <div data-entry-key={entry.key}><ActivityRow title="Context compaction stopped" status="stopped" /></div>
  if (compaction.state === "failed") {
    return <div data-entry-key={entry.key}><ActivityRow title="Context compaction failed" status="failed"><p className="ap-compaction-summary">{compaction.reason || "Claude gave no reason."}</p></ActivityRow></div>
  }
  const summary = compaction.summary.trim()
  return <details data-entry-key={entry.key} className="ap-compaction">
    <summary>Context compacted{entry.createdAtMs ? <time dateTime={new Date(entry.createdAtMs).toISOString()}> · {clockTime(entry.createdAtMs)}</time> : null}</summary>
    {summary ? <pre className="ap-compaction-summary">{summary}</pre> : <p className="ap-compaction-summary missing">Summary unavailable</p>}
  </details>
})

const PROMPT_CODE = /```|`[^`\n]+`/
/** Whether a person's prompt is drawn with its code as code; the pending prompt asks the same, so the hand-off changes nothing. */
export const promptHasCode = (text: string) => PROMPT_CODE.test(text) && !agentMessageDisplay(text)
const PROMPT_FENCE = /^```([^\n`]*)\n([\s\S]*?)\n?```[ \t]*$/gm

/** The person's prompt with its code as code: a fenced block as the replies draw it, `inline` spans in code type; the rest as typed. */
export const PromptWithCode = memo(function PromptWithCode({ text }: { readonly text: string }) {
  const parts: ReactNode[] = []
  const words = (value: string, key: number) => value.trim() ? <p key={key}>{value.replace(/^\n+|\n+$/g, "").split(/(`[^`\n]+`)/).map((part, index) => /^`[^`\n]+`$/.test(part) ? <code key={index} className="inline">{part.slice(1, -1)}</code> : part)}</p> : null
  let from = 0
  for (const match of text.matchAll(PROMPT_FENCE)) {
    parts.push(words(text.slice(from, match.index), from))
    const [language = "", ...name] = match[1]!.trim().split(/\s+/)
    parts.push(<PaneCode key={`code-${match.index}`} text={match[2]!} language={language} filename={name.join(" ")} highlight />)
    from = match.index! + match[0].length
  }
  parts.push(words(text.slice(from), from))
  return <>{parts}</>
})

/** A turn's entries in kernel order, with long messages joined from their blobs and the blobs they leave. */
/** The kernel's note on message delivery or a refused target deadline: shown in-turn without looking like a fatal turn error. */
function deliveryNote(entry: Pick<TerminalOutputEntry, "noticeReason">): boolean {
  return entry.noticeReason === "steer_unconfirmed" || entry.noticeReason === "prompt_unconfirmed" || entry.noticeReason === "agent_deadline_reached"
}

/** `whole`: false keeps a long answer at its outline row, also when the page that brought the turn brought its text along. */
function turnContent(turn: SessionHistoryOutlineTurn, transcript: Transcript, agentId: string, catalog: ProviderCatalog | null | undefined, whole: boolean) {
  const messages = longMessages(turn, transcript)
  const absorbed = new Set(messages.flatMap(message => message.blobs))
  // A message replaces its truncated row only once all of its blobs are here; a part of it would show less than the row does.
  const drawn = (message: LongMessage) => message.complete && (whole || !isAnswer(message))
  const complete = messages.filter(drawn)
  const replaced = new Set(complete.map(message => message.sequence))
  const rows = turnRows(turn).filter(row => !replaced.has(record(row)?.entry_index as number))
  // What a loaded blob holds beyond the messages' own text is another message; hiding it with the blob would lose it.
  const taken = new Set(messages.flatMap(message => message.rows))
  const inline = new Set(turnRows(turn).map(row => record(row)?.entry_index))
  const others = [...absorbed].flatMap(blob => (transcript.blobs[blob.blob_id]?.entries ?? []).filter(entry => !taken.has(entry) && !inline.has(record(entry)?.entry_index)))
  const entries = joinCallRecords(historyEntries([...rows, ...complete.flatMap(message => message.rows), ...others], agentId, turn.turn_id, catalog))
  const waiting = messages.filter(message => !drawn(message))
  const content = [
    ...entries.map(entry => ({ kind: "entry" as const, sequence: entry.sequence, entry })),
    ...waiting.map(message => ({ kind: "rest" as const, sequence: message.sequence + 0.5, message })),
    ...(turn.blobs ?? []).filter(blob => !absorbed.has(blob)).map(blob => ({ kind: "blob" as const, sequence: blob.sequence_start, blob })),
  ].sort((a, b) => a.sequence - b.sequence)
  return { absorbed, entries, content }
}

/** `useMemo` over inputs whose number varies: the value is derived again only when one of them is a different object. */
function useUnchanged<T>(inputs: readonly unknown[], derive: () => T): T {
  const memo = useRef<{ readonly inputs: readonly unknown[]; readonly value: T } | null>(null)
  const last = memo.current
  if (last && last.inputs.length === inputs.length && last.inputs.every((input, index) => Object.is(input, inputs[index]))) return last.value
  memo.current = { inputs, value: derive() }
  return memo.current.value
}

/** An imported Codex history keeps a call and its result as two records with their own merge keys, tied by `call_id`; the call holds the tool and its arguments, so the pair is one entry. */
function joinCallRecords<T extends TerminalOutputEntry>(entries: readonly T[]): T[] {
  const joined: T[] = []
  const byCall = new Map<string, number[]>()
  for (const entry of entries) {
    const next = entry.sourceText ?? entry.text
    const callId = entry.role === "tool" ? readNonEmptyString(parseToolSnapshotRecord(next)?.call_id) : null
    if (!callId) { joined.push(entry); continue }
    const earlier = byCall.get(callId) ?? []
    let matched = false
    for (const index of earlier) {
      const before = joined[index]!
      const merged = mergeTerminalToolCallAndOutputSnapshots(before.sourceText ?? before.text, next)
      if (merged === null) continue
      joined[index] = { ...before, text: merged, sourceText: merged }
      matched = true
      break
    }
    if (!matched) {
      earlier.push(joined.length)
      byCall.set(callId, earlier)
      joined.push(entry)
    }
  }
  return joined
}

/** The kernel's canonical projection: fragments of one thought or message, and the running and completed snapshots of one tool, are one entry. */
export function historyEntries(rows: readonly unknown[], agentId: string, turnId: string, catalog?: ProviderCatalog | null): (TerminalOutputEntry & { readonly sequence: number })[] {
  const entries = new Map<string, TerminalOutputEntry & { readonly sequence: number }>()
  const projected = rows.map(row => projectTerminalHistoryEntry(row, { fallbackAgentId: agentId, mergeScope: turnId, catalog }))
    .filter(projection => projection.state === "projected")
    .sort((a, b) => a.entryIndex - b.entryIndex || a.fragmentStart - b.fragmentStart)
  projected.forEach((projection, index) => {
    if (projection.agentId !== agentId) return
    const existing = entries.get(projection.key)
    if (existing) {
      mergeTerminalOutputEntry(existing, projection.entry, { text: projection.append && !projection.replace ? "append" : "replace" })
      return
    }
    entries.set(projection.key, { ...projection.entry, key: projection.key, turnId, sequence: Number.isSafeInteger(projection.entryIndex) ? projection.entryIndex : index })
  })
  return [...entries.values()].sort((a, b) => a.sequence - b.sequence)
}
