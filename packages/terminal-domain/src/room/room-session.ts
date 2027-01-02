// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { keepIdentity } from "../data/merge.js"
import { nextRoomStateReadOrder } from "./room-state-read-order.js"
import { roomSudoBanners } from "./room-sudo.js"
import type { SkillCatalogEvent } from "../requests/skills-v2-requests.js"
import { roomEnded } from "./room-ended.js"
import { readRoomImage, readRoomVisual, type RoomImage, type RoomVisual } from "./room-file.js"
import { grantAppFiles, takeAppFile, takeAppHostAction } from "./app-offers.js"
import { customReplyProblem, readSudoWindows, type RoomAnswer, type RoomDecision, type RoomInteraction, type RoomSudoWindow } from "./room-state.js"
import { PASSKEY_REQUIRED_TEXT, passkeyRefusal } from "./passkey-refusal.js"
import { respondToInteractionRequest } from "@chariox/kernel-transport/interaction"
// A read-only Room attachment over the ordinary kernel protocol. This service
// owns history and connection state; pane focus and layout belong to the client.
import type { KernelRetryPolicy } from "../navigator/kernel-retry-policy.js"
import type { AcknowledgeResult } from "../navigator/navigator.js"
import { announcesMissedEvents, detachFromSession, isAttachmentGoneError, refusedByKernel, type KernelEventRecord, type KernelEventSource, type KernelId, type KernelLink, type KernelLinkStatus } from "../platform/kernel-link.js"
import { isKernelAwayMessage } from "../failure/plain-kernel-failure.js"
import { createStore, type Store } from "../store.js"
import { getSessionHistoryOutlineRequest, type SessionHistoryOutline, type SessionHistoryOutlineAgent, type SessionHistoryOutlineCursor, type SessionHistoryOutlineTurn, type SessionHistoryPageEntry, type SessionHistoryBlobContent } from "@chariox/kernel-transport/session-history-requests"
import { parseSessionHistoryOutlineResponse } from "./history.js"
import { closesGap, gapPausesMs, heldBeforeGap, mostGapPages, withoutGap, type TranscriptGap } from "./transcript-gap.js"
import { historyBlobReader } from "./history-blob-reader.js"
import { unfinishedLatestMessages } from "./long-message.js"
import { readRoomSnapshot, record, records, text, type RoomAgent, type RoomSetupStep } from "./room-state.js"

function linkStatusError(status: KernelLinkStatus): string {
  if (status.state === "access-expired") {
    return status.issuer === "local"
      ? "Chariox was restarted. Open it again to go on."
      : "Machine access expired. Reconnect from the Navigator."
  }
  if (status.state === "needs-update") return "This machine needs an update, so this Room cannot be opened. Update Chariox on this machine."
  return "reason" in status ? status.reason : "Connecting to the machine…"
}

const terminalLinkState = (state: KernelLinkStatus["state"] | undefined): boolean =>
  state === "unreachable" || state === "needs-update" || state === "access-expired"

export interface RoomTranscript {
  readonly turns: readonly SessionHistoryOutlineTurn[]
  readonly notices?: readonly SessionHistoryPageEntry[]
  readonly cursor: SessionHistoryOutlineCursor | null
  readonly paging: boolean
  /** Identifies the latest output actually loaded, rather than just an unread mark. */
  readonly revision: string
  readonly blobs: Readonly<Record<string, SessionHistoryBlobContent>>
  readonly blobErrors: Readonly<Record<string, string>>
  readonly loadingBlobs: readonly string[]
  readonly error: string | null
  /** The turns are only the newest of a longer history, kept in a remembered view without the cursor that reached the older ones; the kernel's first latest page gives the cursor back. */
  readonly partial?: true
  /** Turns are missing in the middle and are being read; see transcript-gap.ts. */
  readonly gap?: TranscriptGap
}
/** Which part of the history an outline brings: its newest turns, the ones before the oldest loaded, or missing ones between. */
type HistoryPart = "latest" | "older" | "gap"
export interface RoomState {
  readonly refreshing: boolean
  readonly connectionLost?: boolean
  readonly manualRetry?: boolean
  /** "archived": the kernel ended this Room and refuses to attach it; the session stays quiet and the window is meant to close. */
  readonly phase: "loading" | "ready" | "offline" | "failed" | "archived"
  readonly title: string
  /** The steps the kernel runs to set a new Room up (worktree, repository, publication); empty once they are done. */
  readonly setup: readonly RoomSetupStep[]
  /** Whether the kernel says this viewer owns the Room; false until the kernel has answered. */
  readonly viewerOwnsRoom: boolean
  /** The names of the Room's members other than its owner; null until the kernel has answered. */
  readonly collaborators: readonly string[] | null
  readonly agents: readonly RoomAgent[]
  readonly interactions: readonly RoomInteraction[]
  readonly decisions: readonly RoomDecision[]
  readonly operationStatuses?: readonly RoomInteraction[]
  readonly sudoWindows: readonly RoomSudoWindow[]
  readonly transcripts: Readonly<Record<string, RoomTranscript>>
  /** Room-wide turn-less notices recorded without a specific agent. */
  readonly roomNotices?: readonly SessionHistoryPageEntry[]
  /** Output this client has actually presented; the kernel's unread flag is kept separately. */
  readonly presentedOutput?: Readonly<Record<string, string>>
  /** Bumped when `session.agent_work` changes in `knownSessionState()` so Room History refreshes despite `keepIdentity`. */
  readonly taskRevision?: number
  readonly error: string | null
}
/** A Room as the Navigator's Room list shows it. */
export interface RoomListing { readonly title: string; readonly agents: readonly RoomAgent[] }
export type RoomViewSnapshot = Pick<RoomState, "title" | "agents" | "transcripts">
export interface RoomSession {
  readonly kernelId: KernelId
  readonly roomId: string
  readonly state: Store<RoomState>
  /** `closed`: someone else answered first or the prompt expired, which is a normal outcome and not a failure. */
  answerInteraction(interactionId: string, choiceId: string, customReply?: string, files?: readonly { readonly name: string; readonly contents_base64: string; readonly mime_type?: string }[], username?: string): Promise<{ readonly answered: true } | { readonly answered: false; readonly reason: string; readonly closed?: true }>
  controlSudo(entryId: string, action: "extend" | "revoke"): Promise<{ readonly done: true } | { readonly done: false; readonly reason: string }>
  /** Ends the wait a task is in. The kernel stops what the wait was for and does not wake the agent; the wait's row then says cancelled. */
  cancelWait(taskId: string, startedAtMs: number): Promise<{ readonly done: true } | { readonly done: false; readonly reason: string; readonly code?: string }>
  /** Waits (`taskId@startedAtMs`) and timers the person stopped: every view ends them at once (UI-OPTIMISTIC-01); a refusal takes one back. */
  readonly stops: Store<{ readonly waits: readonly string[]; readonly wakes: readonly string[] }>
  /** Ends one timer a task waits on; the task keeps waiting on its other events. */
  cancelWake(wakeId: string): Promise<{ readonly done: true } | { readonly done: false; readonly reason: string; readonly code?: string }>
  /** "closed": someone else answered first or it expired; the decision leaves with the next read. */
  respondToInteraction(interactionId: string, answer: RoomAnswer): Promise<"answered" | "closed">
  /** The owner's answer to an App's request for files: the chosen files' names and bytes. */
  grantAppFile(operationId: string, files: readonly { readonly name: string; readonly contentsBase64: string }[]): Promise<void>
  /** The owner accepts an App's clipboard or link offer: the kernel hands the action to this client, which does it. */
  acceptAppHostAction(operationId: string): Promise<{ readonly kind: "clipboard_write"; readonly text: string } | { readonly kind: "open_link"; readonly url: string }>
  /** The owner takes the copy of a file an App offered; the client saves it. */
  saveAppFileExport(operationId: string): Promise<{ readonly name: string; readonly contentsBase64: string }>
  inspectAppConfirmationInput(interactionId: string): Promise<string>
  revokeSudo(entryId: string): Promise<void>
  /** Runs a failed setup step again. */
  retrySetup(): Promise<void>
  /** Clears failed setup steps; a failed worktree then means: work in the current checkout. */
  dismissSetup(): Promise<void>
  readImage(agentId: string, reference: string): Promise<RoomImage>
  readVisual(agentId: string, reference: string): Promise<RoomVisual>
  /** An upward gesture at the top can ask for the page after the one still arriving. */
  pageOlder(agentId: string, trigger?: "boundary" | "ahead" | "refill"): Promise<void>
  /** A pane whose reader has left the end holds the loaded turns: however many new ones begin while the page is away, those read stay. Call the result when the reader is back at the end or the pane goes. */
  holdPlace(agentId: string): () => void
  /** A window holds a lease for its visible sub-agent transcripts; all windows' requested agents stay followed until their last lease leaves. */
  /** `listed` names the sub-agents the window offers: ones it does not read now keep their loaded transcript until they leave the list or the last lease leaves. */
  followAgents(agentIds: readonly string[], listed?: readonly string[]): { readonly update: (agentIds: readonly string[], listed?: readonly string[]) => void; readonly release: () => void }
  loadBlob(agentId: string, blobId: string): Promise<void>
  /** A Room on no visible desk reads no history: what output or a reconnect would read waits until it shows again. */
  showing(visible: boolean): void
  refresh(): Promise<void>
  /** Resolves once the Room holds the kernel's history of `agentId` (the agent it opens on; every agent without one): a Room just attached
   *  is open on what the attach brought, while its subscription connects; any other (parked, hidden, offline) reads that agent first,
   *  also while no window shows it yet. */
  opened(agentId?: string): Promise<void>
  /** Reads the history alone: a prompt the kernel just started has its turn open at once, and the rest of the Room is as it was. */
  refreshHistory(): Promise<void>
  /** The already loaded snapshot, without waiting for an in-flight read. */
  knownSessionState(): Record<string, unknown> | null
  /** Start order of the read that produced the held snapshot; embedded events preserve it. */
  knownSessionStateReadOrder(): number
  /**
   * The Room's raw `SessionState` reply as of the events heard so far, or null before the kernel has answered. Other views
   * of the same Room take their state from here instead of asking the kernel again; `fresh` asks the kernel once more.
   */
  sessionState(fresh?: boolean): Promise<Record<string, unknown> | null>
  /** The attachment this view holds and watches, which the Room's other views send with; null while it has none. */
  attachment(): string | null
  presentOutput(agentId: string, revision: string): Promise<AcknowledgeResult>
  close(): Promise<void>
}
/** How long the first view of a Room waits for the whole of its last message before showing the part it has. */
const sudoWindowsProtocol = 513
const sudoReadMs = 15_000
const finishLatestMessagesMs = 1_500
/** How long closing a Room waits for an attach on its way, so the attachment the kernel grants is detached through the link. */
const closeWaitsForAttachMs = 3_000

/** The ids of the prompts the activity says are queued: `queued_prompt_controls` names them and is left out when the queue is empty. */
const namedQueue = (entry: unknown): string[] => Object.keys(record(record(entry)?.queued_prompt_controls) ?? {})

/**
 * Whether the activity may differ from the session in the text or the order of a queued prompt. The kernel sends an activity
 * delta alone whenever the prompt runtime changed beside the activity, and the delta names the queued prompts without their text:
 * a queue it names is read again, whatever its count or ids, so a prompt replaced at the same count or edited in the same
 * projection is shown as it is. An empty queue has no text to be wrong.
 */
const queuedPromptsMayDiffer = (activity: Record<string, unknown>): boolean =>
  Object.values(activity).some(entry => namedQueue(entry).length > 0 || Number(record(entry)?.queued_prompt_count ?? 0) > 0)

/** Remove prompts the activity no longer names before a slower read brings new queue text. */
function withObservedQueues(session: Record<string, unknown>, activity: Record<string, unknown>): Record<string, unknown> {
  const states = { ...record(session.prompt_states) }
  for (const id of new Set([...Object.keys(states), ...Object.keys(activity)])) {
    const entry = activity[id]
    const observed = record(entry)
    if (Number(observed?.queued_prompt_count ?? 0) > 0 && !record(observed?.queued_prompt_controls)) continue
    const ids = new Set(namedQueue(entry))
    const queued = records(record(states[id])?.queued_prompts)
    if (queued.length > 0) states[id] = { ...record(states[id]), queued_prompts: queued.filter(prompt => ids.has(text(prompt.id))) }
  }
  return { ...session, prompt_states: states }
}

