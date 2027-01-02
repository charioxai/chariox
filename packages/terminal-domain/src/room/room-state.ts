// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RoomBrowserBinding, RoomBrowserRegion } from "@chariox/kernel-transport/room-display-types"
export type { RoomBrowserBinding, RoomBrowserRegion } from "@chariox/kernel-transport/room-display-types"
import { formatRuntimeNoticeMessage } from "@chariox/kernel-client/runtime-notice"
import { runtimeCardClass } from "@chariox/kernel-client/runtime-card-types"
import { agentObligationRequiresResolution } from "@chariox/tool-display/agent-task-status"
import { triggerRequestText } from "@chariox/kernel-client/trigger-request"
import { readTurnOutcome, turnOutcomeFailed, type TurnOutcome } from "./turn-outcome.js"
import { callAgentUnavailableOf, type CallAgentUnavailable } from "../phone/kernel-phone.js"
import { agentStatusState, type AgentStatus } from "../agent-status.js"
import { readPublicAddress, readVisitorPermissions, type PublicAddress, type VisitorPermissions } from "../requests/agent-trigger-requests.js"
import { parseVaultUnlockDuration, type VaultUnlockDuration } from "../vault/unlock-duration.js"
import { isPaymentCardInteraction, readPaymentApproval, type PaymentApproval } from "../vault/payment-approval.js"
import { isAppConfirmationInteraction, readAppConfirmation, type AppConfirmation } from "./app-confirmation.js"
import { kernelAccessRequester, type KernelAccessRequester } from "../passkeys/kernel-access-requester.js"
import { appInstallFromWire, type AppInstallPrompt } from "../passkeys/app-install-wire.js"
import { sudoPresentation, type SudoRequestPresentation } from "../passkeys/passkey-prompts.js"
import { readJobEstimate, type JobEstimate } from "./remote-jobs.js"
import { isStripeUsageLimitCard, readUsageLimit, type RoomUsageLimit } from "./usage-limit-stop.js"
import { followedUpPrompt } from "./goal-follow-up.js"
import { readLiveness, roomWaitKinds, type RoomLiveness, type RoomWaitKind } from "./wait-reason.js"

/** The label a Room shows for an agent everywhere: its alias, else its short reference, else its id. */
export function agentDisplayName(agent: { readonly id: string; readonly alias?: string | null; readonly agent_ref?: string | null }): string {
  return agent.alias?.trim() || agent.agent_ref?.trim() || agent.id
}

