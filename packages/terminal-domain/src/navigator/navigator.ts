// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Navigator service: keeps the `kernels`, `rooms` and `agents` stores true to
// what each kernel reports. It reaches kernels only through the control plane's
// KernelDirectory and the KernelLink port, so it runs the same over Chariox
// Cloud or without it.
//
// One link per kernel that may be reachable, shared with the Prompt bar and every
// Room and workflow view of that kernel. A kernel whose connection fails is
// opened again after a growing pause, so a restarting kernel comes back by
// itself. Unread marks are never set here: they are read from the kernel's
// snapshot, and clearing one means telling the kernel and reading it again.
import { startKernelMachineAcquisition, type KernelMachineAcquisition } from "../machine-acquisition/kernel-machine-acquisition.js"
import { startKernelBrowserH264, type KernelBrowserH264 } from "../browser-video/kernel-browser-h264.js"
import { startKernelUsageLimitResume, type KernelUsageLimitResume } from "../usage-limit/kernel-usage-limit-resume.js"
import { startKernelToolLoading, type KernelToolLoading } from "../tool-loading/kernel-tool-loading.js"
import type { KernelDictation } from "../dictation/kernel-dictation.js"
import type { AgentRef } from "../prompt-target.js"
import { whenKernelReady } from "./kernel-action.js"
import { deleteUndoMs, promptStarting, startPromptService, StopScopeChanged, StopUnconfirmed, type HeldRoom, type PromptService, type PromptAgentConfiguration } from "../prompt/prompt-service.js"
import { readStopEnds, startStopTurns, type StopEnds, type StopTurns } from "../prompt/stop-turns.js"
import { promptFailureCause, promptFailureEndsWithConnection, type PromptFailure } from "../prompt/prompt-failure.js"
import type { SkillCatalogEvent } from "../requests/skills-v2-requests.js"
import { startRoomSession, type RoomListing, type RoomSession, type RoomViewSnapshot } from "../room/room-session.js"
import type { Collaboration, KernelDirectory, PendingKernelRemoval } from "../control-plane/control-plane.js"
import { readCompletePublicSnapshot, type InventorySessionSource, type ProjectSource, type PublicSnapshot } from "../inventory/public-snapshot.js"
import { applyConfirmedChange, applyRowsChanged, readRowsChanged, type RowsChange } from "../inventory/rows-delta.js"
import { announcesMissedEvents, announcesUnlock, deviceLockedIn, KernelRefusal, refusedByKernel, withheldByDeviceLock, type KernelRequest, type KernelEventRecord, type KernelId, type KernelLink, type KernelLinkStatus, type KernelSendOptions } from "../platform/kernel-link.js"
import { pageVisibility, shareKernelLinks, type LinkLiveness, type LinkVisibility } from "../platform/shared-kernel-links.js"
import { kernelLinkRetryDelaysMs, withRetryJitter } from "@chariox/kernel-transport/retry-delays"
import { acknowledgeAgentOutputSeenRequest } from "@chariox/kernel-transport/agent-output"
import { roomPinRequest } from "../requests/room-pin.js"
import { projectPinRequest } from "../requests/project-pin.js"
import { roomChangeRequest, type RoomChange } from "../requests/room-lifecycle.js"
import { createStore, type Store } from "../store.js"
import type { LaunchCatalogScope } from "../launch/launch-data.js"
import { registeredProviders, setProviderRegistry, type ProviderRegistryEntry } from "../launch/provider-catalog.js"
import { automaticKernelRetryDelay, kernelIsDormant, kernelRetryPolicy } from "./kernel-retry-policy.js"
import { variantPayload } from "../platform/kernel-response.js"
import { answerWaitMs, boundedSend } from "./bounded-send.js"
import { startWorkflowActions, type WorkflowActions } from "./workflow-actions.js"
import { startLaunchReader, type LaunchReader } from "./launch-reader.js"
import { applyLaunch, applyLaunchProjects, applyLaunchTarget, launchOf, noLaunch, type KernelLaunch, type LaunchState } from "./launch-store.js"
import { agentsOfRoom, applySnapshot as applyAgents, forgetKernelAgents, noAgents, type AgentsState } from "./agents-store.js"
import {
  applyAssistantResult as applyAssistantStateResult,
  applyAssistantResultToList,
  applyDefaultClearedResult,
  applyDefaultClearedSnapshot,
  applySnapshot as applyAssistants,
  forgetKernelAssistants,
  forgetKernelDefaultCleared,
  noAssistantDefaultCleared,
  noAssistants,
  type AssistantDefaultClearedState,
  type AssistantsState,
} from "./assistants-store.js"
import type { AssistantView } from "../assistants/assistants.js"
import type { AssistantsResult } from "../requests/assistants.js"
import { agentStatusOnKernel } from "../agent-status.js"
import { agentWorkingKey, applyVisibleWorkingAndOffline, shouldReleaseOnAssistantResult, shouldReleaseOnOpenRoomState, shouldReleaseOnRowDelta, shouldReleaseOnSnapshot, type AcceptedWorkingHold } from "./prompt-working-hold.js"
import { advanceConnectivity, applyDirectory, applyLinkStatus, applyMachineNames, applyMachinePresence, applyObservedMachineName, applyRemoteProtocols, kernelCameBack, kernelConnectivity, kernelPresenceValue, lostRecently, noKernels, rememberedPresence, withRememberedStops, type KernelsState } from "./kernels-store.js"
import { startMachinesReader, type MachinesReader } from "./machines-reader.js"
import { applyMachines, approveMachineRequest, carryMachine, expireCarried, forgetMachineRequest, listMachinesRequest, machineKernelProtocols, nextCarriedExpiry, noMachines, offlineMachines, onlineMachineIds, readMachines, withoutMachine, type MachinesPayload, type MachinesState } from "./machines-store.js"
import { applySnapshot as applyRooms, forgetKernelRooms, markRoomListFailed, noRooms, pinnedOf, roomsOf, withPinned, type StarTarget, type RoomsState } from "./rooms-store.js"
import { applyAccounts, forgetKernelAccounts, noAccountIdentities, type AccountIdentities } from "./account-identities.js"
import type { DataStore } from "../data/store.js"
import type { Resource } from "../data/resource.js"
import { startKernelResourceFeed, type FeedParams, type FeedWatcher, type KernelResourceFeed } from "../data/kernel-feed.js"
import { kernelsResource, type RememberedKernelEntry, launchCatalogResource, pendingKernelRemovalsResource, roomListResource, roomViewResource } from "../data/resources.js"
import { startKernelInventoryStore, type KernelInventoryStore } from "./kernel-inventory-store.js"
import { isKernelAwayMessage } from "../failure/plain-kernel-failure.js"
import { clearKernelTargetAway } from "@chariox/kernel-transport/kernel-target-away"

export type DirectoryPhase =
  | { readonly state: "loading" }
  | { readonly state: "ready" }
  /** The kernel list stays as last read; the Navigator reads it again by itself. */
  | { readonly state: "failed"; readonly reason: string }

export type AcknowledgeResult =
  | { readonly acknowledged: true }
  | { readonly acknowledged: false; readonly reason: string }

export type KernelChangeResult =
  | { readonly changed: true }
  | { readonly changed: false; readonly reason: string }

/** How long a read of the launch defaults or worktrees counts as current. */
export const launchFreshMs = 30_000
/** A Room view is remembered at most this often while it changes. */
const roomViewSaveGapMs = 500
/**
 * How long a closed Room window's session stays attached (W-R1). Each detach waits its turn on the kernel's command queue for the
 * Room, which a busy Room keeps for seconds, so a Room opened again soon after its window closed takes the session back instead of
 * detaching and attaching again.
 */
export const roomLingerMs = 60_000

export interface NavigatorDeps {
  /** What the client remembers of the kernels, their Room lists, Room views and launch data; without it nothing is remembered. */
  readonly data?: DataStore
  readonly directory: KernelDirectory
  readonly collaboration?: Collaboration
  readonly openKernelLink: (kernelId: KernelId) => KernelLink
  /** Pauses before opening a failed link again; the last one repeats. */
  readonly retryDelaysMs?: readonly number[]
  /** What a pause becomes once spread out so that links that failed together do not retry together; the default adds up to a quarter. */
  readonly jitter?: (delayMs: number) => number
  readonly schedule?: (run: () => void, delayMs: number) => () => void
  readonly now?: () => number
  /** How a link checks that it is alive; the default finds a silent cut in under 3 s. */
  readonly liveness?: LinkLiveness
  /** Whether the person can see the page; the Room lists are not read for a page nobody sees. The default is the browser page, when there is one. */
  readonly visibility?: LinkVisibility
}

export interface Navigator {
  readonly prompts: PromptService
  /** Stops pressed and not yet seen through; they outlive the view that pressed them. */
  readonly stops: StopTurns
  readonly dictation: KernelDictation
  /** The "ask before agents use other machines" setting of each kernel. */
  readonly machineAcquisition: KernelMachineAcquisition
  readonly usageLimitResume: KernelUsageLimitResume
  readonly toolLoading: KernelToolLoading
  readonly browserH264: KernelBrowserH264

  readonly kernels: Store<KernelsState>
  /** Which machines are online, reconnecting or offline, as one connected kernel says. */
  readonly machines: Store<MachinesState>
  /** Removes an offline machine from the kernel's list; it shows as pending if it connects again. */
  forgetMachine(machineId: string): Promise<KernelChangeResult>
  readonly rooms: Store<RoomsState>
  readonly agents: Store<AgentsState>
  readonly assistants: Store<AssistantsState>
  readonly assistantDefaultCleared?: Store<AssistantDefaultClearedState>
  applyAssistantResult(kernelId: KernelId, result: AssistantsResult): void
  readonly directoryPhase: Store<DirectoryPhase>
  /** Resolves when the kernel list has been read again (after any read already running), so a kernel added since is listed or definitely absent. */
  refreshDirectory(): Promise<void>
  /** What a New Room needs from each kernel; fills in as the kernels answer. */
  readonly launch: Store<LaunchState>
  /** Reads what a New Room needs from the kernel (defaults, catalog with accounts, worktrees) once its link is ready, and follows its changes; defaults and worktrees read less than `launchFreshMs` ago are not read again. */
  /** Ask for a kernel's launch defaults and provider catalog now; `force` bypasses backoff when opened by the user. */
  warmLaunch(kernelId: KernelId, scope?: LaunchCatalogScope, workspaceId?: string, options?: { readonly force?: boolean }): void
  /** A person chose this kernel: try it even when directory presence is stale. */
  reconnectKernel(kernelId: KernelId): void
  rememberAgentConfiguration(agent: AgentRef, config: PromptAgentConfiguration): void
  readonly accountIdentities: Store<AccountIdentities>
  /** Resolves when the kernel has confirmed the mark is cleared and its list is read again. */
  acknowledgeAgentOutputSeen(kernelId: KernelId, roomId: string, agentId: string): Promise<AcknowledgeResult>
  /**
   * Renames, archives or deletes a Room. The Room list shows the change at once (UI-OPTIMISTIC-01) and every window of an archived or
   * deleted Room goes; it resolves once the kernel has answered, and a refusal brings the Room back as the kernel has it.
   */
  changeRoom(kernelId: KernelId, roomId: string, change: RoomChange): Promise<KernelChangeResult>
  /** Deletes a Room with Undo: it leaves at once, and the kernel (which has no undelete) is asked only once Undo has passed. */
  deleteRoomWithUndo(kernelId: KernelId, roomId: string): void
  undoRoomDelete(kernelId: KernelId, roomId: string): void
  /** Room deletes in their Undo time, with the name the Room had. */
  readonly pendingRoomDeletes: Store<readonly { readonly kernelId: KernelId; readonly roomId: string; readonly title: string }[]>
  /** A Room change the kernel refused, in product words, for the shell's notice; null when there is none. */
  readonly roomNotice: Store<string | null>
  /** Called once the kernel has confirmed that it archived or deleted a Room, so every window of that Room can go. */
  onRoomRemoved(listener: (kernelId: KernelId, roomId: string) => void): () => void
  /** Called for every Skills change the kernel announces on a Room's session (the catalog changed, or a skill was loaded into a turn). */
  onSkillsChanged(listener: (kernelId: KernelId, change: SkillCatalogEvent) => void): () => void
  /** Pins a Project to the top of the Sidebar, or unpins it; the pin is the kernel's, so every client sees it. The star shows at once and goes back only if the kernel refuses. */
  pinProject(kernelId: KernelId, projectId: string, pinned: boolean): Promise<KernelChangeResult>
  /** Sends one request on the kernel's shared connection, for views that read and change kernel state without a connection of their own. */
  requestKernel(kernelId: KernelId, request: KernelRequest, options?: KernelSendOptions): Promise<Record<string, unknown>>
  /** What the person does about a workflow that needs them: settle a run, retry it, name who is responsible. */
  readonly workflows: WorkflowActions
  pinRoom(kernelId: KernelId, roomId: string, pinned: boolean): Promise<KernelChangeResult>
  /** A lease on the shared link for one view of a Room that talks to the kernel itself; the view closes it. */
  openViewLink(kernelId: KernelId): KernelLink
  /**
   * Called when events of a kernel may have been missed (`announcesMissedEvents`), so what failed or stopped meanwhile is asked for again.
   * It follows the Navigator's own link, also after that link was replaced.
   */
  onMissedEvents(kernelId: KernelId, listener: (event: KernelEventRecord) => void): () => void
  /** A native Files subscription owns its watch set and closes this dedicated event link. */
  openFileWatchLink(kernelId: KernelId): KernelLink
  /** What this person's client remembers (the data layer); none when nothing is remembered. */
  readonly data?: DataStore
  /**
   * Shows `resource` of a kernel from the kernel resource feed until the returned stop runs: the remembered copy at once,
   * then what the kernel answers and every later change, each merged into the stored record first.
   */
  watchKernelResource<T, P>(kernelId: KernelId, resource: Resource<T, P>, params: P, feedParams: FeedParams, show: (data: T) => void): () => void
  /** Follows one resource of a kernel's resource feed as the kernel sends it, for a reader that keeps no data-layer record of it (the person document's sync). */
  watchKernelFeed(kernelId: KernelId, feed: string, feedParams: FeedParams, watcher: FeedWatcher): () => void
  /** The kernel's relay public key, which another machine seals a Vault key to. */
  relayPublicKey(kernelId: KernelId): Promise<string>
  /** `preferredAgentId`: the agent the Room is opened on; a new session asks the kernel to attach with that agent's history group. */
  openRoom(kernelId: KernelId, roomId: string, preferredAgentId?: string): RoomSession
  /** True when the underlying directory supports unlinking/forgetting machines (false for direct same-machine local UI). */
  readonly canForgetKernels?: boolean
  forgetKernel(kernelId: KernelId): Promise<KernelChangeResult>
  watchKernelRemovals?(): () => void
  listPendingKernelRemovals?(): Promise<readonly PendingKernelRemoval[]>
  undoKernelRemoval?(removal: PendingKernelRemoval): Promise<void>
  /** Registers a cleanup hook run when `close()` tears down this navigator (used by lazy extensions). */
  onClose?(listener: () => void | Promise<void>): () => void
  close(): Promise<void>
}