/**
 * A task is kept by its own revision, whichever read or event brought it: a reply that crossed a newer task event does not
 * bring back the older task, and a task it does not hold yet is not a removal (a cancelled task arrives as a newer revision).
 */
function withObservedTasks(response: unknown, held: Record<string, unknown> | null): unknown {
  const body = record(record(response)?.SessionState)
  const session = record(body?.session)
  const observed = records(record(record(held?.SessionState)?.session)?.agent_work).filter(task => typeof task.revision === "number")
  if (!body || !session || observed.length === 0) return response
  const tasks = new Map(records(session.agent_work).map(task => [text(task.work_id), task]))
  for (const task of observed) {
    const incoming = tasks.get(text(task.work_id))
    if (!incoming || typeof incoming.revision !== "number" || incoming.revision < (task.revision as number)) tasks.set(text(task.work_id), task)
  }
  return { ...record(response), SessionState: { ...body, session: { ...session, agent_work: [...tasks.values()] } } }
}

/** The kernel's refusal of an answer to a prompt that someone else answered first or that expired. */
const INTERACTION_CLOSED = "interaction_closed"
/** Typed kernel error code when a wait or wake ended (fired, exited, lost, or cancelled) before an owner cancel landed. */
export const WAIT_ALREADY_ENDED = "wait_already_ended"
/** Typed kernel error code when cancelling a task's wait cannot close the task because other open obligations remain. */
export const WAIT_HAS_OTHER_OPEN_WORK = "wait_has_other_open_work"
/** How long a person's answer waits for a reconnecting Room before it is refused. */
const answerReconnectWaitMs = 15_000
const reason = (error: unknown) => error instanceof Error ? error.message : String(error)
/** The kernel's refusal to attach a Room it has ended; only an explicit restore brings such a Room back. */
/** The kernel ended this Room while the view was away. */
class RoomEnded extends Error {}
const endedRefusal = (error: unknown) => error instanceof RoomEnded || refusedByKernel(error) && /cannot perform `attach` while ended/.test(reason(error))

/** What a read covers: the Room's state, its history, or both. */
interface Reread {
  readonly state: boolean
  readonly history: boolean
  /** The agents whose history is read: those that produced the output, or every agent when null. */
  readonly agents: ReadonlySet<string> | null
}
const everything: Reread = { state: true, history: true, agents: null }
const outputOnly: Reread = { state: false, history: true, agents: null }
const stateOnly: Reread = { state: true, history: false, agents: null }
const merged = (a: Reread, b: Reread): Reread => ({ state: a.state || b.state, history: a.history || b.history, agents: a.agents && b.agents ? new Set([...a.agents, ...b.agents]) : null })
const outputOf = (agentIds: readonly string[]): Reread => ({ ...outputOnly, agents: agentIds.length > 0 ? new Set(agentIds) : null })
/** The agents an output event names: `terminal_output` carries them in its records, `assistant_message_completed` as `agent_id`. */
function outputAgents(raw: Record<string, unknown>): string[] {
  const ids = [text(raw.agent_id), ...records(raw.records).map(entry => text(entry.agent_id))]
  return ids.filter(id => id !== "")
}
/** The kernel's attach brings the history of one group of this many agents, around the preferred agent (initial_view_agent_ids,
 *  kernel session_view.rs): a larger Room's other agents are read after it. */
const attachGroupSize = 6
/** A follow-up read waits as long as the read before it took, so reads cannot queue up behind each other; this bounds the wait for a slow kernel. */
const longestPauseMs = 1_000
/** An unanswered stripe read must turn over while the pane is still open. */
const followedHistoryTimeoutMs = 5_000
/** Pauses before a failed Room read is asked again (cell (b)): growing, then steady. */
const readPausesMs = [2_000, 4_000, 8_000, 16_000, 30_000]

/**
 * How many turns per agent the first reply holds: more than a pane shows at once, so older pages load out of view. Each turn more
 * makes the first reply larger and its first frame longer (20 turns of a real Room: 128 KB, against 40 KB for these).
 */
const attachTurns = 4

