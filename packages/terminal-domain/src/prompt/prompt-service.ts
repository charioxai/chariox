// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { getSessionHistoryOutlineRequest } from "@chariox/kernel-transport/session-history-requests"
import { withTriggerRequest } from "@chariox/kernel-client/trigger-request"
import { currentRoomStateReadOrder } from "../room/room-state-read-order.js"
import type { AgentRef, PromptTarget, RoomRef } from "../prompt-target.js"
import type { NewRoomOptions } from "../launch/new-room-form.js"
import type { Collaboration, Collaborator } from "../control-plane/control-plane.js"
import { actionPatienceMs } from "../navigator/kernel-action.js"
import { detachFromSession, isAttachmentGoneError, refusedByKernel, type KernelId, type KernelLink, type KernelLinkStatus } from "../platform/kernel-link.js"
import { roomEnded } from "../room/room-ended.js"
import { spawnAgentRequest } from "@chariox/kernel-transport/agent-spawn"
import { kernelSupportsServiceTier, updateAgentConfigRequest, updateAgentProfileRequest } from "@chariox/kernel-transport/agent-configuration"
import { cancelAgentMoveRequest, moveAgentHomeRequest, moveAgentToKernelRequest, supportsAgentMove } from "../requests/agent-move.js"
import { hideAgentRequest, hideSubAgentsRequest } from "../requests/agent-hide.js"
import { supportsStopScope } from "../requests/stop-scope.js"
import { setAgentParentRequest } from "../requests/agent-parent.js"
import { type ProfileSelection } from "./profile-choices.js"
import { promptSchedule } from "./prompt-schedule.js"
import { readRoomSetup, listRoomWorktrees, suggestRoomName, type RoomSetup, type RoomWorktrees } from "./new-room.js"
import { createStore, type Store } from "../store.js"
import type { PromptFailure } from "./prompt-failure.js"
import type { NewRoomSlice } from "../launch/new-room-form.js"
import { agentLabel, readAgentSettings, readRoomSnapshot, record, records, text } from "../room/room-state.js"
import { readLiveness, type RoomStopTarget } from "../room/wait-reason.js"
import type { RoomListing } from "../room/room-session.js"
import { hasSkillReferences } from "../skills/skills-references.js"
import type { SkillSelection } from "../requests/skills-v2-requests.js"
import type { RoomLinkRequest } from "../room/room-invite-link.js"

export interface PromptAttachment {
  readonly url: string
  readonly mime: string
  readonly filename: string | null
  readonly contents_base64?: string | null
}
export interface PromptQueueItem { readonly id: string; readonly prompt: string }
export interface WorkflowPromptNode { readonly id: string; readonly name: string; readonly agentId: string | null }
export interface PendingUserPrompt {
  readonly id: string
  readonly agent: AgentRef
  readonly text: string
  readonly attachments: readonly PromptAttachment[]
  /** Client-only byte sizes for staged attachments whose base64 contents are still being read. */
  readonly attachmentSizes?: Readonly<Record<string, number>>
  /**
   * `accepted`: the kernel started the prompt; the row stays until the Room's transcript shows the turn (`promptId` is its turn id) or `acceptedRowLifetimeMs` passes.
   * `queued`: the kernel queued it behind the running turn; the row stays until the Room's queue lists it (`promptId` is its queue id) or `acceptedRowLifetimeMs` passes.
   * `waiting`: the link to the kernel was down when the person sent it; nothing left yet, and it goes once the link is back.
   */
  readonly state: "waiting" | "sending" | "accepted" | "queued"
  /** When the person sent it. */
  readonly sentAtMs: number
  readonly promptId?: string
  /** Room state read order when the kernel accepted/queued this row; fresher state without `promptId` prunes stale queued rows immediately. */
  readonly answeredRoomReadOrder?: number
  /** Takes back a staged prompt while its files are still uploading, before SubmitPrompt leaves for the kernel. */
  readonly cancel?: () => void
}
/**
 * Whether a prompt of this client is with the kernel and not answered yet. The kernel answers once the agent's program runs, which can take most of a minute, so the
 * agent counts as working from then on and can be stopped. A text that begins with `/` is left out: most are commands (`/goal …`), which start no program.
 */
export const promptStarting = (rows: readonly PendingUserPrompt[], agent: AgentRef): boolean => startingRow(rows, agent) !== undefined
const startingRow = (rows: readonly PendingUserPrompt[], agent: AgentRef) => rows.find(row => row.state === "sending" && !row.text.trimStart().startsWith("/") && row.agent.kernelId === agent.kernelId && row.agent.sessionId === agent.sessionId && row.agent.agentId === agent.agentId)
/** How the kernel answered a prompt that was stopped before its answer. */
type StartAnswer = { readonly promptId: string; readonly queued: boolean } | "refused" | "unknown"
/** The longest an accepted prompt stays on screen without its turn appearing in the Room's history. */
export const acceptedRowLifetimeMs = 15_000
/** How long a /sudo prompt waits for its connection's passkey feed before the client's own refusal is shown. */
export const passkeyFeedWaitMs = 5_000
export const stopRequestTimeoutMs = 8_000

/** The kernel's receipt of a Stop, checked to name the agent it was for. */
function stopReceipt(reply: Record<string, unknown>, agent: AgentRef): { readonly startedNext: boolean; readonly cancelledPromptId: string } {
  const cancellation = record(record(reply.PromptCancelled)?.cancellation)
  const cancelled = record(cancellation?.prompt)
  if (cancelled?.target_agent_id !== agent.agentId || !text(cancelled.id)) throw new Error("The machine did not confirm the stop for this agent. Check the Room before pressing Stop again.")
  return { startedNext: record(cancellation?.started_next) !== null, cancelledPromptId: text(cancelled.id) }
}

/** A Stop that left for the kernel and got no answer, so the kernel may or may not have taken it; `promptId` is the prompt it targeted, to be read back later. */
export class StopUnconfirmed extends Error {
  constructor(readonly promptId: string, cause: unknown) { super(cause instanceof Error ? cause.message : String(cause), { cause }) }
}
/** What the person approved a Stop to end: the agent's running turn, and what the kernel's `stop_ends` listed when they pressed Stop or confirmed it. */
export interface StopScope {
  readonly turn: boolean
  readonly ends: readonly RoomStopTarget[]
  /** The running turn alone, whatever the agent waits on: the Stop carries the turn's id and no list, so on every kernel it cancels that turn and none of the agent's parked tasks. */
  readonly turnOnly?: true
}
/** A Stop of a running turn alone: it never ends what the agent waits on. */
export const turnOnlyStop: StopScope = { turn: true, ends: [], turnOnly: true }
/** A Stop that sent nothing: whether a turn runs, or what the agent waits on, is no longer what the person approved. `scope` is what a fresh confirmation asks about. */
export class StopScopeChanged extends Error {
  constructor(readonly scope: StopScope) { super("What this agent is doing changed since Stop was pressed. Press Stop again.") }
}
/** The kernel compares Stop lists as multisets (sorted by kind, then label): the list's order moves with the agent's progress, what the person approved is its items. */
const stopEndItems = (ends: readonly RoomStopTarget[]) => ends.map(end => JSON.stringify([end.kind, end.label])).sort()
const sameStopEnds = (a: readonly RoomStopTarget[], b: readonly RoomStopTarget[]) => {
  const left = stopEndItems(a), right = stopEndItems(b)
  return left.length === right.length && left.every((item, index) => item === right[index])
}
/** The kernel no longer lists the agent in its Room (archived, hidden or deleted): its pane is on its way out, nothing failed. */
export class AgentLeftRoom extends Error {
  constructor() { super("This agent is no longer in its Room.") }
}
/** Allow attachment cleanup briefly, then close links to cancel requests awaiting authorization. */
export const promptShutdownDrainMs = 1_000
/** One ordered fallback substitute configured on an agent. */
export interface PromptAgentSubstitute {
  readonly provider: string
  readonly model: string
  readonly variant?: string | null
  readonly account_profile?: string | null
  readonly kernel_id?: string | null
  readonly worktree_id?: string | null
}

/** Kernel action for updating an agent's ordered fallback substitutes (`UpdateAgentSubstitutes`). */
export type PromptAgentSubstituteAction =
  | { readonly Add: { readonly provider: string; readonly model: string; readonly variant?: string; readonly account_profile?: string; readonly kernel_id?: string; readonly worktree_id?: string } }
  | { readonly Remove: { readonly index: number } }
  | { readonly Move: { readonly from_index: number; readonly to_index: number } }
  | { readonly Clear: Record<string, never> }

/** The kernel's ordered substitutes as it sends them; a row without a provider or model is none. */
const readAgentSubstitutes = (value: unknown) => records(value).filter(row => text(row.provider) && text(row.model)) as unknown as readonly PromptAgentSubstitute[]

export interface PromptAgentConfiguration { readonly leader?: { readonly id: string; readonly name: string }; readonly move?: AgentMove | null; readonly workspaceId?: string; readonly workerKernelId?: string; readonly accountProfile: string; readonly worktree: string; readonly provider: string; readonly model: string; readonly effort: string; readonly serviceTier?: string; readonly mode: "build" | "plan"; readonly permission: "required" | "yolo"; readonly substitutes?: readonly PromptAgentSubstitute[] }
/** A move the kernel holds for the agent until it settles or is cancelled; `destination` is null for home. A failed move stays until it is cancelled or asked for again. */
export interface AgentMove { readonly destination: KernelId | null; readonly state: "waiting_for_turn" | "moving" | "failed"; readonly reason?: string }
/** What the kernel publishes on the agent as `agent_move` (protocol 639); null when nothing is pending. */
function readAgentMove(value: unknown): AgentMove | null {
  const move = record(value), state = move?.state
  if (state !== "waiting_for_turn" && state !== "moving" && state !== "failed") return null
  return { destination: (text(move?.target_ref) || null) as KernelId | null, state, ...(state === "failed" ? { reason: text(move?.reason) } : {}) }
}
type ConfigurationChange = RoomRef & { readonly agentId?: string }
/** A setting the person chose that the kernel has not settled yet (UI-OPTIMISTIC-01): every view of the agent's settings shows it at once. */
export type PendingSettingField = "provider" | "accountProfile" | "model" | "effort" | "serviceTier" | "mode" | "permission" | "worktree" | "workspaceId" | "move" | "hidden" | "deleted" | "queue"
/** What a worktree being created shows until the kernel names it. */
export const newWorktreeLabel = "New worktree"
/** A queued prompt the person removed, steered or edited: shown at once (UI-OPTIMISTIC-01) until the Room state shows it, or taken back on a refusal. */
export interface QueueChange { readonly agent: AgentRef; readonly promptId: string; readonly kind: "cancel" | "steer" | "edit"; readonly prompt?: string; readonly seq: number; readonly answered: boolean }
/** A delete the person asked for: the agent is gone from every view at once, and the kernel is asked only once Undo has passed. */
export interface PendingDelete { readonly agent: AgentRef; readonly sendsAtMs: number; readonly sent: boolean }
/** How long a delete can be undone before it is sent (the kernel has no undelete). */
export const deleteUndoMs = 5_000
/** The pending fields that are agent settings (the configuration holds them); hiding and deleting are not. */
const isConfigured = (field: PendingSettingField): field is Exclude<PendingSettingField, "hidden" | "deleted" | "queue" | "move"> => field !== "hidden" && field !== "deleted" && field !== "queue" && field !== "move"
/** How a pending field's value reads off a configuration; a move has no single value (`showsTaken` settles it). */
const configuredValue = (configuration: PromptAgentConfiguration, field: PendingSettingField): string | undefined =>
  isConfigured(field) ? String(configuration[field] ?? "") : undefined
/** Whether a configuration shows a pending value taken: a move once the kernel holds it (waiting, moving or failed) or it is done, a cancel once no move is held. */
const showsTaken = (configuration: PromptAgentConfiguration, field: PendingSettingField, value: string): boolean =>
  field !== "move" ? configuredValue(configuration, field) === value
    : value === cancelledMove ? !configuration.move
    : configuration.move ? (configuration.move.destination ?? "") === value : (configuration.workerKernelId ?? "") === value