export interface RoomGoalControl {
  readonly id: string
  readonly revision: number
  readonly state: string
  readonly paused: boolean
  readonly reason?: string
}
export interface RoomBanner {
  /** The stopped turn a receipt speaks of. */
  readonly stoppedPromptId?: string
  readonly id: string
  readonly label: string
  readonly text: string
  readonly outcome?: "Stopped" | "Sending…"
  /** Set on an unfinished `/goal` stripe: kernel id, revision, state and block reason for owner controls. */
  readonly goal?: RoomGoalControl
  /** Set on an agent trigger: the id the kernel turns it off, on and deletes it by. */
  readonly triggerId?: string
  readonly triggerEnabled?: boolean
  /** An HTTP trigger's address on the machine of the Room. It holds its key: it is copied, never shown. */
  readonly address?: string
  /** What the owner must know about the trigger: its address is new, or its last request failed. */
  readonly notice?: string
  /** Set on an HTTP trigger of a machine that lets the owner choose: what its visitors' agents may use. */
  readonly visitorAccess?: VisitorPermissions
  /** Beside `visitorAccess`: the address anybody can open. `changing` while the machine has not confirmed the switch. */
  readonly publicAddress?: PublicAddress & { readonly changing?: boolean }
  readonly notificationOffline?: boolean
  /** A trigger's firings so far, and "Done" once a schedule fired its max runs. */
  readonly counts?: string
  /** Set on a queued prompt: the id the kernel edits and cancels it by. */
  readonly queuedPromptId?: string
  readonly launchWait?: string
  readonly canSteer?: boolean
  readonly canCancel?: boolean
  readonly nextRunAtMs?: number
  readonly revokeId?: string
  readonly expiresAtMs?: number
  /** A wait's deadline: the row says until when, and leaves once it has passed. An open-ended wait has none. */
  readonly untilMs?: number
  /** Set on a command waiting for room: the process Stop ends. */
  readonly processId?: string
  /** When the command began waiting; a wait past two minutes shows a chip that opens its Machines row. */
  readonly waitingSinceMs?: number
  /** What a waiting command needs and what is free. */
  readonly need?: string
  readonly remoteAvailable?: boolean
  readonly estimate?: JobEstimate
}
export interface RoomDecision {
  readonly cardType?: string
  readonly agentId?: string
  /** The Room agent whose pane the kernel shows the decision in: a sub-agent's decision shows in its top parent's pane. */
  readonly shownInAgentId?: string
  readonly id: string
  readonly title: string
  readonly message: string
  readonly requestedAtMs: number
  readonly choices: readonly { readonly id: string; readonly label: string; readonly description?: string; readonly style: "primary" | "secondary" | "danger"; readonly requiresPasskey: boolean }[]
  /** Access decisions (`/sudo`, grants and extensions) take a fresh passkey every time; other critical choices may rest on the owner's remember window. */
  readonly freshPasskey: boolean
  /** The agent a kernel-operation decision such as `/sudo` is about; the kernel names it only by its alias. */
  readonly agentName?: string
  /** Structured sudo presentation carried by the kernel on `sudo_task_approval` decisions. */
  readonly sudoRequest?: SudoRequestPresentation
  /** The browser tab a hand-off card asks the person to act in; "Show tab" brings it to front. */
  readonly browserTabId?: string
  /** Row 666: the live page view the kernel attaches to a hand-off on a kernel-browser element, as on a browser card. */
  readonly browserRegion?: RoomBrowserRegion
  readonly browserRoom?: RoomBrowserBinding
  /** An App asks the owner to choose files to share; the kernel names the request by this operation. */
  readonly filePick?: { readonly operationId: string; readonly installationId?: string }
  /** An App asks the owner to grant a kernel-local folder; the kernel owns the card and names the operation. */
  readonly folderPick?: { readonly operationId: string; readonly installationId?: string; readonly requestedMode?: "read_only" | "read_write" }
  /** An App offers the owner a clipboard text or a link (`host_action:<operation>`): Accept takes it in this browser. */
  readonly hostAction?: { readonly operationId: string; readonly installationId?: string }
  /** An App offers the owner a copy of one of its files (`file_export:<operation>`): Save takes it in this browser. */
  readonly fileExport?: { readonly operationId: string; readonly installationId?: string }
  /** A typed reply the kernel accepts under its own choice id; `secret` replies stay masked. */
  readonly custom?: RoomInteractionReply
}
/** How the user answers a Room interaction: a fixed choice, or the custom choice with its typed reply. */
export interface RoomAnswer { readonly choiceId: string; readonly reply?: string; readonly username?: string; readonly passkey?: string; readonly files?: readonly { readonly name: string; readonly contents_base64: string; readonly mime_type?: string }[] }
export interface AgentSettings {
  readonly effort: string
  readonly serviceTier?: string
  readonly mode: "build" | "plan"
  readonly permission: "required" | "yolo"
}
export interface RoomAgent extends Partial<AgentSettings> {
  readonly id: string
  /** The kernel's short reference to the agent (its id when it has none); absent while only the Room list or a remembered view has spoken of it. */
  readonly ref?: string
  readonly name: string
  readonly startedBy?: string
  readonly provider: string
  readonly model: string
  // effort, mode and permission are the kernel's own words; absent while only the Room list has spoken of the agent.
  readonly status: AgentStatus
  /** This client's prompt is with the kernel and no turn runs yet; the view shows the agent as working. */
  readonly starting?: true
  readonly outcome?: TurnOutcome
  /** The person's prompt whose task the agent goes on with in a turn of the kernel's own, such as after Resume. */
  readonly followsPromptId?: string
  readonly unread: boolean
  /** The kernel says the agent has armed waits or events; its dot is orange once nothing unread or running outranks it. */
  /** Kept out of the Room's panes by the owner while its work goes on; the kernel clears it when the work is over. */
  readonly hidden: boolean
  readonly banners: readonly RoomBanner[]
  /** Set while a provider usage limit has stopped the agent and the person can still decide. */
  readonly usageLimit?: RoomUsageLimit
  readonly workspace?: { readonly id: string; readonly worktree: string }
  readonly interactions?: readonly RoomDecision[]
  readonly operationStatuses?: readonly RoomInteraction[]
  readonly subscriptionErrors?: readonly string[]
  /** The kernel ends waits on these tasks through their goal. */
  readonly goalTaskIds?: readonly string[]
  /** Everything the agent's waiting task would wake on, oldest first, as the kernel lists it. */
  readonly waitEvents?: readonly RoomWaitEvent[]
  /** What the agent waits on and a stall, as the kernel reports it; absent while it names nothing. */
  readonly liveness?: RoomLiveness
}
/** One event a waiting agent is registered for: a sub-agent's end, a timer, a command, a workflow run. */
export interface RoomWaitEvent {
  readonly id: string
  /** The kernel's words for it: "sub-agent sub-agent-1", "timer check the build". */
  readonly label: string
  /** The waiting task, and when its wait began: the whole wait is ended with these. */
  readonly taskId: string
  readonly waitStartedAtMs: number
  /** What kind of event it is and since when, for the wait line's age; absent in an event built without the kernel's report. */
  readonly kind?: RoomWaitKind
  readonly sinceMs?: number
  /** A timer's due time. */
  readonly dueAtMs?: number
  /** The timer that ends this one event alone; absent for an event only the whole wait can end. */
  readonly cancelWakeId?: string
  /** The question is shown separately. Ending this whole wait would also end the question. */
  readonly sharesWaitWithCard?: boolean
}
/** A question or permission request a provider run holds for one agent; the kernel owns it and every client of the Room sees the same one. */
export interface RoomInteraction {
  readonly cardType?: string
  readonly id: string
  /** The agent that asks; a sub-agent's decision keeps its identity. Null for a kernel operation's decision (sudo, access), which no agent asks. */
  readonly agentId: string | null
  /** For kernel-operation cards (blocked-work questions, approvals), the agent that waits on the answer, distinct from display placement (`shownInAgentId`). */
  readonly relatedAgentId?: string | null
  /** The agent whose pane shows the card: the top parent for a sub-agent's decision, else the asker; a kernel operation's decision sits with the agent it concerns, or none. */
  readonly shownInAgentId: string | null
  /** The asker's name as the kernel gives it with the card, so a card shown in another agent's pane says who asks. */
  readonly askerName: string | null
  readonly kind: "choice" | "permission"
  readonly level: "info" | "warning" | "critical"
  readonly title: string
  readonly message: string
  readonly requestedAtMs: number
  readonly choices: readonly RoomInteractionChoice[]
  /** A free-text answer the person types; a choice (`id`) answers it with that reply. */
  readonly customChoice: RoomInteractionReply | null
  readonly call?: {
    readonly number: string | null
    readonly contactName: string | null
    readonly machineId: string
    readonly machineName: string | null
    /** Why the machine does not offer its call agent for this ringing call. */
    readonly agentUnavailable?: CallAgentUnavailable
  }
  readonly browserRegion?: RoomBrowserRegion
  readonly browserRoom?: RoomBrowserBinding
  /** The page the card is about (a hand-off to the person); only such a card offers Show page. */
  readonly browserTabId?: string
  /** Protocol 470: OS-verified process identity for access cards. */
  readonly requester?: KernelAccessRequester
  /** A card payment the owner approves with the passkey: what the kernel saw and what the agent claims. */
  readonly payment?: PaymentApproval
  /** A person-confirmed App action: the verified App and publisher; the App's own preview is the card's browser region. */
  readonly appConfirmation?: AppConfirmation
  /** An App's request for files: the browser's own file chooser answers it. */
  readonly filePick?: { readonly operationId: string; readonly installationId?: string }
  /** Protocol 1101 (row 2409): an agent's request for one or more files on a Question card. */
  readonly fileRequest?: { readonly multiple: boolean; readonly accept: readonly string[] }
  /** An App's request for a kernel-local folder grant: rendered from the kernel's own interaction card. */
  readonly folderPick?: { readonly operationId: string; readonly installationId?: string; readonly requestedMode?: "read_only" | "read_write" }
  /** An App's clipboard or link offer: Accept sends the dedicated request and does the action here. */
  readonly hostAction?: { readonly operationId: string; readonly installationId?: string }
  /** An App's file offer: Save takes the copy and downloads it here. */
  readonly fileExport?: { readonly operationId: string; readonly installationId?: string }
  /** Structured sudo presentation carried by the kernel on `sudo_task_approval` cards. */
  readonly sudoRequest?: SudoRequestPresentation
  /** Structured App install/update/reinstall review carried by the kernel on `app_install` cards. */
  readonly appInstall?: AppInstallPrompt
}
function readBrowserTabId(raw:Record<string,unknown>):string {
  const view=record(raw.view)
  // A selected Room view, including a malformed one, can never inherit an unscoped handoff target.
  return view && "room_browser" in view ? "" : text(record(record(raw.handoff)?.target)?.tab_id)
}
function readRoomBrowserBinding(value: unknown): RoomBrowserBinding | undefined {
  const binding = record(record(value)?.room_browser)
  if (!binding || ![binding.session_id, binding.environment_id].every(value => typeof value === "string" && value.length > 0 && value.trim() === value)) return undefined
  return { session_id: binding.session_id as string, environment_id: binding.environment_id as string }
}
function readRoomBrowserRegion(value: unknown): RoomBrowserRegion | undefined {
  const view = record(value)
  // A malformed Room authority must not turn into the unscoped user browser.
  if (view && "room_browser" in view && !readRoomBrowserBinding(value)) return undefined
  const region = record(view?.browser_region), rect = record(region?.rect)
  if (!region || !rect || !text(region.tab_id) || !text(region.ref) || !text(region.document_id) || !text(region.origin)) return undefined
  const integer = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0
  if (![region.generation, region.viewport_width, region.viewport_height, rect.x, rect.y, rect.width, rect.height].every(integer)
    || Number(region.generation) < 1 || Number(region.viewport_width) < 1 || Number(region.viewport_height) < 1
    || Number(rect.x) + Number(rect.width) > Number(region.viewport_width) || Number(rect.y) + Number(rect.height) > Number(region.viewport_height)) return undefined
  try { if (region.origin !== "null" && new URL(text(region.origin)).origin !== region.origin) return undefined } catch { return undefined }
  return { tab_id: text(region.tab_id), ref: text(region.ref), generation: Number(region.generation), document_id: text(region.document_id), origin: text(region.origin),
    rect: { x: Number(rect.x), y: Number(rect.y), width: Number(rect.width), height: Number(rect.height) }, viewport_width: Number(region.viewport_width), viewport_height: Number(region.viewport_height) }
}
export interface RoomInteractionUsernameField {
  readonly label: string
  readonly placeholder?: string
  readonly value?: string
  /** Kernel-owned site origin from the Vault entry's use_binding (never from agent title/message). */
  readonly siteOrigin?: string
  /** Explicit action carried by protocol 1128 ("sign_in" when signing in right away, "save" or absent when only saving). */
  readonly action?: "save" | "sign_in"
}
export interface RoomInteractionReply {
  readonly id: string
  readonly label: string
  readonly description?: string
  readonly placeholder: string
  readonly minLength: number
  readonly maxLength: number | null
  /** Typed as a password: the reply is a secret the kernel asked for. */
  readonly secret: boolean
  /** Optional sign-in username box shown above the password box on the same card (protocol 1128). */
  readonly username?: RoomInteractionUsernameField
}
export interface RoomInteractionChoice {
  readonly id: string
  readonly label: string
  readonly description?: string
  readonly style: "primary" | "secondary" | "danger" | null
  /** A critical approval: only the Chariox passkey prompt answers it. */
  readonly requiresPasskey: boolean
  /** A Vault unlock answer: this choice unlocks for this long, with the passphrase as the reply. */
  readonly unlock: VaultUnlockDuration | null
}
/** A sudo window the person opened for one agent: the kernel's deadline, never authority the client grants itself. */
export interface RoomSudoWindow {
  readonly entryId: string
  readonly agentId: string
  readonly expiresAtMs: number
  readonly durationMinutes: number
  /** The kernel's counter; an extension names the revision it saw. */
  readonly revision: number
  readonly warned: boolean
}
export const record = (value: unknown): Record<string, unknown> | null => typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null
export const records = (value: unknown): Record<string, unknown>[] => Array.isArray(value) ? value.flatMap(item => record(item) ? [record(item)!] : []) : []
export const text = (value: unknown): string => typeof value === "string" ? value : ""