export function startRoomSession(deps: {
  readonly kernelId: KernelId
  readonly roomId: string
  readonly preview?: RoomViewSnapshot
  readonly openKernelLink: (kernelId: KernelId) => KernelLink
  readonly acknowledge: (agentId: string) => Promise<AcknowledgeResult>
  /** The kernel's Skills catalog changed or a skill was loaded; the session's subscription is the only place the kernel says so. */
  readonly skillsChanged?: (change: SkillCatalogEvent) => void
  /** What the Room list says of the Room, shown until the kernel's own state arrives. */
  readonly listed?: Pick<Store<RoomListing | null>, "get" | "subscribe">
  readonly retry?: KernelRetryPolicy
  /** Wakes a dormant kernel and retires any wedged shared link when the person explicitly retries. */
  readonly reconnect?: () => void
  /** The agent the Room is opened on: the kernel's attach brings the history of its six-agent group (the first six otherwise). */
  readonly preferredAgentId?: string
  readonly schedule?: (run: () => void, delayMs: number) => () => void
  readonly now?: () => number
}): RoomSession {
  const changeSetup = async (shown: RoomState["setup"], send: () => Promise<unknown>) => {
    const before = state.get().setup
    set({ setup: shown })
    const asked = state.get().setup
    try { await send() } catch (error) { if (state.get().setup === asked) set({ setup: before }); throw error }
    await refresh()
  }
  const stops = createStore<{ readonly waits: readonly string[]; readonly wakes: readonly string[] }>({ waits: [], wakes: [] })
  const stop = (kind: "waits" | "wakes", key: string, on: boolean) => stops.update(held => on ? { ...held, [kind]: [...held[kind].filter(item => item !== key), key] } : { ...held, [kind]: held[kind].filter(item => item !== key) })
  const state = createStore<RoomState>({ refreshing: false, connectionLost: false, manualRetry: false, phase: "loading", title: deps.roomId, setup: [], viewerOwnsRoom: false, collaborators: null, agents: [], interactions: [], decisions: [], sudoWindows: [], transcripts: {}, error: null })
  if (deps.preview) state.update(previous => ({ ...previous, title: deps.preview!.title, agents: deps.preview!.agents, transcripts: deps.preview!.transcripts }))
  const latestOutlineBases = new Map<string, SessionHistoryOutlineAgent>()
  let previewing = !!deps.preview
  let acceptedStateReadOrder = 0
  // The kernel replaces the attachment of a client id it sees again: the id must be unique across the person's devices, not only on this page.
  const clientId = `room-window-${crypto.randomUUID()}`
  let accessFeed = false
  let memberAgentIds = new Set<string>()
  const follows = new Map<object, { readonly read: readonly string[]; readonly listed: readonly string[] }>()
  let followed: ReadonlySet<string> = new Set()
  /** Agents a window lists but does not read now: their transcripts stay, unread, so choosing one again shows its output at once. */
  let listedAgents: ReadonlySet<string> = new Set()
  // An attachment can finish before a restored window registers its sub-agent list.
  const previewAgentIds = new Set((deps.preview?.agents ?? []).map(agent => agent.id))
  const rememberedAgents = new Set(Object.keys(deps.preview?.transcripts ?? {}).filter(id => !previewAgentIds.has(id)))
  const wanted = () => state.get().agents.map(agent => agent.id)
  let accessSnapshot: unknown = null
  let link: KernelLink | null = null
  let readBlob: ReturnType<typeof historyBlobReader>
  let stopLink = () => {}
  let attachmentId: string | null = null
  let watching = false
  let staleReattachAttempts = 0
  /** The attach's event subscription on its way: a read that finds the view unwatched follows it. It never rejects; the attach reports a refusal. */
  let subscribing: Promise<void> | null = null
  const retiredAttachments = new Set<string>()
  let cancelRetry: (() => void) | null = null
  let failures = 0
  let retryWanted = false
  const now = deps.now ?? Date.now
  const schedule = deps.schedule ?? ((run: () => void, delayMs: number) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) })
  let closed = false
  let shown = true
  /** The history reads held while the Room is not shown, read once when it shows. */
  let unseen: Reread | null = null
  let generation = 0
  const queuedOlder = new Set<string>()
  let pending: Promise<void> | null = null
  let pendingForRecovery = false
  /**
   * Output the view may lack (the Room's presentation rules, room-presentation-table.test.ts): asking for a history read, in flight, queued,
   * held for its paced follow-up, paused or kept for when the Room shows, marks its agents ("*" for every agent) with the request's
   * number; a history read that started after the mark and succeeds clears it. An agent with a mark is not acknowledged, and `opened()`
   * reads until a read that started after its own mark covered the agent it opens on (output that keeps coming marks it again).
   */
  const owedOutput = new Map<string, number>()
  let requestCount = 0
  /** The request number a running read started at: it covers the marks up to it. */
  let readFrom = 0
  const oweOutput = (what: Reread) => { if (!what.history) return; requestCount++; for (const id of what.agents ?? ["*"]) owedOutput.set(id, requestCount) }
  const owes = (agentId: string) => owedOutput.has("*") || owedOutput.has(agentId)
  /** The request number up to which a succeeded history read covered each agent ("*": a read of every agent). */
  const coveredTo = new Map<string, number>()
  const covered = (agentId: string) => Math.max(coveredTo.get("*") ?? 0, agentId === "*" ? 0 : coveredTo.get(agentId) ?? 0)
  let stateRead: Promise<void> | null = null
  let stateAgain = false
  /** The attach on its way: a Room closed meanwhile waits for it, to detach what the kernel grants. */
  let attaching: Promise<void> | null = null
  let refreshAgain = false
  /** A follow-up output read waiting out its pause; events that arrive meanwhile join it. */
  let held: { next: Reread; start: () => void; drop: () => void; done: Promise<void> } | null = null
  const dropHeld = () => { const hold = held; held = null; hold?.drop() }
  /** The kernel's last `SessionState` reply (or the state an event carried) and the revision it is labelled with. */
  let rawState: Record<string, unknown> | null = null
  let stateRevision: number | null = null
  let interactionRevision = 0
  let taskSignature = ""
  let taskRevision = 0
  /** What decides whether history may have changed: a state that leaves it as it was needs no history read. */
  let historyMarks = new Map<string, string>()
  // What the next read must cover when events arrived during a read in flight; nothing until the first one, so its agents are not widened to all.
  let queued: Reread | null = null
  /** The newest state the kernel announced, by event, while this view's attach was on its way: applied by its revision once attached. */
  const announced = new Map<string, Record<string, unknown>>()
  const acknowledged = new Set<string>()
  const acknowledging = new Map<string, Promise<AcknowledgeResult>>()
  // Every answer of the kernel is read anew; what it leaves as it was stays the same object, so only what changed is drawn again.
  const set = (update: Partial<RoomState>) => {
    if (closed || state.get().phase === "archived") return
    state.update(previous => keepIdentity(previous, { ...previous, ...update }))
  }
  // A read the kernel failed (a state too large for the relay, a refusal) is not asked again by every event of a busy Room:
  // the next read waits a growing pause, and one timer reads again when it ends, so the Room recovers without events too.
  let readPauses = 0, readAllowedAt = 0
  let pausedRead: Reread | null = null, cancelPausedRead: (() => void) | null = null
  // What the failed reads asked for and no read has covered since. It stays required (the retry after the pause asks for it, whatever
  // events joined it), and the pause resets only when reads of that kind succeed: output that reads fine does not end a failing state read's pause.
  let failing: Reread | null = null
  const readSucceeded = (what: Reread) => {
    if (what.history) {
      for (const [id, mark] of [...owedOutput]) if (mark <= readFrom && (what.agents === null || id !== "*" && what.agents.has(id))) owedOutput.delete(id)
      for (const id of what.agents ?? ["*"]) coveredTo.set(id, Math.max(coveredTo.get(id) ?? 0, readFrom))
    }
    if (failing) {
      const stateLeft = failing.state && !what.state
      const historyLeft = failing.history && !(what.history && (what.agents === null || (failing.agents !== null && [...failing.agents].every(id => what.agents!.has(id)))))
      failing = stateLeft || historyLeft ? { state: stateLeft, history: historyLeft, agents: historyLeft ? failing.agents : null } : null
    }
    if (!failing) { readPauses = 0; readAllowedAt = 0 }
  }
  const retryPaused = () => { cancelPausedRead = null; const base = failing ?? everything; const next = pausedRead ? merged(pausedRead, base) : base; pausedRead = null; void refresh(next) }
  // The window is drawn from the Room list until the kernel's own state replaces it in place.
  let heard = false
  const showListing = () => { const listing = deps.listed?.get(); if (listing && !heard && !previewing) set(listing) }
  /** Reads that failed, and why the last did, so a caller that needs the fresh state is told instead of handed the old one. */
  let failedReads = 0
  let lastFailure = ""
  const stopListing = deps.listed?.subscribe(showListing) ?? (() => {})
  showListing()
  const updateTranscript = (id: string, update: Partial<RoomTranscript>) => {
    const previous = state.get().transcripts[id]
    if (previous) set({ transcripts: { ...state.get().transcripts, [id]: { ...previous, ...update } } })
  }
  const current = (epoch: number) => !closed && generation === epoch
  const labelOf = (response: unknown): number | null => { const label = record(record(response)?.SessionState)?.agent_activity_revision; return typeof label === "number" ? label : null }
  // A state older than the one held (a reply that crossed an event) is dropped; one with the same label is as new.
  const take = (response: unknown, interactionsAtRead = interactionRevision, readOrder?: number): boolean => {
    const label = labelOf(response)
    if (label !== null && stateRevision !== null && label < stateRevision) return false
    // An interaction event heard during this read is newer than the read's snapshot.
    const payload = record(record(response)?.SessionState), session = record(payload?.session)
    const heldSession = record(record(rawState?.SessionState)?.session)
    if (interactionsAtRead !== interactionRevision && payload && session && heldSession) {
      response = { SessionState: { ...payload, session: { ...session, active_interactions: heldSession.active_interactions } } }
    }
    const merged = withObservedTasks(response, rawState)
    const snapshot = readRoomSnapshot(merged, deps.roomId)
    rawState = record(merged); stateRevision = label; heard = true
    const nextTaskSignature = JSON.stringify(record(record(rawState?.SessionState)?.session)?.agent_work ?? null)
    if (nextTaskSignature !== taskSignature) {
      taskSignature = nextTaskSignature
      taskRevision += 1
    }
    if (readOrder !== undefined) acceptedStateReadOrder = readOrder
    memberAgentIds = new Set(snapshot.memberAgentIds)
    set({ ...snapshot, agents: accessSnapshot ? roomSudoBanners(snapshot.agents, accessSnapshot, deps.roomId) : snapshot.agents, taskRevision })
    ensureTranscripts()
    return true
  }
  /** Queue text comes from state; only turn changes require reading the history again. */
  const historyChanges = (): string[] => {
    const activity = record(record(rawState?.SessionState)?.agent_activity) ?? {}
    const marks = new Map<string, string>()
    // The kernel can order outcome fields differently in replies and events.
    for (const [id, entry] of Object.entries(activity)) {
      const agent = record(entry), completed = record(agent?.last_completed_turn), outcome = record(completed?.outcome)
      marks.set(id, JSON.stringify([agent?.status, agent?.prompt_status, agent?.active_prompt_count, record(agent?.active_turn)?.prompt_id, completed?.turn_id, outcome?.kind, outcome?.reason, outcome?.retryable]))
    }
    const changed = [...new Set([...historyMarks.keys(), ...marks.keys()])].filter(id => marks.get(id) !== historyMarks.get(id))
    historyMarks = marks
    return changed
  }
  /** `asked` is who the read was for: an agent it asked for that is no longer a member or followed (a pane went away meanwhile) is dropped, not an error. */
  /** `pageBlobs`: the outline came without blob contents, so the page's blobs this view has not read are read now (W-O1). */
  const merge = (outline: SessionHistoryOutline, asked: readonly string[] | null, part: HistoryPart = "latest", pageBlobs = false) => {
    const latest = part === "latest"
    const transcripts = { ...state.get().transcripts }
    const changed: (readonly [string, string])[] = []
    const changedKeys = new Set<string>()
    const queueChanged = (agentId: string, blobId: string) => {
      const key = blobKey(agentId, blobId)
      if (!changedKeys.has(key)) {
        changedKeys.add(key)
        changed.push([agentId, blobId])
      }
    }
    for (const agent of outline.agents ?? []) {
      if (!memberAgentIds.has(agent.agent_id) && !followed.has(agent.agent_id)) {
        if (asked?.includes(agent.agent_id)) continue
        throw new Error("The machine returned history outside this Room.")
      }
      const previous = transcripts[agent.agent_id]
      transcripts[agent.agent_id] = mergeTranscript(previous, agent, part, placesHeld.has(agent.agent_id))
      if (latest) {
        if (agent.delta_cursor) latestOutlineBases.set(agent.agent_id, agent)
        else latestOutlineBases.delete(agent.agent_id)
      }
      for (const blobId of changedBlobs(previous, transcripts[agent.agent_id]!, agent)) queueChanged(agent.agent_id, blobId)
      // One read at a time: an outline that finds the read in flight leaves a mark, and the read that settles is followed by one newer read.
      if (pageBlobs) {
        const transcriptBlobs = transcripts[agent.agent_id]!.blobs
        for (const turn of agent.turns ?? []) {
          for (const blob of turn.blobs ?? []) {
            if (!blob.blob_id || transcriptBlobs[blob.blob_id] !== undefined) continue
            const key = blobKey(agent.agent_id, blob.blob_id)
            if (changedKeys.has(key)) continue
            if (blobsRead.has(key)) blobsAgain.add(key); else queueChanged(agent.agent_id, blob.blob_id)
          }
        }
      }
      if (latest) for (const blobId of runningOutsidePage(transcripts[agent.agent_id]!, agent)) {
        const key = blobKey(agent.agent_id, blobId)
        if (blobsRead.has(key)) blobsAgain.add(key); else queueChanged(agent.agent_id, blobId)
      }
    }
    const roomNotices = latest && outline.notices !== undefined
      ? mergeHistoryNotices(undefined, outline.notices)
      : state.get().roomNotices
    set({ transcripts, ...(roomNotices?.length ? { roomNotices } : { roomNotices: undefined }) })
    for (const agent of outline.agents ?? []) for (const blob of agent.prefetched_blobs ?? []) if (blob.blob_id) reviseBlob(agent.agent_id, blob.blob_id)
    for (const [agentId, blobId] of changed) void rereadBlob(agentId, blobId)
    for (const agent of outline.agents ?? []) if (transcripts[agent.agent_id]?.gap) void fillGap(agent.agent_id)
  }
  /** How many panes hold the loaded turns of an agent for their reader. */
  const placesHeld = new Map<string, number>()
  const gapReads = new Map<string, object>()
  /** Reads the missing turns, newest first, until they reach the ones held. One read per agent; a newer page meanwhile can move the gap, and the read goes on there. */
  const fillGap = async (agentId: string) => {
    if (gapReads.has(agentId)) return
    const epoch = generation, read = {}
    const gapOf = () => state.get().transcripts[agentId]?.gap
    gapReads.set(agentId, read)
    try {
      let failed = 0
      for (let pages = 0; ; pages += 1) {
        const gap = gapOf()
        if (!gap || !link) return
        if (pages >= mostGapPages) break
        try {
          const response = await link.send<Record<string, unknown>>(getSessionHistoryOutlineRequest(deps.roomId, [agentId], 4, gap.cursor, memberAgentIds.has(agentId)))
          if (!current(epoch)) return
          if (gapOf() === gap) merge(parseSessionHistoryOutlineResponse(response), [agentId], "gap")
        } catch (error) {
          if (!current(epoch)) return
          const pause = refusedByKernel(error) ? undefined : gapPausesMs[failed]
          if (pause === undefined) break
          failed += 1
          await new Promise<void>(resolve => { schedule(resolve, pause) })
          if (!current(epoch)) return
        }
      }
      // Turns that cannot be read are never left out unseen: the newest unbroken ones stay, and the reader pages back from there.
      const transcript = state.get().transcripts[agentId]
      if (transcript) set({ transcripts: { ...state.get().transcripts, [agentId]: withoutGap(transcript) } })
    } finally { if (gapReads.get(agentId) === read) gapReads.delete(agentId) }
  }
  // Every copy of a blob that is installed or asked for takes a new revision, and a reply lands only on the revision it was asked
  // for: an older reply that arrives after a newer copy would bring back the rows that copy replaced, or drop it.
  const blobRevisions = new Map<string, number>()
  const blobKey = (agentId: string, blobId: string) => `${agentId}\n${blobId}`
  const reviseBlob = (agentId: string, blobId: string) => { const key = blobKey(agentId, blobId), revision = (blobRevisions.get(key) ?? 0) + 1; blobRevisions.set(key, revision); return revision }
  const blobRevision = (agentId: string, blobId: string) => blobRevisions.get(blobKey(agentId, blobId)) ?? 0
  /** Blobs with a re-read in flight, by the revision of the newest one. */
  const blobsRead = new Map<string, number>()
  /** Blobs an outline asked for while a read was in flight: that read may have captured a copy older than the outline. */
  const blobsAgain = new Set<string>()
  const installBlob = (agentId: string, blobId: string, blob: SessionHistoryBlobContent | null) => {
    const transcript = state.get().transcripts[agentId]
    if (!transcript) return
    reviseBlob(agentId, blobId)
    const { [blobId]: _held, ...blobs } = transcript.blobs
    updateTranscript(agentId, { blobs: blob ? { ...blobs, [blobId]: blob } : blobs })
  }
  const findBlob = (transcript: RoomTranscript | undefined, blobId: string) => {
    for (const turn of transcript?.turns ?? []) {
      const blob = turn.blobs?.find(candidate => candidate.blob_id === blobId)
      if (blob) return blob
    }
  }
  const rereadBlob = async (agentId: string, blobId: string) => {
    const blob = findBlob(state.get().transcripts[agentId], blobId)
    if (!link || !blob) return
    const epoch = generation, key = blobKey(agentId, blobId), revision = reviseBlob(agentId, blobId)
    const latest = () => current(epoch) && blobRevision(agentId, blobId) === revision
    blobsRead.set(key, revision)
    try {
      const content = await readBlob(agentId, blob)
      if (latest()) installBlob(agentId, blobId, content)
    } catch {
      // The outline's own preview is newer than the held copy; the call shows it until its row is opened and read again.
      if (latest()) installBlob(agentId, blobId, null)
    } finally {
      if (blobsRead.get(key) === revision) {
        blobsRead.delete(key)
        // The follow-up starts with no mark: only an outline that arrives during it asks for another.
        if (blobsAgain.delete(key) && current(epoch)) void rereadBlob(agentId, blobId)
      }
    }
  }
  // Each shown stripe reads independently of the Room and of other windows' stripes.
  const followedReads = new Map<string, { again: boolean; cancel?: () => void }>()
  const clearFollowedReads = () => {
    for (const read of followedReads.values()) read.cancel?.()
    followedReads.clear()
  }
  const refreshFollowed = (ids: Iterable<string> = followed): void => {
    const active = link
    if (!active || active.status().state !== "ready" || closed || state.get().phase === "archived") return
    for (const id of ids) {
      if (!followed.has(id) || memberAgentIds.has(id)) continue
      const outstanding = followedReads.get(id)
      if (outstanding) { if (!outstanding.cancel) outstanding.again = true; continue }
      const read: { again: boolean; cancel?: () => void } = { again: false }
      followedReads.set(id, read)
      const startedAt = now()
      let failed = false
      // A long stripe can fill the relay reply with blobs alone. Its rows load their own content as needed.
      void active.send<Record<string, unknown>>(
        getSessionHistoryOutlineRequest(deps.roomId, [id], 2, null, false),
        { timeoutMs: followedHistoryTimeoutMs },
      ).then(response => {
        if (followedReads.get(id) !== read || !followed.has(id) || memberAgentIds.has(id)) return
        const outline = parseSessionHistoryOutlineResponse(response)
        if (outline.agents?.length !== 1 || outline.agents[0]?.agent_id !== id) throw new Error("The machine did not return this agent's history.")
        merge(outline, [id])
      }).catch(error => {
        if (followedReads.get(id) !== read || !followed.has(id)) return
        console.warn("Could not read followed agent history:", reason(error))
        failed = true
      }).finally(() => {
        if (followedReads.get(id) !== read) return
        if (!(read.again || failed) || !followed.has(id) || memberAgentIds.has(id)) { followedReads.delete(id); return }
        read.cancel = schedule(() => {
          followedReads.delete(id)
          refreshFollowed([id])
        }, failed ? longestPauseMs : Math.min(now() - startedAt, longestPauseMs))
      })
    }
  }
  const ensureTranscripts = () => {
    const previous = state.get().transcripts
    const transcripts: Record<string, RoomTranscript> = {}
    // Archived agents remain Room members. Keep their loaded history so restoring
    // them can paint it while the fresh read is pending; deletion releases it.
    // A listed sub-agent that is not read now keeps its transcript the same way.
    for (const id of [...memberAgentIds, ...followed, ...listedAgents, ...rememberedAgents]) {
      const transcript = previous[id]
      if (transcript) transcripts[id] = transcript
    }
    for (const id of latestOutlineBases.keys()) if (!transcripts[id]) latestOutlineBases.delete(id)
    const entries = Object.entries(transcripts)
    if (entries.length !== Object.keys(previous).length || entries.some(([id, transcript]) => previous[id] !== transcript)) set({ transcripts })
  }
  const interruptReads = () => {
    generation++
    latestOutlineBases.clear()
    clearFollowedReads()
    accessFeed = false
    pending = null; stateRead = null; stateAgain = false; refreshAgain = false; queued = null; dropHeld(); queuedOlder.clear(); blobsAgain.clear(); announced.clear(); gapReads.clear()
    rawState = null; stateRevision = null; historyMarks.clear()
    set({ refreshing: false, transcripts: Object.fromEntries(Object.entries(state.get().transcripts).map(([id, transcript]) => [id, { ...transcript, paging: false, loadingBlobs: [] }])) })
  }
  const invalidate = () => {
    interruptReads()
    if (attachmentId) retiredAttachments.add(attachmentId)
    attachmentId = null; watching = false; subscribing = null
  }
  let replacing: Promise<void> | null = null
  const replaceLink = (): Promise<void> => {
    if (replacing) return replacing
    const run = (async () => {
      cancelRetry?.(); cancelRetry = null
      stopLink()
      stopLink = () => {}
      const previous = link
      link = null
      invalidate()
      await previous?.close()
      if (closed) return
      attachmentId = null; watching = false
      openLink()
    })().finally(() => { if (replacing === run) replacing = null })
    replacing = run
    return run
  }
  const retryLink = () => {
    retryWanted = true
    const minimum = deps.retry ? deps.retry.delay() : 0
    if (closed || state.get().phase === "archived" || cancelRetry || minimum === null) return
    const delay = Math.max(minimum, [2_000, 4_000, 8_000, 10_000][Math.min(failures++, 3)]!)
    cancelRetry = schedule(() => {
      cancelRetry = null
      const currentMinimum = deps.retry ? deps.retry.delay() : 0
      if (currentMinimum === null) return
      if (currentMinimum > delay) { retryLink(); return }
      void replaceLink()
    }, delay)
  }
  const resetRetry = () => {
    cancelRetry?.(); cancelRetry = null; retryWanted = false
  }
  const loadBlob = async (agentId: string, blobId: string) => {
    const before = state.get().transcripts[agentId]
    if (!link || !before || before.blobs[blobId] || before.loadingBlobs.includes(blobId)) return
    const blob = findBlob(before, blobId)
    if (!blob) return
    const epoch = generation, revision = blobRevision(agentId, blobId)
    // A copy installed meanwhile (an outline that brought the blob, or a re-read) is at least as new as this reply.
    const latest = () => current(epoch) && blobRevision(agentId, blobId) === revision
    updateTranscript(agentId, { loadingBlobs: [...before.loadingBlobs, blobId] })
    try {
      const content = await readBlob(agentId, blob)
      if (latest()) installBlob(agentId, blobId, content)
    } catch (error) {
      const transcript = state.get().transcripts[agentId]
      if (latest() && transcript) updateTranscript(agentId, { blobErrors: { ...transcript.blobErrors, [blobId]: reason(error) } })
    } finally {
      const transcript = state.get().transcripts[agentId]
      if (current(epoch) && transcript) updateTranscript(agentId, { loadingBlobs: transcript.loadingBlobs.filter(id => id !== blobId) })
    }
  }
  // A long last message arrives as a truncated row plus blobs; showing the row and swapping in the whole text later moves the lines under the reader.
  const finishLatestMessages = async () => {
    const wanted = unfinishedLatestMessages(Object.fromEntries(Object.entries(state.get().transcripts).filter(([id]) => memberAgentIds.has(id))))
    if (wanted.length === 0) return
    let cancelWait = () => {}
    const patience = new Promise<void>(resolve => { cancelWait = schedule(resolve, finishLatestMessagesMs) })
    await Promise.race([Promise.all(wanted.flatMap(({ agentId, blobIds }) => blobIds.map(blobId => loadBlob(agentId, blobId)))), patience])
    cancelWait()
  }
  /** Set once this view held an attachment: from then on an attach is a re-attach, which would reopen a Room that ended meanwhile. */
  let attachedBefore = false
  /** Set while the attach runs, from its request until its reply is applied and the Room is ready. */
  let attachingView = false
  /** The link became ready while the attach ran: an attach that answers holds the newest state, one that failed is tried again. */
  let readyWhileAttaching = false
  const attach = async (epoch: number) => {
    attachingView = true; readyWhileAttaching = false
    try { await attachView(epoch) } catch (error) {
      announced.clear()
      if (readyWhileAttaching && current(epoch)) { queued = queued ? merged(queued, everything) : everything; refreshAgain = true }
      throw error
    } finally { attachingView = false }
    const waiting = [...announced]
    announced.clear()
    for (const [event, raw] of waiting) if (current(epoch) && !applyEmbedded(raw, event)) void refresh()
  }
  const attachView = async (epoch: number) => {
    const active = link!
    for (const retired of retiredAttachments) await active.unwatchSession(deps.roomId, retired).catch(() => {})
    if (attachedBefore && await roomEnded(active, deps.roomId)) throw new RoomEnded()
    const interactionsAtRead = interactionRevision
    const readOrder = nextRoomStateReadOrder()
    const response = await active.send<Record<string, unknown>>({ AttachSessionView: { session_id: deps.roomId, client_id: clientId, capability_level: "FullTerminal", preferred_agent_id: deps.preferredAgentId ?? null, latest_prompt_count: attachTurns } })
    const payload = record(response.SessionViewAttached)
    const attachment = record(payload?.attachment)
    const id = text(attachment?.id)
    if (!id || (attachment?.session_id !== undefined && attachment.session_id !== deps.roomId)) throw new Error("The machine did not attach this Room. Retry opening it.")
    if (!current(epoch)) { await detachFromSession(active, id).catch(() => {}); return }
    const attachedHistory = payload?.history !== undefined ? parseSessionHistoryOutlineResponse(record(payload.history) ?? {}) : { agents: [] }
    attachmentId = id
    attachedBefore = true
    // A preview has no runtime revision, but what it shows stays until the attach reply settles it in one step: a turn the kernel returns replaces its cached copy, so the pane never empties and grows again.
    previewing = false
    take(payload?.state, interactionsAtRead, readOrder)
    historyChanges()
    merge(attachedHistory, null)
    // The attach brings the history of one six-agent group only (the kernel's initial view): any other member agent omitted from attach history is read next.
    const brought = new Set((attachedHistory.agents ?? []).map(agent => agent.agent_id))
    // Output can advance while a long message's blobs load. Subscribe first
    // so those events queue a fresh read instead of leaving the pane behind.
    // W-R1: the subscription can wait seconds for its carrier (a direct data channel being set up), while the Room's state and
    // history are already here: the Room is ready now, and a subscription that fails still fails it.
    const subscribed = active.watchSession(deps.roomId, id).then(() => { watching = true; staleReattachAttempts = 0 })
    subscribed.catch(() => {})
    await finishLatestMessages()
    if (!current(epoch)) return
    failures = 0; resetRetry(); readSucceeded(everything); set({ phase: "ready", error: null })
    // A Room larger than the attach's group, or an active/unread agent omitted from the attach's initial history, is owed until read so its pane is never taken as loaded and empty.
    const activityMap = record(record(record(payload?.state)?.SessionState)?.agent_activity)
    const missing = wanted().filter(id => {
      if (!memberAgentIds.has(id) || brought.has(id)) return false
      if (memberAgentIds.size > attachGroupSize) return true
      const entry = record(activityMap?.[id])
      return Boolean(entry && (entry.working === true || entry.unread_idle_output === true || Number(entry.active_prompt_count ?? 0) > 0 || entry.active_turn != null || entry.latest_turn_id != null))
    })
    if (missing.length > 0) void refresh(outputOf(missing))
    // A6: the read ends here, so the Room opens and acknowledges the output it shows (a read in flight holds both) while the
    // subscription goes on.
    const following: Promise<void> = subscribed.then(() => {
      if (!current(epoch)) return
      // Attaching replaces this client's old attachments in the kernel. Sending
      // another detach is redundant and can stall streaming until it times out.
      retiredAttachments.clear()
      // What reads `attachment()` (the navigator's held Room) reads it again now that the view watches it.
      if (!closed) state.update(previous => ({ ...previous }))
    }, error => readFailed(error, epoch, everything)).finally(() => { if (subscribing === following) subscribing = null })
    subscribing = following
  }
  // Sudo windows come from the kernel-wide access list; they matter only to a kernel new enough to have them.
  let sudoRead: Promise<void> | null = null
  let cancelSudoRead: (() => void) | null = null
  const refreshSudo = (): Promise<void> => {
    const active = link
    const protocol = active?.status()
    if (!accessFeed || !active || protocol?.state !== "ready" || (protocol.protocol !== null && protocol.protocol < sudoWindowsProtocol)) return Promise.resolve()
    if (sudoRead) return sudoRead
    const epoch = generation
    const read = active.send<Record<string, unknown>>({ ListKernelAccessGrants: {} }).then(
      response => {
        if (!current(epoch)) return
        const sudoWindows = readSudoWindows(response, deps.roomId)
        accessSnapshot = response
        set({ sudoWindows, agents: roomSudoBanners(state.get().agents, response, deps.roomId) })
        // The deadline is the kernel's: while a window is open it is read again, so an extension made elsewhere shows here.
        cancelSudoRead?.(); cancelSudoRead = sudoWindows.length > 0 ? schedule(() => { cancelSudoRead = null; void refreshSudo() }, sudoReadMs) : null
      },
    ).catch(() => { if (current(epoch)) set({ sudoWindows: [] }) }).finally(() => { if (sudoRead === read) sudoRead = null })
    sudoRead = read
    return read
  }
  const readFailed = (error: unknown, epoch: number, what: Reread) => {
    if (!current(epoch)) return
    // Drop outline delta baselines on a failed history read so the retry asks for a fresh full outline.
    if (what.history) {
      if (what.agents) for (const id of what.agents) latestOutlineBases.delete(id)
      else latestOutlineBases.clear()
    }
    if (endedRefusal(error)) {
      resetRetry()
      set({ phase: "archived", error: null })
    } else if (isAttachmentGoneError(error)) {
      // The kernel retired or reaped this attachment (e.g. during a >30s relay disconnect):
      // drop the dead id so the next read re-attaches instead of retrying watchSession on it forever.
      invalidate()
      failedReads++; lastFailure = reason(error)
      failing = failing ? merged(failing, everything) : everything
      const linkStatus = link?.status()
      const status = linkStatus?.state
      set({ phase: "offline", error: reason(error) })
      if (status === "unreachable" || (status === "access-expired" && linkStatus?.issuer !== "local")) retryLink()
      else if (status === "ready") {
        if (staleReattachAttempts === 0) {
          staleReattachAttempts += 1
          cancelPausedRead?.()
          cancelPausedRead = schedule(() => {
            cancelPausedRead = null
            void refresh(everything)
          }, 0)
        } else {
          staleReattachAttempts += 1
          readAllowedAt = now() + readPausesMs[Math.min(readPauses++, readPausesMs.length - 1)]!
          cancelPausedRead ??= schedule(retryPaused, readAllowedAt - now())
        }
      }
    } else {
      failedReads++; lastFailure = reason(error)
      failing = failing ? merged(failing, what) : what
      const linkStatus = link?.status()
      const status = linkStatus?.state
      const away = isKernelAwayMessage(reason(error))
      const errorText = linkStatus?.state === "needs-update" || linkStatus?.state === "access-expired"
        ? linkStatusError(linkStatus)
        : reason(error)
      set({ phase: status === "ready" && !away ? "failed" : "offline", error: errorText })
      if (away || status === "unreachable" || (status === "access-expired" && linkStatus?.issuer !== "local")) retryLink()
      else if (status === "ready") {
        readAllowedAt = now() + readPausesMs[Math.min(readPauses++, readPausesMs.length - 1)]!
        cancelPausedRead ??= schedule(retryPaused, readAllowedAt - now())
      }
    }
  }
  // Queue text and workflow metadata must not wait for a slower transcript read.
  // Keep one state read in flight, followed by one newer read if an event crossed it.
  const refreshState = (): Promise<void> => {
    if (stateRead) { stateAgain = true; return stateRead }
    const epoch = generation
    set({ refreshing: true })
    stateRead = (async () => {
      try {
        do {
          stateAgain = false
          const known = wanted()
          const interactionsAtRead = interactionRevision
          const readOrder = nextRoomStateReadOrder()
          const response = await link!.send({ GetSessionState: { session_id: deps.roomId } })
          if (!current(epoch)) return
          take(response, interactionsAtRead, readOrder)
          if (wanted().some(id => !known.includes(id))) void refresh(outputOnly)
          readSucceeded(stateOnly)
          if (!failing) set({ phase: "ready", error: null })
        } while (stateAgain)
      } catch (error) { readFailed(error, epoch, stateOnly) }
      finally {
        if (current(epoch)) { stateRead = null; set({ refreshing: pending !== null }) }
      }
    })()
    return stateRead
  }
  // Output re-reads the history, which costs the kernel more the longer a prompt runs: the follow-up read starts no sooner than the read before it took.
  const followUp = (next: Reread, pauseMs: number) => {
    if (next.state || pauseMs <= 0) { void refresh(next); return }
    let finish = () => {}
    const done = new Promise<void>(resolve => { finish = resolve })
    const cancel = schedule(() => hold.start(), pauseMs)
    const hold = {
      next, done,
      start: () => { cancel(); if (held === hold) held = null; void refresh(hold.next).finally(finish) },
      drop: () => { cancel(); finish() },
    }
    held = hold
  }
  /** `whileHidden`: read now although no window shows the Room (opening it), with what was kept for when it shows. */
  const refresh = (what: Reread = everything, whileHidden = false): Promise<void> => {
    if (closed) return Promise.resolve()
    if (what.state || !what.agents || !attachmentId || wanted().some(id => what.agents!.has(id))) oweOutput(what)
    if (whileHidden && unseen) { what = merged(what, unseen); unseen = null }
    // Attaching reads the Room's history with its state: a Room that is not shown and lost its attachment attaches when it shows.
    if (!shown && !whileHidden && !attachmentId) {
      unseen = unseen ? merged(unseen, what) : what
      return Promise.resolve()
    }
    if (!shown && !whileHidden && what.history && attachmentId) {
      const history = { ...what, state: false }
      unseen = unseen ? merged(unseen, history) : history
      if (!what.state) return Promise.resolve()
      what = { ...what, history: false }
    }
    // Output of agents this view neither shows nor follows (a streaming sub-agent with no pane) changed nothing it holds. Checked
    // before a read starts: a read that ends before its first await would leave `pending` set for good.
    if (!what.state && what.agents && attachmentId && !wanted().some(id => what.agents!.has(id))) return Promise.resolve()
    if (!what.history && attachmentId && watching) return refreshState()
    if (pending) { queued = queued ? merged(queued, what) : what; refreshAgain = true; return pending }
    if (held) {
      const hold = held
      hold.next = merged(hold.next, what)
      if (what.state) hold.start()
      return hold.done
    }
    const epoch = generation
    const startedAt = now()
    // This read is the recovery attempt; connection updates must not arm a retry over it.
    resetRetry()
    set({ refreshing: true })
    readFrom = requestCount
    pending = (async () => {
      try {
        if (!attachmentId) await (attaching = attach(epoch))
        else {
          const active = link!
          if (!watching && subscribing) {
            // The attach's subscription is on its way: this read follows it. A refusal is the attach's to report, and it asks again.
            await subscribing
            if (!watching) return
          } else if (!watching) { await active.watchSession(deps.roomId, attachmentId!); watching = true; staleReattachAttempts = 0 }
          // The agents are known from the last read, so the history is asked for with the state instead of after it.
          const known = wanted()
          if (!what.state && known.length > 0) {
            // New output changes the transcript, not the Room: the agents are as they were last read.
            const produced = what.agents ? known.filter(id => what.agents!.has(id)) : known
            const asked = produced.length > 0 ? produced : known
            // Two turns stay joined to the held transcript when the next prompt starts.
            const afterSequence = Object.fromEntries(asked.flatMap(agentId => {
              const cursor = latestOutlineBases.get(agentId)?.delta_cursor
              return cursor ? [[agentId, cursor]] : []
            }))
            const response = await active.send<Record<string, unknown>>(getSessionHistoryOutlineRequest(deps.roomId, asked, 2, null, false, afterSequence))
            if (!current(epoch)) return
            merge(parseSessionHistoryOutlineResponse(response, latestOutlineBases), asked, "latest", true)
            // Scoped to the agents asked (every agent when it asked for all): a history read that succeeds ends only a history failure for
            // those agents, never a state failure.
            readSucceeded({ state: false, history: true, agents: what.agents && produced.length > 0 ? new Set(asked) : null })
            if (!failing) set({ phase: "ready", error: null })
            return
          }
          const early = what.history && known.length > 0 ? active.send<Record<string, unknown>>(getSessionHistoryOutlineRequest(deps.roomId, known, 2, null, true, {})) : null
          const interactionsAtRead = interactionRevision
          const readOrder = nextRoomStateReadOrder()
          const [stateResult, earlyResult] = await Promise.allSettled([active.send({ GetSessionState: { session_id: deps.roomId } }), early])
          if (stateResult.status === "rejected") throw stateResult.reason
          const response = stateResult.value
          if (!current(epoch)) return
          take(response, interactionsAtRead, readOrder)
          const ids = wanted()
          if (what.history) historyChanges()
          // A state that only changed the Room's own parts leaves the history as it was, unless it brought an agent the history does not know.
          if (what.history || ids.some(id => !known.includes(id))) {
            let history: Record<string, unknown>
            let pageBlobs = false
            const reuseEarly = early !== null && ids.length === known.length && ids.every(id => known.includes(id))
            if (reuseEarly && earlyResult.status === "fulfilled" && earlyResult.value !== null) {
              history = earlyResult.value
            } else {
              try {
                if (reuseEarly && earlyResult.status === "rejected") throw earlyResult.reason
                history = await active.send<Record<string, unknown>>(getSessionHistoryOutlineRequest(deps.roomId, ids, 2, null, true, {}))
              } catch (error) {
                if (!current(epoch) || endedRefusal(error) || isKernelAwayMessage(reason(error))) throw error
                history = await active.send<Record<string, unknown>>(getSessionHistoryOutlineRequest(deps.roomId, ids, 2, null, false, {}))
                pageBlobs = true
              }
            }
            if (!current(epoch)) return
            merge(parseSessionHistoryOutlineResponse(history), ids, "latest", pageBlobs)
          }
          readSucceeded({ state: true, history: what.history, agents: null })
          if (!failing) set({ phase: "ready", error: null })
        }
      } catch (error) {
        readFailed(error, epoch, attachmentId ? what : everything)
      } finally {
        if (current(epoch)) {
          pending = null
          pendingForRecovery = false
          set({ refreshing: stateRead !== null })
          if (refreshAgain && queued) { const next = queued; refreshAgain = false; queued = null; followUp(next, Math.min(now() - startedAt, longestPauseMs)) }
          retryDeferredPresentations()
        }
      }
    })()
    return pending
  }
  // What a Room event asks for waits out the pause after a failed read: a busy Room's events never re-ask in a tight loop (cell (b)).
  const eventRefresh = (what: Reread = everything): void => {
    if (now() >= readAllowedAt) { void refresh(what); return }
    oweOutput(what)
    pausedRead = pausedRead ? merged(pausedRead, what) : what
    cancelPausedRead ??= schedule(retryPaused, readAllowedAt - now())
  }
  // A snapshot or an activity change whose revision is not older than the state held is applied as it is, without asking the kernel.
  // Queue edits read state; history is read only when a turn changed since the last read.
  const applyEmbedded = (raw: Record<string, unknown>, event: string): boolean => {
    if (!attachmentId || state.get().phase !== "ready") return false
    const label = raw.agent_activity_revision
    const activity = record(raw.agent_activity)
    const held = record(rawState?.SessionState)
    const session = event === "session_snapshot" ? record(raw.session) : held?.session
    if (typeof label !== "number" || !activity || !record(session)) return false
    try {
      const queueRead = event === "agent_activity_changed" && queuedPromptsMayDiffer(activity)
      const body = { ...held, session: event === "agent_activity_changed" ? withObservedQueues(record(session)!, activity) : session, agent_activity: activity, agent_activity_revision: label, ...(event === "session_snapshot" ? { room_workflows: raw.room_workflows } : {}) }
      if (!take({ SessionState: body })) return true
      const changedHistory = historyChanges()
      // An activity delta carries no prompt states, though the kernel sends it when only those changed: the queue is read again.
      if (queueRead) eventRefresh(stateOnly)
      if (changedHistory.length) {
        refreshFollowed(changedHistory)
        eventRefresh(outputOnly)
      }
      return true
    } catch { return false }
  }
  // A task is applied by its own revision (see `withObservedTasks`), and a task the state does not hold yet is added.
  const applyTask = (raw: Record<string, unknown>): boolean => {
    const held = record(rawState?.SessionState)
    const session = record(held?.session)
    const task = record(raw.work)
    const taskId = text(task?.work_id)
    if (!attachmentId || state.get().phase !== "ready" || !held || !session || !task || !taskId || typeof task.revision !== "number") return false
    const tasks = records(session.agent_work)
    const known = tasks.find(existing => existing.work_id === taskId)
    const agent_work = known ? tasks.map(existing => existing === known ? task : existing) : [...tasks, task]
    try { take({ SessionState: { ...held, session: { ...session, agent_work } } }); return true } catch { return false }
  }
  // Commands waiting for room are kernel state: the change is applied as it is.
  const applyProcesses = (raw: Record<string, unknown>): boolean => {
    const held = record(rawState?.SessionState)
    if (!held || !Array.isArray(raw.processes) || state.get().phase !== "ready") return false
    try { take({ SessionState: { ...held, processes: raw.processes } }); return true } catch { return false }
  }
  const applyInteractions = (raw: Record<string, unknown>): boolean => {
    const held = record(rawState?.SessionState), session = record(held?.session)
    if (!session || !Array.isArray(raw.active_interactions) || state.get().phase !== "ready") return false
    interactionRevision++
    take({ SessionState: { ...held, session: { ...session, active_interactions: raw.active_interactions } } })
    return true
  }
  const onEvent = (event: KernelEventRecord, source?: KernelEventSource) => {
    if (event.event === "passkey_prompts_changed") { accessFeed = true; void refreshSudo(); return }
    const raw = event as unknown as Record<string, unknown>
    const sessionId = raw.session_id ?? record(raw.session)?.id ?? record(raw.inventory)?.session_id
    if (sessionId !== undefined && sessionId !== deps.roomId) return
    if (source && source.attachmentId !== attachmentId && retiredAttachments.has(source.attachmentId)) {
      // A definitive rejection can finish recovery after an earlier disconnect retired the attachment.
      const status = link?.status().state
      if (!attachmentId && event.event === "transport_closed" && raw.recoverable === false && (status === "ready" || status === "reconnecting")) {
        cancelRetry?.(); cancelRetry = null
        void refresh()
      }
      return
    }
    if (event.event === "runtime_interactions_changed") { if (!applyInteractions(raw)) eventRefresh(stateOnly); return }
    if (event.event === "session_processes_changed") { applyProcesses(raw); return }
    if (event.event === "skills_changed") { const change = record(raw.change); if (change?.kind === "changed" || change?.kind === "loaded") deps.skillsChanged?.(change as unknown as SkillCatalogEvent); return }
    if (event.event === "session_jobs_changed") {
      const jobAgents = agentsWithFinishedJobs(state.get().transcripts, records(raw.jobs))
      if (jobAgents.length > 0) eventRefresh(outputOf(jobAgents))
      return
    }
    if (event.event === "transport_closed" || event.event === "session_unavailable") {
      pendingForRecovery = false
      // A carrier loss does not revoke the attachment the kernel hands over.
      // Its transport renews the subscription; only a rejection replaces it.
      const recoverable = event.event === "transport_closed" && raw.recoverable === true
      if (recoverable) interruptReads(); else invalidate()
      set({ phase: "offline", error: text(raw.message) || "The Room event connection was interrupted. Reconnecting…" })
      if (!recoverable) {
        // The kernel has rejected the old attachment: queue its replacement even while the control link finishes reconnecting.
        const status = link?.status().state
        if (raw.recoverable === false && (status === "ready" || status === "reconnecting")) {
          cancelRetry?.(); cancelRetry = null
          void refresh()
        }
        else retryLink()
      }
      return
    }
    if (announcesMissedEvents(event)) {
      // A session reconnect emits `transport_resumed` followed immediately by `transport_reconnect_completed` (and may fan out
      // the shared terminal stream's resume right behind it); coalesce back-to-back recovery signals while that read is already in flight.
      if ((event.event === "transport_reconnect_completed" || event.event === "transport_resumed") && pending !== null && pendingForRecovery) return
      cancelRetry?.(); cancelRetry = null
      // Loss already invalidated the attachment. Resume notifications refresh
      // its baseline without discarding a replacement read still in flight.
      pendingForRecovery = true
      refreshFollowed()
      void refresh()
      return
    }
    pendingForRecovery = false
    // New output is read as history alone; the rest may have changed the Room itself.
    if (["terminal_output", "assistant_message_completed"].includes(event.event)) {
      const ids = outputAgents(raw)
      refreshFollowed(ids.length ? ids : followed)
      if (!ids.length || ids.some(id => memberAgentIds.has(id) || !followed.has(id) && !listedAgents.has(id))) eventRefresh(outputOf(ids))
      return
    }
    // The kernel's AgentTurnFeed pushes agent_turn_changed after history settles (including when history settles
    // slightly after agent_activity_changed, or when a tool row completes while the terminal stream lagged).
    if (event.event === "agent_turn_changed") {
      const agentId = text(raw.agent_id)
      const ids = agentId ? [agentId] : []
      if (agentId && turnMatchesHeld(state.get().transcripts[agentId], raw.turn)) return
      refreshFollowed(ids.length ? ids : followed)
      if (!ids.length || ids.some(id => memberAgentIds.has(id) || !followed.has(id) && !listedAgents.has(id))) eventRefresh(outputOf(ids))
      return
    }
    if (event.event === "runtime_notices") {
      const roomMatches = records(raw.notices).filter(notice => notice.session_id === deps.roomId)
      const agents = roomMatches
        .map(notice => text(notice.agent_id))
        .filter(agentId => agentId !== "")
      const hasRoomNotice = roomMatches.some(notice => text(notice.agent_id) === "" && text(notice.message) !== "")
      if (agents.length > 0) refreshFollowed(agents)
      if (hasRoomNotice) eventRefresh(outputOnly)
      else if (agents.length > 0) eventRefresh(outputOf(agents))
      return
    }
    // Another view's attachment joining makes the kernel announce the Room before this view's own attach answers: the newer of the two states shows.
    if (["session_snapshot", "agent_activity_changed"].includes(event.event) && attachingView && typeof raw.agent_activity_revision === "number") {
      const held = announced.get(event.event)
      if (!held || (held.agent_activity_revision as number) <= raw.agent_activity_revision) announced.set(event.event, raw)
      return
    }
    if (["session_snapshot", "agent_activity_changed"].includes(event.event) && applyEmbedded(raw, event.event)) return
    // The kernel sends this event when only the provider run changed, which nothing the Room shows is made of.
    if (event.event === "provider_run_changed") return
    // A task is part of the Room's state, not of its history.
    if (event.event === "agent_work_updated") { if (!applyTask(raw)) eventRefresh(stateOnly); return }
    if (["workflow_run_updated", "room_workflows_changed"].includes(event.event)) { eventRefresh(stateOnly); return }
    if (["session_snapshot", "agent_activity_changed", "agent_work_updated", "session_metadata_changed"].includes(event.event)) eventRefresh()
  }
  let connectedBefore = false
  const openLink = () => {
    if (closed) return
    link = deps.openKernelLink(deps.kernelId)
    readBlob = historyBlobReader(link, deps.roomId)
    const initial = link.status()
    let wasReady = initial.state === "ready"
    if (wasReady) { connectedBefore = true; set({ connectionLost: false, manualRetry: false }) }
    else if (initial.state !== "unreachable") set({ manualRetry: false })
    if (initial.state === "unreachable" || initial.state === "access-expired" || initial.state === "needs-update" || (initial.state === "reconnecting" && !initial.transportReady)) {
      set({ phase: "offline", error: linkStatusError(initial) })
    }
    const stopEvent = link.onEvent(onEvent)
    const stopStatus = link.onStatus(status => {
      if (status.state === "ready") { wasReady = true; connectedBefore = true; set({ connectionLost: false, manualRetry: false }); refreshFollowed(); if (attachingView) readyWhileAttaching = true; else void refresh() }
      else {
        // A late health probe says nothing about the validity of this attachment.
        if (status.state === "unreachable" || status.state === "access-expired") invalidate()
        else if (status.state !== "reconnecting" || !status.transportReady) interruptReads()
        const connectionLost = connectedBefore && !(status.state === "reconnecting" && status.transportReady)
        const manualRetry = connectionLost && status.state === "unreachable" && deps.retry?.delay() === null
        set({
          phase: "offline",
          connectionLost,
          manualRetry,
          error: linkStatusError(status),
        })
        // An old lease may report its retirement after the central connection recovered.
        if (status.state === "unreachable" && wasReady && deps.retry?.connected()) {
          wasReady = false
          void replaceLink()
        } else if (status.state === "unreachable" || (status.state === "access-expired" && status.issuer !== "local")) retryLink()
      }
    })
    stopLink = () => { stopEvent(); stopStatus() }
    refreshFollowed()
    void refresh()
  }
  let retryMinimum = deps.retry?.delay()
  let kernelConnected = deps.retry?.connected()
  const stopRetryPolicy = deps.retry?.subscribe(() => {
    const minimum = deps.retry!.delay(), connected = deps.retry!.connected()
    const back = connected && !kernelConnected || minimum === 0 && retryMinimum !== 0
    retryMinimum = minimum; kernelConnected = connected
    if (minimum === null) { cancelRetry?.(); cancelRetry = null; set({ manualRetry: state.get().connectionLost === true && link?.status().state === "unreachable" }) }
    // The kernel answers again: a retry still pausing from the outage runs now.
    else {
      if (state.get().manualRetry) set({ manualRetry: false })
      if ((back && retryWanted) || (connected && (!link || terminalLinkState(link.status().state)))) {
        cancelRetry?.(); cancelRetry = null
        if (link?.status().state === "ready") void refresh()
        else void replaceLink()
      }
      else if (retryWanted) retryLink()
    }
  })
  openLink()
  // Pictures and pages in history render as soon as the Room opens; they are read once its connection is ready.
  /** Whether the Room is (back) on a ready link within `ms`. */
  const readyWithin = (ms: number) => new Promise<boolean>(resolve => {
    let timer: ReturnType<typeof setTimeout> | undefined
    const settle = (ready: boolean) => { stop(); clearTimeout(timer); resolve(ready) }
    const check = () => {
      if (state.get().phase === "ready" && link) settle(true)
      else if (closed || state.get().phase === "failed") settle(false)
    }
    const stop = state.subscribe(check)
    timer = setTimeout(() => settle(false), ms)
    check()
  })
  const linkReady = () => new Promise<void>((resolve, reject) => {
    const check = () => {
      if (state.get().phase === "ready" && link) { stop(); resolve() }
      else if (closed || state.get().phase === "failed") { stop(); reject(new Error("Reconnect this Room before loading workspace images.")) }
    }
    const stop = state.subscribe(check)
    check()
  })
  const pageOlder: RoomSession["pageOlder"] = async (agentId, trigger) => {
    const before = state.get().transcripts[agentId]
    if (!link || !before?.cursor || state.get().phase !== "ready") return
    if (before.paging) {
      // Coalesce continued upward input into one next read. Start it as soon
      // as this cursor advances, before the pane lays out the new turns.
      if (trigger === "boundary" || trigger === "refill") queuedOlder.add(agentId)
      return
    }
    const epoch = generation
    updateTranscript(agentId, { paging: true, error: null })
    try {
      // A kernel page holds at most 20 prompts. Group a short run of outlines into one
      // prepend so a fast reader does not have to wait for layout after every request.
      const pages: SessionHistoryOutlineAgent[] = []
      let cursor = before.cursor
      const ahead = trigger === "ahead" || trigger === "refill"
      const count = ahead ? 4 : 1
      for (let i = 0; i < count; i++) {
        const response = await link.send<Record<string, unknown>>(getSessionHistoryOutlineRequest(deps.roomId, [agentId], trigger ? 20 : 4, cursor, !ahead && memberAgentIds.has(agentId)))
        if (!current(epoch) || state.get().transcripts[agentId]?.cursor?.before_sequence !== before.cursor.before_sequence) return
        const part = parseSessionHistoryOutlineResponse(response).agents?.find(agent => agent.agent_id === agentId)
        if (!part || (part.next_cursor && part.next_cursor.before_sequence >= cursor.before_sequence)) throw new Error("The earlier history did not advance. Retry loading it.")
        pages.unshift(part)
        if (!part.next_cursor) break
        cursor = part.next_cursor
      }
      const page = pages[0]!
      merge({ agents: [pages.length === 1 ? page : {
        ...page, turns: pages.flatMap(part => part.turns ?? []), notices: pages.flatMap(part => part.notices ?? []),
        prefetched_blobs: pages.flatMap(part => part.prefetched_blobs ?? []),
      }] }, [agentId], "older")
    } catch (error) {
      if (current(epoch)) {
        queuedOlder.delete(agentId)
        updateTranscript(agentId, { error: `Could not load earlier turns: ${reason(error)}` })
      }
    } finally {
      if (current(epoch)) {
        const again = queuedOlder.delete(agentId)
        updateTranscript(agentId, { paging: false })
        if (again) void pageOlder(agentId, "ahead")
      }
    }
  }
  /** Presentations held by output their agent's view may lack, tried again when a read ends (the pane may not present them again). */
  const deferredPresentations = new Map<string, string>()
  const retryDeferredPresentations = () => {
    for (const [agentId, revision] of [...deferredPresentations]) {
      if (owes(agentId)) continue
      deferredPresentations.delete(agentId)
      void presentOutput(agentId, revision).catch(() => {})
    }
  }
  const presentOutput = async (agentId: string, revision: string): Promise<AcknowledgeResult> => {
    const agent = state.get().agents.find(a => a.id === agentId)
    const key = `${agentId}:${revision}`
    if (acknowledged.has(key)) return { acknowledged: true }
    if (state.get().phase !== "ready" || !agent || !revision || state.get().transcripts[agentId]?.revision !== revision) return { acknowledged: false, reason: "This output has not been presented yet." }
    if (state.get().presentedOutput?.[agentId] !== revision) set({ presentedOutput: { ...state.get().presentedOutput, [agentId]: revision } })
    // Output the view may lack holds the acknowledgement (it would clear the kernel's mark for it); another agent's output streaming in
    // the Room does not (A6). A presentation held this way is tried again when a read ends.
    if (owes(agentId)) { deferredPresentations.set(agentId, revision); return { acknowledged: false, reason: "This output has not been presented yet." } }
    if (!agent.unread) return { acknowledged: true }
    const existing = acknowledging.get(key)
    if (existing) return existing
    const forget = () => {
      if (state.get().presentedOutput?.[agentId] !== revision) return
      const { [agentId]: _forgotten, ...rest } = state.get().presentedOutput!
      set({ presentedOutput: rest })
    }
    const request = deps.acknowledge(agentId).then(result => {
      if (result.acknowledged) acknowledged.add(key)
      else forget()
      return result
    }, error => { forget(); throw error }).finally(() => acknowledging.delete(key))
    acknowledging.set(key, request)
    return request
  }
  /** A read the person (or the shell for them) asks for. */
  const refreshAsked = async (whileHidden = false) => {
    if (closed) return
    // The person asked: the pause after a failed read does not hold this read back.
    readAllowedAt = 0; cancelPausedRead?.(); cancelPausedRead = null; pausedRead = null
    void refreshSudo()
    if (!link || terminalLinkState(link.status().state) || (link.status().state !== "ready" && deps.retry?.delay() === null)) {
      set({ manualRetry: false })
      deps.reconnect?.()
      await replaceLink()
    }
    refreshFollowed()
    await refresh(everything, whileHidden)
  }
  return {
    state, stops, kernelId: deps.kernelId, roomId: deps.roomId,
    refresh: () => refreshAsked(),
    async opened(agentId) {
      // Fresh for the agent the Room opens on: a Room just attached is open as soon as the attach brought that agent's history, while its
      // event subscription and the other agents' reads go on; any other Room asks for a read of that agent and opens once a read that
      // started after the request has covered it. Output that keeps coming during each read (the agent streams) does not hold the open,
      // and an agent that leaves the Room is not waited for.
      const named = agentId ?? deps.preferredAgentId ?? null
      // Known once the Room is attached; an agent the Room does not read (not one of its agents, or gone) is not waited for.
      let target: string | null = null
      for (;;) {
        if (closed) return
        if (!attachmentId) {
          if (pending) { await pending; continue }
          await refreshAsked(true)
          if (!attachmentId || state.get().phase !== "ready") return
          continue
        }
        if (state.get().phase !== "ready") {
          await refreshAsked(true)
          if (state.get().phase !== "ready") return
          continue
        }
        target = named && wanted().includes(named) ? named : null
        if (named && !target) return
        break
      }
      const asked = target ? outputOf([target]) : outputOnly
      // What this open waits for: the selected agent's mark (every mark when it names none) as it stands now, or its own request.
      let due: [string, number][]
      if (watching) { oweOutput(asked); due = [[target ?? "*", requestCount]] }
      else due = target ? [[target, owes(target) ? Math.max(owedOutput.get(target) ?? 0, owedOutput.get("*") ?? 0) : 0]] : [...owedOutput]
      const settled = () => due.every(([id, mark]) => covered(id) >= mark)
      const left = () => target !== null && !wanted().includes(target)
      while (!closed && !settled() && !left() && state.get().phase === "ready") {
        // The read, or the selected agent leaving the Room, whichever comes first.
        let stop = () => {}
        const gone = new Promise<void>(resolve => { stop = state.subscribe(() => { if (left()) resolve() }) })
        try { await Promise.race([refresh(asked, true), gone]) } finally { stop() }
      }
    },
    async refreshHistory() {
      if (closed) return
      refreshFollowed()
      await refresh(outputOnly)
    },
    showing(visible) {
      shown = visible
      if (!visible) queuedOlder.clear()
      if (!visible || !unseen) return
      const next = unseen
      unseen = null
      void refresh(next).catch(() => {})
    },
    followAgents(agentIds, listed = agentIds) {
      const lease = {}
      let released = false
      const same = (a: ReadonlySet<string>, b: ReadonlySet<string>) => a.size === b.size && [...b].every(id => a.has(id))
      const reconcile = () => {
        if (closed) return
        const next = new Set([...follows.values()].flatMap(held => held.read))
        const nextListed = new Set([...follows.values()].flatMap(held => held.listed))
        if (same(followed, next) && same(listedAgents, nextListed)) return
        const added = [...next].filter(id => !followed.has(id))
        for (const [id, read] of followedReads) {
          if (next.has(id)) continue
          read.cancel?.()
          followedReads.delete(id)
        }
        followed = next; listedAgents = nextListed
        if (next.size || nextListed.size) rememberedAgents.clear()
        ensureTranscripts()
        refreshFollowed(added)
      }
      const update = (ids: readonly string[], now: readonly string[] = ids) => {
        if (released || closed) return
        follows.set(lease, { read: [...ids], listed: [...now] })
        reconcile()
      }
      update(agentIds, listed)
      return { update, release: () => {
        if (released) return
        released = true
        follows.delete(lease)
        reconcile()
      } }
    },
    knownSessionStateReadOrder: () => acceptedStateReadOrder,
    knownSessionState: () => closed ? null : rawState,
    attachment: () => !closed && watching ? attachmentId : null,
    async sessionState(fresh = false) {
      if (closed) return null
      if (pending) await pending
      // A Room that failed has no current state to hand out until a read succeeds.
      if (fresh || state.get().phase === "failed") {
        const failed = failedReads
        await refresh(stateOnly)
        // The read may have queued behind one in flight; a follow-up read that succeeds must not hide its failure.
        while (pending) await pending
        if (failedReads !== failed) throw new Error(lastFailure)
      }
      return rawState
    },
    async answerInteraction(interactionId, choiceId, customReply, files, username) {
      const waiting = () => state.get().interactions.some(item => item.id === interactionId)
      if (!waiting()) return { answered: false, reason: "This prompt is no longer waiting for an answer." }
      // An answer given while the Room reconnects (a kernel restart, a replaced link) is sent once the Room is back.
      const ready = (link !== null && state.get().phase === "ready") || await readyWithin(answerReconnectWaitMs)
      const active = link
      if (!ready || !active) return { answered: false, reason: "The machine is not connected. The prompt is still waiting; answer it once the Room is back." }
      if (!waiting()) return { answered: false, closed: true, reason: "This prompt is no longer waiting for an answer." }
      try {
        const response = record(await active.send<Record<string, unknown>>(respondToInteractionRequest(deps.roomId, interactionId, choiceId, customReply ?? null, null, files ?? null, username ?? null), { expectedFailure: (_message, code) => code === INTERACTION_CLOSED }))
        if (!response || !("InteractionResponded" in response)) throw new Error("The machine did not confirm the answer.")
      } catch (error) {
        if ((error as { readonly code?: unknown }).code === INTERACTION_CLOSED) {
          await refresh()
          return { answered: false, closed: true, reason: "This prompt is no longer waiting for an answer." }
        }
        return { answered: false, reason: reason(error) }
      }
      await refresh()
      return { answered: true }
    },
    async controlSudo(entryId, action) {
      const window = state.get().sudoWindows.find(item => item.entryId === entryId)
      if (!window) return { done: false, reason: "That sudo window has ended. Nothing changed." }
      if (!link || !attachmentId || state.get().phase !== "ready") return { done: false, reason: "The machine is not connected. The sudo window keeps its deadline." }
      try {
        const response = record(await link.send<Record<string, unknown>>(action === "extend"
          ? { ExtendKernelSudo: { session_id: deps.roomId, attachment_id: attachmentId, entry_id: entryId, revision: window.revision } }
          : { RevokeKernelAccessGrant: { grant_id: entryId } }))
        if (!response || !((action === "extend" ? "KernelSudoExtended" : "KernelAccessRevoked") in response)) throw new Error("The machine did not confirm the change.")
      } catch (error) {
        await refreshSudo()
        return { done: false, reason: reason(error) }
      }
      await refreshSudo()
      return { done: true }
    },
    async cancelWait(taskId, startedAtMs) {
      if (!link || !attachmentId || state.get().phase !== "ready") return { done: false, reason: "The machine is not connected. The wait goes on." }
      const key = `${taskId}@${startedAtMs}`
      stop("waits", key, true)
      try {
        const response = record(await link.send<Record<string, unknown>>(
          { CancelAgentWait: { session_id: deps.roomId, attachment_id: attachmentId, work_id: taskId, started_at_ms: startedAtMs } },
          { expectedFailure: (_message, code) => code === WAIT_ALREADY_ENDED || code === WAIT_HAS_OTHER_OPEN_WORK },
        ))
        if (!response || !("AgentWorkUpdated" in response)) throw new Error("The machine did not confirm the change.")
      } catch (error) {
        stop("waits", key, false)
        const code = typeof (error as { readonly code?: unknown }).code === "string" && (error as { readonly code: string }).code
          ? (error as { readonly code: string }).code
          : undefined
        return { done: false, reason: reason(error), ...(code ? { code } : {}) }
      }
      return { done: true }
    },
    async cancelWake(wakeId) {
      if (!link || !attachmentId || state.get().phase !== "ready") return { done: false, reason: "The machine is not connected. The wait goes on." }
      stop("wakes", wakeId, true)
      try {
        const response = record(await link.send<Record<string, unknown>>(
          { CancelAgentWake: { session_id: deps.roomId, attachment_id: attachmentId, wake_id: wakeId } },
          { expectedFailure: (_message, code) => code === WAIT_ALREADY_ENDED },
        ))
        if (!response || !("AgentWorkUpdated" in response)) throw new Error("The machine did not confirm the change.")
      } catch (error) {
        stop("wakes", wakeId, false)
        const code = typeof (error as { readonly code?: unknown }).code === "string" && (error as { readonly code: string }).code
          ? (error as { readonly code: string }).code
          : undefined
        return { done: false, reason: reason(error), ...(code ? { code } : {}) }
      }
      return { done: true }
    },
    async readImage(agentId, reference) {
      await linkReady()
      return readRoomImage(link!, state.get().agents.find(agent => agent.id === agentId), reference)
    },
    async readVisual(agentId, reference) {
      await linkReady()
      return readRoomVisual(link!, state.get().agents.find(agent => agent.id === agentId), reference)
    },
    async revokeSudo(entryId) {
      if (!link || state.get().phase !== "ready") throw new Error("Reconnect this Room before revoking access.")
      if (!state.get().agents.some(agent => agent.banners.some(banner => banner.revokeId === entryId))) throw new Error("This task window is no longer in the Room. Refresh before trying again.")
      const reply = await link.send<Record<string, unknown>>({ RevokeKernelAccessGrant: { grant_id: entryId } })
      const revoked = record(reply.KernelAccessRevoked)?.revoked
      if (typeof revoked !== "number" || !Number.isSafeInteger(revoked) || revoked < 0) throw new Error("The machine did not confirm revocation. Refresh this Room before retrying.")
      await refreshSudo()
      await refresh()
    },
    // Retry shows the failed steps running again and Dismiss takes the setup away, both at once (UI-OPTIMISTIC-01); a refusal brings
    // back what the kernel had, and the read after the answer brings the kernel's own steps.
    async retrySetup() {
      if (!link || state.get().phase !== "ready") throw new Error("Reconnect this Room before retrying its setup.")
      await changeSetup(state.get().setup.map(step => step.state === "failed" ? { ...step, state: "running" as const, message: null } : step), () => link!.send({ RetryRoomSetup: { session_id: deps.roomId } }))
    },
    async dismissSetup() {
      if (!link || state.get().phase !== "ready") throw new Error("Reconnect this Room before dismissing its setup.")
      await changeSetup([], () => link!.send({ DismissRoomSetup: { session_id: deps.roomId } }))
    },
    async respondToInteraction(interactionId, answer) {
      if (!link || state.get().phase !== "ready") throw new Error("Reconnect this Room before answering.")
      const interaction = [...state.get().agents.flatMap(agent => agent.interactions ?? []), ...state.get().decisions].find(item => item.id === interactionId) ?? state.get().operationStatuses?.find(item => item.id === interactionId)
      const replyShape = interaction && ("customChoice" in interaction ? interaction.customChoice : interaction.custom)
      const custom = replyShape?.id === answer.choiceId ? replyShape : null
      const choice = interaction?.choices.find(item => item.id === answer.choiceId)
      if (!custom && !choice) throw new Error("This question has changed or was answered. Refresh the Room before trying again.")
      const problem = custom && customReplyProblem(custom, answer.reply ?? "")
      if (problem) throw new Error(problem)
      // Access decisions always need a fresh passkey. Any other critical choice may rest on the owner's remember window, which only the kernel knows: it answers PASSKEY_REQUIRED when the window is closed.
      if (choice?.requiresPasskey && !answer.passkey && interaction && "freshPasskey" in interaction && interaction.freshPasskey) throw new Error(PASSKEY_REQUIRED_TEXT)
      // The passkey goes only with the choice that asks for it; the request is end-to-end encrypted to the kernel.
      const reply = await link.send<Record<string, unknown>>({ RespondToInteraction: { session_id: deps.roomId, interaction_id: interactionId, choice_id: answer.choiceId, custom_reply: custom ? answer.reply! : null, ...(answer.username ? { username: answer.username } : {}), ...(choice?.requiresPasskey && answer.passkey ? { passkey: answer.passkey } : {}), ...(answer.files && answer.files.length > 0 ? { files: answer.files } : {}) } }, { expectedFailure: (_message, code) => code === INTERACTION_CLOSED })
        .catch((error: unknown) => {
          if ((error as { readonly code?: unknown }).code === INTERACTION_CLOSED) return null
          const refusal = passkeyRefusal(error instanceof Error ? error.message : String(error)); throw refusal ? new Error(refusal.text) : error
        })
      if (!reply) { await refresh(); return "closed" }
      const confirmed = record(reply.InteractionResponded)
      if (confirmed?.interaction_id !== interactionId || confirmed.choice_id !== answer.choiceId) throw new Error("The machine did not confirm your answer. Refresh this Room before retrying.")
      await refresh()
      return "answered"
    },
    async grantAppFile(operationId, files) {
      if (!link || state.get().phase !== "ready") throw new Error("Reconnect this Room before choosing files.")
      const kernel = link
      await grantAppFiles(request => kernel.send(request), deps.roomId, operationId, files)
      await refresh()
    },
    async acceptAppHostAction(operationId) {
      if (!link || state.get().phase !== "ready") throw new Error("Reconnect this Room before accepting.")
      const kernel = link
      return takeAppHostAction(request => kernel.send(request), deps.roomId, operationId)
    },
    async saveAppFileExport(operationId) {
      if (!link || state.get().phase !== "ready") throw new Error("Reconnect this Room before saving.")
      const kernel = link
      return takeAppFile(request => kernel.send(request), deps.roomId, operationId)
    },
    async inspectAppConfirmationInput(interactionId) {
      if (!link || state.get().phase !== "ready") throw new Error("Reconnect this Room before inspecting.")
      const MAX_PAGES = 1024
      const PAGE_LIMIT = 65536
      const chunks: string[] = []
      let offset = 0
      let expectedTotalBytes: number | null = null
      let completed = false
      for (let page = 0; page < MAX_PAGES; page++) {
        const res = record(record(await link.send<Record<string, unknown>>({
          InspectAppConfirmationInput: { interaction_id: interactionId, offset, limit: PAGE_LIMIT },
        }))?.AppConfirmationInputChunk)
        if (!res || res.interaction_id !== interactionId || typeof res.chunk !== "string") {
          throw new Error("The machine did not return the full confirmation input. It may have expired.")
        }
        if (typeof res.total_bytes === "number") {
          if (expectedTotalBytes === null) expectedTotalBytes = res.total_bytes
          else if (expectedTotalBytes !== res.total_bytes) {
            throw new Error("The confirmation input changed size while reading.")
          }
        }
        chunks.push(res.chunk)
        if (res.next_offset === null || res.next_offset === undefined) {
          completed = true
          break
        }
        if (typeof res.next_offset !== "number" || res.next_offset <= offset) {
          throw new Error("The machine did not advance while reading the full confirmation input.")
        }
        offset = res.next_offset
      }
      if (!completed) {
        throw new Error("The confirmation input exceeded the inspection page limit before completing.")
      }
      const joined = chunks.join("")
      if (expectedTotalBytes !== null && new TextEncoder().encode(joined).byteLength !== expectedTotalBytes) {
        throw new Error("The full confirmation input was incomplete.")
      }
      return joined
    },
    pageOlder,
    holdPlace(agentId) {
      placesHeld.set(agentId, (placesHeld.get(agentId) ?? 0) + 1)
      let released = false
      return () => {
        if (released) return
        released = true
        const others = placesHeld.get(agentId)! - 1
        if (others > 0) placesHeld.set(agentId, others)
        else placesHeld.delete(agentId)
      }
    },
    loadBlob,
    presentOutput,
    async close() {
      cancelPausedRead?.(); cancelPausedRead = null
      if (closed) return
      follows.clear(); followed = new Set(); listedAgents = new Set(); clearFollowedReads()
      closed = true; generation++; dropHeld(); cancelSudoRead?.(); stopListing(); stopRetryPolicy?.(); stopLink(); cancelRetry?.(); cancelRetry = null
      if (attaching && !attachmentId) {
        let cancelWait = () => {}
        let settled = false
        const attach = attaching.catch(() => {}).finally(() => { settled = true })
        await Promise.race([attach, new Promise<void>(resolve => { cancelWait = schedule(resolve, closeWaitsForAttachMs) })])
        cancelWait()
        // The kernel may still grant the attachment; its cleanup goes through this lease, so the lease outlives the wait.
        if (!settled && !attachmentId) { void attach.then(() => link?.close()); return }
      }
      if (link && attachmentId) await link.unwatchSession(deps.roomId, attachmentId).catch(() => {})
      if (link && attachmentId) await detachFromSession(link, attachmentId, { timeoutMs: 3_000 }).catch(() => {})
      await link?.close()
    },
  }
}