/** A pending move: the destination kernel ("" for home) shows as moving; `cancelledMove` shows the held move gone. */
export const cancelledMove = "cancel"
/** `answeredAt` orders configuration reads; `answeredRoomReadOrder` orders Room reads against a Hide acknowledgement. */
export interface PendingSetting { readonly value: string; readonly seq: number; readonly answeredAt: number | null; readonly answeredRoomReadOrder?: number }
type AgentSettingField = Exclude<PendingSettingField, "queue">
/** A refused setting or queue action; a deferral names its exact queued prompt. */
export type SettingRefusal =
  | { readonly agent: AgentRef; readonly field: AgentSettingField; readonly stays: string }
  | { readonly agent: AgentRef; readonly field: "queue"; readonly stays: QueueChange["kind"] }
  | { readonly agent: AgentRef; readonly field: "queue"; readonly stays: "deferred" | "waiting"; readonly promptId: string }
/** The kernel's refusal of a command whose attachment is gone: it proves the command was not dispatched. */
const attachmentMissing = (error: unknown) => isAttachmentGoneError(error)
/** The relay proved the target daemon was not connected when the request arrived, so the kernel never received it. */
const targetNotConnected = (error: unknown) => (error as { readonly code?: unknown } | null)?.code === "target_not_connected"

export interface PromptService {
  configurationSnapshot(agent: AgentRef): PromptAgentConfiguration | null
  configuration(agent: AgentRef, fresh?: boolean): Promise<PromptAgentConfiguration>
  updateProfile(agent: AgentRef, selection: ProfileSelection): Promise<void>
  hasActiveGoal(agent: AgentRef): boolean
  /** Moves the agent to another worktree of its workspace; `create` asks the kernel for a new one first. */
  setWorktree(agent: AgentRef, worktree: { readonly kind: "existing"; readonly path: string } | { readonly kind: "create" }): Promise<void>
  /** Moves the agent to another workspace, at its main checkout; `create` makes the directory first. The kernel refuses this during a turn. */
  setWorkspace(agent: AgentRef, workspace: string, create: boolean): Promise<void>
  deleteAgent(agent: AgentRef): Promise<void>
  /** Keeps the agent out of the Room's panes (or brings it back) without touching its work. */
  hideAgent(agent: AgentRef, hidden: boolean): Promise<void>
  hideSubAgents(agent: AgentRef, hidden: boolean): Promise<void>
  /** Moves the agent, with its sub-agents, history and context, under another agent of its Room (`null`: a Room agent of its own). The kernel refuses a cycle and an agent of another Room. */
  setAgentParent(agent: AgentRef, parent: AgentRef | null): Promise<void>
  /** Adds an agent with the Room's defaults; resolves with it once the kernel has named it. */
  spawnAgent(room: RoomRef): Promise<AgentRef>
  /**
   * Moves the agent's execution to another kernel, or home when `destination` is null. The kernel answers at once when the agent's turn
   * runs ("waiting") and keeps the move; its outcome is the agent's `move`. A different move that is still held is cancelled first.
   */
  moveAgent(agent: AgentRef, destination: KernelId | null): Promise<"moved" | "waiting" | "cancelled">
  /** Cancels a move the kernel holds, or dismisses one that failed; the kernel refuses once the destination took over. */
  cancelMove(agent: AgentRef): Promise<void>
  setConfiguration(agent: AgentRef, mode: "build" | "plan" | undefined, permission: "required" | "yolo" | undefined): Promise<void>
  /** Updates the agent's ordered fallback substitutes (`Add`, `Move`, `Remove`, `Clear`) and returns the saved list. */
  updateSubstitutes(agent: AgentRef, action: PromptAgentSubstituteAction): Promise<readonly PromptAgentSubstitute[]>
  /** Replaces what the agent may change about itself without asking; the kernel keeps only the person's edits. */
  readonly configurationChanges: Store<ConfigurationChange | null>
  /** Settings chosen and not settled yet, by agent (`JSON.stringify([kernelId, sessionId, agentId])`). */
  readonly pendingSettings: Store<ReadonlyMap<string, ReadonlyMap<PendingSettingField, PendingSetting>>>
  /** The agent's settings as the person sees them: what the kernel reported, with the settings they chose and the kernel has not settled. */
  withPendingSettings(agent: AgentRef, configuration: PromptAgentConfiguration): PromptAgentConfiguration
  /** The settings the kernel refused, one per agent, until the person changes a setting of that agent again or dismisses it. */
  readonly settingRefusals: Store<readonly SettingRefusal[]>
  dismissSettingRefusal(agent: AgentRef): void
  /** Whether the agent is out of the Room's panes as the person sees it: `reported` (the kernel's) unless they chose otherwise and it is not settled. */
  hiddenNow(agent: AgentRef, reported: boolean): boolean
  /** Settings the kernel took while the agent's turn ran: they apply to its next turn, and the views say so until this one is over. */
  readonly afterTurn: Store<ReadonlyMap<string, ReadonlySet<PendingSettingField>>>
  /** Deletes in their Undo time or on their way to the kernel; the agent shows nowhere meanwhile. */
  readonly pendingDeletes: Store<readonly PendingDelete[]>
  /** Agents being added: each shows in its Room at once (UI-OPTIMISTIC-01); a refused one stays as a failed row whose line says so, until the next try. */
  readonly pendingSpawns: Store<readonly { readonly room: RoomRef; readonly seq: number; readonly failed: boolean; readonly agentId?: string; readonly error?: string }[]>
  /** Queued prompts removed, steered or edited and not settled yet. */
  readonly queueChanges: Store<readonly QueueChange[]>
  deleteAgentWithUndo(agent: AgentRef): void
  undoDelete(agent: AgentRef): void
  removedNow(agent: AgentRef): boolean
  appliesAfterTurn(agent: AgentRef, field: PendingSettingField): boolean
  readonly pending: Store<readonly PendingUserPrompt[]>
  /**
   * Places a prompt in `pending` before its attachments finish reading so the person's prompt and
   * file names stand in the transcript from Enter onward (Row 3026). Hand the returned `id` to
   * `submit` to transition it in place, or call `release` if reading or sending aborts before `submit`.
   */
  stagePending?(agent: AgentRef, prompt: string, attachments: readonly PromptAttachment[], attachmentSizes?: Readonly<Record<string, number>>, cancel?: () => void): { readonly id: string; readonly release: () => void } | null
  /** What the person's last request to each agent ran into; one entry per agent and action, until it is dismissed. */
  readonly failures: Store<readonly PromptFailure[]>
  fail(failure: PromptFailure): void
  dismissFailure(agent: AgentRef, action?: PromptFailure["action"]): void
  prepare(target: PromptTarget): Promise<{ readonly link: KernelLink; readonly attachmentId: string } | null>
  /** `dispatched` is called as the prompt leaves for the kernel: from then on the kernel may have it. */
  /** `selections` are the skills the person picked for `$name` references; a prompt with a `$name` or a selection goes through the kernel's Skills service. */
  submit(target: PromptTarget, prompt: string, attachments: readonly PromptAttachment[], dispatched?: () => void, selections?: readonly SkillSelection[], stagedPendingId?: string, attachmentSizes?: Readonly<Record<string, number>>, notify?: "results" | "every_turn"): Promise<void>
  pauseGoal(agent: AgentRef, goal?: { readonly id: string; readonly revision: number }): Promise<void>
  resumeGoal(agent: AgentRef, goal: { readonly id: string; readonly revision: number }): Promise<void>
  editGoal(agent: AgentRef, goal: { readonly id: string; readonly revision: number }, objective: string): Promise<void>
  cancelGoal(agent: AgentRef, goal: { readonly id: string; readonly revision: number }): Promise<void>
  /**
   * Asks the kernel to stop the agent's running turn, or with none running, what the agent waits on, within the `scope` the person approved; resolves once the kernel has taken the request.
   * `startedNext` says the agent went on to a queued prompt; `cancelledPromptId` names the prompt being cancelled, null when no turn ran. Rejects with `StopUnconfirmed` when a turn's Stop
   * left but no answer came back, and with `StopScopeChanged`, sending nothing, when the kernel's read shows a turn or waits the person did not approve.
   */
  stop(agent: AgentRef, scope: StopScope): Promise<{ readonly startedNext: boolean; readonly cancelledPromptId: string | null }>
  /** Stops the sub-agent turn the person saw (the agent tree's `active_prompt_id`), through an attachment in the sub-agent's own
   * Room: the kernel cancels only that prompt, never a successor or the sub-agent's parked work. Checks the receipt like `stop`. */
  stopSubAgent(agent: AgentRef, expectedPromptId: string): Promise<{ readonly startedNext: boolean; readonly cancelledPromptId: string }>
  /** The prompt the kernel now has active for the agent, or null while it has none. `Cancelling` means a Stop was taken and the provider is still ending the turn. */
  activePrompt(agent: AgentRef): Promise<{ readonly id: string; readonly status: string } | null>
  createRoom(kernelId: KernelId, options: NewRoomOptions, progress?: (message: string | null) => void): Promise<AgentRef & { readonly title: string; readonly listing: RoomListing; readonly options: NewRoomOptions; readonly projectId: string }>
  roomSetup(kernelId: KernelId): Promise<RoomSetup>
  worktrees(kernelId: KernelId, workspace: string): Promise<RoomWorktrees>
  /** The name the kernel will give a new Room in this workspace when none is typed. */
  roomName(kernelId: KernelId, workspace: string): Promise<string>
  readonly creationIssues: Store<Readonly<Record<string, string>>>
  workspaceSuggestions(kernelId: KernelId, query: string): Promise<readonly string[]>
  collaborators(): Promise<readonly Collaborator[]>
  /** Whether a link that invites someone to a Room can be made on this connection. */
  readonly canInviteByLink: boolean
  /** Makes the link of a new invite to the Room and resolves with it; a failure leaves no open invite behind. */
  inviteLink(kernelId: KernelId, request: RoomLinkRequest, origin: string): Promise<string>
  roomSlices(kernelId: KernelId): Promise<readonly NewRoomSlice[]>
  workflowNodes(room: RoomRef, workflowId: string): Promise<readonly WorkflowPromptNode[]>
  queue(agent: AgentRef): Promise<readonly PromptQueueItem[]>
  updateQueued(agent: AgentRef, promptId: string, prompt: string): Promise<void>
  cancelQueued(agent: AgentRef, promptId: string): Promise<void>
  /** The Room shows these pending prompts now (their turn or queue entry): their local rows are done for good. */
  shown(ids: readonly string[]): void
  sendQueued(agent: AgentRef, promptId: string): Promise<void>
  close(): Promise<void>
}

/** What an open view of a Room holds: the kernel's `SessionState` reply as its events changed it, and the attachment it watches; both null while the view is on its way to them. */
export interface HeldRoom { readonly state: Record<string, unknown> | null; readonly attachmentId: string | null; readonly stateReadOrder: number }
/** The open views of Rooms: what one holds, and word whenever that or its way there changes, or it closes. */
export interface HeldRooms {
  /** Null when no view of the Room is open, or none will attach it (it failed, or the Room ended). */
  held(kernelId: KernelId, roomId: string): HeldRoom | null
  onChange(listener: (kernelId: KernelId, roomId: string) => void): () => void
}

/**
 * Every operation uses an explicit Room and agent. A view attachment never changes shared focus.
 * `reachable` resolves once the kernel's link is up and rejects, with the words to show, as soon as the kernel is out of reach by evidence
 * (Cloud lists it offline, or no link after `actionPatienceMs`): a prompt waiting for the link ends then and is never sent later.
 */