/** One setup step of a new Room (a worktree, a repository, a publication) as the kernel runs it. */
export interface RoomSetupStep {
  readonly id: "git_init" | "worktree" | "publish"
  readonly state: "pending" | "running" | "done" | "failed"
  /** What to do next, for a failed step. */
  readonly message: string | null
}
const setupSteps = ["git_init", "worktree", "publish"] as const
const setupStates = ["pending", "running", "done", "failed"] as const
function readRoomSetup(value: unknown): readonly RoomSetupStep[] {
  return records(record(value)?.steps).flatMap(step => {
    const id = setupSteps.find(candidate => candidate === step.id), state = setupStates.find(candidate => candidate === step.state)
    return id && state ? [{ id, state, message: text(step.message) || null }] : []
  })
}

/** What an agent is called when it has no alias, the same in the Room list and in the Room itself. */
export const agentLabel = (agent: { readonly alias?: unknown; readonly provider?: unknown; readonly agent_ref?: unknown; readonly id: string }): string =>
  text(agent.alias).trim() || (text(agent.agent_ref) ? `${text(agent.provider) || "agent"} ${text(agent.agent_ref)}` : agent.id)

/** An agent's effort, mode and permission as the kernel keeps them: omitted overrides fall back to the Room's defaults, then to the protocol's Build/Yolo. */
export function readAgentSettings(session: Record<string, unknown>, agent: Record<string, unknown>): AgentSettings {
  const defaults = record(session.agent_defaults)
  const mode = agent.execution_mode_override ?? defaults?.execution_mode ?? "build", permission = agent.permission_level_override ?? defaults?.permission_level ?? "yolo"
  if ((mode !== "build" && mode !== "plan") || (permission !== "required" && permission !== "yolo")) throw new Error("The machine did not return this agent’s mode and permissions. Refresh settings before changing them.")
  const serviceTier = text(agent.service_tier)
  return { effort: text(agent.effort) || text(agent.variant), ...(serviceTier ? { serviceTier } : {}), mode, permission }
}