/**
 * Loaded blobs the kernel changed since they were read. A blob is named by its sequence range, and the kernel replaces a row inside
 * that range in place (a background call's late finish), so only its outline entry shows the change. The outline brings fresh
 * content for its latest turn alone; an older turn's blob must be read again.
 */
function changedBlobs(previous: RoomTranscript | undefined, merged: RoomTranscript, agent: SessionHistoryOutlineAgent): string[] {
  if (!previous || previous.turns.length === 0 || !agent.turns?.length || Object.keys(merged.blobs).length === 0) return []
  const fresh = new Set<string>()
  for (const blob of agent.prefetched_blobs ?? []) if (blob.blob_id) fresh.add(blob.blob_id)
  const read = new Map<string, NonNullable<SessionHistoryOutlineTurn["blobs"]>[number]>()
  for (const turn of previous.turns) {
    for (const blob of turn.blobs ?? []) read.set(blob.blob_id, blob)
  }
  const result: string[] = []
  for (const turn of agent.turns) {
    for (const blob of turn.blobs ?? []) {
      const old = read.get(blob.blob_id)
      if (merged.blobs[blob.blob_id] !== undefined && !fresh.has(blob.blob_id) && old !== undefined
        && old !== blob && JSON.stringify(old) !== JSON.stringify(blob)) {
        result.push(blob.blob_id)
      }
    }
  }
  return result
}