export const defaultRetryDelaysMs = kernelLinkRetryDelaysMs

/** The directory is read again this often (at most) while a kernel it lists is offline and no presence event says otherwise. */
const directoryPollCeilingMs = 30_000

/** The longest pause before a kernel that was reached a moment ago is opened again. */
const stalledRetryCeilingMs = 8_000

/** A kernel that just went offline may be a stalled one coming back: the directory is read on short pauses first, then at the ceiling. */
const directoryFirstPollsMs: readonly number[] = [1_000, 2_000, 4_000, 8_000, 16_000]

export const defaultSchedule = (run: () => void, delayMs: number): (() => void) => {
  const timer = setTimeout(run, delayMs)
  return () => clearTimeout(timer)
}

interface KernelConnection {
  readonly link: KernelLink
  stop: () => void
  /** The Room-list subscription was accepted; false while it is being asked for or retried. */
  watching: boolean
  watchPending: boolean
  watchAgain: boolean
  watchFailures: number
  /** Why Room changes are not announced; kept visible next to every snapshot until the subscription works. */
  watchProblem: string | null
  cancelWatchRetry: (() => void) | null
  /** When the Room list was confirmed, and when it is read. */
  readonly inventory: KernelInventoryStore
  /** The Room list as last read or changed by an event or a confirmed change; rows apply to it. Null until a read answered. */
  snapshot: PublicSnapshot | null
  /** Last known snapshot retained across missed-event gaps so provisional row deltas can still render while reconciliation catches up. */
  staleSnapshot: PublicSnapshot | null
  /** Last numeric `client_catalog_changed` revision observed on this link so unchanged re-subscribe announcements stay quiet. */
  lastCatalogRevision: number | null
  /** Row deltas that arrived while a full Room-list read was in flight, replayed onto its answer so a delayed read never reverts newer rows. */
  pendingRowChanges: RowsChange[]
  /** True when a resume or missed-events gap arrived while the current full read was in flight, invalidating its answer if a displayable snapshot already exists. */
  readInvalidated: boolean
  readonly launch: LaunchReader
  readonly machines: MachinesReader
  /** The change count when the Room list read now in flight was sent; stars changed after it are newer than that read. */
  readSentAt: number | null
}

/** The rows a `room_list_rows_changed` event carries, in the shape of the Room list's own rows. */
interface RowsChanged {
  readonly sessions?: readonly InventorySessionSource[]
  readonly projects?: readonly ProjectSource[]
  readonly removed_session_ids?: readonly string[]
  readonly removed_project_ids?: readonly string[]
  readonly assistants?: readonly AssistantView[]
  readonly removed_assistant_ids?: readonly string[]
  readonly assistant_default_cleared_at_ms?: number | null
}

const sortedKeys = (_key: string, value: unknown) => value && typeof value === "object" && !Array.isArray(value) ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => a < b ? -1 : 1)) : value
const same = (a: unknown, b: unknown) => a !== undefined && JSON.stringify(a, sortedKeys) === JSON.stringify(b, sortedKeys)

/** The kernel request that sets a star, and where its confirmation is found. */
type StarRequest = { readonly request: Record<string, unknown>; readonly confirmation: string; readonly field: string }

/** What the Navigator knows of one Room or Project star while the kernel has not settled it. */
interface Star {
  readonly kernelId: KernelId
  readonly target: StarTarget
  /** What the user last asked for; this is what the screen shows. */
  wanted: boolean
  /** What the kernel last confirmed; null after a failure that may or may not have changed the kernel, until the star is read again. */
  confirmed: boolean | null
  /** Builds the request for a wish. */
  readonly build: (pinned: boolean) => StarRequest
  /** Reads of an unknown star that failed since the last one that worked. */
  readFailures: number
  /** Cancels the pending read of an unknown star. */
  cancelRead: (() => void) | null
  /** Whether a request for this star is on its way to the kernel; there is never more than one. */
  sending: boolean
  /** The clicks that have not been answered yet; each is answered once the kernel has settled the wish that covers it. */
  waiting: ((result: KernelChangeResult) => void)[]
  /** The change count at the star's latest click or answer. */
  changedAt: number
}