/** The Room's members other than its owner, by the name they show. */
export function roomCollaborators(session: Record<string, unknown>): readonly string[] {
  return records(session.members).filter(member => member.user_id !== session.owner_user_id)
    .map(member => text(member.display_name) || text(member.user_id)).filter(Boolean)
}

/** The ordinary kernel snapshot is the authority; shared focus is deliberately ignored. */
export function readRoomSnapshot(response: unknown, roomId: string): { readonly title: string; readonly setup: readonly RoomSetupStep[]; readonly viewerOwnsRoom: boolean; readonly collaborators: readonly string[]; readonly decisions: readonly RoomDecision[]; readonly memberAgentIds: readonly string[]; readonly agents: readonly RoomAgent[]; readonly interactions: readonly RoomInteraction[]; readonly operationStatuses: readonly RoomInteraction[] } {
  const payload = record(record(response)?.SessionState)
  const session = record(payload?.session)
  if (!session || session.id !== roomId || !Array.isArray(session.agents) || !record(payload?.agent_activity)) throw new Error("The machine did not return this Room. Reopen it from the Navigator.")
  const activity = record(payload?.agent_activity)!
  const promptStates = record(session.prompt_states)
  return {
    title: text(session.alias) || roomId,
    setup: readRoomSetup(session.room_setup),
    viewerOwnsRoom: payload?.viewer_owns_room === true,
    collaborators: roomCollaborators(session),
    interactions: readInteractions(session),
    operationStatuses: records(session.active_interactions).flatMap(raw => { const status = readRoomOperationStatus(raw); return status ? [status] : [] }),
    memberAgentIds: records(session.agents).map(agent => text(agent.id)),
    // Kernel operations (such as `/sudo`) have no agent subject; they belong to the Room's owner. An App install is asked of the owner in a popup of every terminal, not in the Room it was started in.
    decisions: records(session.active_interactions).filter(item => runtimeCardClass(text(item.card_type)) !== undefined).filter(item => item.agent_id === undefined && text(item.kernel_operation_id) && !text(item.kernel_operation_id).startsWith("install:") && !isStripeUsageLimitCard(text(item.id)) && text(item.id) && Array.isArray(item.choices)).map(readInteraction),
    agents: records(session.agents).filter(agent => agent.archived !== true).map(agent => {
      if (!text(agent.id)) throw new Error("The Room contains an agent without an id. Reopen it from the Navigator.")
      const id = text(agent.id)
      const startedBy = text(record(agent.parent_agent_id)?.started_by)
      const current = record(activity[id]) ?? record(agent.activity)
      const promptState = record(promptStates?.[id])
      const unread = current?.unread_idle_output === true
      const outcome = readTurnOutcome(record(current?.last_completed_turn)?.outcome)
      const usageLimit = readUsageLimit(agent.usage_limit_stop)
      const usageLimitResuming = text(record(record(agent.usage_limit_stop)?.state)?.state) === "resuming"
      const working = usageLimitResuming || current?.status === "working" || current?.busy === true || current?.working === true || Number(current?.active_prompt_count ?? 0) > 0
      const usageLimitAutoResuming = (usageLimit?.decision.state === "armed" || usageLimitResuming) && (!outcome || outcome.kind === "usage_limit")
      const failed = !working && !usageLimitAutoResuming && (outcome ? turnOutcomeFailed(outcome) : current?.status === "error" || current?.error === true)
      const followsPromptId = followedUpPrompt(text(record(current?.active_turn)?.prompt_id))
      const goalTaskIds = records(session.agent_work).filter(task => task.agent_id === id && record(task.goal)).map(task => text(task.work_id)).filter(Boolean)
      const waitEvents = readWaitEvents(record(current?.liveness)?.waiting_events)
      const liveness = readLiveness(current?.liveness)
      const interactions = records(session.active_interactions).filter(item => runtimeCardClass(text(item.card_type)) !== undefined).filter(item => (text(item.shown_in_agent_id) || item.agent_id) === id && text(item.id) && Array.isArray(item.choices)).map(readInteraction)
      // A failed turn on another machine holds the messages behind it. The person's next message starts them, unless the failed work has a goal, open work or a question of its own.
      const heldByFailure = failed && !usageLimit && record(agent.remote_execution) !== null && record(promptState?.active_prompt) === null
      const kept = records(session.agent_work).filter(task => task.agent_id === id && task.state === "blocked" && record(task.goal)?.paused !== true)
      const heldFor = !heldByFailure ? ""
        : kept.some(task => task.owner_action === "question") ? "Waiting for an answer"
        : kept.some(task => record(task.goal) || records(task.obligations).some(agentObligationRequiresResolution)) ? "Waiting for Resume or Cancel"
        : "Waiting for your next message"
      const subscriptionErrors = records(session.notification_errors).filter(item => item.agent_id === id && ["loop_stopped", "options_changed", "subscriber_gone", "source_gone"].includes(text(item.health))).map(item => text(item.subscription_id))
      const operationStatuses = records(session.active_interactions).filter(item => (text(item.shown_in_agent_id) || text(item.related_agent_id) || item.agent_id) === id).flatMap(raw => { const status = readRoomOperationStatus(raw); return status ? [status] : [] })
      const directory = text(agent.directory) || text(agent.workspace_id) || text(session.directory) || text(session.workspace_id)
      const worktree = text(agent.worktree_id) || text(session.worktree_id) || directory
      return {
        ...(directory && worktree ? { workspace: { id: directory, worktree } } : {}),
        id, ref: text(agent.agent_ref).trim() || id, name: agentLabel({ ...agent, id }), hidden: agent.hidden === true,
        provider: text(agent.provider), model: text(agent.model), ...readAgentSettings(session, agent), unread,
        ...(startedBy ? { startedBy } : {}),
        ...(outcome ? { outcome } : {}),
        status: agentStatusState({ doneUnread: unread, working, waiting: current?.waiting === true, error: failed }),
        banners: [...queuedJobBanners(payload!, id), ...agentBanners(session, agent, current, promptState, heldFor)],
        ...(usageLimit ? { usageLimit } : {}),
        ...(interactions.length ? { interactions } : {}),
        ...(operationStatuses.length ? { operationStatuses } : {}),
        ...(subscriptionErrors.length ? { subscriptionErrors } : {}),
        ...(followsPromptId ? { followsPromptId } : {}),
        ...(goalTaskIds.length ? { goalTaskIds } : {}),
        ...(waitEvents.length ? { waitEvents } : {}),
        ...(liveness ? { liveness } : {}),
      }
    }),
  }
}