/**
 * Blobs of held turns the latest page left out that still show a background call running. The kernel ends such a call in place
 * while newer turns fill the page, so only reading the blob shows the end; a call shown ended is not read again.
 */
function runningOutsidePage(merged: RoomTranscript, agent: SessionHistoryOutlineAgent): string[] {
  if (merged.turns.length === 0) return []
  const page = new Set<string>()
  for (const turn of agent.turns ?? []) page.add(turn.turn_id)
  const result: string[] = []
  for (const turn of merged.turns) {
    if (page.has(turn.turn_id)) continue
    for (const blob of turn.blobs ?? []) {
      if (blob.kind !== "provider_tool") continue
      const held = merged.blobs[blob.blob_id]
      if (runsInBackground(held ? (held.entries ?? []).map(row => text(record(record(row)?.entry)?.text)) : [blob.preview ?? ""])) {
        result.push(blob.blob_id)
      }
    }
  }
  return result
}

/** True when a call's newest stored row (the kernel's tool JSON) is a background call or job without its end. */
function runsInBackground(rows: readonly string[]): boolean {
  const calls = new Map<unknown, Record<string, unknown>>()
  for (const row of rows) {
    let call: Record<string, unknown> | null = null
    try { call = record(JSON.parse(row)) } catch { continue }
    if (call) calls.set(call.id, call)
  }
  return [...calls.values()].some(call =>
    (call.background === true || (call.tool === "chariox.jobs.run" && typeof call.id === "string" && call.id.startsWith("job:")))
    && (call.finished_at_ms ?? null) === null,
  )
}