/** `schedule` runs a delete once its Undo time has passed (tests pass a clock). */
export function startPromptService(open: (kernelId: KernelId) => KernelLink, rooms: HeldRooms, collaboration?: Collaboration, reachable?: (kernelId: KernelId) => Promise<void>, schedule: (run: () => void, delayMs: number) => () => void = (run, delayMs) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) }): PromptService {
  const configurations = new Map<string, PromptAgentConfiguration>()
  const configurationSources = new Map<string, Record<string, unknown>>()
  const configurationRooms = new Map<KernelId, Set<string>>()
  const configurationKey = (agent: AgentRef) => JSON.stringify([agent.kernelId, agent.sessionId, agent.agentId])
  const pendingSettings = createStore<ReadonlyMap<string, ReadonlyMap<PendingSettingField, PendingSetting>>>(new Map())
  // Substitutes the kernel confirmed show until a read begun after the confirmation replaces them:
  // an open Room view's state from before the change must not take them back.
  const confirmedSubstitutes = new Map<string, { readonly substitutes: readonly PromptAgentSubstitute[]; readonly answeredAt: number; readonly roomReadOrder: number }>()
  const settingRefusals = createStore<readonly SettingRefusal[]>([])
  const afterTurn = createStore<ReadonlyMap<string, ReadonlySet<PendingSettingField>>>(new Map())
  const pendingDeletes = createStore<readonly PendingDelete[]>([])
  const queueChanges = createStore<readonly QueueChange[]>([])
  const pendingSpawns = createStore<readonly { readonly room: RoomRef; readonly seq: number; readonly failed: boolean; readonly agentId?: string; readonly error?: string }[]>([])
  let spawnSeq = 0
  const sameRoom = (left: RoomRef, right: RoomRef) => left.kernelId === right.kernelId && left.sessionId === right.sessionId
  const settleDeferredQueue = (kernelId: KernelId, roomId: string, state: Record<string, unknown>) => settingRefusals.update(rows => {
    const remaining = rows.filter(row => row.field !== "queue" || !("promptId" in row) || row.agent.kernelId !== kernelId || row.agent.sessionId !== roomId
      || records(record(record(state.prompt_states)?.[row.agent.agentId])?.queued_prompts).some(prompt => prompt.id === row.promptId))
    return remaining.length === rows.length ? rows : remaining
  })
  let queueSeq = 0
  // A queue change shows at once; the kernel's answer settles it once the Room state shows it (or at once when no Room is held),
  // and a refusal takes the row back and says so in the agent's pane.
  const changeQueue = async (agent: AgentRef, promptId: string, kind: QueueChange["kind"], send: () => Promise<void | "queued" | "waiting" | "next">, prompt?: string) => {
    const seq = ++queueSeq, mine = (row: QueueChange) => row.seq === seq
    queueChanges.update(rows => [...rows.filter(row => !(sameAgent(row.agent, agent) && row.promptId === promptId)), { agent, promptId, kind, ...(prompt === undefined ? {} : { prompt }), seq, answered: false }])
    settingRefusals.update(rows => rows.some(row => sameAgent(row.agent, agent)) ? rows.filter(row => !sameAgent(row.agent, agent)) : rows)
    // Observe the operation until its notice is installed: a newer Room update
    // can settle this exact prompt while the confirmation reply is in flight.
    const observed = { session: null as Record<string, unknown> | null }
    const stopObserving = kind === "steer" ? rooms.onChange((kernelId, roomId) => {
      if (kernelId !== agent.kernelId || roomId !== agent.sessionId) return
      const state = record(record(heldState(kernelId, roomId)?.SessionState)?.session)
      if (state?.id === roomId && Array.isArray(state.agents)) observed.session = state
    }) : () => {}
    try {
      const outcome = await send()
      if (outcome) {
        queueChanges.update(rows => rows.filter(row => !mine(row)))
        if (outcome === "next") return
        const current = observed.session
        if (current && !records(record(record(current.prompt_states)?.[agent.agentId])?.queued_prompts).some(item => item.id === promptId)) return
        settingRefusals.update(rows => [...rows.filter(row => !sameAgent(row.agent, agent)), { agent, field: "queue", stays: outcome === "waiting" ? "waiting" : "deferred", promptId }])
        return
      }
      queueChanges.update(rows => heldState(agent.kernelId, agent.sessionId) === null ? rows.filter(row => !mine(row)) : rows.map(row => mine(row) ? { ...row, answered: true } : row))
    } catch (error) {
      if (!queueChanges.get().some(mine)) throw error
      queueChanges.update(rows => rows.filter(row => !mine(row)))
      settingRefusals.update(rows => [...rows.filter(row => !sameAgent(row.agent, agent)), { agent, field: "queue", stays: kind }])
      throw error
    } finally { stopObserving() }
  }
  const deleteTimers = new Map<string, () => void>()
  // Whether the Room state the views hold still lists the agent: a delete the kernel took stays out of view until that state drops it.
  const agentListed = (agent: AgentRef) => { const state = heldState(agent.kernelId, agent.sessionId); return state !== null && records(record(record(record(state)?.SessionState)?.session)?.agents).some(value => value.id === agent.agentId) }
  const dropDelete = (agent: AgentRef) => {
    const key = configurationKey(agent), timer = deleteTimers.get(key)
    if (timer !== undefined) { timer(); deleteTimers.delete(key) }
    pendingDeletes.update(rows => rows.some(row => sameAgent(row.agent, agent)) ? rows.filter(row => !sameAgent(row.agent, agent)) : rows)
  }
  // Whether the Room state the views hold shows the agent's turn running (the same reading as the Room's agent rows).
  const agentWorking = (agent: AgentRef, state: unknown = heldState(agent.kernelId, agent.sessionId)) => {
    const activity = record(record(record(record(state)?.SessionState)?.agent_activity)?.[agent.agentId])
    return activity?.status === "working" || activity?.busy === true || activity?.working === true || Number(activity?.active_prompt_count ?? 0) > 0
  }
  const markAfterTurn = (agent: AgentRef, fields: readonly PendingSettingField[]) => afterTurn.update(all => {
    const key = configurationKey(agent), next = new Map(all)
    if (fields.length === 0) { if (!all.has(key)) return all; next.delete(key); return next }
    next.set(key, new Set([...(all.get(key) ?? []), ...fields]))
    return next
  })
  let settingSeq = 0
  /** Counts configuration reads as they start: a read that starts after the kernel took a setting has it. */
  let readClock = 0
  const editPending = (key: string, edit: (fields: Map<PendingSettingField, PendingSetting>) => void) => pendingSettings.update(all => {
    const fields = new Map(all.get(key) ?? [])
    edit(fields)
    const before = all.get(key)
    if (fields.size === (before?.size ?? 0) && [...fields].every(([field, value]) => before?.get(field) === value)) return all
    const next = new Map(all)
    if (fields.size > 0) next.set(key, fields); else next.delete(key)
    return next
  })
  // Shows the chosen settings at once, sends, and settles quietly: the newest choice of a field wins, and only its answer counts.
  // A refusal takes the field back to what the agent has and leaves a refusal for its pane; the kernel's sentence stays in the error.
  const changeSettings = async (agent: AgentRef, chosen: Partial<Record<AgentSettingField, string>>, send: () => Promise<void>, stays?: Partial<Record<AgentSettingField, string>>) => {
    const key = configurationKey(agent), configured = configurations.get(key)
    const had = (field: AgentSettingField) => stays?.[field] ?? (configured ? configuredValue(configured, field) : undefined)
    const mine = new Map<AgentSettingField, number>()
    editPending(key, fields => { for (const [field, value] of Object.entries(chosen) as [AgentSettingField, string | undefined][]) if (value !== undefined) { const seq = ++settingSeq; mine.set(field, seq); fields.set(field, { value, seq, answeredAt: null }) } })
    settingRefusals.update(rows => rows.some(row => sameAgent(row.agent, agent)) ? rows.filter(row => !sameAgent(row.agent, agent)) : rows)
    try {
      await send()
      editPending(key, fields => { for (const [field, seq] of mine) { const held = fields.get(field); if (held?.seq === seq) fields.set(field, { ...held, answeredAt: readClock, ...(field === "hidden" ? { answeredRoomReadOrder: currentRoomStateReadOrder() } : {}) }) } })
      if (mine.has("hidden")) { const held = rooms.held(agent.kernelId, agent.sessionId); if (held?.state) { try { settleHides(agent.kernelId, agent.sessionId, sessionOf(held.state, agent.sessionId), held.stateReadOrder) } catch { /* a state without this Room settles on its next update */ } } }
      // Taken during a running turn, a setting applies to the next one; taken while the agent is idle, it applies now and the turn that marked others is over.
      const taken = [...mine.keys()].filter(field => field !== "hidden" && field !== "move")
      if (taken.length > 0) markAfterTurn(agent, agentWorking(agent) ? taken : [])
    } catch (error) {
      const refused = [...mine].filter(([field, seq]) => pendingSettings.get().get(key)?.get(field)?.seq === seq).map(([field]) => field)
      editPending(key, fields => { for (const field of refused) fields.delete(field) })
      const field = refused[0]
      const before = field && had(field)
      if (field && before !== undefined) settingRefusals.update(rows => [...rows.filter(row => !sameAgent(row.agent, agent)), { agent, field, stays: before }])
      throw error
    }
  }
  // The move on its way for each agent. A cancel fences it: a move not sent yet is never sent. The cancel then waits for it to settle and
  // aborts whatever move the kernel holds then: the move it sent, or an earlier failed move a retry was going to reuse.
  type MoveFlight = { cancelled: boolean; settled: Promise<unknown> }
  const moveFlights = new Map<string, MoveFlight>()
  const sendMove = (agent: AgentRef, destination: KernelId | null): Promise<"moved" | "waiting" | "cancelled"> => {
    const key = configurationKey(agent), flight: MoveFlight = { cancelled: false, settled: Promise.resolve() }
    moveFlights.set(key, flight)
    const moving = use(agent.kernelId, async link => {
      const status = link.status()
      if (status.state !== "ready" || !supportsAgentMove(status.protocol)) throw new Error("Update this machine to move agents.")
      if (!await lentOnceAttached(link, agent.sessionId)) await attachmentFor(link, agent.sessionId).ready
      const held = readAgentMove((await agentRecord(link, agent)).agent_move)
      if (flight.cancelled) return "cancelled" as const
      // Another destination is still pending (waiting, or failed with its operation): cancel it, then the agent is where it was before.
      if (held && held.destination !== destination) {
        const after = await cancelHeldMove(link, agent)
        if ((text(record(after.remote_execution)?.worker_kernel_id) || null) === destination) { configurationChanges.update(() => ({ ...agent })); return "moved" as const }
        if (flight.cancelled) { configurationChanges.update(() => ({ ...agent })); return "cancelled" as const }
      }
      if (flight.cancelled) return "cancelled" as const
      const reply = await link.send<Record<string, unknown>>(destination ? moveAgentToKernelRequest(agent.sessionId, agent.agentId, destination) : moveAgentHomeRequest(agent.sessionId, agent.agentId))
      const answered = record(record(reply[destination ? "AgentMovedToRemote" : "AgentMovedToLocal"])?.agent)
      if (answered?.id !== agent.agentId) throw new Error("The machine did not confirm the move. Refresh the Room before retrying.")
      configurationChanges.update(() => ({ ...agent }))
      return readAgentMove(answered.agent_move)?.state === "waiting_for_turn" ? "waiting" as const : "moved" as const
    }).finally(() => { if (moveFlights.get(key) === flight) moveFlights.delete(key) })
    flight.settled = moving.catch(() => {})
    return moving
  }
  // A value the kernel names while it acts (the worktree it created, the directory it made of a typed path) replaces the shown
  // placeholder, so the field and its choices show the real one until a read settles it. A newer choice is left alone.
  const named = (agent: AgentRef, values: Partial<Record<PendingSettingField, readonly [string, string]>>) => editPending(configurationKey(agent), fields => {
    for (const [field, [shown, real]] of Object.entries(values) as [PendingSettingField, readonly [string, string]][]) { const held = fields.get(field); if (held?.value === shown) fields.set(field, { ...held, value: real }) }
  })
  // A read that shows a field as chosen, or that started after the kernel took it, settles it. Deferred: a configuration is also read while a view draws.
  const settleSettings = (key: string, configuration: PromptAgentConfiguration, startedAt: number | null) => {
    const held = pendingSettings.get().get(key)
    if (!held || ![...held].some(([field, pending]) => field !== "hidden" && pending.answeredAt !== null && (showsTaken(configuration, field, pending.value) || (startedAt !== null && startedAt > pending.answeredAt)))) return
    queueMicrotask(() => editPending(key, fields => { for (const [field, pending] of fields) if (field !== "hidden" && pending.answeredAt !== null && (showsTaken(configuration, field, pending.value) || (startedAt !== null && startedAt > pending.answeredAt))) fields.delete(field) }))
  }
  const pending = createStore<readonly PendingUserPrompt[]>([])
  const configurationChanges = createStore<ConfigurationChange | null>(null)
  const failures = createStore<readonly PromptFailure[]>([])
  type Connection = { link: KernelLink; stop: () => void; feed: Promise<void> }
  const connections = new Map<KernelId, Connection>()
  const creationIssues = createStore<Readonly<Record<string, string>>>({})
  type RoomAttachment = { link: KernelLink; roomId: string; ready: Promise<string>; commands: Set<Promise<unknown>> }
  const attachments = new Map<string, RoomAttachment>()
  const retirements = new Map<Promise<void>, KernelLink>()
  const trackRetirement = (link: KernelLink, done: Promise<void>) => {
    retirements.set(done, link)
    void done.then(() => { retirements.delete(done) })
    return done
  }
  const retire = async (link: KernelLink, roomId: string, attachmentId: string) => {
    await link.unwatchSession(roomId, attachmentId).catch(() => {})
    await detachFromSession(link, attachmentId, { timeoutMs: 3_000 }).catch(() => {})
  }
  const forget = (key: string, entry: RoomAttachment) => {
    if (attachments.get(key) === entry) attachments.delete(key)
    // A reconnect must not revoke the attachment while a command using it is
    // still travelling to the kernel or waiting for its admission result.
    return trackRetirement(entry.link, Promise.allSettled([...entry.commands]).then(() => entry.ready).then(id => retire(entry.link, entry.roomId, id)).catch(() => {}))
  }
  let closed = false
  const expiries = new Set<ReturnType<typeof setTimeout>>()
  const isFinished = (status: KernelLinkStatus) => status.state === "unreachable" || status.state === "access-expired"
  // A link that is not up yet (opening, or lost and being reopened) holds the prompt instead of sending it into the gap.
  const linkDown = (status: KernelLinkStatus) => status.state === "connecting" || status.state === "reconnecting" && !status.transportReady
  const linkWaits = new Set<() => void>()
  const retryPauseMs = 1_000
  // Resolves with the connection once its link is ready. One failed attempt (`unreachable`) is not the evidence that fails a prompt, so the wait moves on
  // to a replacement link; an ended sign-in, a kernel that needs an update, a closed Prompt bar, or no ready link after `actionPatienceMs` in all sends nothing, now or later.
  const linkReady = (kernelId: KernelId, first: Connection) => new Promise<Connection>((resolve, reject) => {
    const ended = () => new Error("The connection to the machine ended before this prompt was sent. Your draft is kept.")
    let stopWatching = () => {}
    let retry: ReturnType<typeof setTimeout> | undefined
    const end = (outcome: Connection | Error) => {
      stopWatching(); clearTimeout(retry); clearTimeout(patience); linkWaits.delete(cancel)
      if (outcome instanceof Error) reject(outcome); else resolve(outcome)
    }
    const cancel = () => end(ended())
    const patience = setTimeout(cancel, actionPatienceMs)
    const watch = (connection: Connection) => {
      stopWatching()
      const settle = (status: KernelLinkStatus) => {
        if (status.state === "ready") end(connection)
        else if (status.state === "access-expired") end(ended())
        else if (status.state === "needs-update") end(new Error("Update this machine."))
        else if (status.state === "unreachable") replace(connection)
      }
      stopWatching = connection.link.onStatus(settle)
      settle(connection.link.status())
    }
    const replace = (failed: Connection) => {
      stopWatching()
      try {
        if (connections.get(kernelId) === failed) discard(kernelId, failed)
        const next = connect(kernelId)
        // A replacement that is already failed (a link shared with another view) is tried again after a pause, not in a loop.
        if (next.link.status().state === "unreachable") { retry = setTimeout(() => replace(next), retryPauseMs); return }
        watch(next)
      } catch (error) { end(error instanceof Error ? error : ended()) }
    }
    linkWaits.add(cancel)
    reachable?.(kernelId).catch(error => end(error instanceof Error ? error : ended()))
    watch(first)
  })
  const discard = (kernelId: KernelId, connection: { link: KernelLink; stop: () => void }) => {
    connections.delete(kernelId)
    for (const [key, entry] of attachments) if (entry.link === connection.link) void forget(key, entry)
    connection.stop()
    const retired = [...retirements].filter(([, link]) => link === connection.link).map(([done]) => done)
    void trackRetirement(connection.link, Promise.all(retired).then(() => connection.link.close()).catch(() => {}))
  }
  /** The kernel's connection, opened if there is none or the last one ended for good. */
  const connect = (kernelId: KernelId): Connection => {
    if (closed) throw new Error("This Prompt bar is closed. Reopen the terminal.")
    let connection = connections.get(kernelId)
    // A link that could not connect, or whose access ended, never recovers by itself: replace it instead of failing every later send.
    if (connection && isFinished(connection.link.status())) { discard(kernelId, connection); connection = undefined }
    if (!connection) {
      const link = open(kernelId)
      // The kernel sends its passkey feed with each subscription; the client accepts kernel-access prompts only after it arrived.
      let arrived = () => {}
      const feed = new Promise<void>(resolve => { arrived = resolve })
      const stopFeed = link.onEvent(event => { if (event.event === "passkey_prompts_changed") arrived() })
      const stopStatus = link.onStatus(status => {
        if (closed) return
        if (status.state === "ready") {
          // Retiring an attachment also removes it from transport reconnect recovery.
          // What changed while the link was away (a Move that finished) is read again by every open Prompt bar of the Room.
          for (const roomId of configurationRooms.get(kernelId) ?? []) void observeConfiguration(link, roomId).then(observed => { if (!closed && observed) configurationChanges.update(() => ({ kernelId, sessionId: roomId })) }, error => { console.debug("[chariox:prompt] configuration observation", error) })
        } else if (!(status.state === "reconnecting" && status.transportReady)) for (const [key, entry] of attachments) if (entry.link === link) void forget(key, entry)
      })
      const stopEvents = link.onEvent(event => {
        if (closed || !["session_snapshot", "session_metadata_changed"].includes(event.event)) return
        const raw = event as unknown as Record<string, unknown>
        const sessionId = text(raw.session_id) || text(record(raw.session)?.id)
        if (sessionId) configurationChanges.update(() => ({ kernelId, sessionId }))
      })
      const opened = { link, feed, stop: () => { stopFeed(); stopStatus(); stopEvents() } }
      connection = opened
      connections.set(kernelId, opened)
    }
    return connection
  }
  const use = async <T>(kernelId: KernelId, work: (link: KernelLink, feed: Promise<void>, connection: Connection) => Promise<T>): Promise<T> => {
    const connection = connect(kernelId)
    return work(connection.link, connection.feed, connection)
  }
  const wf = () => import("./workflow-node-target.js")
  const sessionOf = (reply: Record<string, unknown>, roomId: string) => {
    const state = record(record(reply.SessionState)?.session)
    if (state?.id !== roomId || !Array.isArray(state.agents)) throw new Error("The machine did not return this Room. Reopen it from the Navigator.")
    return state
  }
  const session = async (link: KernelLink, roomId: string, held: Record<string, unknown> | null = null) => {
    const state = sessionOf(held ?? await link.send<Record<string, unknown>>({ GetSessionState: { session_id: roomId } }), roomId)
    if (held === null) settleDeferredQueue(link.kernelId, roomId, state)
    return state
  }
  const heldState = (kernelId: KernelId, roomId: string) => rooms.held(kernelId, roomId)?.state ?? null
  /** The attachment of the Room's open view, which keeps the Room's state current from the kernel's events: the Room has one attachment, whichever of its views sends. */
  const lent = (kernelId: KernelId, roomId: string) => { const room = rooms.held(kernelId, roomId); return room?.attachmentId && room.state ? { attachmentId: room.attachmentId, state: room.state } : null }
  /**
   * The open view's attachment once the view has it; null when no view of the Room is open or will attach it, when `link` cannot
   * carry the view's attach, or when the view is still without one after `actionPatienceMs`: the Prompt bar then attaches itself,
   * and its own attempt says why it could not.
   */
  const lentOnceAttached = (link: KernelLink, roomId: string) => new Promise<ReturnType<typeof lent>>(resolve => {
    const kernelId = link.kernelId
    let stopRooms = () => {}, stopStatus = () => {}
    const finish = (borrowed: ReturnType<typeof lent>) => { stopRooms(); stopStatus(); clearTimeout(patience); resolve(closed ? null : borrowed) }
    const carries = () => { const status = link.status(); return status.state === "ready" || status.state === "connecting" || status.state === "reconnecting" && status.transportReady }
    const check = () => {
      const borrowed = lent(kernelId, roomId)
      if (closed || borrowed || !rooms.held(kernelId, roomId) || !carries()) finish(borrowed)
    }
    const patience = setTimeout(() => finish(lent(kernelId, roomId)), actionPatienceMs)
    stopRooms = rooms.onChange((held, room) => { if (held === kernelId && room === roomId) check() })
    stopStatus = link.onStatus(check)
    check()
  })
  const activeOf = (state: Record<string, unknown>, agent: AgentRef) => {
    const active = record(record(record(state.prompt_states)?.[agent.agentId])?.active_prompt)
    return text(active?.id) ? { id: text(active?.id), status: text(active?.status) } : null
  }
  const activePrompt = async (link: KernelLink, agent: AgentRef) => activeOf(await session(link, agent.sessionId), agent)
  /** The agent's running turn and what its Stop ends, from one read of the Room, just before a Stop is sent. */
  const stopStanding = async (link: KernelLink, agent: AgentRef) => {
    const reply = await link.send<Record<string, unknown>>({ GetSessionState: { session_id: agent.sessionId } })
    const state = sessionOf(reply, agent.sessionId)
    settleDeferredQueue(link.kernelId, agent.sessionId, state)
    const activity = record(record(record(reply.SessionState)?.agent_activity)?.[agent.agentId])
    return { active: activeOf(state, agent), ends: readLiveness(activity?.liveness)?.stopEnds ?? [] }
  }
  const cancelledTurn = (reply: Record<string, unknown>, agent: AgentRef) => {
    const cancellation = record(record(reply.PromptCancelled)?.cancellation)
    const cancelled = record(cancellation?.prompt)
    return cancelled?.target_agent_id === agent.agentId && text(cancelled.id) ? { startedNext: record(cancellation?.started_next) !== null, cancelledPromptId: text(cancelled.id) } : null
  }
  /** The refusal of a Stop whose approved list no longer fits, which cancelled nothing. */
  const scopeChanged = (reply: Record<string, unknown>, agent: AgentRef) => {
    const refusal = record(reply.StopScopeChanged)
    return refusal?.agent_id === agent.agentId ? new StopScopeChanged({ turn: text(refusal.active_prompt_id) !== "", ends: readLiveness({ stop_ends: refusal.stop_ends })?.stopEnds ?? [] }) : null
  }
  const stopNotConfirmed = () => new Error("The machine did not confirm the stop for this agent. Check the Room before pressing Stop again.")
  /** Prompts stopped before the kernel answered them, by their row: each is told how the kernel answered, "refused" when it took none and "unknown" when no answer came. */
  const stoppedStarts = new Map<string, (answer: StartAnswer) => void>()
  /**
   * Stops a prompt the kernel has not answered yet. No turn has an id, so the Stop names none, and its answer does not say whether the start ended with it:
   * the prompt's own answer does. A stopped prompt is answered as started, with its turn already over; a turn that still runs is then stopped by its id. An error there is a start that failed by itself.
   */
  const stopStart = async (link: KernelLink, agent: AgentRef, rowId: string, scope: StopScope, cancel: Record<string, unknown>): Promise<{ readonly startedNext: boolean; readonly cancelledPromptId: string | null }> => {
    const answered = new Promise<StartAnswer>(resolve => stoppedStarts.set(rowId, resolve))
    try {
      const reply = await link.send<Record<string, unknown>>({ CancelActivePrompt: cancel }, { timeoutMs: stopRequestTimeoutMs }).catch(error => { if (refusedByKernel(error) && pending.get().some(row => row.id === rowId && row.state === "sending")) throw error; return null })
      if (reply) {
        const turn = cancelledTurn(reply, agent)
        if (turn) return turn
        // The start ended before the kernel came to this Stop, which could not name the turn. With the list still as approved, the turn is stopped by its id below.
        const refusal = scopeChanged(reply, agent)
        if (refusal && !sameStopEnds(refusal.scope.ends, scope.ends)) throw new StopScopeChanged({ turn: true, ends: refusal.scope.ends })
      }
    } catch (error) { stoppedStarts.delete(rowId); throw error }
    const answer = await answered
    if (answer === "refused") return { startedNext: false, cancelledPromptId: null }
    if (answer === "unknown") {
      // The prompt may have reached the kernel all the same.
      if (await activePrompt(link, agent).catch(() => { throw stopNotConfirmed() })) throw stopNotConfirmed()
      return { startedNext: false, cancelledPromptId: null }
    }
    if (answer.queued) { await queueCommand(agent, "CancelQueuedPrompt", answer.promptId); return { startedNext: false, cancelledPromptId: null } }
    const standing = await activePrompt(link, agent)
    if (standing?.id !== answer.promptId || standing.status === "Cancelling") return { startedNext: false, cancelledPromptId: answer.promptId }
    const reply = await link.send<Record<string, unknown>>({ CancelActivePrompt: { ...cancel, expected_prompt_id: answer.promptId } }, { timeoutMs: stopRequestTimeoutMs })
      .catch(error => { throw refusedByKernel(error) ? error : new StopUnconfirmed(answer.promptId, error) })
    const refusal = scopeChanged(reply, agent)
    if (refusal) throw refusal
    const turn = cancelledTurn(reply, agent)
    if (!turn) throw stopNotConfirmed()
    return turn
  }
  const attachmentFor = (link: KernelLink, roomId: string) => {
    const key = JSON.stringify([link.kernelId, roomId])
    let entry = attachments.get(key)
    if (!entry) {
      const ready = link.send<Record<string, unknown>>({ AttachSessionView: { session_id: roomId, client_id: `prompt-bar-${Date.now()}-${++sequence}`, capability_level: "FullTerminal", preferred_agent_id: null } }).then(async reply => {
        const value = record(reply.SessionViewAttached), attachment = record(value?.attachment)
        const attachmentId = text(attachment?.id)
        if (!attachmentId || attachment?.session_id !== roomId) throw new Error("The machine did not attach the Prompt bar to this Room. Try again.")
        try {
          if (closed || attachments.get(key)?.ready !== ready) throw new Error("The Prompt bar connection changed. Try again.")
          // FullTerminal attachments need the Room subscription heartbeat while a capture or queued edit keeps using them.
          await link.watchSession(roomId, attachmentId, { terminalOutput: false })
          if (closed || attachments.get(key)?.ready !== ready) throw new Error("The Prompt bar connection changed. Try again.")
          return attachmentId
        } catch (error) { await retire(link, roomId, attachmentId); throw error }
      }).catch(error => { if (attachments.get(key)?.ready === ready) attachments.delete(key); throw error })
      entry = { link, roomId, ready, commands: new Set() }; attachments.set(key, entry)
    }
    return entry
  }
  /**
   * Keeps the Prompt bar attached to the Room so what changes there is seen. A Room that lost its attachment is read first: attaching
   * again to one that ended meanwhile would reopen it, so it is left alone and this answers false (nothing observed, nothing to refresh). The same holds for a Room whose state cannot be read.
   * It stays listed, so the first read after an explicit restore attaches again.
   */
  const observeConfiguration = async (link: KernelLink, roomId: string) => {
    const observed = configurationRooms.get(link.kernelId) ?? new Set<string>()
    // The Room's open view watches it already; the Prompt bar attaches itself only once that view has closed.
    if (await lentOnceAttached(link, roomId)) { observed.add(roomId); configurationRooms.set(link.kernelId, observed); return true }
    // A Room that cannot be read is not attached either: it stays listed and the next read asks again.
    if (observed.has(roomId) && !attachments.has(JSON.stringify([link.kernelId, roomId])) && await roomEnded(link, roomId).catch(() => true)) return false
    observed.add(roomId); configurationRooms.set(link.kernelId, observed)
    await attachmentFor(link, roomId).ready
    return true
  }
  const runAttached = async <T>(entry: RoomAttachment, work: (attachmentId: string) => Promise<T>): Promise<T> => {
    const command = entry.ready.then(work)
    entry.commands.add(command)
    try { return await command }
    finally { entry.commands.delete(command) }
  }
  const attached = async <T>(link: KernelLink, roomId: string, work: (attachmentId: string) => Promise<T>): Promise<T> => {
    const borrowed = await lentOnceAttached(link, roomId)
    if (borrowed) {
      try { return await work(borrowed.attachmentId) }
      // The view's attachment ended on its way (the view closed or attached again): the refusal proves nothing was dispatched, so the Prompt bar's own attachment takes over.
      catch (error) { if (!attachmentMissing(error)) throw error }
    }
    const entry = attachmentFor(link, roomId)
    try { return await runAttached(entry, work) }
    catch (error) {
      // This admission rejection proves the kernel did not dispatch the prompt.
      // An uncertain acknowledgement must never cause a duplicate provider turn.
      if (!attachmentMissing(error)) throw error
      const key = JSON.stringify([link.kernelId, roomId])
      if (attachments.get(key) === entry) await forget(key, entry)
      return runAttached(attachmentFor(link, roomId), work)
    }
  }
  const queueCommand = (agent: AgentRef, command: string, promptId: string, prompt?: string) => use(agent.kernelId, async link => {
    return attached(link, agent.sessionId, async attachmentId => {
      let reply: Record<string, unknown>
      try {
        reply = await link.send<Record<string, unknown>>({ [command]: { session_id: agent.sessionId, attachment_id: attachmentId, target_agent_id: agent.agentId, prompt_id: promptId, ...(prompt === undefined ? {} : { prompt }) } })
      } catch (error) {
        const code = (error as { readonly code?: unknown } | null)?.code
        // The other machine has not answered: this kernel holds the message and settles it by itself.
        if (command === "SteerQueuedPrompt" && refusedByKernel(error) && code === "prompt_steer_waiting") return "waiting" as const
        if (command !== "SteerQueuedPrompt" || attachmentMissing(error)) throw error
        // Pressed as the turn ends, the message has already left the queue as the next turn, and the kernel's refusal reads like a
        // lost answer. The machine itself knows: a message that runs, or that the conversation has as a turn, reached the agent.
        const state = await session(link, agent.sessionId).catch(() => { throw error })
        const prompts = record(record(state.prompt_states)?.[agent.agentId])
        if (record(prompts?.active_prompt)?.id === promptId) return "next" as const
        if (!records(prompts?.queued_prompts).some(item => item.id === promptId)) {
          const history = await link.send<Record<string, unknown>>(getSessionHistoryOutlineRequest(agent.sessionId, [agent.agentId], 2, null, false)).catch(() => { throw error })
          if (records(record(history.SessionHistoryOutline)?.agents).some(row => row.agent_id === agent.agentId && records(row.turns).some(turn => turn.prompt_id === promptId))) return "next" as const
          throw error
        }
        // Still in the queue: that alone proves nothing. Only a definitive refusal cannot have delivered it, so only then is delivery from the queue promised.
        if (!refusedByKernel(error) || !["prompt_steer_rejected", "no_active_prompt", "no_active_provider_run"].includes(typeof code === "string" ? code : "")) throw error
        return prompts?.active_prompt ? "queued" as const : "next" as const
      }
      const expected = command === "SteerQueuedPrompt" ? "QueuedPromptSteered" : command === "CancelQueuedPrompt" ? "QueuedPromptCancelled" : "QueuedPromptUpdated"
      const confirmed = record(reply[expected])
      if (confirmed?.session_id !== agent.sessionId || record(confirmed?.prompt)?.id !== promptId) throw new Error("The machine did not confirm the queued prompt change. Refresh the queue before retrying.")
    })
  })
  /** What an edited queued prompt is sent as: the queue shows a trigger's request without its frame, and the agent gets it back in the frame. */
  const editedPrompt = async (agent: AgentRef, promptId: string, prompt: string) => {
    const queued = (state: unknown) => records(record(record(record(state)?.prompt_states)?.[agent.agentId])?.queued_prompts).find(item => item.id === promptId)
    const row = queued(record(record(heldState(agent.kernelId, agent.sessionId))?.SessionState)?.session) ?? queued(await use(agent.kernelId, link => session(link, agent.sessionId)))
    return row?.prompt_origin === "http" ? withTriggerRequest(text(row.prompt), prompt) : prompt
  }
  const confirmConfiguration = async (agent: AgentRef, request: import("../platform/kernel-link.js").KernelRequest, result: "AgentConfigUpdated" | "AgentProfileUpdated") => use(agent.kernelId, async link => {
    const reply = await link.send<Record<string, unknown>>(request)
    const value = record(reply[result])
    if (record(value?.session)?.id !== agent.sessionId || record(value?.agent)?.id !== agent.agentId) throw new Error("The machine did not confirm this agent’s settings. Refresh them before retrying.")
    configurationChanges.update(() => ({ ...agent }))
  })
  /** `startedAt`: the read clock when a fresh read of the kernel started (null for a state held or pushed). */
  const rememberConfiguration = (agent: AgentRef, state: Record<string, unknown>, startedAt: number | null = null): PromptAgentConfiguration => {
    const value = records(state.agents).find(value => value.id === agent.agentId)
    if (!value) throw new AgentLeftRoom()
    const status = connections.get(agent.kernelId)?.link.status()
    const workspaceId = text(value.workspace_id) || text(state.workspace_id), workerKernelId = text(record(value.remote_execution)?.worker_kernel_id)
    const key = configurationKey(agent)
    if (startedAt !== null && startedAt > (confirmedSubstitutes.get(key)?.answeredAt ?? startedAt)) confirmedSubstitutes.delete(key)
    const substitutes = confirmedSubstitutes.get(key)?.substitutes ?? readAgentSubstitutes(value.substitutes)
    const parent = record(value.parent_agent_id)
    const parentId = text(parent?.agent_id)
    const localParent = parentId && !text(parent?.room_id) ? records(state.agents).find(row => row.id === parentId && !row.archived) : undefined
    const parentName = localParent ? agentLabel({ ...localParent, id: parentId }) : text(parent?.started_by)
    const leader = parentId && parentName ? { id: parentId, name: parentName } : null
    const configuration = { ...(leader ? { leader } : {}), move: readAgentMove(value.agent_move), ...(workspaceId ? { workspaceId } : {}), ...(workerKernelId ? { workerKernelId } : {}), ...(substitutes.length > 0 ? { substitutes } : {}), accountProfile: text(value.account_profile) || "default", worktree: text(value.worktree_id) || text(state.worktree_id), provider: text(value.provider), model: text(value.model), ...readAgentSettings(state, value) }
    configurations.set(key, configuration)
    settleSettings(key, configuration, startedAt)
    // A fresh read after acknowledgement also sees an unhide that another client made while this client was away.
    const hidden = pendingSettings.get().get(key)?.get("hidden")
    if (hidden && hidden.answeredAt !== null && startedAt !== null && startedAt > hidden.answeredAt) {
      queueMicrotask(() => editPending(key, fields => { if (fields.get("hidden") === hidden) fields.delete("hidden") }))
    }
    return configuration
  }
  const agentRecord = async (link: KernelLink, agent: AgentRef) => {
    const value = records((await session(link, agent.sessionId)).agents).find(value => value.id === agent.agentId)
    if (!value) throw new AgentLeftRoom()
    return value
  }
  const cancelHeldMove = async (link: KernelLink, agent: AgentRef) => {
    const reply = await link.send<Record<string, unknown>>(cancelAgentMoveRequest(agent.sessionId, agent.agentId))
    const aborted = record(record(reply.AgentMoveAborted)?.agent)
    if (aborted?.id !== agent.agentId) throw new Error("The machine did not confirm cancelling the move. Refresh the Room before retrying.")
    return aborted
  }
  // An open view of the Room took a new state: an agent whose configuration it changed is announced, and nothing else is.
  // Once the Room's last view has closed, the Prompt bar watches the Rooms it read configurations of with its own attachment.
  // Matching Room state or a full read begun after acknowledgement settles a hide; a late pre-acknowledgement read cannot.
  const settleHides = (kernelId: string, roomId: string, session: Record<string, unknown>, readOrder: number) => {
    for (const [key, fields] of pendingSettings.get()) {
      const pending = fields.get("hidden"), [held, room, agentId] = JSON.parse(key) as [string, string, string]
      if (!pending || pending.answeredAt === null || held !== kernelId || room !== roomId) continue
      if ((records(session.agents).find(value => value.id === agentId)?.hidden === true) === (pending.value === "true") || (pending.answeredRoomReadOrder !== undefined && readOrder > pending.answeredRoomReadOrder)) editPending(key, rows => { if (rows.get("hidden") === pending) rows.delete("hidden") })
    }
  }
  const stopRooms = rooms.onChange((kernelId, roomId) => {
    if (closed) return
    const held = rooms.held(kernelId, roomId)
    const state = held?.state
    if (!state) {
      const connection = connections.get(kernelId)
      if (connection?.link.status().state === "ready" && configurationRooms.get(kernelId)?.has(roomId)) void observeConfiguration(connection.link, roomId).then(observed => { if (!closed && observed) configurationChanges.update(() => ({ kernelId, sessionId: roomId })) }, error => { console.debug("[chariox:prompt] configuration observation", error) })
      return
    }
    let session: Record<string, unknown>
    try { session = sessionOf(state, roomId) } catch { return }
    settleDeferredQueue(kernelId, roomId, session)
    // An added agent's placeholder ends once the Room's state lists the agent the kernel made.
    if (pendingSpawns.get().some(row => row.agentId !== undefined && row.room.kernelId === kernelId && row.room.sessionId === roomId)) {
      const listed = new Set(records(session.agents).map(value => text(value.id)))
      pendingSpawns.update(rows => rows.filter(row => !(row.agentId !== undefined && row.room.kernelId === kernelId && row.room.sessionId === roomId && listed.has(row.agentId))))
    }
    // A queue change the kernel took ends once the Room's state shows it: the prompt left the queue, or holds the edited text.
    for (const row of queueChanges.get()) {
      if (!row.answered || row.agent.kernelId !== kernelId || row.agent.sessionId !== roomId) continue
      const queued = records(record(record(session.prompt_states)?.[row.agent.agentId])?.queued_prompts).find(item => item.id === row.promptId)
      // A trigger's request is held inside its frame: it has the edited text once the same edit would leave it as it is.
      const edited = queued?.prompt_origin === "http" ? withTriggerRequest(text(queued.prompt), row.prompt ?? "") : row.prompt
      if (row.kind === "edit" ? !queued || queued.prompt === edited : !queued) queueChanges.update(rows => rows.filter(candidate => candidate !== row))
    }
    // A locally held queued prompt is pruned immediately once a fresher Room state reports it is no longer queued.
    if (pending.get().some(row => row.state === "queued" && row.promptId !== undefined && row.agent.kernelId === kernelId && row.agent.sessionId === roomId)) {
      const activityMap = record(record(state.SessionState)?.agent_activity)
      pending.update(rows => rows.filter(row => {
        if (row.state !== "queued" || row.promptId === undefined || row.agent.kernelId !== kernelId || row.agent.sessionId !== roomId) return true
        if (row.answeredRoomReadOrder === undefined || held.stateReadOrder <= row.answeredRoomReadOrder) return true
        const agentActivity = record(activityMap?.[row.agent.agentId])
        if (agentActivity && typeof agentActivity.queued_prompt_count === "number" && agentActivity.queued_prompt_count === 0) return false
        const queued = records(record(record(session.prompt_states)?.[row.agent.agentId])?.queued_prompts)
        return queued.some(item => text(item.id) === row.promptId)
      }))
    }
    // A delete the kernel took ends once the Room's state no longer lists the agent.
    for (const row of pendingDeletes.get()) if (row.sent && row.agent.kernelId === kernelId && row.agent.sessionId === roomId && !records(session.agents).some(value => value.id === row.agent.agentId)) dropDelete(row.agent)
    // The turn that settings were taken during is over: they apply now.
    for (const key of afterTurn.get().keys()) {
      const [held, room, agentId] = JSON.parse(key) as [string, string, string]
      if (held === kernelId && room === roomId && !agentWorking({ kernelId, sessionId: roomId, agentId }, state)) markAfterTurn({ kernelId, sessionId: roomId, agentId }, [])
    }
    settleHides(kernelId, roomId, session, held.stateReadOrder)
    for (const [key, { roomReadOrder }] of confirmedSubstitutes) if (key.startsWith(JSON.stringify([kernelId, roomId]).slice(0, -1)) && held.stateReadOrder > roomReadOrder) confirmedSubstitutes.delete(key)
    for (const [key, before] of [...configurations]) {
      const [held, room, agentId] = JSON.parse(key) as [string, string, string]
      if (held !== kernelId || room !== roomId) continue
      const agent = { kernelId, sessionId: roomId, agentId }
      if (!records(session.agents).some(value => value.id === agentId)) continue
      configurationSources.set(key, session)
      if (JSON.stringify(rememberConfiguration(agent, session)) !== JSON.stringify(before)) configurationChanges.update(() => agent)
    }
  })
  const service: PromptService = {
    configurationSnapshot(agent) {
      const state = record(record(heldState(agent.kernelId, agent.sessionId)?.SessionState)?.session)
      const key = configurationKey(agent)
      if (state && records(state.agents).some(value => value.id === agent.agentId) && configurationSources.get(key) !== state) {
        configurationSources.set(key, state)
        return rememberConfiguration(agent, state)
      }
      return configurations.get(key) ?? null
    },
    async configuration(agent, fresh = false) {
      const startedAt = ++readClock
      return use(agent.kernelId, async link => {
        const borrowed = await lentOnceAttached(link, agent.sessionId)
        if (borrowed) return rememberConfiguration(agent, sessionOf(borrowed.state, agent.sessionId))
        await observeConfiguration(link, agent.sessionId)
        return rememberConfiguration(agent, await session(link, agent.sessionId, fresh ? null : heldState(agent.kernelId, agent.sessionId)), fresh ? startedAt : null)
      })
    },
    setConfiguration: (agent, executionMode, permissionLevel) => changeSettings(agent, { mode: executionMode, permission: permissionLevel }, () => confirmConfiguration(agent, updateAgentConfigRequest({ sessionId: agent.sessionId, agentId: agent.agentId, executionMode, permissionLevel }), "AgentConfigUpdated")),
    updateSubstitutes: (agent, action) => use(agent.kernelId, async link => {
      const reply = await link.send<Record<string, unknown>>({ UpdateAgentSubstitutes: { session_id: agent.sessionId, agent_id: agent.agentId, action } })
      const value = record(reply.AgentConfigUpdated)
      const sessionValue = record(value?.session), agentValue = record(value?.agent)
      if (sessionValue?.id !== agent.sessionId || agentValue?.id !== agent.agentId) throw new Error("The machine did not confirm this agent’s settings. Refresh them before retrying.")
      const substitutes = readAgentSubstitutes(agentValue.substitutes)
      confirmedSubstitutes.set(configurationKey(agent), { substitutes, answeredAt: readClock, roomReadOrder: currentRoomStateReadOrder() })
      if (Array.isArray(sessionValue.agents)) rememberConfiguration(agent, sessionValue)
      configurationChanges.update(() => ({ ...agent }))
      return substitutes
    }),
    updateProfile: (agent, selection) => changeSettings(agent, { provider: selection.provider, accountProfile: selection.accountProfile, model: selection.model, effort: selection.effort, serviceTier: selection.serviceTier }, () => use(agent.kernelId, async link => {
      const linkStatus = link.status()
      const supportsTier = kernelSupportsServiceTier(linkStatus.state === "ready" ? linkStatus.protocol : null)
      if (selection.serviceTier !== undefined && !supportsTier) throw new Error("This machine needs an update before changing speed tiers.")
      const reply = await link.send<Record<string, unknown>>(updateAgentProfileRequest({
        sessionId: agent.sessionId,
        agentId: agent.agentId,
        provider: selection.provider,
        accountProfile: selection.accountProfile,
        model: selection.model,
        effort: selection.effort || null,
        clearEffort: selection.effort === "",
        ...(selection.serviceTier !== undefined ? { serviceTier: selection.serviceTier || null, clearServiceTier: selection.serviceTier === "" } : {}),
      }))
      const value = record(reply.AgentProfileUpdated)
      if (record(value?.session)?.id !== agent.sessionId || record(value?.agent)?.id !== agent.agentId) throw new Error("The machine did not confirm this agent’s settings. Refresh them before retrying.")
      configurationChanges.update(() => ({ ...agent }))
    })),
    hasActiveGoal(agent) {
      const state = record(record(heldState(agent.kernelId, agent.sessionId)?.SessionState)?.session)
      return records(state?.agent_work).some(work => isActiveGoal(work, agent))
    },
    // The chosen worktree (or one being created) and workspace show at once; a refusal, such as one during a turn, brings back where the agent is.
    setWorktree: (agent, worktree) => changeSettings(agent, { worktree: worktree.kind === "existing" ? worktree.path : newWorktreeLabel }, () => use(agent.kernelId, async link => {
      const state = await session(link, agent.sessionId), value = records(state.agents).find(value => value.id === agent.agentId)
      const workspaceId = text(value?.workspace_id) || text(state.workspace_id)
      if (!value || !workspaceId) throw new Error("The machine did not return this agent’s workspace. Refresh the Room before changing its worktree.")
      const worktreeId = worktree.kind === "existing" ? worktree.path : await (await import("../launch/create-room.js")).createWorkspaceWorktree(link, workspaceId)
      if (worktree.kind === "create") named(agent, { worktree: [newWorktreeLabel, worktreeId] })
      await confirmConfiguration(agent, updateAgentConfigRequest({ sessionId: agent.sessionId, agentId: agent.agentId, workspaceId, worktreeId }), "AgentConfigUpdated")
    })),
    setWorkspace: (agent, workspace, create) => changeSettings(agent, { workspaceId: workspace, worktree: workspace }, () => use(agent.kernelId, async link => {
      const workspaceId = create ? await (await import("../launch/create-room.js")).createWorkspaceDirectory(link, workspace) : workspace
      if (workspaceId !== workspace) named(agent, { workspaceId: [workspace, workspaceId], worktree: [workspace, workspaceId] })
      await confirmConfiguration(agent, updateAgentConfigRequest({ sessionId: agent.sessionId, agentId: agent.agentId, workspaceId, worktreeId: workspaceId }), "AgentConfigUpdated")
    })),
    deleteAgent: agent => use(agent.kernelId, async link => {
      const reply = await link.send<Record<string, unknown>>({ DestroyAgent: { session_id: agent.sessionId, agent_id: agent.agentId } })
      if (record(record(reply.AgentDestroyed)?.agent)?.id !== agent.agentId) throw new Error("The machine did not confirm deleting this agent. Refresh the Room before retrying.")
    }),
    setAgentParent: (agent, parent) => use(agent.kernelId, async link => {
      const reply = await link.send<Record<string, unknown>>(setAgentParentRequest(agent.sessionId, agent.agentId, parent?.agentId ?? null))
      const moved = record(record(reply.AgentParentChanged)?.agent)
      if (moved?.id !== agent.agentId || (text(record(moved.parent_agent_id)?.agent_id) || null) !== (parent?.agentId ?? null)) throw new Error("The machine did not confirm moving this agent. Refresh the Room before retrying.")
    }),
    hideAgent: async (agent, hidden) => {
      await changeSettings(agent, { hidden: String(hidden) }, () => use(agent.kernelId, async link => {
        const reply = await link.send<Record<string, unknown>>(hideAgentRequest(agent.sessionId, agent.agentId, hidden))
        const value = record(reply.AgentHidden), returned = record(value?.agent)
        if (record(value?.session)?.id !== agent.sessionId || returned?.id !== agent.agentId || (returned.hidden === true) !== hidden) throw new Error("The machine did not confirm hiding this agent. Refresh the Room before retrying.")
      }), { hidden: String(!hidden) })
      // Subscribers may refresh immediately, so acknowledgement must be recorded before they hear it.
      configurationChanges.update(() => ({ ...agent }))
    },
    hideSubAgents: async (agent, hidden) => {
      await use(agent.kernelId, async link => {
        const reply = await link.send<Record<string, unknown>>(hideSubAgentsRequest(agent.sessionId, agent.agentId, hidden))
        const value = record(reply.SubAgentsHidden)
        if (value?.session_id !== agent.sessionId || value?.agent_id !== agent.agentId || (value?.hidden === true) !== hidden) {
          throw new Error("The machine did not confirm hiding these sub-agents. Refresh the Room before retrying.")
        }
      })
      configurationChanges.update(() => ({ ...agent }))
    },
    afterTurn,
    appliesAfterTurn: (agent, field) => afterTurn.get().get(configurationKey(agent))?.has(field) === true,
    pendingDeletes,
    queueChanges,
    pendingSpawns,
    deleteAgentWithUndo(agent) {
      dropDelete(agent)
      settingRefusals.update(rows => rows.some(row => sameAgent(row.agent, agent)) ? rows.filter(row => !sameAgent(row.agent, agent)) : rows)
      pendingDeletes.update(rows => [...rows, { agent, sendsAtMs: Date.now() + deleteUndoMs, sent: false }])
      deleteTimers.set(configurationKey(agent), schedule(() => {
        deleteTimers.delete(configurationKey(agent))
        pendingDeletes.update(rows => rows.map(row => sameAgent(row.agent, agent) ? { ...row, sent: true } : row))
        // The kernel took it: the agent leaves the Room's state, so nothing is left to show. A refusal brings it back and says so.
        void service.deleteAgent(agent).then(() => { if (!agentListed(agent)) dropDelete(agent) }, () => {
          dropDelete(agent)
          settingRefusals.update(rows => [...rows.filter(row => !sameAgent(row.agent, agent)), { agent, field: "deleted", stays: "false" }])
        })
      }, deleteUndoMs))
    },
    undoDelete(agent) { if (pendingDeletes.get().some(row => sameAgent(row.agent, agent) && !row.sent)) dropDelete(agent) },
    removedNow: agent => pendingDeletes.get().some(row => sameAgent(row.agent, agent)),
    hiddenNow(agent, reported) {
      const pending = pendingSettings.get().get(configurationKey(agent))?.get("hidden")
      return pending ? pending.value === "true" : reported
    },
    // The new agent shows at once; the kernel's agent takes its place once the Room's state lists it (or at once when no Room is held).
    spawnAgent: async room => {
      const seq = ++spawnSeq, mine = (row: { readonly seq: number }) => row.seq === seq
      pendingSpawns.update(rows => [...rows.filter(row => !(sameRoom(row.room, room) && row.failed)), { room, seq, failed: false }])
      try {
        const created = await use(room.kernelId, async link => {
          const reply = await link.send<Record<string, unknown>>(spawnAgentRequest(room.sessionId, null))
          const agent = record(record(reply.AgentSpawned)?.agent), agentId = text(agent?.id)
          if (!agentId || (agent?.session_id !== undefined && agent.session_id !== room.sessionId)) throw new Error("The machine did not return the created agent. Refresh the Room before trying again.")
          configurationChanges.update(() => ({ ...room }))
          return { ...room, agentId }
        })
        // With no view of the Room the row ends here. A view keeps it with the agent's id until the Room's next state, even one that
        // already lists the agent (its event can come before this answer): the view hands its selection from the row to the agent.
        const viewed = heldState(room.kernelId, room.sessionId) !== null
        pendingSpawns.update(rows => viewed ? rows.map(row => mine(row) ? { ...row, agentId: created.agentId } : row) : rows.filter(row => !mine(row)))
        return created
      } catch (error) {
        pendingSpawns.update(rows => rows.map(row => mine(row) ? { ...row, failed: true, error: error instanceof Error ? error.message : String(error) } : row))
        throw error
      }
    },
    // The chosen machine shows as moving at once (a cancel shows the held move gone); the kernel's state settles it, and a refusal
    // brings back where the agent runs, said in its pane.
    moveAgent: async (agent, destination) => {
      let outcome: "moved" | "waiting" | "cancelled" = "moved"
      await changeSettings(agent, { move: destination ?? "" }, async () => { outcome = await sendMove(agent, destination) }, { move: configurations.get(configurationKey(agent))?.workerKernelId ?? "" })
      return outcome
    },
    cancelMove: agent => changeSettings(agent, { move: cancelledMove }, async () => {
      const flight = moveFlights.get(configurationKey(agent))
      if (flight) { flight.cancelled = true; await flight.settled }
      // What the kernel holds now is aborted: the move just sent, or an earlier failed one (a retry that was fenced reuses it, and its
      // target binding and fence stay held until it is aborted). With no move held there is nothing to abort.
      await use(agent.kernelId, async link => {
        if (readAgentMove((await agentRecord(link, agent)).agent_move)) await cancelHeldMove(link, agent)
        configurationChanges.update(() => ({ ...agent }))
      })
    }, { move: "held" }),
    configurationChanges,
    pendingSettings,
    withPendingSettings(agent, configuration) {
      const held = pendingSettings.get().get(configurationKey(agent))
      if (!held) return configuration
      const chosen: Record<string, unknown> = Object.fromEntries([...held].filter(([field]) => isConfigured(field)).map(([field, pending]) => [field, pending.value]))
      const move = held.get("move")
      if (move) chosen.move = move.value === cancelledMove ? null : { destination: (move.value || null) as KernelId | null, state: "moving" }
      return { ...configuration, ...chosen } as PromptAgentConfiguration
    },
    settingRefusals,
    dismissSettingRefusal: agent => settingRefusals.update(rows => rows.some(row => sameAgent(row.agent, agent)) ? rows.filter(row => !sameAgent(row.agent, agent)) : rows),
    pending,
    stagePending(agent, prompt, attachments, attachmentSizes, cancel) {
      if (promptSchedule(prompt)) return null
      const localId = `prompt-${Date.now()}-${++sequence}`
      const sentAtMs = Date.now()
      pending.update(rows => [...rows, { id: localId, agent, text: prompt, attachments, ...(attachmentSizes ? { attachmentSizes } : {}), ...(cancel ? { cancel } : {}), state: "waiting", sentAtMs }])
      return {
        id: localId,
        release: () => { pending.update(rows => rows.some(row => row.id === localId) ? rows.filter(row => row.id !== localId) : rows) },
      }
    },
    failures,
    fail: failure => failures.update(rows => {
      const held = rows.find(row => sameFailureSlot(row, failure.agent, failure.action))
      // A repeated read of the same problem leaves the notice, and every pane that shows it, untouched.
      if (held && JSON.stringify([held.cause, held.kernelName]) === JSON.stringify([failure.cause, failure.kernelName])) return rows
      return [...rows.filter(row => row !== held), failure]
    }),
    dismissFailure: (agent, action) => failures.update(rows => rows.some(row => sameFailureSlot(row, agent, action)) ? rows.filter(row => !sameFailureSlot(row, agent, action)) : rows),
    creationIssues,
    pauseGoal: (agent, goal) => goal
      ? (async () => {
          const ref = validateGoalRef(goal, "pausing")
          await service.submit({ kind: "agent", source: "explicit", agent }, `/goal pause ${ref.id} ${ref.revision}`, [])
        })()
      : use(agent.kernelId, async link => {
          const state = await session(link, agent.sessionId)
          const tasks = records(state.agent_work).filter(work => isActiveGoal(work, agent))
          if (tasks.length !== 1) throw new Error(tasks.length ? "This agent has more than one active goal. Choose a goal in the Room before pausing it." : "This agent has no active goal to pause.")
          const task = tasks[0]!, id = text(record(task.goal)?.id), revision = task.revision
          if (!id || /\s/.test(id) || typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 0) throw new Error("The machine did not return this goal’s id and revision. Refresh the Room before pausing it.")
          await service.submit({ kind: "agent", source: "explicit", agent }, `/goal pause ${id} ${revision}`, [])
        }),
    resumeGoal: async (agent, goal) => {
      const ref = validateGoalRef(goal, "resuming")
      await service.submit({ kind: "agent", source: "explicit", agent }, `/goal resume ${ref.id} ${ref.revision}`, [])
    },
    editGoal: async (agent, goal, objective) => {
      const ref = validateGoalRef(goal, "editing")
      const next = objective.trim()
      if (!next) throw new Error("Enter a goal objective before saving.")
      await service.submit({ kind: "agent", source: "explicit", agent }, `/goal edit ${ref.id} ${ref.revision} ${next}`, [])
    },
    cancelGoal: async (agent, goal) => {
      const ref = validateGoalRef(goal, "cancelling")
      await service.submit({ kind: "agent", source: "explicit", agent }, `/goal cancel ${ref.id} ${ref.revision}`, [])
    },
    stop: (agent, scope) => use(agent.kernelId, link => attached(link, agent.sessionId, async attachmentId => {
      const starting = startingRow(pending.get(), agent)
      let { active, ends } = await stopStanding(link, agent)
      // The turn started while the Room was being read: the read has not seen it yet.
      if (starting && !active && startingRow(pending.get(), agent)?.id !== starting.id) ({ active, ends } = await stopStanding(link, agent))
      // From protocol 1024 the kernel checks the approved list itself as it cancels, which closes the gap between this read and the Stop.
      // A turn-only Stop names no list: the kernel then cancels just the fenced turn and never compares or ends what the agent waits on.
      const status = link.status()
      const checked = status.state === "ready" && supportsStopScope(status.protocol) && !scope.turnOnly
      const cancel = { session_id: agent.sessionId, attachment_id: attachmentId, target_agent_id: agent.agentId, ...(checked ? { expected_stop_ends: scope.ends.map(end => ({ kind: end.kind, label: end.label })) } : {}) }
      const changed = (reply: Record<string, unknown>) => {
        const refusal = scopeChanged(reply, agent)
        if (refusal) throw refusal
      }
      const start = active ? undefined : startingRow(pending.get(), agent)
      if (start) {
        if (!scope.turn || !sameStopEnds(ends, scope.ends)) throw new StopScopeChanged({ turn: true, ends })
        return stopStart(link, agent, start.id, scope, cancel)
      }
      const dropCancelled = (promptId: string | null) => {
        if (promptId) pending.update(rows => rows.some(row => row.promptId === promptId) ? rows.filter(row => row.promptId !== promptId) : rows)
      }
      if (!active) {
        // The turn is over and nothing waits: there is nothing left to stop.
        if (ends.length === 0) return { startedNext: false, cancelledPromptId: null }
        // An unfenced Stop ends every parked task of the agent, so it goes only when the kernel lists exactly what the person approved.
        if (!sameStopEnds(ends, scope.ends)) throw new StopScopeChanged({ turn: false, ends })
        const reply = await link.send<Record<string, unknown>>({ CancelActivePrompt: cancel }, { timeoutMs: stopRequestTimeoutMs })
        changed(reply)
        if (record(record(reply.AgentTaskUpdated)?.task)?.agent_id === agent.agentId || record(reply.NothingToStop)?.agent_id === agent.agentId) return { startedNext: false, cancelledPromptId: null }
        // Below 1024, a turn that started after the read: the kernel cancelled it instead, and the receipt says so.
        const turn = cancelledTurn(reply, agent)
        if (!turn) throw stopNotConfirmed()
        dropCancelled(turn.cancelledPromptId)
        return turn
      }
      if (!scope.turn) throw new StopScopeChanged({ turn: true, ends })
      // The id fences the Stop to this turn and lets a lost answer be read back from the kernel.
      const reply = await link.send<Record<string, unknown>>({ CancelActivePrompt: { ...cancel, expected_prompt_id: active.id } }, { timeoutMs: stopRequestTimeoutMs }).catch(error => { throw refusedByKernel(error) ? error : new StopUnconfirmed(active.id, error) })
      changed(reply)
      const turn = cancelledTurn(reply, agent)
      if (!turn) throw stopNotConfirmed()
      dropCancelled(turn.cancelledPromptId)
      return turn
    })),
    stopSubAgent: (agent, expectedPromptId) => use(agent.kernelId, link => attached(link, agent.sessionId, async attachmentId =>
      stopReceipt(await link.send<Record<string, unknown>>({ CancelActivePrompt: { session_id: agent.sessionId, attachment_id: attachmentId, target_agent_id: agent.agentId, expected_prompt_id: expectedPromptId } }, { timeoutMs: stopRequestTimeoutMs }), agent))),
    activePrompt: agent => use(agent.kernelId, link => activePrompt(link, agent)),
    async prepare(target) {
      const room = target.kind === "workflowNode" ? target.node : target.kind === "agent" || target.kind === "roomDefault" ? target.agent : null
      return room ? use(room.kernelId, link => attached(link, room.sessionId, async attachmentId => ({ link, attachmentId }))) : null
    },
    async submit(target, prompt, attachments, dispatched, selections = [], stagedPendingId, attachmentSizes, notify) {
      const dropStaged = () => {
        if (stagedPendingId) pending.update(rows => rows.some(row => row.id === stagedPendingId) ? rows.filter(row => row.id !== stagedPendingId) : rows)
      }
      if (target.kind === "none" || target.kind === "newRoom") { dropStaged(); return Promise.reject(new Error("Choose an agent or create a Room before sending.")) }
      if (!prompt.trim() && attachments.length === 0) { dropStaged(); return Promise.reject(new Error("Write a prompt or attach a file first.")) }
      const schedule = promptSchedule(prompt)
      // `$name` is resolved by the kernel's Skills service, never by the plain prompt path.
      const skilled = selections.length > 0 || hasSkillReferences(prompt)
      if (skilled && schedule) { dropStaged(); return Promise.reject(new Error("Scheduled prompts cannot use skills. Remove the $skill or send a normal prompt.")) }
      if (schedule && attachments.length) { dropStaged(); return Promise.reject(new Error("Scheduled prompts cannot include attachments. Remove them or send a normal prompt.")) }
      const room = target.kind === "workflowNode" ? target.node : target.agent
      return use(room.kernelId, async (openedLink, openedFeed, opened) => {
        let link = openedLink, feed = openedFeed
        const agentId = target.kind === "workflowNode" ? await (await wf()).nodeAgent(link, target.node, session) : target.agent.agentId
        if (!agentId) { dropStaged(); throw new Error("This target has no agent in the Room. Select another target.") }
        if (schedule) {
          dropStaged()
          dispatched?.()
          const reply = await link.send<Record<string, unknown>>({ CreateAgentTrigger: { session_id: room.sessionId, agent_id: agentId, ...schedule } })
          const created = record(reply.AgentTriggerCreated), returned = record(created?.trigger)
          if (record(created?.session)?.id !== room.sessionId || !text(returned?.id) || returned?.agent_id !== agentId) throw new Error("The machine did not confirm this scheduled prompt. Your draft is kept; check the Room before retrying.")
          return
        }
        const localId = stagedPendingId ?? `prompt-${Date.now()}-${++sequence}`
        let keepAccepted = false
        let currentConnection = opened
        const startedAtMs = Date.now()
        // A link whose last attempt failed is not up either: the prompt waits for a replacement, or for the evidence that ends the wait.
        const down = linkDown(link.status()) || link.status().state === "unreachable"
        pending.update(rows => {
          const existing = stagedPendingId ? rows.find(row => row.id === localId) : undefined
          const sizes = attachmentSizes ?? existing?.attachmentSizes
          const nextRow: PendingUserPrompt = {
            id: localId,
            agent: { ...room, agentId },
            text: prompt,
            attachments,
            ...(sizes ? { attachmentSizes: sizes } : {}),
            state: down ? "waiting" : "sending",
            sentAtMs: existing?.sentAtMs ?? startedAtMs,
          }
          return existing ? rows.map(row => row.id === localId ? nextRow : row) : [...rows, nextRow]
        })
        const waitForReadyLink = async () => {
          const ready = await linkReady(room.kernelId, currentConnection)
          currentConnection = ready; link = ready.link; feed = ready.feed
          pending.update(rows => rows.map(row => row.id === localId ? { ...row, state: "sending" } : row))
        }
        const sendOnce = async (onDispatch: () => void) => {
          await attached(link, room.sessionId, async attachmentId => {
            if (/^\/sudo(?:\s|$)/.test(prompt.trim())) await waitFor(feed, passkeyFeedWaitMs)
            onDispatch()
            const notice = notify ? { notify } : {}
            const reply = await (skilled
              ? (await import("../skills/skills-service.js")).submitWithSkills(link, { action: "submit", ...notice, session_id: room.sessionId, attachment_id: attachmentId, target_agent_id: agentId, prompt, attachments: [...attachments], selections: [...selections] })
              : link.send<Record<string, unknown>>({ SubmitPrompt: { ...notice, session_id: room.sessionId, attachment_id: attachmentId, target_agent_id: agentId, prompt, attachments } }, { expectedFailure: (_message, code) => code === "attachment_not_found" }))
            const submitted = record(reply.PromptSubmitted), outcome = record(submitted?.outcome)
            const started = record(outcome?.Started), queued = record(outcome?.Queued)
            const acceptedPrompt = record((started ?? queued)?.prompt)
            if (submitted && (submitted.session_id !== room.sessionId || !text(acceptedPrompt?.id))) throw new Error("The machine did not confirm this prompt for its Room. Your draft is kept; check the Room before retrying.")
            // The person's own words stay on screen until the Room shows them (the started turn, or the queue entry), so the prompt never vanishes in between.
            if ((started || queued) && text(acceptedPrompt?.id)) {
              keepAccepted = true
              const answeredRoomReadOrder = currentRoomStateReadOrder()
              stoppedStarts.get(localId)?.({ promptId: text(acceptedPrompt?.id), queued: !started })
              pending.update(rows => rows.map(row => row.id === localId ? { ...row, state: started ? "accepted" : "queued", promptId: text(acceptedPrompt?.id), answeredRoomReadOrder } : row))
              const expiry = setTimeout(() => { expiries.delete(expiry); pending.update(rows => rows.filter(row => row.id !== localId)) }, acceptedRowLifetimeMs)
              expiry.unref?.()
              expiries.add(expiry)
            }
            if (!submitted) {
              // Kernel-native /goal commands return their own product result.
              const commandSession = record(record(reply.SessionState)?.session)
              const task = record(reply.AgentWorkUpdated)
              if (!prompt.trimStart().startsWith("/") || (commandSession?.id !== room.sessionId && task?.session_id !== room.sessionId)) throw new Error("The machine did not confirm this prompt. Your draft is kept; check the Room before retrying.")
            }
          })
        }
        const deliver = async () => {
          let submitDispatched = false
          try {
            await sendOnce(() => { submitDispatched = true; dispatched?.() })
          } catch (error) {
            // If the link dropped before SubmitPrompt left (or the relay proved the daemon was not connected),
            // wait visibly as "sending" until reconnect and deliver once instead of bouncing the draft back.
            const statusNow = link.status().state
            const recoverableGap = !down
              && !refusedByKernel(error)
              && (!submitDispatched || targetNotConnected(error))
              && statusNow !== "access-expired"
              && statusNow !== "needs-update"
              && Date.now() - startedAtMs < actionPatienceMs
            if (!recoverableGap) throw error
            // Give a queued transport-loss microtask a chance to move link.status() off "ready".
            if (link.status().state === "ready") await Promise.resolve()
            if (link.status().state === "ready") throw error
            pending.update(rows => rows.map(row => row.id === localId ? { ...row, state: "waiting" } : row))
            await waitForReadyLink()
            await sendOnce(() => { dispatched?.() })
          }
        }
        try {
          // Sent while the link is down: the prompt waits, said unsent, and goes once the link is back instead of failing into the Prompt bar.
          if (down) await waitForReadyLink()
          await deliver()
        } catch (error) {
          stoppedStarts.get(localId)?.(refusedByKernel(error) ? "refused" : "unknown")
          throw error
        } finally {
          if (!keepAccepted) pending.update(rows => rows.filter(row => row.id !== localId))
          stoppedStarts.get(localId)?.("refused")
          stoppedStarts.delete(localId)
        }
      }).catch(error => {
        dropStaged()
        throw error
      })
    },
    roomSetup: kernelId => use(kernelId, readRoomSetup),
    worktrees: (kernelId, workspace) => use(kernelId, link => listRoomWorktrees(link, workspace)),
    roomName: (kernelId, workspace) => use(kernelId, link => suggestRoomName(link, workspace)),
    workspaceSuggestions(kernelId, query) {
      return use(kernelId, async link => {
        const reply = await link.send<Record<string, unknown>>({ SearchWorkspaceDirectories: { query, limit: 20 } })
        const directories = record(reply.WorkspaceDirectoriesSearched)?.directories
        if (!Array.isArray(directories) || !directories.every(path => typeof path === "string" && path.trim())) throw new Error("The machine did not return directory suggestions. Try Workspace again.")
        return directories as string[]
      })
    },
    collaborators: () => collaboration?.crossAccountInvites ? collaboration.people() : Promise.resolve([]),
    canInviteByLink: collaboration?.crossAccountInvites === true,
    inviteLink: (kernelId, request, origin) => use(kernelId, async link => (await import("../room/room-invite-link.js")).createRoomInviteLink(link, collaboration, request, origin)),
    roomSlices(kernelId) { return use(kernelId, async link => (await import("../launch/new-room-slices.js")).readRoomSlices(await link.send({ ListSlices: null }))) },
    createRoom(kernelId, options, progress) {
      return use(kernelId, async link => {
        const { created, agent, issues, options: prepared } = await (await import("../launch/create-room.js")).createRoom(link, options, progress, collaboration)
        if (issues.length > 0) creationIssues.update(current => ({ ...current, [JSON.stringify([kernelId, created.id])]: issues.join("\n") }))
        // The reply names the Room and its first agent, so its window can be drawn before the Room list or an attachment has it.
        const read = readRoomSnapshot({ SessionState: { session: { ...created, agents: [agent] }, agent_activity: {} } }, text(created?.id))
        // The agent shows the choices it was created with from its first frame; the kernel's own state confirms them.
        const listing = { ...read, agents: read.agents.map(listed => ({ ...listed, provider: options.provider, model: options.model, effort: options.effort, mode: options.mode, permission: options.permission })) }
        return { kernelId, sessionId: text(created?.id), agentId: text(agent?.id), title: listing.title, listing, options: prepared, projectId: text(created?.project_id) }
      })
    },
    workflowNodes: (room, workflowId) => use(room.kernelId, async link => (await wf()).workflowNodes(link, room.sessionId, workflowId)),
    queue(agent) {
      return use(agent.kernelId, async link => {
        const state = await session(link, agent.sessionId)
        return records(record(record(state.prompt_states)?.[agent.agentId])?.queued_prompts).map(item => ({ id: text(item.id), prompt: text(item.prompt) }))
      })
    },
    updateQueued: (agent, promptId, prompt) => changeQueue(agent, promptId, "edit", async () => queueCommand(agent, "UpdateQueuedPrompt", promptId, await editedPrompt(agent, promptId, prompt)), prompt),
    cancelQueued: (agent, promptId) => changeQueue(agent, promptId, "cancel", async () => {
      await queueCommand(agent, "CancelQueuedPrompt", promptId)
      pending.update(rows => rows.some(row => row.promptId === promptId) ? rows.filter(row => row.promptId !== promptId) : rows)
    }),
    shown: ids => pending.update(rows => rows.some(row => ids.includes(row.id)) ? rows.filter(row => !ids.includes(row.id)) : rows),
    sendQueued: (agent, promptId) => changeQueue(agent, promptId, "steer", async () => {
      const outcome = await queueCommand(agent, "SteerQueuedPrompt", promptId)
      if (outcome === undefined) pending.update(rows => rows.some(row => row.promptId === promptId) ? rows.filter(row => row.promptId !== promptId) : rows)
      return outcome
    }),
    async close() {
      for (const cancel of deleteTimers.values()) cancel()
      deleteTimers.clear()
      configurations.clear(); configurationSources.clear()
      closed = true
      stopRooms()
      for (const cancel of [...linkWaits]) cancel()
      for (const expiry of expiries) clearTimeout(expiry)
      expiries.clear()
      pending.update(() => [])
      failures.update(() => [])
      for (const { stop } of connections.values()) stop()
      const links = new Set([...connections.values()].map(({ link }) => link))
      for (const link of retirements.values()) links.add(link)
      for (const [key, entry] of attachments) void forget(key, entry)
      attachments.clear()
      let drainTimer: ReturnType<typeof setTimeout> | undefined
      try {
        await Promise.race([
          Promise.all(retirements.keys()),
          new Promise<void>(resolve => { drainTimer = setTimeout(resolve, promptShutdownDrainMs) }),
        ])
      } finally { clearTimeout(drainTimer) }
      await Promise.all([...links].map(link => link.close()))
      connections.clear()
    },
  }
  return service
}
let sequence = 0