/** Each pane shows the decisions the kernel places in it; decisions without an agent use the first pane. */
export function paneDecisions(agents: readonly RoomAgent[], decisions: readonly RoomDecision[]): Readonly<Record<string, readonly RoomDecision[]>> {
  const shown: Record<string, RoomDecision[]> = {}
  for (const decision of decisions) {
    const placed = decision.shownInAgentId ?? decision.agentId
    const named = placed ? agents.filter(agent => agent.id === placed) : agents.filter(agent => agent.name === decision.agentName)
    for (const agent of named.length || placed ? named : agents.slice(0, 1)) (shown[agent.id] ??= []).push(decision)
  }
  return shown
}

/** A kernel-operation decision (a blocked task, a login) as the request every pane shows for a question, so one component renders and answers them all. */
export function decisionAsRequest(decision: RoomDecision, shownInAgentId: string): RoomInteraction {
  return {
    cardType: decision.cardType,
    id: decision.id, agentId: decision.agentId ?? shownInAgentId, shownInAgentId, askerName: decision.agentName ?? null, kind: "choice", level: "info", title: decision.title, message: decision.message, requestedAtMs: decision.requestedAtMs,
    choices: decision.choices.map(choice => ({ ...choice, unlock: null })),
    customChoice: decision.custom ?? null,
    ...(decision.browserTabId ? { browserTabId: decision.browserTabId } : {}),
    ...(decision.browserRegion ? { browserRegion: decision.browserRegion, ...(decision.browserRoom ? { browserRoom: decision.browserRoom } : {}) } : {}),
    ...(decision.filePick ? { filePick: decision.filePick } : {}),
    ...(decision.folderPick ? { folderPick: decision.folderPick } : {}),
    ...(decision.hostAction ? { hostAction: decision.hostAction } : {}),
    ...(decision.fileExport ? { fileExport: decision.fileExport } : {}),
    ...(decision.sudoRequest ? { sudoRequest: decision.sudoRequest } : {}),
  }
}

/** What an App asks of its owner, read from the operation a card stands for: files, a folder, a link or text it offers, a file to save. */
function readAppRequest(item: Record<string, unknown>): Pick<RoomInteraction, "filePick" | "folderPick" | "hostAction" | "fileExport"> {
  const folderReq = record(item.folder_request)
  const installationId = text(item.installation_id ?? item.app_installation_id), ofApp = installationId ? { installationId } : {}
  const filePick = /^file_pick:(.+)$/.exec(text(item.kernel_operation_id))?.[1]
  const folderPickOp = text(folderReq?.operation_id) || (/^folder_grant:(.+)$/.exec(text(item.kernel_operation_id))?.[1] ?? "")
  const folderPickInstall = text(folderReq?.installation_id ?? item.installation_id ?? item.app_installation_id)
  const folderPickModeRaw = text(folderReq?.requested_mode ?? folderReq?.mode)
  const folderPickMode = folderPickModeRaw === "read_only" || folderPickModeRaw === "read_write" ? folderPickModeRaw : undefined
  const hostAction = /^host_action:(.+)$/.exec(text(item.kernel_operation_id))?.[1]
  const fileExport = /^file_export:(.+)$/.exec(text(item.kernel_operation_id))?.[1]
  return {
    ...(filePick ? { filePick: { operationId: filePick, ...ofApp } } : {}),
    ...(folderPickOp ? { folderPick: { operationId: folderPickOp, ...(folderPickInstall ? { installationId: folderPickInstall } : {}), ...(folderPickMode ? { requestedMode: folderPickMode } : {}) } } : {}),
    ...(hostAction ? { hostAction: { operationId: hostAction, ...ofApp } } : {}),
    ...(fileExport ? { fileExport: { operationId: fileExport, ...ofApp } } : {}),
  }
}

// Cards whose text is strictly kernel-authored with no asker/agent/command words (only agent/account name):
// usage-limit cards and agent-deadline-ended-* status cards. Access and sudo cards carry asker reasons/commands
// and stay letter-for-letter unchanged. Decided strictly by id/kernel_operation_id, never by inspecting text.
function isKernelAuthoredClockInteraction(raw: Record<string, unknown>): boolean {
  if (raw.kind === "permission") return false
  const id = text(raw.id), opId = text(raw.kernel_operation_id)
  if (!opId || opId !== id) return false
  return isStripeUsageLimitCard(id) || opId.startsWith("agent-deadline-ended-")
}