/** True when `rawTurn` from `agent_turn_changed` already matches the turn held in `transcript`. */
function turnMatchesHeld(transcript: RoomTranscript | undefined, rawTurn: unknown): boolean {
  const incoming = record(rawTurn)
  const turnId = text(incoming?.turn_id)
  if (!transcript || !incoming || !turnId) return false
  const held = transcript.turns.find(candidate => candidate.turn_id === turnId)
  if (!held) return false
  const keyOf = (t: Record<string, unknown>) => JSON.stringify([
    t.turn_id,
    t.lifecycle ?? null,
    t.completed_at_ms ?? null,
    t.summary ?? null,
    t.entries ?? [],
    t.blobs ?? [],
  ])
  return keyOf(held as unknown as Record<string, unknown>) === keyOf(incoming)
}

/** Agents whose held transcript still shows a running `chariox.jobs.run` row that `session_jobs_changed` now reports finished. */
function agentsWithFinishedJobs(transcripts: Readonly<Record<string, RoomTranscript>>, jobs: readonly Record<string, unknown>[]): string[] {
  const finishedJobIds = new Set(jobs.filter(job => job.state === "finished" && text(job.job_id)).map(job => `job:${text(job.job_id)}`))
  if (finishedJobIds.size === 0) return []
  const affected: string[] = []
  for (const [agentId, transcript] of Object.entries(transcripts)) {
    const hasRunningFinishedJob = transcript.turns.some(turn => (turn.blobs ?? []).some(blob => {
      if (blob.kind !== "provider_tool") return false
      const held = transcript.blobs[blob.blob_id]
      const rows = held ? (held.entries ?? []).map(row => text(record(record(row)?.entry)?.text)) : [blob.preview ?? ""]
      const calls = new Map<string, Record<string, unknown>>()
      for (const row of rows) {
        let call: Record<string, unknown> | null = null
        try { call = record(JSON.parse(row)) } catch { continue }
        const id = text(call?.id)
        if (call && id) calls.set(id, call)
      }
      return [...calls.values()].some(call =>
        call.tool === "chariox.jobs.run"
        && finishedJobIds.has(text(call.id))
        && (call.finished_at_ms ?? null) === null,
      )
    }))
    if (hasRunningFinishedJob) affected.push(agentId)
  }
  return affected
}