/** The agent's goal work that still runs: a paused, completed or cancelled goal is not paused again and does not count as active. */
const isActiveGoal = (work: Record<string, unknown>, agent: AgentRef) =>
  work.agent_id === agent.agentId && ["working", "waiting", "blocked"].includes(text(work.state)) && record(work.goal) !== null && record(work.goal)?.paused !== true
function validateGoalRef(goal: { readonly id: string; readonly revision: number }, action: string): { readonly id: string; readonly revision: number } {
  const id = goal.id.trim()
  if (!id || /\s/.test(id) || typeof goal.revision !== "number" || !Number.isSafeInteger(goal.revision) || goal.revision < 0) {
    throw new Error(`The machine did not return this goal’s id and revision. Refresh the Room before ${action} it.`)
  }
  return { id, revision: goal.revision }
}
const sameAgent = (left: AgentRef, right: AgentRef) => left.kernelId === right.kernelId && left.sessionId === right.sessionId && left.agentId === right.agentId
const sameFailureSlot = (row: PromptFailure, agent: AgentRef, action?: PromptFailure["action"]) => sameAgent(row.agent, agent) && (action === undefined || row.action === action)

async function waitFor(signal: Promise<void>, ms: number): Promise<void> {
  let timer: ReturnType<typeof setTimeout> | undefined
  await Promise.race([signal, new Promise<void>(resolve => { timer = setTimeout(resolve, ms) })])
  clearTimeout(timer)
}