function readInteraction(item: Record<string, unknown>): RoomDecision {
  const custom = record(item.custom_choice), sudo = record(item.sudo_request), sudoRequest = sudoPresentation(item.sudo_request)
  const length = (value: unknown) => typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null
  const requestedAtMs = typeof item.requested_at_ms === "number" ? item.requested_at_ms : 0
  const kernelClock = isKernelAuthoredClockInteraction(item)
  const localText = (raw: unknown) => kernelClock ? formatRuntimeNoticeMessage(text(raw), { timestampMs: requestedAtMs > 0 ? requestedAtMs : undefined }) : text(raw)
  const ownerId = text(item.agent_id) || text(item.related_agent_id)
  return {
    ...(ownerId ? { agentId: ownerId } : {}),
    ...(text(item.shown_in_agent_id) ? { shownInAgentId: text(item.shown_in_agent_id) } : {}),
    cardType: text(item.card_type),
    id: text(item.id), title: localText(item.title), message: localText(item.message), freshPasskey: /^(?:sudo|access-grant|access-extension):/.test(text(item.kernel_operation_id)), requestedAtMs,
    choices: records(item.choices).flatMap<RoomDecision["choices"][number]>(choice => {
      const id = text(choice.id), label = text(choice.label), description = text(choice.description)
      if (!id || !label) return []
      return [{ id, label, ...(description ? { description } : {}), style: choice.style === "primary" || choice.style === "danger" ? choice.style : "secondary", requiresPasskey: choice.requires_passkey === true }]
    }),
    ...(text(sudo?.agent_name) ? { agentName: text(sudo!.agent_name) } : {}),
    ...(sudoRequest ? { sudoRequest } : {}),
    ...readAppRequest(item),
    ...(readBrowserTabId(item) ? { browserTabId: readBrowserTabId(item) } : {}),
    ...(readRoomBrowserRegion(item.view) ? { browserRegion: readRoomBrowserRegion(item.view)!, ...(readRoomBrowserBinding(item.view) ? { browserRoom: readRoomBrowserBinding(item.view)! } : {}) } : {}),
    // The kernel's defaults: at least one character, no upper bound.
    ...(custom && text(custom.id) ? { custom: { id: text(custom.id), label: text(custom.label), ...(text(custom.description) ? { description: text(custom.description) } : {}), placeholder: text(custom.placeholder), minLength: length(custom.min_length) ?? 1, maxLength: length(custom.max_length), secret: custom.input_kind === "secret", ...(readUsernameField(custom.username) ? { username: readUsernameField(custom.username)! } : {}) } } : {}),
  }
}


function readWaitEvents(raw: unknown): RoomWaitEvent[] {
  const events = records(raw)
  const key = (event: Record<string, unknown>) => `${text(event.work_id)}@${event.wait_started_at_ms}`
  const cards = new Set(events.filter(event => event.kind === "card").map(key))
  return events.flatMap(event => event.kind !== "card" && text(event.id) && text(event.label) && text(event.work_id) && typeof event.wait_started_at_ms === "number"
    ? [{ id: text(event.id), label: text(event.label), taskId: text(event.work_id), waitStartedAtMs: event.wait_started_at_ms,
      ...(roomWaitKinds.includes(event.kind as RoomWaitKind) ? { kind: event.kind as RoomWaitKind } : {}), ...(typeof event.since_ms === "number" ? { sinceMs: event.since_ms } : {}), ...(typeof event.due_at_ms === "number" ? { dueAtMs: event.due_at_ms } : {}),
      ...(cards.has(key(event)) ? { sharesWaitWithCard: true } : {}),
      ...(text(event.cancel_wake_id) ? { cancelWakeId: text(event.cancel_wake_id) } : {}) }] : [])
}

function readUsernameField(raw: unknown): RoomInteractionUsernameField | undefined {
  const field = record(raw)
  if (!field) return undefined
  const label = text(field.label) || "Username"
  const placeholder = text(field.placeholder)
  const value = text(field.value)
  const siteOrigin = text(field.site_origin)
  const action = field.action === "sign_in" || field.action === "save" ? field.action : undefined
  return { label, ...(placeholder ? { placeholder } : {}), ...(value ? { value } : {}), ...(siteOrigin ? { siteOrigin } : {}), ...(action ? { action } : {}) }
}

/** The kernel counts a reply's characters, not its UTF-16 units. */
export function customReplyProblem(custom: NonNullable<RoomDecision["custom"]>, reply: string): string | null {
  const length = [...reply].length
  if (length < custom.minLength) return `${custom.label || "The answer"} must be at least ${custom.minLength} characters.`
  if (custom.maxLength !== null && length > custom.maxLength) return `${custom.label || "The answer"} must be at most ${custom.maxLength} characters.`
  return null
}

/** An agent's commands waiting for room, in the kernel's queue order. */
function queuedJobBanners(payload: Record<string, unknown>, agentId: string): RoomBanner[] {
  const waiting = records(payload.processes).flatMap(process => {
    const state = record(process.state), owner = record(process.owner)
    if (owner?.kind !== "agent" || owner.id !== agentId || !text(process.process_id) || (state?.kind !== "held" && state?.kind !== "paused")) return []
    return [{ process, state, order: [state.kind === "held" ? 0 : 1, Number(state.position) || 0, Number(process.pid) || 0] }]
  })
  waiting.sort((a, b) => a.order.map((value, index) => value - b.order[index]!).find(difference => difference !== 0) ?? 0)
  return waiting.map(({ process, state }) => ({
    id: `job:${text(process.process_id)}`,
    label: "Queued",
    text: `${text(state.command_line) || text(process.command)} · ${queuedJobWait(state)}${process.remote_refusal === "no_capacity" ? " · no VM free" : ""}`,
    processId: text(process.process_id),
    ...(Number(state.since_ms) > 0 ? { waitingSinceMs: Number(state.since_ms) } : {}),
    ...(process.remote_available === true ? { remoteAvailable: true, ...(readJobEstimate(process.estimate) ? { estimate: readJobEstimate(process.estimate)! } : {}) } : {}),
    ...(state.kind === "held" ? { need: `Needs about ${gigabytes(state.need_bytes)}; ${gigabytes(state.free_bytes)} free` } : {}),
  }))
}

function queuedJobWait(state: Record<string, unknown>): string {
  if (state.kind === "paused") return state.reason === "memory" ? "paused at the memory limit" : "waiting for disk space"
  return `waiting for ${state.reason === "disk" ? "disk space" : "memory"}, ${Number(state.position) === 1 ? `needs ${gigabytes(state.need_bytes)}` : `${ordinal(Math.max(1, Number(state.position) || 1))} in line`}`
}

const gigabytes = (bytes: unknown): string => `${Math.max(1, Math.round((Number(bytes) || 0) / 2 ** 30))} GB`
const ordinal = (n: number): string => `${n}${n % 100 >= 11 && n % 100 <= 13 ? "th" : ({ 1: "st", 2: "nd", 3: "rd" } as Record<number, string>)[n % 10] ?? "th"}`