export function startNavigator(deps: NavigatorDeps): Navigator {
  const data = deps.data
  const rememberedKernels = data?.view(kernelsResource, null, undefined)
  let remembered = (rememberedKernels?.state === "data" ? rememberedKernels.data : []).map(kernel => {
    const list = data!.view(roomListResource, kernel.kernelId, undefined)
    return { kernel, snapshot: list.state === "data" ? list.data : null, confirmedAt: data!.confirmedAt(roomListResource, kernel.kernelId, undefined) }
  })
  const startedAt = (deps.now ?? Date.now)()
  // What was last known of each kernel's presence, with when it was confirmed (and a stop verdict with its heartbeat): drawn at once, then settled by the directory.
  const presenceMemory = new Map<KernelId, { readonly lastPresence?: "online" | "offline"; readonly presenceAt?: number; readonly stoppedHeartbeatAt?: number | null; readonly lastProtocol?: number }>(
    remembered.flatMap(({ kernel }) => kernel.lastPresence !== undefined && kernel.presenceAt !== undefined || kernel.lastProtocol !== undefined
      ? [[kernel.kernelId, {
          ...(kernel.lastPresence !== undefined && kernel.presenceAt !== undefined ? { lastPresence: kernel.lastPresence, presenceAt: kernel.presenceAt } : {}),
          ...(kernel.stoppedHeartbeatAt !== undefined ? { stoppedHeartbeatAt: kernel.stoppedHeartbeatAt } : {}),
          ...(kernel.lastProtocol !== undefined ? { lastProtocol: kernel.lastProtocol } : {}),
        }] as const]
      : []),
  )
  const withPresenceMemory = (entry: RememberedKernelEntry): RememberedKernelEntry => {
    const { lastPresence: _lastPresence, presenceAt: _presenceAt, stoppedHeartbeatAt: _stoppedHeartbeatAt, lastProtocol: _lastProtocol, ...plain } = entry
    return { ...plain, ...presenceMemory.get(entry.kernelId) }
  }
  const rememberedStops = new Map(remembered.flatMap(({ kernel }) => kernel.stoppedHeartbeatAt !== undefined ? [[kernel.kernelId, kernel.stoppedHeartbeatAt] as const] : []))
  const kernels = createStore<KernelsState>(withRememberedStops(applyDirectory(noKernels, remembered.map(({ kernel }) => ({ ...kernel, presence: rememberedPresence(kernel, startedAt), lastSeenAt: kernel.lastPresence === "online" ? kernel.presenceAt ?? null : null })), startedAt), rememberedStops))
  const removals = new Map<KernelId, Promise<KernelChangeResult>>()
  const visibleKernels = createStore(kernels.get())
  const publishKernels = () => {
    const state = kernels.get()
    if (!removals.size) { visibleKernels.update(() => state); return }
    // Hide pending removals from every view while the live inventory keeps their order and data for rollback.
    const order = state.order.filter(id => !removals.has(id))
    visibleKernels.update(() => order.length === state.order.length ? state : { order, byId: Object.fromEntries(order.map(id => [id, state.byId[id]!])) })
  }
  const stopPublishingKernels = kernels.subscribe(publishKernels)
  const machines = createStore<MachinesState>(noMachines)
  /** The one kernel whose machine list the page shows. */
  let machinesFrom: KernelId | null = null
  /** Kernels that refused the machine list: they are not asked again. */
  const machinesRefused = new Set<KernelId>()
  const missedEventListeners = new Map<KernelId, Set<(event: KernelEventRecord) => void>>()
  /** Every change of the kernels also records what the machine list says of each machine. */
  const updateKernels = (change: (state: KernelsState) => KernelsState, acceptInventoryTransitions = false) => kernels.update(state => applyRemoteProtocols(applyMachinePresence(applyMachineNames(change(state), machines.get(), acceptInventoryTransitions), machines.get(), now()), machineKernelProtocols(machines.get())))
  const retryDelay = (kernelId: KernelId) => automaticKernelRetryDelay(kernels.get().byId[kernelId])
  const dormant = (kernelId: KernelId) => { const item = kernels.get().byId[kernelId]; return !item || kernelIsDormant(item) }
  /** Remembered Room lists not yet consumed by a kernel's first link open; cleared on first open, removal, owner retirement or close. */
  const unconsumedRemembered = new Map<KernelId, (typeof remembered)[number]>(remembered.filter(entry => entry.snapshot !== null).map(entry => [entry.kernel.kernelId, entry]))
  /** Last displayed Room list per kernel, kept across link replacement and aged caches so valid row deltas still apply while a read fails. */
  const displayedSnapshots = new Map<KernelId, PublicSnapshot>(remembered.flatMap(entry => entry.snapshot ? [[entry.kernel.kernelId, entry.snapshot] as const] : []))
  const rooms = createStore<RoomsState>(remembered.reduce((state, entry) => entry.snapshot ? applyRooms(state, entry.kernel.kernelId, entry.snapshot) : state, noRooms))
  const agents = createStore<AgentsState>(remembered.reduce((state, entry) => entry.snapshot ? applyAgents(state, entry.kernel.kernelId, entry.snapshot) : state, noAgents))
  const assistants = createStore<AssistantsState>(remembered.reduce((state, entry) => entry.snapshot?.assistants?.length ? applyAssistants(state, entry.kernel.kernelId, entry.snapshot) : state, noAssistants))
  const assistantDefaultCleared = createStore<AssistantDefaultClearedState>(remembered.reduce((state, entry) => entry.snapshot ? applyDefaultClearedSnapshot(state, entry.kernel.kernelId, entry.snapshot) : state, noAssistantDefaultCleared))
  /** What every view reads: an agent of a kernel that is down is offline, never working. The kernel's own report stays in `agents`. */
  const visibleAgents = createStore<AgentsState>(agents.get())
  let shownAgents: { readonly from: AgentsState; readonly down: string; readonly held: string; readonly state: AgentsState } | null = null
  /** What every view reads for Assistants: shares the exact same working-hold and offline rules as `visibleAgents`. */
  const visibleAssistants = createStore<AssistantsState>(assistants.get())
  let shownAssistants: { readonly from: AssistantsState; readonly down: string; readonly held: string; readonly state: AssistantsState } | null = null
  /** Agents with an in-flight `SubmitPrompt` from this client (cold start). */
  let sendingAgents: ReadonlySet<string> = new Set()
  /** Agents whose `SubmitPrompt` was accepted by the kernel and are waiting for a newer list or Room state from that machine. */
  const acceptedWorkingHolds = new Map<string, AcceptedWorkingHold>()
  /** Effective working-hold keys (`sendingAgents` union `acceptedWorkingHolds`), shared by both `visibleAgents` and `visibleAssistants`. */
  let workingHolds: ReadonlySet<string> = new Set()
  /** Pending prompt row IDs already recorded into `acceptedWorkingHolds`. */
  const seenAcceptedPromptRows = new Set<string>()
  const rebuildWorkingHolds = (): boolean => {
    const next = new Set<string>(sendingAgents)
    for (const key of acceptedWorkingHolds.keys()) next.add(key)
    if (next.size === workingHolds.size && [...next].every(key => workingHolds.has(key))) return false
    workingHolds = next
    return true
  }
  const hasAcceptedHold = (kernelId: KernelId): boolean => {
    if (acceptedWorkingHolds.size === 0) return false
    for (const hold of acceptedWorkingHolds.values()) if (hold.kernelId === kernelId) return true
    return false
  }
  const clearKernelAcceptedHolds = (kernelId: KernelId): boolean => {
    let removed = false
    for (const [key, hold] of acceptedWorkingHolds) {
      if (hold.kernelId !== kernelId) continue
      acceptedWorkingHolds.delete(key)
      removed = true
    }
    return removed && rebuildWorkingHolds()
  }
  const clearAllAcceptedHolds = (): boolean => {
    seenAcceptedPromptRows.clear()
    if (acceptedWorkingHolds.size === 0) return false
    acceptedWorkingHolds.clear()
    return rebuildWorkingHolds()
  }
  const dropOfflineKernelHolds = (): boolean => {
    if (acceptedWorkingHolds.size === 0) return false
    let removed = false
    const byId = kernels.get().byId
    for (const [key, hold] of acceptedWorkingHolds) {
      const item = byId[hold.kernelId]
      if (item && kernelPresenceValue(item).state === "offline") {
        acceptedWorkingHolds.delete(key)
        removed = true
      }
    }
    return removed && rebuildWorkingHolds()
  }
  const settleAcceptedHoldsOnSnapshot = (kernelId: KernelId, snapshot: PublicSnapshot, readSentAt: number | null): boolean => {
    if (acceptedWorkingHolds.size === 0) return false
    let removed = false
    for (const [key, hold] of acceptedWorkingHolds) {
      if (hold.kernelId !== kernelId) continue
      if (shouldReleaseOnSnapshot(hold, snapshot, readSentAt)) {
        acceptedWorkingHolds.delete(key)
        removed = true
      }
    }
    return removed && rebuildWorkingHolds()
  }
  const settleAcceptedHoldsOnRowDelta = (kernelId: KernelId, change: RowsChange, previousSnapshot: PublicSnapshot | null): boolean => {
    if (acceptedWorkingHolds.size === 0) return false
    let removed = false
    for (const [key, hold] of acceptedWorkingHolds) {
      if (hold.kernelId !== kernelId) continue
      if (shouldReleaseOnRowDelta(hold, change, previousSnapshot)) {
        acceptedWorkingHolds.delete(key)
        removed = true
      }
    }
    return removed && rebuildWorkingHolds()
  }
  const settleAcceptedHoldsOnAssistantResult = (kernelId: KernelId, result: AssistantsResult, previousAssistants: readonly AssistantView[] | undefined): boolean => {
    if (acceptedWorkingHolds.size === 0) return false
    let removed = false
    for (const [key, hold] of acceptedWorkingHolds) {
      if (hold.kernelId !== kernelId) continue
      if (shouldReleaseOnAssistantResult(hold, result, previousAssistants)) {
        acceptedWorkingHolds.delete(key)
        removed = true
      }
    }
    return removed && rebuildWorkingHolds()
  }
  const settleAcceptedHoldsOnOpenRoom = (kernelId: KernelId, roomId: string, room: RoomSession) => {
    if (acceptedWorkingHolds.size === 0) return
    const readOrder = room.knownSessionStateReadOrder()
    const roomAgents = room.state.get().agents
    let removed = false
    for (const [key, hold] of acceptedWorkingHolds) {
      if (hold.kernelId !== kernelId || hold.sessionId !== roomId) continue
      const agent = roomAgents.find(entry => entry.id === hold.agentId)
      if (shouldReleaseOnOpenRoomState(hold, readOrder, agent?.status)) {
        acceptedWorkingHolds.delete(key)
        removed = true
      }
    }
    if (removed && rebuildWorkingHolds()) {
      publishAgents()
      publishAssistants()
    }
  }
  const offlineKernelSet = (ids: readonly string[]) =>
    new Set(ids.filter(id => { const item = kernels.get().byId[id]; return item !== undefined && kernelPresenceValue(item).state === "offline" }))
  const publishAgents = () => {
    const state = agents.get()
    const offline = offlineKernelSet(Object.keys(state))
    const key = [...offline].sort().join("\n")
    const held = [...workingHolds].join("\n")
    if (shownAgents?.from !== state || shownAgents.down !== key || shownAgents.held !== held) {
      const next = offline.size === 0 && workingHolds.size === 0
        ? state
        : Object.fromEntries(Object.entries(state).map(([id, byRoom]) => {
          const kernelOffline = offline.has(id)
          return [id, Object.fromEntries(Object.entries(byRoom).map(([roomId, list]) => [
            roomId,
            applyVisibleWorkingAndOffline(
              list,
              kernelOffline,
              workingHolds,
              agent => agentWorkingKey(id as KernelId, roomId, agent.id),
              agent => agent.working,
              agent => ({ ...agent, status: "working" as const, working: true, waitingOn: null }),
              agent => {
                const status = agentStatusOnKernel(agent.status, true)
                return !agent.working && agent.status === status ? agent : { ...agent, status, working: false }
              },
            ),
          ]))]
        }))
      shownAgents = { from: state, down: key, held, state: next }
    }
    visibleAgents.update(() => shownAgents!.state)
  }
  const publishAssistants = () => {
    const state = assistants.get()
    const offline = offlineKernelSet(Object.keys(state))
    const key = [...offline].sort().join("\n")
    const held = [...workingHolds].join("\n")
    if (shownAssistants?.from !== state || shownAssistants.down !== key || shownAssistants.held !== held) {
      const next = offline.size === 0 && workingHolds.size === 0
        ? state
        : Object.fromEntries(Object.entries(state).map(([id, list]) => [
          id,
          applyVisibleWorkingAndOffline(
            list,
            offline.has(id),
            workingHolds,
            view => agentWorkingKey(id as KernelId, view.thread.session_id, view.thread.agent_id),
            view => view.activity === "working",
            view => ({ ...view, activity: "working" as const }),
            view => (view.activity === "idle" ? view : { ...view, activity: "idle" as const }),
          ),
        ]))
      shownAssistants = { from: state, down: key, held, state: next }
    }
    visibleAssistants.update(() => shownAssistants!.state)
  }
  const publishOnKernelChange = () => {
    dropOfflineKernelHolds()
    publishAgents()
    publishAssistants()
  }
  const stopPublishingAgents = [agents.subscribe(publishAgents), kernels.subscribe(publishOnKernelChange)]
  const stopPublishingAssistants = [assistants.subscribe(publishAssistants)]
  publishAgents()
  publishAssistants()
  const directoryPhase = createStore<DirectoryPhase>({ state: "loading" })
  const accountIdentities = createStore<AccountIdentities>(noAccountIdentities)
  const roomSessions = new Map<RoomSession, string>()
  const stopEnds = createStore<StopEnds>({})
  const publishStopEnds = () => {
    const next = readStopEnds([...roomSessions.keys()].map(room => ({ kernelId: room.kernelId, roomId: room.roomId, agents: room.state.get().agents })))
    stopEnds.update(current => JSON.stringify(current) === JSON.stringify(next) ? current : next)
  }
  const roomRemovals = new Set<(kernelId: KernelId, roomId: string) => void>()
  /** Room sessions whose window closed, kept attached for `roomLingerMs`; one per Room. */
  const lingering = new Map<string, { readonly room: RoomSession; readonly cancel: () => void; readonly release: () => Promise<void> }>()
  // A Room that ended or was deleted keeps nothing.
  roomRemovals.add((kernelId, roomId) => {
    const parked = lingering.get(JSON.stringify([kernelId, roomId]))
    if (!parked) return
    lingering.delete(JSON.stringify([kernelId, roomId])); parked.cancel(); void parked.release()
  })

  // Room changes the person made that the kernel has not settled (UI-OPTIMISTIC-01): `rooms` stays the kernel's list, and the list every
  // view reads (`shownRooms`) is that list with these changes, re-drawn on every update; one settles once the kernel's list shows it.
  type RoomOverride = { readonly kind: "rename"; readonly title: string; readonly seq: number } | { readonly kind: "gone"; readonly seq: number }
  const roomOverrides = new Map<string, RoomOverride>()
  let roomSeq = 0
  const overrideKey = (kernelId: KernelId, roomId: string) => `${kernelId}\n${roomId}`
  const withOverrides = (state: RoomsState): RoomsState => {
    if (roomOverrides.size === 0) return state
    return Object.fromEntries(Object.entries(state).map(([kernelId, listed]) => {
      const shown = listed.rooms.flatMap(room => { const override = roomOverrides.get(overrideKey(kernelId as KernelId, room.id)); return !override ? [room] : override.kind === "gone" ? [] : [{ ...room, title: override.title }] })
      return [kernelId, shown.length === listed.rooms.length && shown.every((room, index) => room === listed.rooms[index]) ? listed : { ...listed, rooms: shown }]
    }))
  }
  const shownRooms = createStore<RoomsState>(rooms.get())
  const showRooms = () => shownRooms.update(() => withOverrides(rooms.get()))
  const dropOverride = (key: string, seq: number) => { if (roomOverrides.get(key)?.seq === seq) { roomOverrides.delete(key); showRooms() } }
  rooms.subscribe(() => {
    for (const [key, override] of [...roomOverrides]) {
      if (override.kind === "gone" && pendingRoomDeleteTimers.has(key)) continue
      const [kernelId, roomId] = key.split("\n") as [KernelId, string]
      const room = roomsOf(rooms.get(), kernelId).rooms.find(candidate => candidate.id === roomId)
      if (override.kind === "rename" ? room?.title === override.title : room === undefined) roomOverrides.delete(key)
    }
    showRooms()
  })
  const pendingRoomDeletes = createStore<readonly { readonly kernelId: KernelId; readonly roomId: string; readonly title: string }[]>([])
  const pendingRoomDeleteTimers = new Map<string, () => void>()
  const roomNotice = createStore<string | null>(null)
  /** Nothing of the Rooms the person changed stays once those Rooms are no longer this Navigator's: no Undo timer sends a delete, no title or Undo shows. */
  const dropRoomChanges = () => {
    for (const cancel of pendingRoomDeleteTimers.values()) cancel()
    pendingRoomDeleteTimers.clear()
    roomOverrides.clear()
    pendingRoomDeletes.update(() => [])
    roomNotice.update(() => null)
  }
  const skillsChanges = new Set<(kernelId: KernelId, change: SkillCatalogEvent) => void>()
  const observedLinks = new Map<KernelId, KernelLinkStatus>()
  const lastRelayMachineName = new Map<KernelId, string>()
  const openKernelLink = shareKernelLinks(deps.openKernelLink, deps.liveness, (kernelId, status) => {
    if (closed) return
    if (status === null) { observedLinks.delete(kernelId); lastRelayMachineName.delete(kernelId); return }
    observedLinks.set(kernelId, status)
    if (status.state === "ready" && typeof status.machineName === "string" && status.machineName.trim()) {
      lastRelayMachineName.set(kernelId, status.machineName.trim())
    }
    // The list's source is chosen again before the change is derived: a source that dropped hands its own machine over carried, so
    // that machine's kernels are never read, even for a moment, as on a machine no list names (a stopped one would lose its word).
    chooseMachinesFrom()
    updateKernels(state => applyLinkStatus(state, kernelId, status, now()))
    advanceStatus()
    // A user can open a Room before Cloud knows the kernel is reachable.
    if (status.state === "ready" && kernels.get().byId[kernelId]) openConnection(kernelId)
  }, kernelId => confirmOnline(kernelId))
  // Rooms this page created, drawn from the kernel's CreateSession reply until the Room list names them.
  const created = new Map<string, RoomListing>()
  /** Counts the times the layer deleted the records this Navigator was built on (another person, sign-out); what was opened before must not save or show anything afterwards. */
  let ownerEpoch = 0
  /** Set when the layer retired this Navigator's records and nobody is signed in: the directory is not read again, whatever an answer in flight or a change says. */
  let signedOut = false
  const createdKey = (kernelId: KernelId, roomId: string) => JSON.stringify([kernelId, roomId])
  const launch = createStore<LaunchState>(noLaunch)
  /** Seeds remembered providers that are not yet registered (or only derived) without overwriting live registry entries. */
  const seedRememberedProviders = (providers: readonly ProviderRegistryEntry[] | undefined) => {
    if (!providers?.length) return
    const known = new Map(registeredProviders().map(entry => [entry.id, entry] as const))
    const missing = providers.filter(entry => {
      const existing = known.get(entry.id)
      if (!existing) return true
      if (existing.derived === undefined) return false
      return entry.derived === undefined || (existing.derived === "fallback" && entry.derived === "catalog")
    })
    if (missing.length) setProviderRegistry(missing)
  }
  /** Shows launch data the last page remembered until the kernel answers; it never replaces a part the kernel already said. */
  const showRememberedLaunch = (kernelId: KernelId, remembered: Partial<KernelLaunch>) => {
    const current = launchOf(launch.get(), kernelId)
    if (current.catalog == null) seedRememberedProviders(remembered.catalog?.providers)
    for (const [scope, catalog] of Object.entries(remembered.accountCatalogs ?? {})) {
      if (current.accountCatalogs?.[scope] == null) seedRememberedProviders(catalog.providers)
    }
    launch.update(state => {
      const latest = launchOf(state, kernelId)
      const missing = Object.fromEntries(Object.entries(remembered).filter(([key]) => latest[key as keyof KernelLaunch] == null))
      for (const field of ["agentConfigurations", "workspaceWorktrees", "accountCatalogs", "roomNames"] as const) {
        if (remembered[field]) missing[field] = { ...remembered[field], ...latest[field] }
      }
      return applyLaunch(state, kernelId, missing)
    })
  }
  const remembering = new Map<string, KernelLaunch>()
  const stopDataLaunch = data ? (() => {
    const hydrateStoredLaunch = () => {
      for (const held of data.holders(launchCatalogResource)) if (held.kernel) showRememberedLaunch(held.kernel, held.data)
    }
    hydrateStoredLaunch()
    // What each kernel answers is remembered for the next page; a kernel whose launch data did not change since is not written again.
    for (const [id, value] of Object.entries(launch.get().byKernel)) remembering.set(id, value)
    launch.subscribe(() => {
      for (const [id, value] of Object.entries(launch.get().byKernel)) {
        if (remembering.get(id) === value || !kernels.get().byId[id]) continue
        remembering.set(id, value)
        data.put(launchCatalogResource, id as KernelId, undefined, value)
      }
    })
    return data.subscribe(() => { if (!signedOut && !closed) hydrateStoredLaunch() })
  })() : null
  const rememberedView = (kernelId: KernelId, roomId: string): RoomViewSnapshot | undefined => {
    const held = data?.view(roomViewResource, kernelId, { roomId })
    return held?.state === "data" ? held.data : undefined
  }
  /** Kernels a New Room asked launch data of: what changes in their Room list is followed up, and a link opened again after a stall reads the launch data at once. */
  const launchWanted = new Set<KernelId>()
  const launchWorkspaces = new Map<KernelId, Set<string>>()
  const launchScopes = new Map<KernelId, Map<string, LaunchCatalogScope>>()
  const now = deps.now ?? Date.now
  /** Hear when an open Room view's state or attachment changes, or the view closes: the Prompt bar takes the Room's state and attachment from it. */
  const heldRoomListeners = new Set<(kernelId: KernelId, roomId: string) => void>()
  const heldRoomChanged = (kernelId: KernelId, roomId: string) => { for (const listener of [...heldRoomListeners]) listener(kernelId, roomId) }
  /** A view that failed, or whose Room ended, attaches nothing until it is opened again. */
  const attaches = (room: RoomSession) => !["failed", "archived"].includes(room.state.get().phase)
  const promptService = startPromptService(openKernelLink, {
    held(kernelId, roomId) {
      let found: HeldRoom | null = null
      for (const [room, key] of roomSessions) {
        if (key !== createdKey(kernelId, roomId) || !attaches(room)) continue
        const state = room.knownSessionState(), attachmentId = room.attachment()
        if (state && attachmentId) return { state, attachmentId, stateReadOrder: room.knownSessionStateReadOrder() }
        if (!found?.state) found = { state, attachmentId: null, stateReadOrder: room.knownSessionStateReadOrder() }
      }
      return found
    },
    onChange(listener) { heldRoomListeners.add(listener); return () => { heldRoomListeners.delete(listener) } },
  }, deps.collaboration, kernelId => whenKernelReady(kernels, kernelId))
  const prompts: PromptService = {
    ...promptService,
    async createRoom(kernelId, options, progress) {
      const room = await promptService.createRoom(kernelId, options, progress)
      created.set(createdKey(kernelId, room.sessionId), room.listing)
      if (options.worktree?.kind === "create") connections.get(kernelId)?.launch.worktreesChanged()
      const names = launchOf(launch.get(), kernelId).roomNames
      if (names && Object.keys(names).length > 0) {
        const used = new Set([room.title, room.listing.title, options.alias].filter((value): value is string => typeof value === "string" && value.length > 0))
        const next = Object.fromEntries(Object.entries(names).filter(([workspace, alias]) => workspace !== options.workspaceId && workspace !== options.workspaceDirectory && !used.has(alias)))
        if (Object.keys(next).length !== Object.keys(names).length) launch.update(state => applyLaunch(state, kernelId, { roomNames: next }))
      }
      return room
    },
    async roomName(kernelId, workspace) {
      const epoch = ownerEpoch
      const alias = await promptService.roomName(kernelId, workspace)
      if (alias && !closed && ownerEpoch === epoch && kernels.get().byId[kernelId]) {
        const current = launchOf(launch.get(), kernelId).roomNames ?? {}
        if (current[workspace] !== alias) launch.update(state => applyLaunch(state, kernelId, { roomNames: { ...current, [workspace]: alias } }))
      }
      return alias
    },
    async setWorktree(agent, worktree) {
      await promptService.setWorktree(agent, worktree)
      // The new worktree joins the cached lists, so the chooser offers it at once.
      if (worktree.kind === "create") connections.get(agent.kernelId)?.launch.worktreesChanged()
    },
  }
  const dictationProblems = createStore<Readonly<Record<string, string | null>>>({})
  let dictationClosed = false
  let dictationLoader: Promise<KernelDictation> | null = null
  const loadDictation = (): Promise<KernelDictation> => {
    if (dictationClosed) return Promise.reject(new Error("Dictation is closed. Reopen the terminal."))
    return (dictationLoader ??= import("../dictation/kernel-dictation.js").then(({ startKernelDictation }) => {
      const instance = startKernelDictation(kernelId => {
        const state = observedLinks.get(kernelId)?.state
        if (state === "reconnecting" || state === "unreachable") {
          if (kernels.get().byId[kernelId]) navigator.reconnectKernel(kernelId)
          else openKernelLink.retire(kernelId)
        }
        return openKernelLink(kernelId)
      })
      if (dictationClosed) void instance.close().catch(() => {})
      return instance
    }).catch(error => {
      dictationLoader = null
      throw error
    }))
  }
  const dictation: KernelDictation = {
    problems: dictationProblems,
    setProblem: (target, message) => dictationProblems.update(current => ({ ...current, [target]: message })),
    setService: async (kernelId, service) => {
      const status = await (await loadDictation()).setService(kernelId, service)
      dictationProblems.update(() => ({}))
      return status
    },
    setLanguages: async (kernelId, languages, autoDetect) => {
      const status = await (await loadDictation()).setLanguages(kernelId, languages, autoDetect)
      dictationProblems.update(() => ({}))
      return status
    },
    saveKey: async (kernelId, vaultKey, value) => (await loadDictation()).saveKey(kernelId, vaultKey, value),
    status: async kernelId => (await loadDictation()).status(kernelId),
    downloadModel: async kernelId => (await loadDictation()).downloadModel(kernelId),
    downloadBetterModel: async (kernelId, mobileData) => (await loadDictation()).downloadBetterModel(kernelId, mobileData),
    useBetterModel: async (kernelId, on) => (await loadDictation()).useBetterModel(kernelId, on),
    transcribe: async (kernelId, pcm, context) => (await loadDictation()).transcribe(kernelId, pcm, context),
    async close() {
      dictationClosed = true
      if (dictationLoader) await (await dictationLoader.catch(() => null))?.close()
    },
  }
  const connections = new Map<KernelId, KernelConnection>()
  const sendUserConfig = (kernelId: KernelId, request: KernelRequest) => {
    const connection = connections.get(kernelId)
    if (!connection) throw Error("The machine is not connected.")
    return connection.link.send<Record<string, unknown>>(request)
  }
  const machineAcquisition = startKernelMachineAcquisition(sendUserConfig, kernelId => whenKernelReady(kernels, kernelId))
  const usageLimitResume = startKernelUsageLimitResume(sendUserConfig)
  const toolLoading = startKernelToolLoading(sendUserConfig)
  const browserH264 = startKernelBrowserH264(sendUserConfig)
  /** Stars with a wish the kernel has not settled, or answered while a Room list read that began earlier was still in flight; that read must not take them back. */
  const stars = new Map<string, Star>()
  let clicked = 0
  let changes = 0
  const retries = new Map<KernelId, { readonly cancel: () => void }>()
  const failures = new Map<KernelId, number>()
  /** When a kernel whose link failed may be opened again: a fresh heartbeat is evidence the kernel lives, not that the path to it works. */
  const notBefore = new Map<KernelId, number>()
  const retryDelays = deps.retryDelaysMs ?? defaultRetryDelaysMs
  const jitter = deps.jitter ?? ((delayMs: number) => withRetryJitter(delayMs))
  const directoryPollMs = Math.min(retryDelays[retryDelays.length - 1] ?? 10_000, directoryPollCeilingMs)
  /** Polls since a kernel last went offline; the pause before the next one grows with it. */
  let directoryPolls = 0
  const nextDirectoryPollMs = () => jitter(directoryFirstPollsMs[directoryPolls++] ?? directoryPollMs)
  /** The pause after this many failed attempts in a row. */
  const pauseFor = (attempt: number, minimum = 0) => jitter(Math.max(minimum, retryDelays[Math.min(attempt, retryDelays.length - 1)] ?? 10_000))
  const rawSchedule = deps.schedule ?? defaultSchedule
  let closed = false
  const activeTimers = new Set<() => void>()
  const schedule = (run: () => void, delayMs: number): (() => void) => {
    if (closed) return () => {}
    let cancel: (() => void) | null = null
    const stop = () => {
      if (!activeTimers.delete(stop)) return
      cancel?.()
    }
    activeTimers.add(stop)
    cancel = rawSchedule(() => {
      if (!activeTimers.delete(stop) || closed) return
      run()
    }, delayMs)
    return stop
  }
  const closeHooks = new Set<() => void | Promise<void>>()
  let syncing: Promise<void> | null = null
  let syncAgain = false
  let directoryRetry: (() => void) | null = null
  let statusTimer: (() => void) | null = null
  /**
   * Keeps the last known presence of every kernel in the remembered list: "online" is written when the link becomes ready, "offline"
   * when the kernel is certainly down, and anything uncertain leaves what was remembered alone.
   */
  const rememberPresence = () => {
    const at = now()
    let changed = false
    for (const id of kernels.get().order) {
      const item = kernels.get().byId[id]!
      const value = kernelPresenceValue(item)
      const before = presenceMemory.get(id)
      const evidenceAt = item.lastSeenAt ?? at
      const liveProtocol = item.connectivity.state === "connected" ? item.connectivity.protocol : item.lastProtocol
      const nextProtocol = typeof liveProtocol === "number" && Number.isInteger(liveProtocol) && liveProtocol > 0 ? liveProtocol : before?.lastProtocol
      if (value.state === "online" && item.connectivity.state === "connected" && (before?.lastPresence !== "online" || evidenceAt > (before.presenceAt ?? -1) || nextProtocol !== before?.lastProtocol)) {
        presenceMemory.set(id, { lastPresence: "online", presenceAt: evidenceAt, ...(nextProtocol !== undefined ? { lastProtocol: nextProtocol } : {}) })
        changed = true
      } else if (value.state === "offline" && before?.lastPresence !== "offline") {
        presenceMemory.set(id, { lastPresence: "offline", presenceAt: at, ...(nextProtocol !== undefined ? { lastProtocol: nextProtocol } : {}) })
        changed = true
      }
      // A stop verdict is remembered with the heartbeat it was evaluated against, so the next page tells a newer heartbeat from the same one.
      const stoppedHeartbeatAt = item.machinePresence === "stopped" ? item.heartbeatAt : undefined
      const kept = presenceMemory.get(id)
      if (kept && kept.stoppedHeartbeatAt !== stoppedHeartbeatAt) {
        const { stoppedHeartbeatAt: _prev, ...rest } = kept
        presenceMemory.set(id, stoppedHeartbeatAt !== undefined ? { ...rest, stoppedHeartbeatAt } : rest)
        changed = true
      }
    }
    const cached = data?.view(kernelsResource, null, undefined)
    if (cached?.state === "data") {
      const live = kernels.get().byId
      let namesChanged = false
      const nextEntries = cached.data.map(entry => {
        const item = live[entry.kernelId]
        const withPresence = withPresenceMemory(entry)
        if (!item) return withPresence
        const nextMachineName = item.machineName ?? withPresence.machineName ?? null
        if (withPresence.displayName !== item.name || (withPresence.machineName ?? null) !== nextMachineName) {
          namesChanged = true
          return { ...withPresence, displayName: item.name, machineName: nextMachineName }
        }
        return withPresence
      })
      if (changed || namesChanged) data?.put(kernelsResource, null, undefined, nextEntries)
    }
  }
  /** The kernel's own heartbeat proves it is up now: a link that stays connected keeps its remembered "online" fresh, so a reload finds it inside the window. */
  const confirmOnline = (kernelId: KernelId) => {
    const item = kernels.get().byId[kernelId]
    if (closed || item?.connectivity.state !== "connected") return
    const lastProtocol = item.connectivity.protocol ?? presenceMemory.get(kernelId)?.lastProtocol
    presenceMemory.set(kernelId, { lastPresence: "online", presenceAt: now(), ...(lastProtocol !== undefined ? { lastProtocol } : {}) })
    const cached = data?.view(kernelsResource, null, undefined)
    if (cached?.state === "data") data?.put(kernelsResource, null, undefined, cached.data.map(withPresenceMemory))
  }
  const stopRememberingPresence = kernels.subscribe(rememberPresence)
  const advanceStatus = () => {
    statusTimer?.(); statusTimer = null
    updateKernels(state => advanceConnectivity(state, now()))
    for (const id of kernels.get().order) if (dormant(id)) {
      if (retryDelay(id) === null) {
        // Settled: only fresh directory evidence reopens it. The first time that is at once; once it has settled before without
        // ever answering, not before the next pause of its growing series, so a heartbeat is no faster than the pauses.
        // Closing the link re-enters this loop for the same kernel, so a settle is counted only while its connection exists.
        if (connections.has(id) && (notBefore.get(id) ?? 0) <= now()) {
          directoryPolls = 0
          const attempt = failures.get(id) ?? 0
          failures.set(id, attempt + 1)
          if (attempt > 0) notBefore.set(id, now() + pauseFor(attempt - 1))
        }
        closeConnection(id); openKernelLink.retire(id)
      }
      else retryLater(id)
      directoryRetry ??= schedule(() => { directoryRetry = null; void syncDirectory() }, nextDirectoryPollMs())
    }
    const unsettled = kernels.get().order.some(id => {
      const item = kernels.get().byId[id]!
      return item.failedSince !== null && ["unknown", "connected", "connecting", "reconnecting"].includes(item.connectivity.state)
    })
    if (!closed && unsettled) statusTimer = schedule(advanceStatus, 1_000)
  }

  const errorReason = (error: unknown) => error instanceof Error ? error.message : String(error)
  const applyStars = (state: RoomsState, kernelId: KernelId) => [...stars.values()].filter(star => star.kernelId === kernelId).reduce((next, star) => withPinned(next, kernelId, star.target, star.wanted), state)

  /** A star is kept until the kernel has settled the last click on it and no Room list read older than that answer is still to land. */
  const forgetSettledStars = (kernelId: KernelId, connection: KernelConnection | undefined) => {
    for (const [key, star] of stars) {
      if (star.kernelId === kernelId && star.confirmed !== null && !star.sending && star.waiting.length === 0 && (!connection || connection.readSentAt === null || star.changedAt <= connection.readSentAt)) stars.delete(key)
    }
  }

  const confirmedAtOf = (connection: KernelConnection) => {
    const confirmedAt = connection.inventory.state().confirmedAt
    return confirmedAt === null ? {} : { confirmedAt }
  }

  const show = (kernelId: KernelId, connection: KernelConnection, snapshot: PublicSnapshot, fromCache = false) => {
    connection.snapshot = snapshot
    connection.staleSnapshot = snapshot
    displayedSnapshots.set(kernelId, snapshot)
    launch.update(state => {
      let next = applyLaunchProjects(applyLaunchTarget(state, kernelId, snapshot.launch_target ?? null), kernelId, snapshot.projects ?? [])
      const names = launchOf(next, kernelId).roomNames
      if (names && Object.keys(names).length > 0) {
        const used = new Set(snapshot.sessions.map(session => session.alias).filter((alias): alias is string => typeof alias === "string" && alias.length > 0))
        const kept = Object.fromEntries(Object.entries(names).filter(([, alias]) => !used.has(alias)))
        if (Object.keys(kept).length !== Object.keys(names).length) next = applyLaunch(next, kernelId, { roomNames: kept })
      }
      return next
    })
    if (launchWanted.has(kernelId)) connection.launch.warm()
    rooms.update(state => applyStars(applyRooms(state, kernelId, snapshot), kernelId))
    if (connection.watchProblem) rooms.update(state => markRoomListFailed(state, kernelId, connection.watchProblem!))
    agents.update(state => applyAgents(state, kernelId, snapshot))
    if (!fromCache || snapshot.assistants?.length) assistants.update(state => applyAssistants(state, kernelId, snapshot))
    assistantDefaultCleared.update(state => applyDefaultClearedSnapshot(state, kernelId, snapshot))
    accountIdentities.update(state => applyAccounts(state, kernelId, snapshot))
    // A list that is only a page of the kernel's Rooms is never remembered: a window would draw a partial tree.
    if (data && kernels.get().byId[kernelId] && !snapshot.sessions_next_cursor) data.put(roomListResource, kernelId, undefined, snapshot, { revision: snapshot.inventory_version, ...confirmedAtOf(connection) })
  }

  /** Reads the Room list now, whatever its age: a person (or a change they made) is waiting for it. */
  const refresh = (kernelId: KernelId): Promise<void> => connections.get(kernelId)?.inventory.read() ?? Promise.resolve()

  /** A link that is good again is the moment to read the stars whose kernel value is unknown. */
  const readUnknownStars = (kernelId: KernelId) => {
    for (const mine of stars.values()) {
      if (mine.kernelId !== kernelId || mine.confirmed !== null) continue
      mine.cancelRead?.()
      mine.cancelRead = null
      mine.readFailures = 0
      readWhenLinkIsGood(mine)
    }
  }

  // One resource feed per kernel, kept across its links so a new link gets the same watch set.
  const feeds = new Map<KernelId, KernelResourceFeed>()
  const feedOf = (kernelId: KernelId): KernelResourceFeed => {
    const known = feeds.get(kernelId)
    if (known) return known
    const feed = startKernelResourceFeed({ schedule })
    feeds.set(kernelId, feed)
    const connection = connections.get(kernelId)
    if (connection) feed.attach(connection.link)
    return feed
  }

  const closeConnection = (kernelId: KernelId) => {
    feeds.get(kernelId)?.detach()
    retries.get(kernelId)?.cancel()
    retries.delete(kernelId)
    for (const mine of stars.values()) if (mine.kernelId === kernelId) { mine.cancelRead?.(); mine.cancelRead = null }
    const connection = connections.get(kernelId)
    if (!connection) return
    connections.delete(kernelId)
    connection.cancelWatchRetry?.()
    connection.inventory.stop()
    connection.machines.stop()
    machinesRefused.delete(kernelId)
    connection.stop()
    void connection.link.close()
    if (machinesFrom === kernelId) { machinesFrom = null; chooseMachinesFrom() }
  }

  /**
   * The machine list is read from the first kernel of the directory whose link is ready, chosen again on every link change, so
   * every page with the same links reads the same kernel. When the source changes, the old source's own machine (which its list
   * never names) is carried, Reconnecting, until the new source settles it.
   */
  const chooseMachinesFrom = () => {
    const ready = (kernelId: KernelId) => connections.get(kernelId)?.link.status().state === "ready" && !machinesRefused.has(kernelId)
    const next = kernels.get().order.find(ready) ?? null
    if (next === machinesFrom) return
    const previous = machinesFrom
    machinesFrom = next
    // The old source's own machine is in no list; a kernel Cloud issued belongs to the directory its list read.
    const old = previous !== null ? kernels.get().byId[previous] : undefined
    if (old) updateMachines(state => carryMachine(state, old.machineId ?? null, old.issuer === "cloud" && state.phase === "known" ? state.directory : null, now()))
    if (next !== null) connections.get(next)?.machines.read()
  }

  const retryLater = (kernelId: KernelId) => {
    const minimum = retryDelay(kernelId)
    if (closed || minimum === null || retries.has(kernelId)) return
    const attempt = failures.get(kernelId) ?? 0
    failures.set(kernelId, attempt + 1)
    // A kernel reached a moment ago is most likely a stalled one: its pauses stay short while it is still shown, so its return is seen within seconds.
    const item = kernels.get().byId[kernelId]
    const delay = Math.max(minimum, Math.min(pauseFor(attempt, minimum), item && lostRecently(item, now()) ? stalledRetryCeilingMs : Infinity))
    notBefore.set(kernelId, now() + delay)
    const cancel = schedule(() => {
      retries.delete(kernelId)
      if (closed) return
      const currentMinimum = retryDelay(kernelId)
      if (currentMinimum === null) return
      if (currentMinimum > delay) { retryLater(kernelId); return }
      closeConnection(kernelId)
      const item = kernels.get().byId[kernelId]
      if (item && retryDelay(kernelId) !== null) openConnection(kernelId)
    }, delay)
    retries.set(kernelId, { cancel })
  }

  /** Opens the kernel again once its pause is over, whatever the directory says in between. */
  const reopenLater = (kernelId: KernelId, delayMs: number) => {
    if (closed || retries.has(kernelId)) return
    const cancel = schedule(() => {
      retries.delete(kernelId)
      if (!closed && !connections.has(kernelId) && retryDelay(kernelId) !== null && kernels.get().byId[kernelId]) openConnection(kernelId)
    }, delayMs)
    retries.set(kernelId, { cancel })
  }

  const watchRooms = (kernelId: KernelId, connection: KernelConnection) => {
    if (connection.watching || connection.watchPending) return
    connection.watchPending = true
    connection.watchAgain = false
    const live = () => !closed && connections.get(kernelId) === connection
    connection.link.watchRoomList().then(() => {
      connection.watchPending = false
      if (!live()) return
      const recovered = connection.watchProblem !== null
      connection.watching = true
      connection.watchFailures = 0
      connection.watchProblem = null
      // The snapshot read while the subscription was failing carries the warning; read it again to clear it.
      if (recovered) void connection.inventory.read()
      else if (!connection.inventory.reading() && connection.snapshot && !(kernelId in assistants.get())) {
        assistants.update(state => applyAssistants(state, kernelId, connection.snapshot!))
      }
    }, error => {
      if (!live()) return
      // The kernel withholds Room-list watching while this device's screen is locked; unlock announces missed events and resumes it.
      if (withheldByDeviceLock(error)) {
        connection.watchPending = false
        if (connection.watchAgain && connection.link.status().state === "ready") watchRooms(kernelId, connection)
        return
      }
      // Keep the remembered list while a restart races subscription setup.
      if (connection.link.status().state === "ready" && !isKernelAwayMessage(errorReason(error))) {
        connection.watchProblem = `Room changes are not announced: ${errorReason(error)}`
        rooms.update(state => markRoomListFailed(state, kernelId, connection.watchProblem!))
      }
      const attempt = connection.watchFailures++
      connection.cancelWatchRetry = schedule(() => {
        connection.cancelWatchRetry = null
        connection.watchPending = false
        if (live() && connection.link.status().state === "ready") watchRooms(kernelId, connection)
      }, retryDelays[Math.min(attempt, retryDelays.length - 1)] ?? 10_000)
    })
  }

  const onLinkStatus = (kernelId: KernelId, connection: KernelConnection) => {
    const status = connection.link.status()
    chooseMachinesFrom()
    if (status.state === "ready") {
      if (machinesFrom === kernelId) connection.machines.read()
      retries.get(kernelId)?.cancel(); retries.delete(kernelId)
      failures.delete(kernelId); notBefore.delete(kernelId)
      readUnknownStars(kernelId)
      watchRooms(kernelId, connection)
      connection.inventory.linkChanged(true)
      if (launchWanted.has(kernelId)) connection.launch.linkReturned()
    } else {
      connection.lastCatalogRevision = null
      connection.inventory.linkChanged(false)
      if (status.state === "unreachable") retryLater(kernelId)
    }
  }

  // Only changes of the rows the lists show are heard: the Room list reads no relay, machine, terminal or account data.
  const onEvent = (kernelId: KernelId, connection: KernelConnection, event: KernelEventRecord) => {
    connection.launch.hear(event)
    if (machinesFrom === kernelId) connection.machines.hear(event)
    if (event.event === "relay_status_changed") {
      const status = (event as { readonly status?: { readonly machine_alias?: unknown; readonly os_machine_name?: unknown; readonly machine_name_chosen?: unknown } }).status
      const name = [status?.machine_alias, status?.os_machine_name].find((value): value is string => typeof value === "string" && Boolean(value.trim()))?.trim()
      const chosen = typeof status?.machine_name_chosen === "boolean" ? status.machine_name_chosen : undefined
      if (name) {
        const prior = lastRelayMachineName.get(kernelId)
        const osName = typeof status?.os_machine_name === "string" ? status.os_machine_name.trim() : ""
        lastRelayMachineName.set(kernelId, name)
        const priors = [prior, chosen === false ? null : osName].filter((value): value is string => Boolean(value) && value !== name)
        updateKernels(state => applyObservedMachineName(state, kernelId, name, priors, { chosen, authoritative: true }))
      }
      return
    }
    const locked = deviceLockedIn(event)
    if (locked !== null) connection.inventory.setLocked(locked)
    if (event.event === "client_catalog_changed") {
      const rawRevision = (event as { readonly revision?: unknown }).revision
      const revision = typeof rawRevision === "number" ? rawRevision : null
      if (revision !== null) {
        if (connection.lastCatalogRevision !== null && revision <= connection.lastCatalogRevision) return
        connection.lastCatalogRevision = revision
      }
      connection.inventory.revalidate("changed")
      return
    }
    if (event.event === "room_list_changed") { connection.inventory.revalidate("changed"); return }
    if (announcesMissedEvents(event)) {
      if (!announcesUnlock(event)) connection.lastCatalogRevision = null
      connection.inventory.setLocked(false)
      if (!connection.watching && connection.link.status().state === "ready") {
        if (connection.watchPending) connection.watchAgain = true
        else watchRooms(kernelId, connection)
      }
      for (const listener of [...missedEventListeners.get(kernelId) ?? []]) listener(event)
      connection.staleSnapshot = connection.staleSnapshot ?? connection.snapshot
      connection.snapshot = null
      if (connection.inventory.reading()) connection.readInvalidated = true
      if (launchWanted.has(kernelId)) connection.launch.warm()
      connection.inventory.revalidate("changed")
      return
    }
    if (event.event !== "room_list_rows_changed") return
    const change = readRowsChanged(event)
    // A read in flight may predate the event, so keep the delta to replay onto its answer and schedule one more read;
    // project the delta immediately onto the latest provisional snapshot so the sidebar never waits for the in-flight read.
    if (!change || !connection.snapshot || connection.inventory.reading()) {
      if (change && connection.inventory.reading()) connection.pendingRowChanges.push(change)
      const base = connection.staleSnapshot ?? connection.snapshot
      if (change && base) {
        const holdsSettled = settleAcceptedHoldsOnRowDelta(kernelId, change, base)
        const provisional = applyRowsChanged(base, change)
        connection.staleSnapshot = provisional
        displayedSnapshots.set(kernelId, provisional)
        launch.update(state => applyLaunchProjects(applyLaunchTarget(state, kernelId, provisional.launch_target ?? null), kernelId, provisional.projects ?? []))
        rooms.update(state => applyStars(applyRooms(state, kernelId, provisional), kernelId))
        if (connection.watchProblem) rooms.update(state => markRoomListFailed(state, kernelId, connection.watchProblem!))
        agents.update(state => applyAgents(state, kernelId, provisional))
        assistants.update(state => applyAssistants(state, kernelId, provisional))
        assistantDefaultCleared.update(state => applyDefaultClearedSnapshot(state, kernelId, provisional))
        if (holdsSettled) { publishAgents(); publishAssistants() }
      }
      connection.inventory.revalidate("changed")
      return
    }
    connection.inventory.rowsApplied()
    const holdsSettled = settleAcceptedHoldsOnRowDelta(kernelId, change, connection.snapshot)
    show(kernelId, connection, applyRowsChanged(connection.snapshot, change))
    if (holdsSettled) { publishAgents(); publishAssistants() }
  }

  let carriedTimer: (() => void) | null = null
  /** Changes the machine list and keeps the clock of its carried machines running. */
  const updateMachines = (change: (state: MachinesState) => MachinesState, acceptInventoryTransitions = false) => {
    machines.update(state => expireCarried(change(state), now()))
    updateKernels(state => state, acceptInventoryTransitions)
    carriedTimer?.(); carriedTimer = null
    const due = nextCarriedExpiry(machines.get())
    if (!closed && due !== null) carriedTimer = schedule(() => { carriedTimer = null; updateMachines(state => state) }, Math.max(0, due - now()))
  }

  const showMachines = (kernelId: KernelId, payload: MachinesPayload) => updateMachines(state => applyMachines(kernelId, payload, state, now(), kernels.get().byId[kernelId]?.machineId ?? null), true)

  const openConnection = (kernelId: KernelId) => {
    if (closed || connections.has(kernelId)) return
    const link = openKernelLink(kernelId)
    let connection: KernelConnection
    const reader = startLaunchReader({ link, now, schedule, freshMs: launchFreshMs, current: () => launchOf(launch.get(), kernelId), update: patch => launch.update(state => applyLaunch(state, kernelId, patch)), live: () => !closed && connections.get(kernelId) === connection })
    const live = () => !closed && connections.get(kernelId) === connection
    const inventory = startKernelInventoryStore({
      now, schedule, jitter, retryDelaysMs: retryDelays, visibility: deps.visibility ?? pageVisibility(), live,
      linkReady: () => link.status().state === "ready",
      read: () => readCompletePublicSnapshot(
        { send: boundedSend(link, schedule) },
        { onAttemptStart: () => { connection.pendingRowChanges = [] } },
      ),
      apply: snapshot => {
        if (connection.readInvalidated && connection.staleSnapshot !== null) {
          connection.readInvalidated = false
          connection.pendingRowChanges = []
          return
        }
        const readSentAt = connection.readSentAt
        let merged = snapshot
        if (connection.pendingRowChanges.length > 0) {
          for (const change of connection.pendingRowChanges) {
            if (
              change.versions.inventory_version === snapshot.inventory_version
              || (typeof change.versions.generated_at_ms === "number"
                && typeof snapshot.generated_at_ms === "number"
                && change.versions.generated_at_ms < snapshot.generated_at_ms)
            ) continue
            merged = applyRowsChanged(merged, change)
          }
          connection.pendingRowChanges = []
        }
        connection.readInvalidated = false
        const holdsSettled = settleAcceptedHoldsOnSnapshot(kernelId, merged, readSentAt)
        show(kernelId, connection, merged)
        if (holdsSettled) { publishAgents(); publishAssistants() }
      },
      failed: reason => { connection.snapshot = null; connection.readInvalidated = false; connection.pendingRowChanges = []; rooms.update(state => markRoomListFailed(state, kernelId, reason)) },
      readStarted: () => { connection.readSentAt = changes; connection.pendingRowChanges = []; connection.readInvalidated = false },
      readEnded: () => { connection.readSentAt = null; forgetSettledStars(kernelId, connection) },
    })
    // The first link of a kernel in this page starts from what the cache held; a link opened again has lost whatever it missed.
    const cached = unconsumedRemembered.get(kernelId)
    unconsumedRemembered.delete(kernelId)
    inventory.seed(cached?.confirmedAt ?? null)
    const machinesReader = startMachinesReader({
      link, schedule, retryDelaysMs: retryDelays, live,
      apply: payload => { if (machinesFrom === kernelId) showMachines(kernelId, payload) },
      refused: () => { machinesRefused.add(kernelId); if (machinesFrom === kernelId) { machinesFrom = null; chooseMachinesFrom() } },
    })
    const initialSnapshot = cached && inventory.state().phase === "fresh" ? cached.snapshot : null
    const provisionalBase = initialSnapshot ?? cached?.snapshot ?? displayedSnapshots.get(kernelId) ?? null
    connection = { link, stop: () => {}, watching: false, watchPending: false, watchAgain: false, watchFailures: 0, watchProblem: null, cancelWatchRetry: null, inventory, snapshot: initialSnapshot, staleSnapshot: provisionalBase, lastCatalogRevision: null, pendingRowChanges: [], readInvalidated: false, launch: reader, machines: machinesReader, readSentAt: null }
    const stopStatus = link.onStatus(() => onLinkStatus(kernelId, connection))
    const stopEvents = link.onEvent(event => {
      if (event.event === "room_list_rows_changed" && !connection.inventory.reading() && !hasAcceptedHold(kernelId) && restatesLists(kernelId, event as RowsChanged)) return
      onEvent(kernelId, connection, event)
    })
    connection.stop = () => { stopStatus(); stopEvents() }
    connections.set(kernelId, connection)
    feeds.get(kernelId)?.attach(link)
    // The cached list stands in for the first read, so what that read would have told the other stores is told from it.
    if (connection.snapshot) show(kernelId, connection, connection.snapshot, true)
    for (const scope of launchScopes.get(kernelId)?.values() ?? []) reader.warm(scope)
    for (const workspace of launchWorkspaces.get(kernelId) ?? []) reader.warm(undefined, workspace)
    onLinkStatus(kernelId, connection)
  }

  const syncDirectory = (): Promise<void> => {
    if (closed || signedOut) return Promise.resolve()
    if (syncing) {
      syncAgain = true
      return syncing
    }
    syncing = (async () => {
      do {
        syncAgain = false
        // An answer belongs to the person who was signed in when it was asked for: after a retirement it is dropped, and the retirement asked for the next read.
        const owner = ownerEpoch
        try {
          const entries = await deps.directory.list()
          if (closed) return
          if (owner !== ownerEpoch) continue
          directoryRetry?.()
          directoryRetry = null
          const present = new Set(entries.map(entry => entry.kernelId))
          data?.put(kernelsResource, null, undefined, entries.map(({ presence: _presence, lastSeenAt: _lastSeenAt, ...entry }) => withPresenceMemory(entry)))
          data?.retainKernels(present)
          for (const kernelId of kernels.get().order) {
            if (!present.has(kernelId)) {
              closeConnection(kernelId); failures.delete(kernelId); notBefore.delete(kernelId); unconsumedRemembered.delete(kernelId); displayedSnapshots.delete(kernelId); lastRelayMachineName.delete(kernelId)
              clearKernelAcceptedHolds(kernelId)
              rooms.update(state => forgetKernelRooms(state, kernelId))
              agents.update(state => forgetKernelAgents(state, kernelId))
              assistants.update(state => forgetKernelAssistants(state, kernelId))
              assistantDefaultCleared.update(state => forgetKernelDefaultCleared(state, kernelId))
              accountIdentities.update(state => forgetKernelAccounts(state, kernelId))
            }
          }
          // A kernel that was offline and is listed again has come back: its old link, pauses and failed attempts say nothing of the path now.
          for (const entry of entries) {
            if (!kernelCameBack(kernels.get().byId[entry.kernelId], entry)) continue
            retries.get(entry.kernelId)?.cancel(); retries.delete(entry.kernelId)
            failures.delete(entry.kernelId); notBefore.delete(entry.kernelId)
            // A Room may hold the shared link too: the stale transport is retired so every holder takes the one opened now.
            closeConnection(entry.kernelId); openKernelLink.retire(entry.kernelId)
          }
          // A kernel marked Update needed is the one a list that missed its change keeps wrong: when the directory shows it alive again, the machine list is read afresh.
          const heardAgain = entries.some(entry => { const before = kernels.get().byId[entry.kernelId]; return before?.connectivity.state === "needs-update" && (entry.lastSeenAt ?? 0) > (before.heartbeatAt ?? 0) })
          updateKernels(state => {
            let next = applyDirectory(state, entries, now())
            for (const entry of entries) {
              const status = observedLinks.get(entry.kernelId)
              if (!state.byId[entry.kernelId] && status) next = applyLinkStatus(next, entry.kernelId, status, now())
            }
            return next
          })
          if (heardAgain && machinesFrom !== null) connections.get(machinesFrom)?.machines.read()
          // Ready means the kernels are listed: a reader that acts on the phase sees them.
          directoryPhase.update(() => ({ state: "ready" }))
          for (const entry of entries) {
            if (dormant(entry.kernelId) || entry.presence === "offline" && observedLinks.get(entry.kernelId)?.state !== "ready") continue
            // A kernel whose last attempt failed is opened again on its growing pauses: a fresh heartbeat is no reason to skip them.
            const wait = (notBefore.get(entry.kernelId) ?? 0) - now()
            if (!connections.has(entry.kernelId) && wait > 0) reopenLater(entry.kernelId, wait)
            else openConnection(entry.kernelId)
          }
          // A presence stream can be unavailable while the kernel is down (including a cold open).
          // Keep checking the directory until it can give the Navigator a reachable target again.
          if (entries.length > 0 && !entries.some(entry => entry.presence === "offline" || dormant(entry.kernelId))) directoryPolls = 0
          if (entries.length === 0 || entries.some(entry => entry.presence === "offline" || dormant(entry.kernelId))) {
            directoryRetry = schedule(() => { directoryRetry = null; void syncDirectory() }, nextDirectoryPollMs())
          }
        } catch (error) {
          if (closed) return
          if (owner !== ownerEpoch) continue
          directoryPhase.update(phase => phase.state === "ready" ? phase : { state: "failed", reason: errorReason(error) })
          directoryRetry ??= schedule(() => { directoryRetry = null; void syncDirectory() }, nextDirectoryPollMs())
        }
      } while (syncAgain && !signedOut)
      // Cleared in the same turn as the last check: a change heard between the two would set `syncAgain` for a loop that already ended.
      syncing = null
    })()
    return syncing
  }

  let kernelRemovalWatchers = 0
  let kernelRemovalRead = 0
  const syncKernelRemovals = async () => {
    if (closed || signedOut || !data || !kernelRemovalWatchers || !deps.directory.listPendingRemovals) return
    const owner = ownerEpoch
    const read = ++kernelRemovalRead
    try {
      const pending = await deps.directory.listPendingRemovals()
      if (!closed && !signedOut && owner === ownerEpoch && read === kernelRemovalRead) {
        data.put(pendingKernelRemovalsResource, null, undefined, pending)
      }
    } catch (error) {
      console.warn("Could not read pending kernel removals", error instanceof Error ? error.name : "Error")
    }
  }
  // A page nobody sees may have missed a change of the machine list: when it is shown again the list is read, as the Room list is.
  const pageVisible = deps.visibility ?? pageVisibility()
  const stopWatchingVisibility = pageVisible?.onChange(() => { if (pageVisible.visible() && machinesFrom !== null) connections.get(machinesFrom)?.machines.read() })
  const stopWatchingDirectory = deps.directory.onChanged(() => { void syncDirectory(); void syncKernelRemovals() })
  void syncDirectory()

  /**
   * The layer deleted the records this Navigator was seeded from: another person is signed in, or nobody is. Nothing built from them may
   * stay on screen or keep talking: connections, Rooms and every projection start over, and the directory is read again when another person is signed in now.
   */
  const stopOwnerRetirement = data?.onRetired(() => {
    if (closed) return
    ownerEpoch++
    removals.clear()
    remembered = []; unconsumedRemembered.clear(); remembering.clear(); displayedSnapshots.clear()
    for (const [room, key] of [...roomSessions]) {
      const [kernelId, roomId] = JSON.parse(key) as [KernelId, string]
      for (const listener of [...roomRemovals]) listener(kernelId, roomId)
      void room.close()
    }
    const known = new Set<KernelId>([...kernels.get().order, ...connections.keys(), ...observedLinks.keys()])
    for (const kernelId of known) { closeConnection(kernelId); openKernelLink.retire(kernelId) }
    for (const { cancel } of retries.values()) cancel()
    for (const mine of stars.values()) { mine.cancelRead?.(); for (const done of mine.waiting.splice(0)) done({ changed: false, reason: "This account changed." }) }
    for (const timer of [directoryRetry, statusTimer]) timer?.()
    directoryRetry = null; statusTimer = null
    retries.clear(); failures.clear(); notBefore.clear(); observedLinks.clear(); stars.clear(); created.clear(); lastRelayMachineName.clear()
    launchWanted.clear(); launchWorkspaces.clear(); launchScopes.clear()
    directoryPolls = 0
    machinesFrom = null
    carriedTimer?.(); carriedTimer = null
    dropRoomChanges()
    clearAllAcceptedHolds()
    machines.update(() => noMachines)
    updateKernels(() => noKernels)
    rooms.update(() => noRooms)
    agents.update(() => noAgents)
    assistants.update(() => noAssistants)
    assistantDefaultCleared.update(() => noAssistantDefaultCleared)
    launch.update(() => noLaunch)
    accountIdentities.update(() => noAccountIdentities)
    directoryPhase.update(() => ({ state: "loading" }))
    // Retiring a still-leased Room link can publish its old presence during teardown.
    presenceMemory.clear()
    // After a sign-out nothing is read: a request now would bring back the session that is being closed.
    signedOut = data.principal() === null
    if (!signedOut) void syncDirectory()
  })

  /** Another tab's purge reached this page before Cloud confirmed who is signed in here: the person now named is read for. */
  const stopOwnerSettlement = data?.onSettledAfterRetirement(() => {
    if (closed || !signedOut) return
    signedOut = false
    void syncDirectory()
  })

  /** Sends a change the kernel confirms with its own reply, which brings the row it changed; without a list to apply it to, the list is read. */
  const confirmed = async (kernelId: KernelId, { request, confirmation }: { readonly request: Record<string, unknown>; readonly confirmation: string }): Promise<KernelChangeResult> => {
    const connection = connections.get(kernelId)
    if (!connection) return { changed: false, reason: "The machine is not connected." }
    let reply: Record<string, unknown>
    const before = connection.snapshot
    try {
      reply = await connection.link.send<Record<string, unknown>>(request)
      if (!(confirmation in reply)) return { changed: false, reason: "The machine did not confirm the change. Try again." }
    } catch (error) {
      return { changed: false, reason: errorReason(error) }
    }
    const row = reply[confirmation]
    // Rows that arrived while the command was pending are newer than the confirmation, so the list is read instead of putting the confirmed row over them.
    const applied = connection.snapshot && connection.snapshot === before && !connection.inventory.reading() && typeof row === "object" && row !== null ? applyConfirmedChange(connection.snapshot, confirmation, row as Record<string, unknown>) : null
    if (applied) { connection.inventory.rowsApplied(); show(kernelId, connection, applied) }
    else await refresh(kernelId)
    return { changed: true }
  }

  /** The kernel announces every star with the rows it changed; when those rows are what the lists already show there is nothing to read. */
  const restatesLists = (kernelId: KernelId, event: RowsChanged): boolean => {
    const { sessions, projects } = event
    if (!Array.isArray(sessions) || !Array.isArray(projects) || sessions.length + projects.length === 0) return false
    if (event.removed_session_ids?.length || event.removed_project_ids?.length) return false
    if (event.assistants?.length || event.removed_assistant_ids?.length || event.assistant_default_cleared_at_ms !== undefined) return false
    const delta = { inventory_version: "", sessions, projects }
    const listed = roomsOf(applyRooms(noRooms, kernelId, delta), kernelId)
    if (listed.rooms.length !== sessions.length || listed.projects.length !== projects.length) return false
    const known = roomsOf(rooms.get(), kernelId)
    const knownAgents = agents.get()[kernelId] ?? {}
    const deltaAgents = applyAgents(noAgents, kernelId, delta)[kernelId] ?? {}
    return listed.rooms.every(room => same(known.rooms.find(entry => entry.id === room.id), room) && same(knownAgents[room.id], deltaAgents[room.id]))
      && listed.projects.every(project => same(known.projects.find(entry => entry.id === project.id), project))
  }

  /** Reads what the kernel holds for a star. */
  const readStar = async (mine: Star): Promise<boolean> => {
    const connection = connections.get(mine.kernelId)
    if (!connection) throw new Error("The machine is not connected.")
    const reading = await readCompletePublicSnapshot(connection.link)
    if (reading.kind !== "snapshot") throw new Error(reading.reason)
    return pinnedOf(applyRooms(noRooms, mine.kernelId, reading.snapshot), mine.kernelId, mine.target)
  }

  /**
   * Settles a star with the kernel, one request at a time so the kernel receives clicks in the order they were made. Clicks made meanwhile are covered by the next request, or by none when the kernel already holds the wish.
   * After a failure that may have changed the kernel (a timeout, a dropped link) what the kernel holds is unknown: the star is read before anything is decided, and a star with no click waiting is read again when the link is good.
   */
  const settleStar = async (mine: Star) => {
    mine.sending = true
    mine.cancelRead?.()
    mine.cancelRead = null
    while (mine.waiting.length > 0 || mine.confirmed === null) {
      const answering = mine.waiting.splice(0)
      const wish = mine.wanted
      let result: KernelChangeResult = { changed: true }
      try {
        if (mine.confirmed === null) {
          mine.confirmed = await readStar(mine)
          mine.readFailures = 0
        }
        if (answering.length > 0 && wish !== mine.confirmed) {
          const { request, confirmation, field } = mine.build(wish)
          const connection = connections.get(mine.kernelId)
          if (!connection) throw new KernelRefusal("The machine is not connected.")
          try {
            const reply = await connection.link.send<Record<string, unknown>>(request)
            const confirmed = reply[confirmation]
            const saved = typeof confirmed === "object" && confirmed !== null ? (confirmed as Record<string, { pinned?: unknown } | undefined>)[field]?.pinned : undefined
            if (!(confirmation in reply)) throw new KernelRefusal("The machine did not confirm the change. Try again.")
            mine.confirmed = typeof saved === "boolean" ? saved : wish
          } catch (error) {
            if (!refusedByKernel(error)) mine.confirmed = null
            throw error
          }
        }
      } catch (error) {
        result = { changed: false, reason: errorReason(error) }
        if (mine.confirmed === null) mine.readFailures++
      }
      if (mine.waiting.length === 0 && mine.confirmed !== null) mine.wanted = mine.confirmed
      mine.changedAt = ++changes
      for (const answer of answering) answer(result)
      // With no click waiting, an unknown star is read again when the link is good, not in a loop here.
      if (mine.waiting.length === 0 && mine.confirmed === null) break
    }
    mine.sending = false
    forgetSettledStars(mine.kernelId, connections.get(mine.kernelId))
    if (closed || !connections.has(mine.kernelId)) return
    rooms.update(state => withPinned(state, mine.kernelId, mine.target, mine.wanted))
    if (mine.confirmed === null) readWhenLinkIsGood(mine)
  }

  /** Reads an unknown star once its link is ready; a link that stays ready while the read keeps failing is tried again with the usual pauses. */
  const readWhenLinkIsGood = (mine: Star) => {
    const connection = connections.get(mine.kernelId)
    if (!connection || mine.sending || mine.cancelRead || mine.confirmed !== null || connection.link.status().state !== "ready") return
    if (mine.readFailures === 0) {
      void settleStar(mine)
      return
    }
    mine.cancelRead = schedule(() => {
      mine.cancelRead = null
      if (!closed && connections.get(mine.kernelId) === connection) void settleStar(mine)
    }, retryDelays[Math.min(mine.readFailures - 1, retryDelays.length - 1)] ?? 10_000)
  }

  /** Shows the star now, then lets the kernel's reply settle it: no list is read again, and a refusal puts it back to what the kernel last confirmed. */
  const star = (kernelId: KernelId, target: StarTarget, pinned: boolean, build: (pinned: boolean) => StarRequest): Promise<KernelChangeResult> => {
    const connection = connections.get(kernelId)
    if (!connection) return Promise.resolve({ changed: false, reason: "The machine is not connected." })
    const key = `${kernelId}/${target.kind}/${target.id}`
    const shown = pinnedOf(rooms.get(), kernelId, target)
    const mine = stars.get(key) ?? { kernelId, target, wanted: shown, confirmed: shown, build, readFailures: 0, cancelRead: null, sending: false, waiting: [], changedAt: 0 }
    mine.wanted = pinned
    mine.changedAt = ++changes
    stars.set(key, mine)
    rooms.update(state => withPinned(state, kernelId, target, pinned))
    const answered = new Promise<KernelChangeResult>(resolve => mine.waiting.push(resolve))
    if (!mine.sending) void settleStar(mine)
    return answered
  }

  const reportPromptFailure = (agent: AgentRef, action: PromptFailure["action"], error: unknown) => {
    const kernel = kernels.get().byId[agent.kernelId]
    prompts.fail({ agent, action, cause: promptFailureCause(kernel && kernelConnectivity(kernel), error), kernelName: kernel?.name ?? agent.kernelId })
  }
  const settled = async <T>(agent: AgentRef | null, action: PromptFailure["action"], request: () => Promise<T>): Promise<T> => {
    try {
      const result = await request()
      if (agent) prompts.dismissFailure(agent, action)
      return result
    } catch (error) {
      // A Stop nobody answered is not a failure yet: the Stop turn reads the kernel's answer once the link is back.
      // Nor is one the person has to confirm again: the Stop asks them anew.
      if (agent && !(error instanceof StopUnconfirmed) && !(error instanceof StopScopeChanged)) reportPromptFailure(agent, action, error)
      throw error
    }
  }
  // A lost connection stops being the reason once the kernel answers again.
  const stopWatchingConnections = kernels.subscribe(() => {
    for (const failure of prompts.failures.get()) {
      const kernel = kernels.get().byId[failure.agent.kernelId]
      if (promptFailureEndsWithConnection(failure) && kernel && kernelConnectivity(kernel).state === "connected") prompts.dismissFailure(failure.agent, failure.action)
    }
  })

  const stopStartingAgents = prompts.pending.subscribe(() => {
    const rows = prompts.pending.get()
    const currentRowIds = new Set(rows.map(row => row.id))
    for (const seenId of seenAcceptedPromptRows) {
      if (!currentRowIds.has(seenId)) seenAcceptedPromptRows.delete(seenId)
    }
    const nextSending = new Set(
      rows
        .filter(row => promptStarting([row], row.agent))
        .map(row => agentWorkingKey(row.agent.kernelId, row.agent.sessionId, row.agent.agentId)),
    )
    for (const row of rows) {
      if ((row.state !== "accepted" && row.state !== "queued") || seenAcceptedPromptRows.has(row.id)) continue
      seenAcceptedPromptRows.add(row.id)
      const kernel = kernels.get().byId[row.agent.kernelId]
      if (kernel && kernelPresenceValue(kernel).state === "offline") continue
      const key = agentWorkingKey(row.agent.kernelId, row.agent.sessionId, row.agent.agentId)
      const snap = connections.get(row.agent.kernelId)?.snapshot ?? displayedSnapshots.get(row.agent.kernelId) ?? null
      acceptedWorkingHolds.set(key, {
        key,
        kernelId: row.agent.kernelId,
        sessionId: row.agent.sessionId,
        agentId: row.agent.agentId,
        acceptedOrder: ++changes,
        acceptedRoomReadOrder: row.answeredRoomReadOrder ?? null,
        baselineInventoryVersion: snap?.inventory_version ?? null,
        baselineActivityRevision: snap?.activity_revision ?? null,
        baselineGeneratedAtMs: typeof snap?.generated_at_ms === "number" ? snap.generated_at_ms : null,
      })
    }
    sendingAgents = nextSending
    if (!rebuildWorkingHolds()) return
    publishAgents()
    publishAssistants()
  })
  const stops = startStopTurns({ request: (agent, scope) => navigator.prompts.stop(agent, scope), prompts, agents, assistants, kernels, schedule, ends: stopEnds })

  const requestKernel: Navigator["requestKernel"] = async (kernelId, request, options) => {
    const connection = connections.get(kernelId)
    if (!connection) throw Error("The machine is not connected.")
    return connection.link.send<Record<string, unknown>>(request, options)
  }
  const navigator: Navigator = {
    ...(deps.directory.undoRemoval ? {
      watchKernelRemovals() {
        kernelRemovalWatchers++
        void syncKernelRemovals()
        return () => { kernelRemovalWatchers-- }
      },
      async listPendingKernelRemovals() {
        if (closed || signedOut || !deps.directory.listPendingRemovals) return []
        const owner = ownerEpoch
        const read = ++kernelRemovalRead
        const pending = await deps.directory.listPendingRemovals()
        if (!closed && !signedOut && owner === ownerEpoch && read === kernelRemovalRead && data) {
          data.put(pendingKernelRemovalsResource, null, undefined, pending)
        }
        return pending
      },
      async undoKernelRemoval(removal: PendingKernelRemoval) {
        // Row 2325: removing an offline machine also asked connected kernels to forget it, so
        // Undo restores only removal.machineId on connected kernels before completing the Cloud
        // undo. Unexpected failures (e.g. locked kernel, timeout) surface with the machine name
        // and leave the Cloud pending removal intact so Undo can be pressed again.
        const machineId = typeof removal.machineId === "string" ? removal.machineId.trim() : ""
        let restoredOnAny = false
        if (machineId) {
          const currentMachines = machines.get()
          const online = onlineMachineIds(kernels.get())
          const needsRestore = !online.has(machineId)
            && !(currentMachines.phase === "known" && machineId in currentMachines.listed)
          if (needsRestore) {
            const knownKernels = kernels.get().byId
            const readyConnections = [...connections.entries()].filter(([id, connection]) =>
              connection.link.status().state === "ready"
              && !machinesRefused.has(id)
              && !knownKernels[id]?.shared)
            if (readyConnections.length > 0) {
              const request = approveMachineRequest(machineId, { forgottenOnly: true })
              const notForgotten = (message: string, code?: string | null) =>
                code === "local_transport_error" && message.includes("was forgotten on this kernel")
              const results = await Promise.allSettled(readyConnections.map(([, { link }]) =>
                link.send(request, { timeoutMs: answerWaitMs, expectedFailure: notForgotten })))
              const unexpectedFailures: string[] = []
              for (const result of results) {
                if (result.status === "fulfilled") {
                  restoredOnAny = true
                } else {
                  const reason = errorReason(result.reason)
                  const code = (result.reason as { code?: string | null } | null)?.code ?? null
                  if (!notForgotten(reason, code)) unexpectedFailures.push(reason)
                }
              }
              if (unexpectedFailures.length > 0) {
                const detail = unexpectedFailures[0]
                throw new Error(detail ? `Could not restore ${removal.kernelName}. ${detail}` : `Could not restore ${removal.kernelName}. Try again.`)
              }
            }
          }
        }
        await deps.directory.undoRemoval!(removal)
        await Promise.all([syncDirectory(), syncKernelRemovals()])
        if (restoredOnAny && machinesFrom !== null) await connections.get(machinesFrom)?.machines.refresh()
      },
    } : {}),
    // The kernel usually has the agent idle by the time it has taken a Stop, so the Room list is read at once rather than when the next announcement arrives.
    stops,
    prompts: {
      ...prompts,
      // A request that the kernel answers clears what an earlier try ran into; one that ends in an error replaces it, so a repeated failure never flickers.
      stop: (agent, scope) => settled(agent, "stop", async () => {
        const receipt = await prompts.stop(agent, scope)
        if (!receipt.startedNext && acceptedWorkingHolds.delete(agentWorkingKey(agent.kernelId, agent.sessionId, agent.agentId)) && rebuildWorkingHolds()) {
          publishAgents()
          publishAssistants()
        }
        void refresh(agent.kernelId)
        return receipt
      }),
      hideAgent: async (agent, hidden) => { await prompts.hideAgent(agent, hidden); void refresh(agent.kernelId) },
      hideSubAgents: async (agent, hidden) => { await prompts.hideSubAgents(agent, hidden); void refresh(agent.kernelId) },
      setAgentParent: async (agent, parent) => { await prompts.setAgentParent(agent, parent); void refresh(agent.kernelId) },
      updateProfile: (agent, selection) => settled(agent, "settings", () => prompts.updateProfile(agent, selection)),
      setConfiguration: (agent, mode, permission) => settled(agent, "settings", () => prompts.setConfiguration(agent, mode, permission)),
      submit: (target, prompt, attachments, dispatched, selections, stagedPendingId) => settled(target.kind === "agent" || target.kind === "roomDefault" ? target.agent : null, "send", () => prompts.submit(target, prompt, attachments, dispatched, selections, stagedPendingId)),
    },
    requestKernel,
    workflows: startWorkflowActions(requestKernel),
    dictation,
    machineAcquisition,
    usageLimitResume,
    toolLoading,
    browserH264,
    openViewLink: kernelId => openKernelLink(kernelId),
    onMissedEvents(kernelId, listener) {
      // Its own entry per call, so two views that pass the same function do not end each other.
      const held = (event: KernelEventRecord) => listener(event)
      const listeners = missedEventListeners.get(kernelId) ?? new Set()
      missedEventListeners.set(kernelId, listeners.add(held))
      return () => { listeners.delete(held) }
    },
    openFileWatchLink: kernelId => deps.openKernelLink(kernelId),
    data,
    watchKernelResource(kernelId, resource, params, feedParams, show) {
      if (!resource.feed) throw new Error(`${resource.name} is not on the machine resource feed`)
      const current = () => { const view = data?.view(resource, kernelId, params); if (view?.state === "data") show(view.data) }
      current()
      return feedOf(kernelId).watch(resource.feed, feedParams, {
        requireFresh: resource.name === "device.mobile" && data?.view(resource, kernelId, params).state === "never-loaded",
        snapshot: (value, revision) => {
          if (data) { data.put(resource, kernelId, params, value, { revision }); current(); return }
          const sanitized = resource.sanitize(value)
          if (sanitized !== undefined) show(sanitized)
        },
        // The kernel confirmed the remembered copy: it is the current answer, so a view waiting for the kernel hears it.
        unchanged: () => { data?.confirm(resource, kernelId, params); current() },
      }, data?.revision(resource, kernelId, params) ?? null)
    },
    watchKernelFeed: (kernelId, feed, feedParams, watcher) => feedOf(kernelId).watch(feed, feedParams, watcher),
    async relayPublicKey(kernelId) {
      const link = openKernelLink(kernelId)
      try {
        const key = await link.relayPublicKey?.()
        if (!key) throw Error("The machine has not answered yet. Try again in a moment.")
        return key
      } finally { await link.close().catch(() => undefined) }
    },
    openRoom(kernelId, roomId, preferredAgentId) {
      const key = createdKey(kernelId, roomId)
      // A window opened again within the grace time takes back the session its last window left: still attached, still watched.
      const parked = lingering.get(key)
      if (parked && !closed) { lingering.delete(key); parked.cancel(); parked.room.showing(true); return parked.room }
      const listing = (): RoomListing | null => {
        const summary = roomsOf(rooms.get(), kernelId).rooms.find(room => room.id === roomId)
        const made = created.get(createdKey(kernelId, roomId))
        if (!summary) return made ?? null
        return {
          title: summary.title,
          // The Room list does not carry an agent's settings; one this page created keeps the choices it was created with.
          agents: agentsOfRoom(agents.get(), kernelId, roomId).map(agent => {
            const chosen = made?.agents.find(candidate => candidate.id === agent.id)
            return {
              id: agent.id, name: agent.name, provider: chosen?.provider ?? agent.provider ?? "", model: chosen?.model ?? agent.model ?? "",
              ...(chosen ? { effort: chosen.effort, mode: chosen.mode, permission: chosen.permission } : {}), status: agent.status, unread: agent.unread, hidden: agent.hidden, banners: [],
            }
          }),
        }
      }
      const listed = { get: listing, subscribe: (listener: () => void) => { const stopRooms = rooms.subscribe(listener), stopAgents = agents.subscribe(listener); return () => { stopRooms(); stopAgents() } } }
      const room = startRoomSession({ kernelId, roomId, ...(preferredAgentId ? { preferredAgentId } : {}), preview: rememberedView(kernelId, roomId), listed, openKernelLink, retry: kernelRetryPolicy(kernels, kernelId), reconnect: () => navigator.reconnectKernel(kernelId), acknowledge: agentId => navigator.acknowledgeAgentOutputSeen(kernelId, roomId, agentId), skillsChanged: change => { for (const listener of [...skillsChanges]) listener(kernelId, change) } })
      // A streaming turn changes the Room many times a second; its view is remembered at most every `roomViewSaveGapMs`, and once more when the window closes.
      const owner = ownerEpoch
      let remembered: RoomViewSnapshot | undefined
      const rememberView = () => {
        const { phase, title, agents, transcripts } = room.state.get()
        if (owner !== ownerEpoch || phase === "archived" || !room.knownSessionState() || (remembered?.title === title && remembered.agents === agents && remembered.transcripts === transcripts)) return
        // One stripe can finish its read while the Room is still refreshing.
        remembered = { title, agents, transcripts }
        data?.put(roomViewResource, kernelId, { roomId }, remembered)
      }
      let cancelSave: (() => void) | null = null
      const stopListening = data ? room.state.subscribe(() => { cancelSave ??= schedule(() => { cancelSave = null; rememberView() }, roomViewSaveGapMs) }) : () => {}
      const stopSavingView = () => { stopListening(); cancelSave?.(); cancelSave = null; if (data) rememberView() }
      let held = [room.knownSessionState(), room.attachment(), attaches(room)] as const
      const stopHolding = room.state.subscribe(() => {
        publishStopEnds()
        settleAcceptedHoldsOnOpenRoom(kernelId, roomId, room)
        const next = [room.knownSessionState(), room.attachment(), attaches(room)] as const
        if (next.some((part, index) => part !== held[index])) { held = next; heldRoomChanged(kernelId, roomId) }
      })
      const release = async () => { stopSavingView(); stopHolding(); roomSessions.delete(tracked); publishStopEnds(); created.delete(key); heldRoomChanged(kernelId, roomId); await room.close() }
      const tracked: RoomSession = {
        ...room,
        async close() {
          const kept = lingering.get(key)
          if (kept?.room === tracked) {
            if (!closed && owner === ownerEpoch) return
            lingering.delete(key); kept.cancel(); await release(); return
          }
          // A closing Navigator, another person's page, a Room that failed or ended, or a Room already kept: released at once.
          if (closed || owner !== ownerEpoch || !attaches(room) || kept) { await release(); return }
          // Kept attached for the grace time and quiet meanwhile: its history is read again only once a window shows it.
          room.showing(false)
          // The view is remembered once more as the window closes, as when it is released.
          cancelSave?.(); cancelSave = null; if (data) rememberView()
          const cancel = schedule(() => { if (lingering.get(key)?.room !== tracked) return; lingering.delete(key); void release() }, roomLingerMs)
          lingering.set(key, { room: tracked, cancel, release })
        },
      }
      roomSessions.set(tracked, key)
      publishStopEnds()
      return tracked
    },
    kernels: { get: visibleKernels.get, subscribe: visibleKernels.subscribe, update: kernels.update },
    machines,
    rooms: shownRooms,
    agents: { get: visibleAgents.get, subscribe: visibleAgents.subscribe, update: agents.update },
    assistants: { get: visibleAssistants.get, subscribe: visibleAssistants.subscribe, update: assistants.update },
    assistantDefaultCleared,
    applyAssistantResult(kernelId, result) {
      const holdsSettled = settleAcceptedHoldsOnAssistantResult(kernelId, result, assistants.get()[kernelId])
      assistants.update(state => applyAssistantStateResult(state, kernelId, result))
      assistantDefaultCleared.update(state => applyDefaultClearedResult(state, kernelId, result))
      if (holdsSettled) publishAssistants()
      const connection = connections.get(kernelId)
      if (connection?.snapshot) {
        const nextCleared = result.kind === "default_cleared"
          ? Math.max(connection.snapshot.assistant_default_cleared_at_ms ?? 0, result.default_cleared_at_ms)
          : result.kind === "listed" && typeof result.default_cleared_at_ms === "number"
            ? Math.max(connection.snapshot.assistant_default_cleared_at_ms ?? 0, result.default_cleared_at_ms)
            : connection.snapshot.assistant_default_cleared_at_ms
        const nextSnapshot: PublicSnapshot = {
          ...connection.snapshot,
          assistants: applyAssistantResultToList(connection.snapshot.assistants ?? [], result),
          ...(nextCleared !== undefined ? { assistant_default_cleared_at_ms: nextCleared } : {}),
        }
        connection.snapshot = nextSnapshot
        if (data && kernels.get().byId[kernelId] && !nextSnapshot.sessions_next_cursor) {
          data.put(roomListResource, kernelId, undefined, nextSnapshot, { revision: nextSnapshot.inventory_version, ...confirmedAtOf(connection) })
        }
      }
    },
    directoryPhase,
    refreshDirectory: syncDirectory,
    launch,
    warmLaunch(kernelId, scope, workspaceId, options) {
      if (workspaceId) {
        const workspaces = launchWorkspaces.get(kernelId) ?? new Set<string>()
        workspaces.add(workspaceId); launchWorkspaces.set(kernelId, workspaces)
      }
      if (scope) {
        let wanted = launchScopes.get(kernelId)
        if (!wanted) { wanted = new Map(); launchScopes.set(kernelId, wanted) }
        wanted.set(JSON.stringify([scope.provider, scope.account, scope.workerKernelId]), scope)
      }
      const connection = connections.get(kernelId)
      launchWanted.add(kernelId)
      connection?.launch.warm(scope, workspaceId, options)
    },
    rememberAgentConfiguration(agent, config) {
      const current = launchOf(launch.get(), agent.kernelId).agentConfigurations ?? {}
      const key = JSON.stringify([agent.sessionId, agent.agentId])
      if (!same(current[key], config)) launch.update(state => applyLaunch(state, agent.kernelId, { agentConfigurations: { ...current, [key]: config } }))
    },
    reconnectKernel(kernelId) {
      const item = kernels.get().byId[kernelId]
      if (!item || closed) return
      const status = connections.get(kernelId)?.link.status().state
      if (status === "ready") return
      closeConnection(kernelId)
      openKernelLink.retire(kernelId)
      retries.get(kernelId)?.cancel(); retries.delete(kernelId)
      failures.delete(kernelId); notBefore.delete(kernelId)
      clearKernelTargetAway(kernelId)
      launchWanted.add(kernelId)
      updateKernels(state => {
        const current = state.byId[kernelId]
        return current ? { ...state, byId: { ...state.byId, [kernelId]: { ...current, failedSince: null, failedAttempts: 0, droppedAt: null, link: { state: "connecting" }, connectivity: { state: "connecting" } } } } : state
      })
      openConnection(kernelId)
      advanceStatus()
    },
    accountIdentities,
    async acknowledgeAgentOutputSeen(kernelId, roomId, agentId) {
      const connection = connections.get(kernelId)
      if (!connection) return { acknowledged: false, reason: "The machine is not connected." }
      try {
        await connection.link.send(acknowledgeAgentOutputSeenRequest(roomId, agentId))
      } catch (error) {
        return { acknowledged: false, reason: errorReason(error) }
      }
      // The kernel announces the cleared mark as a changed row once the Room list is watched.
      if (!connection.watching) await refresh(kernelId)
      return { acknowledged: true }
    },
    async changeRoom(kernelId, roomId, change) {
      const key = overrideKey(kernelId, roomId), seq = ++roomSeq, owner = ownerEpoch
      const title = roomsOf(rooms.get(), kernelId).rooms.find(room => room.id === roomId)?.title ?? roomId
      roomOverrides.set(key, change.kind === "rename" ? { kind: "rename", title: change.alias, seq } : { kind: "gone", seq })
      showRooms()
      if (change.kind !== "rename") for (const listener of [...roomRemovals]) listener(kernelId, roomId)
      const result = await confirmed(kernelId, roomChangeRequest(roomId, change)).catch((error: unknown): KernelChangeResult => ({ changed: false, reason: error instanceof Error ? error.message : String(error) }))
      if (!result.changed) {
        dropOverride(key, seq)
        if (owner === ownerEpoch) roomNotice.update(() => `Couldn’t ${change.kind === "rename" ? "rename" : change.kind} ${title}; it stays${change.kind === "rename" ? ` ${title}` : ""}.`)
        return result
      }
      // The kernel has answered: its list (with its reply applied, or a newer row) is the truth from here.
      dropOverride(key, seq)
      if (change.kind !== "rename" && owner === ownerEpoch) data?.forget(roomViewResource, kernelId, { roomId })
      return result
    },
    deleteRoomWithUndo(kernelId, roomId) {
      const key = overrideKey(kernelId, roomId), seq = ++roomSeq
      pendingRoomDeleteTimers.get(key)?.()
      const title = roomsOf(rooms.get(), kernelId).rooms.find(room => room.id === roomId)?.title ?? roomId
      roomOverrides.set(key, { kind: "gone", seq })
      showRooms()
      for (const listener of [...roomRemovals]) listener(kernelId, roomId)
      pendingRoomDeletes.update(rows => [...rows.filter(row => row.kernelId !== kernelId || row.roomId !== roomId), { kernelId, roomId, title }])
      pendingRoomDeleteTimers.set(key, schedule(() => {
        pendingRoomDeleteTimers.delete(key)
        pendingRoomDeletes.update(rows => rows.filter(row => row.kernelId !== kernelId || row.roomId !== roomId))
        void navigator.changeRoom(kernelId, roomId, { kind: "delete" })
      }, deleteUndoMs))
    },
    undoRoomDelete(kernelId, roomId) {
      const key = overrideKey(kernelId, roomId), cancel = pendingRoomDeleteTimers.get(key)
      if (!cancel) return
      cancel(); pendingRoomDeleteTimers.delete(key)
      pendingRoomDeletes.update(rows => rows.filter(row => row.kernelId !== kernelId || row.roomId !== roomId))
      roomOverrides.delete(key)
      showRooms()
    },
    pendingRoomDeletes,
    roomNotice,
    onRoomRemoved(listener) {
      roomRemovals.add(listener)
      return () => { roomRemovals.delete(listener) }
    },
    onSkillsChanged(listener) {
      skillsChanges.add(listener)
      return () => { skillsChanges.delete(listener) }
    },
    async pinRoom(kernelId, roomId, pinned) {
      return star(kernelId, { kind: "room", id: roomId }, pinned, wish => roomPinRequest(roomId, wish))
    },
    async pinProject(kernelId, projectId, pinned) {
      return star(kernelId, { kind: "project", id: projectId }, pinned, wish => projectPinRequest(projectId, wish))
    },
    async forgetMachine(machineId) {
      const noConnectedKernel = { changed: false as const, reason: "No other connected machine can remove this machine. Connect one and try again." }
      const noLongerOffline = { changed: false as const, reason: "This machine is no longer offline. Refresh the machine list and try again." }
      const from = machinesFrom && connections.get(machinesFrom)
      const readyFrom = from && from.link.status().state === "ready" ? from : null
      if (!readyFrom) {
        if (!deps.directory.forget) return noConnectedKernel
        const initialMachines = machines.get()
        const initialKernels = kernels.get()
        if (onlineMachineIds(initialKernels).has(machineId) || (initialMachines.phase === "known" && machineId in initialMachines.listed)) return noLongerOffline
        const kernelIds = initialKernels.order.filter(id => initialKernels.byId[id]?.machineId === machineId && !initialKernels.byId[id]?.shared)
        if (kernelIds.length === 0) return noConnectedKernel
        const kernelOffline = (id: KernelId) => {
          const item = kernels.get().byId[id]
          if (!item) return false
          const connectivity = kernelConnectivity(item).state
          return connectivity === "offline" || connectivity === "unreachable"
        }
        const stillOfflineForDirectory = () => {
          const currentMachines = machines.get()
          const currentKernels = kernels.get()
          if (onlineMachineIds(currentKernels).has(machineId)) return false
          if (currentMachines.phase === "known" && machineId in currentMachines.listed) return false
          const remaining = currentKernels.order.filter(id => currentKernels.byId[id]?.machineId === machineId && !currentKernels.byId[id]?.shared)
          if (remaining.length === 0) return true
          return (currentMachines.phase === "known" && [...currentMachines.offline, ...currentMachines.carriedOffline].some(machine => machine.machineId === machineId))
            || remaining.every(kernelOffline)
        }
        if (!stillOfflineForDirectory()) return noLongerOffline
        for (const kernelId of kernelIds) {
          if (!kernels.get().byId[kernelId]) continue
          if (!stillOfflineForDirectory()) return noLongerOffline
          const result = await navigator.forgetKernel(kernelId)
          if (!result.changed) return result
        }
        updateMachines(state => withoutMachine(state, machineId))
        return { changed: true }
      }
      if (!offlineMachines(machines.get(), kernels.get()).some(machine => machine.machineId === machineId)) return noLongerOffline
      const stillOffline = () => {
        const state = machines.get()
        return state.phase === "known" && !(machineId in state.listed) && !onlineMachineIds(kernels.get()).has(machineId)
          && [...state.offline, ...state.carriedOffline].some(machine => machine.machineId === machineId)
      }
      // The control plane's registrations of the machine's kernels go first, where this connection can forget them: a failure
      // leaves the kernel's entry, so the machine stays listed (Offline) and Remove can be tried again.
      if (deps.directory.forget) {
        for (const kernelId of kernels.get().order.filter(id => kernels.get().byId[id]?.machineId === machineId)) {
          if (!stillOffline()) return noLongerOffline
          const result = await navigator.forgetKernel(kernelId)
          if (!result.changed) return result
        }
      }
      if (!stillOffline()) return noLongerOffline
      try {
        const request = forgetMachineRequest(machineId)
        const missing = (message: string, code?: string | null) =>
          code === "local_transport_error" && message.includes(`no live remote machine found for \`${machineId}\``)
        const forget = async (link: KernelLink, allowMissing: boolean) => {
          try {
            await link.send(request, { timeoutMs: answerWaitMs, ...allowMissing ? { expectedFailure: missing } : {} })
          } catch (error) {
            if (!allowMissing || !missing(errorReason(error), (error as { code?: string | null } | null)?.code)) throw error
          }
        }
        // A connected sibling can supply the next list from its own registry. Clear its offline
        // entry before the source's so a failed removal can be retried from the source's row.
        const siblings = [...connections.entries()].filter(([id, connection]) =>
          connection !== readyFrom && connection.link.status().state === "ready" && !machinesRefused.has(id))
        const results = await Promise.allSettled(siblings.map(async ([, { link }]) => {
          let answer: Record<string, unknown>
          try {
            answer = await boundedSend(link, schedule)<Record<string, unknown>>(listMachinesRequest())
          } catch (error) {
            if (refusedByKernel(error)) return false
            throw error
          }
          const machines = readMachines(variantPayload(answer, "RemoteMachinesListed"))
          if (!machines) throw new Error("The machine list came back in an unknown shape.")
          // A sibling's absence clock starts when it first saw the loss, so it may still remember the machine as Reconnecting while
          // the source shows it Offline; both are registrations to clear. A list still being renewed is incomplete: its silence
          // about the machine is not proof it forgot it, so it is asked as well (a machine it never knew is tolerated).
          const remembers = machines.offline_machines.some(machine => machine.machine_id === machineId)
            || machines.machines.some(machine => machine.machine_id === machineId && machine.presence === "reconnecting")
          if (!remembers && machines.renewing !== true) return false
          await forget(link, true)
          return true
        }))
        for (const result of results) if (result.status === "rejected") throw result.reason
        // Two kernels on the same machine can share the registry a sibling just cleared.
        await forget(readyFrom.link, results.some(result => result.status === "fulfilled" && result.value))
        updateMachines(state => withoutMachine(state, machineId))
        readyFrom.machines.read()
      } catch (error) { return { changed: false, reason: errorReason(error) } }
      return { changed: true }
    },
    canForgetKernels: Boolean(deps.directory.forget),
    forgetKernel(kernelId) {
      const pending = removals.get(kernelId)
      if (pending) return pending
      if (!deps.directory.forget) return Promise.resolve({ changed: false, reason: "This connection cannot forget machines." })
      const owner = ownerEpoch
      const current = () => !closed && !signedOut && owner === ownerEpoch
      const removal = Promise.resolve().then(async (): Promise<KernelChangeResult> => {
        try {
          if (!current()) return { changed: false, reason: "This account changed." }
          await deps.directory.forget!(kernelId)
          await Promise.all([syncDirectory(), syncKernelRemovals()])
          if (!current()) return { changed: false, reason: "This account changed." }
          if (kernels.get().byId[kernelId]) {
            // Even if the refreshed directory failed, Cloud already accepted the unlink.
            closeConnection(kernelId)
            clearKernelAcceptedHolds(kernelId)
            unconsumedRemembered.delete(kernelId)
            displayedSnapshots.delete(kernelId)
            rooms.update(state => forgetKernelRooms(state, kernelId))
            agents.update(state => forgetKernelAgents(state, kernelId))
            assistants.update(state => forgetKernelAssistants(state, kernelId))
            assistantDefaultCleared.update(state => forgetKernelDefaultCleared(state, kernelId))
            accountIdentities.update(state => forgetKernelAccounts(state, kernelId))
            updateKernels(state => ({ order: state.order.filter(id => id !== kernelId), byId: Object.fromEntries(Object.entries(state.byId).filter(([id]) => id !== kernelId)) }))
            const cached = data?.view(kernelsResource, null, undefined)
            if (cached?.state === "data") data?.put(kernelsResource, null, undefined, cached.data.filter(entry => entry.kernelId !== kernelId))
            data?.retainKernels(new Set(kernels.get().order))
          }
          return { changed: true }
        } catch (error) { return { changed: false, reason: errorReason(error) } }
        finally {
          if (removals.get(kernelId) === removal) {
            removals.delete(kernelId)
            if (current()) publishKernels()
          }
        }
      })
      removals.set(kernelId, removal)
      publishKernels()
      return removal
    },
    onClose(listener) {
      if (closed) {
        void Promise.resolve().then(listener).catch(() => {})
        return () => {}
      }
      closeHooks.add(listener)
      return () => { closeHooks.delete(listener) }
    },
    async close() {
      closed = true
      // Before the first await: the Undo window may end while shutdown waits on the network, and a delete sent then cannot be taken back.
      dropRoomChanges()
      statusTimer?.(); statusTimer = null
      stopRememberingPresence()
      carriedTimer?.(); carriedTimer = null
      stopWatchingConnections()
      stops.close()
      await prompts.close()
      await dictation.close()
      const hooks = [...closeHooks]
      closeHooks.clear()
      await Promise.all(hooks.map(run => Promise.resolve().then(run).catch(() => {})))
      await Promise.all([...roomSessions.keys()].map(room => room.close()))
      stopWatchingDirectory()
      stopWatchingVisibility?.()
      stopPublishingKernels()
      stopStartingAgents()
      clearAllAcceptedHolds()
      for (const stop of stopPublishingAgents) stop()
      for (const stop of stopPublishingAssistants) stop()
      removals.clear()
      stopOwnerRetirement?.(); stopOwnerSettlement?.(); stopDataLaunch?.()
      directoryRetry?.()
      for (const kernelId of [...connections.keys()]) closeConnection(kernelId)
      unconsumedRemembered.clear()
      displayedSnapshots.clear()
      for (const { cancel } of retries.values()) cancel()
      retries.clear()
      for (const stop of [...activeTimers]) stop()
    },
  }
  return navigator
}