/** `held`: a reader has left the end, so the turns loaded stay also when the newest page does not reach them. */
function mergeTranscript(previous: RoomTranscript | undefined, agent: SessionHistoryOutlineAgent, part: HistoryPart, held: boolean): RoomTranscript {
  // An outline agent entry whose turns field is absent carries no turn replacement: keep previous turns rather than wiping them.
  if (agent.turns === undefined && previous !== undefined) return previous
  // A disjoint latest page may have skipped arbitrarily many turns while this
  // client was away. Reset its baseline/cursor so those turns remain reachable,
  // unless a reader holds the turns loaded: then the missing ones are read next.
  const older = part === "older"
  let contiguous = part !== "latest"
  if (!contiguous && previous !== undefined && previous.turns.length > 0 && agent.turns?.length) {
    const previousTurnIds = new Set<string>()
    for (const before of previous.turns) previousTurnIds.add(before.turn_id)
    for (const turn of agent.turns) {
      if (previousTurnIds.has(turn.turn_id)) { contiguous = true; break }
    }
  }
  const beforeGap = !contiguous && held && previous !== undefined && previous.turns.length > 0 && agent.turns?.length ? heldBeforeGap(previous, agent) : null
  const retained = contiguous ? previous : beforeGap ?? undefined
  const turns = new Map((retained?.turns ?? []).map(turn => [turn.turn_id, turn]))
  for (const turn of agent.turns ?? []) turns.set(turn.turn_id, turn)
  const sorted = [...turns.values()].sort((a, b) => a.started_at_ms - b.started_at_ms || a.turn_id.localeCompare(b.turn_id))
  const blobs = { ...retained?.blobs }
  for (const blob of agent.prefetched_blobs ?? []) if (blob.blob_id) blobs[blob.blob_id] = blob
  // A new completion of an existing turn changes the witness as well.
  const latest = sorted.at(-1)
  const output = latest ? [latest.summary, ...(latest.entries ?? [])].some(row => { const entry = record(record(row)?.entry); return entry?.kind !== "user_prompt" && Boolean(text(entry?.text)) }) || Boolean(latest.blobs?.length) : false
  const revision = latest && output && latest.lifecycle !== "open" ? JSON.stringify([latest.turn_id, latest.lifecycle, latest.summary, latest.entries, latest.blobs]) : ""
  const rebased = previous?.partial === true && part === "latest"
  const notices = mergeHistoryNotices(
    part !== "latest" || agent.next_cursor != null ? retained?.notices : undefined,
    agent.notices,
  )
  const gap = beforeGap?.gap ?? (retained?.gap && !closesGap(retained, agent) ? retained.gap : undefined)
  const merged: RoomTranscript = { turns: sorted, ...(notices.length ? { notices } : {}), ...(gap ? { gap } : {}), cursor: older || rebased || !retained || retained.turns.length === 0 ? agent.next_cursor ?? null : retained.cursor, revision, blobs, loadingBlobs: previous?.loadingBlobs ?? [], blobErrors: previous?.blobErrors ?? {}, error: null, paging: previous?.paging ?? false }
  if (part !== "gap" || !gap) return merged
  // The history begins without reaching the turns held: it was replaced, and only what was just read is still true.
  if (!agent.next_cursor) return { ...withoutGap(merged), cursor: null }
  return { ...merged, gap: { after: gap.after, cursor: agent.next_cursor } }
}

function mergeHistoryNotices(
  existing: readonly SessionHistoryPageEntry[] | undefined,
  incoming: readonly SessionHistoryPageEntry[] | undefined,
): readonly SessionHistoryPageEntry[] {
  const byIndex = new Map<number, SessionHistoryPageEntry>()
  for (const notice of existing ?? []) byIndex.set(notice.entry_index, notice)
  for (const notice of incoming ?? []) byIndex.set(notice.entry_index, notice)
  return [...byIndex.values()].sort((a, b) => a.entry_index - b.entry_index)
}