const ROOM_ENDED_OR_AGENT_REMOVED_REASON = "Room ended or agent removed"

function agentBanners(session: Record<string, unknown>, agent: Record<string, unknown>, activity: Record<string, unknown> | null, prompt: Record<string, unknown> | null, heldFor: string): RoomBanner[] {
  const banners: RoomBanner[] = []
  const add = (id: unknown, label: string, content: unknown) => { if (text(content)) banners.push({ id: String(id), label, text: text(content) }) }
  const activityClearedQueue = activity !== null && typeof activity.queued_prompt_count === "number" && activity.queued_prompt_count === 0 && "queued_prompt_controls" in activity
  if (!activityClearedQueue) {
    for (const queued of records(prompt?.queued_prompts)) {
      const control = record(record(activity?.queued_prompt_controls)?.[text(queued.id)])
      const rawLaunchWait = text(queued.launch_wait) || heldFor
      const launchWait = rawLaunchWait ? formatRuntimeNoticeMessage(rawLaunchWait) : ""
      if (text(queued.prompt) && text(queued.id)) banners.push({
        id: `queue:${queued.id}`, label: "Queued", text: (queued.prompt_origin === "http" ? triggerRequestText(text(queued.prompt)) : null) ?? text(queued.prompt), queuedPromptId: text(queued.id),
        ...(launchWait ? { launchWait } : {}),
        canSteer: control?.can_steer === true, canCancel: control ? control.can_cancel === true : true,
      })
    }
  }
  for (const trigger of records(session.agent_triggers)) {
    const source = record(trigger.source)
    // The kernel keeps one trigger for a workflow's responsible agent; the person never lists or edits it.
    if (trigger.agent_id !== agent.id || !source || trigger.responsible_for) continue
    const row = { id: `trigger:${text(trigger.id)}`, triggerId: text(trigger.id), triggerEnabled: trigger.enabled === true }
    if (source.kind === "notification") { banners.push({ ...row, label: "Notification", text: text(source.display_name), ...(row.triggerEnabled && source.source_available === false ? { notificationOffline: true } : {}) }); continue }
    if (source.kind === "schedule") continue
    const fired = Number(trigger.fired) || 0, skipped = Number(trigger.coalesced) || 0
    const done = typeof source.max_runs === "number" && fired >= source.max_runs
    const counts = done ? "Done" : `${fired} fired${skipped ? ` · ${skipped} skipped` : ""}`
    const visitorAccess = readVisitorPermissions(source.visitor_access)
    if (source.kind === "http") banners.push({ ...row, label: "HTTP", text: `${(Array.isArray(source.methods) ? source.methods.map(text) : []).join(" and ")} ${text(source.route)}`, counts, ...addressOf(source), ...(text(trigger.last_error).trim() ? { notice: text(trigger.last_error).trim() } : {}), ...(visitorAccess ? { visitorAccess, publicAddress: readPublicAddress(trigger) } : {}) })

  }
  // The kernel projects task executions in creation order. A new task replaces
  // the prior receipt even when that new task has not emitted output yet.
  const tasks = records(session.agent_work).filter(task => task.agent_id === agent.id)
  const latest = tasks.at(-1)
  // A task blocked on its owner has no stripe: its card (Resume and Cancel, or the agent's question) is its one place. A stripe
  // beside the card, or left for a moment after the card is answered, is the same fact twice; a wait is a row of the transcript.
  for (const task of tasks) {
    if (task === latest && task.state === "cancelled" && !/^delivery-\d+$/.test(text(task.work_id))) {
      const goal = record(task.goal)
      // Archiving a Room mid-turn cancels the task with ROOM_ENDED_OR_AGENT_REMOVED_REASON.
      // Once the Room is restored and its agent is present, hide that stale archive receipt
      // (matching apps/kernel/state/src/runtime/pane_feed_stripes.rs).
      if (
        !goal
        && text(session.status) !== "Ended"
        && text(task.reason) === ROOM_ENDED_OR_AGENT_REMOVED_REASON
        && agent.archived !== true
      ) {
        continue
      }
      banners.push({ id: `task:${task.work_id}`, ...(goal ? { label: "/goal · CANCELLED" } : { label: "Agent", stoppedPromptId: text(task.prompt_id) }), text: text(task.reason), outcome: "Stopped" })
      continue
    }
    const goal = record(task.goal)
    // The kernel says completed for finished work; the person's goal row keeps DONE.
    if (goal) {
      const goalId = text(goal.id)
      const objective = text(goal.objective)
      const state = text(task.state)
      const paused = goal.paused === true
      const reason = text(task.reason)
      const revision = typeof task.revision === "number" && Number.isSafeInteger(task.revision) && task.revision >= 0 ? task.revision : undefined
      if (goalId && objective) {
        banners.push({
          id: `goal:${goalId}`,
          label: `/goal · ${paused ? "PAUSED" : state === "completed" ? "DONE" : state.toUpperCase()}`,
          text: objective,
          ...(state === "blocked" && reason ? { need: reason } : {}),
          ...(revision !== undefined
            ? { goal: { id: goalId, revision, state, paused, ...(reason ? { reason } : {}) } }
            : {}),
        })
      }
    }
  }
  // Row 1256: every armed wait/wake (including detached process/terminal/timer wakes) is projected by the kernel into
  // liveness.waiting_events and shown once in TranscriptWaitRow inside the transcript, never duplicated as a RoomWork stripe.
  const placement = record(agent.remote_execution)
  if (placement && placement.kind !== "local") add("placement", "Execution", text(placement.status) || text(placement.kind))
  return banners
}

/** The agents' pending prompts. A kernel operation's prompt (sudo, access) has no agent and is answered in the passkey popup, so it is not listed here; the Inbox lists it. */
function readInteractions(session: Record<string, unknown>): RoomInteraction[] {
  return records(session.active_interactions).flatMap(raw => {
    const interaction = readRoomInteraction(raw)
    return interaction?.agentId ? [interaction] : []
  }).sort((a, b) => a.requestedAtMs - b.requestedAtMs || a.id.localeCompare(b.id))
}

/** One pending prompt as the kernel sends it, or null for one that is malformed. */
export function readRoomInteraction(raw: Record<string, unknown>): RoomInteraction | null {
  if (raw.surface !== "card" || runtimeCardClass(text(raw.card_type)) === undefined) return null
  return readInteractionPresentation(raw)
}

export function readRoomOperationStatus(raw: Record<string, unknown>): RoomInteraction | null {
  if (raw.surface !== "pane_status") return null
  const status = readInteractionPresentation(raw)
  return status ? { ...status, shownInAgentId: text(raw.related_agent_id) || text(raw.agent_id) || null } : null
}

function readInteractionPresentation(raw: Record<string, unknown>): RoomInteraction | null {
  const requestedAtMs = typeof raw.requested_at_ms === "number" ? raw.requested_at_ms : 0
  const kernelClock = isKernelAuthoredClockInteraction(raw)
  const localText = (value: unknown) => kernelClock ? formatRuntimeNoticeMessage(text(value), { timestampMs: requestedAtMs > 0 ? requestedAtMs : undefined }) : text(value)
  const id = text(raw.id), agentId = text(raw.agent_id) || null, message = localText(raw.message)
  const choices = records(raw.choices).flatMap<RoomInteractionChoice>(choice => {
    const id = text(choice.id), label = text(choice.label), description = text(choice.description)
    if (!id || !label) return []
    return [{
      id, label, ...(description ? { description } : {}),
      style: choice.style === "primary" || choice.style === "secondary" || choice.style === "danger" ? choice.style : null,
      requiresPasskey: choice.requires_passkey === true,
      unlock: parseVaultUnlockDuration(choice.vault_unlock),
    }]
  })
  if (!id || !message) return null
  const level: RoomInteraction["level"] = raw.level === "critical" || raw.level === "warning" ? raw.level : "info"
  const custom = record(raw.custom_choice)
  const customUsername = custom ? readUsernameField(custom.username) : undefined
  const customChoice = raw.kind !== "permission" && custom && text(custom.id)
    ? { id: text(custom.id), label: text(custom.label), ...(text(custom.description) ? { description: text(custom.description) } : {}), placeholder: text(custom.placeholder), minLength: typeof custom.min_length === "number" ? custom.min_length : 0, maxLength: typeof custom.max_length === "number" ? custom.max_length : null, secret: custom.input_kind === "secret", ...(customUsername ? { username: customUsername } : {}) }
    : null
  if (choices.length === 0 && !customChoice) return null
  const details = record(raw.call)
  const agentUnavailable = callAgentUnavailableOf(details?.agent_unavailable)
  const call = details && text(details.machine_id) ? {
    number: text(details.number).trim() || null,
    contactName: text(details.contact_name).trim() || null,
    machineId: text(details.machine_id),
    machineName: text(details.machine_name).trim() || null,
    ...(agentUnavailable ? { agentUnavailable } : {}),
  } : undefined
  const browserRegion = readRoomBrowserRegion(raw.view)
  const browserTabId = readBrowserTabId(raw)
  const requester = kernelAccessRequester(raw.requester)
  const payment = isPaymentCardInteraction(id) ? readPaymentApproval(raw.payment) : undefined
  const appConfirmation = isAppConfirmationInteraction(id) ? readAppConfirmation(raw.app_confirmation) : undefined
  const appInstall = appInstallFromWire(raw.app_install)
  const sudoRequest = sudoPresentation(raw.sudo_request)
  const rawFileRequest = record(raw.file_request)
  const fileRequest = rawFileRequest
    ? {
      multiple: rawFileRequest.multiple === true,
      accept: Array.isArray(rawFileRequest.accept) ? rawFileRequest.accept.filter((item): item is string => typeof item === "string" && item.trim().length > 0) : [],
    }
    : undefined
  const relatedAgentId = text(raw.related_agent_id) || null
  return { cardType: text(raw.card_type), id, agentId, ...(relatedAgentId ? { relatedAgentId } : {}), shownInAgentId: text(raw.shown_in_agent_id) || agentId || relatedAgentId || null, askerName: text(raw.asker_name) || null, kind: raw.kind === "permission" ? "permission" as const : "choice" as const, level, title: localText(raw.title), message, requestedAtMs, choices, customChoice, ...(call ? { call } : {}), ...(requester ? { requester } : {}), ...(browserRegion ? { browserRegion, ...(readRoomBrowserBinding(raw.view) ? { browserRoom: readRoomBrowserBinding(raw.view)! } : {}) } : {}), ...(browserTabId ? { browserTabId } : {}), ...(payment ? { payment } : {}), ...(appConfirmation ? { appConfirmation } : {}), ...(appInstall ? { appInstall } : {}), ...(sudoRequest ? { sudoRequest } : {}), ...(fileRequest ? { fileRequest } : {}), ...readAppRequest(raw) }
}

/** The live sudo windows of one Room from the kernel's access-grant list; a malformed entry is left out. */
export function readSudoWindows(response: unknown, roomId: string): RoomSudoWindow[] {
  const listed = record(record(response)?.KernelAccessGrantsListed)
  if (!listed || !Array.isArray(listed.sudo_turns)) throw new Error("The machine returned no sudo window list.")
  return records(listed.sudo_turns).flatMap(raw => {
    const entryId = text(raw.entry_id), agentId = text(raw.agent_id)
    if (raw.session_id !== roomId || !entryId.startsWith("sudo:") || !agentId) return []
    const { expires_at_ms: expiresAtMs, revision, duration_minutes: durationMinutes } = raw
    if (!Number.isSafeInteger(expiresAtMs) || (expiresAtMs as number) <= 0 || !Number.isSafeInteger(revision) || (revision as number) < 0 || ![60, 120, 240, 480].includes(durationMinutes as number)) return []
    return [{ entryId, agentId, expiresAtMs: expiresAtMs as number, durationMinutes: durationMinutes as number, revision: revision as number, warned: raw.warning_sent === true }]
  })
}

function addressOf(source: Record<string, unknown>): Pick<RoomBanner, "address"> {
  const port = source.port, key = text(source.ingress_id)
  return typeof port === "number" && Number.isInteger(port) && port > 0 && port <= 65535 && key ? { address: `http://127.0.0.1:${port}/${encodeURIComponent(key)}/` } : {}
}
