import { invalidateClientInventories } from "./client-inventory-cache.js"
import {
  normalizeRoomState,
  type RuntimeNoticeRecord,
  type RuntimeProviderRun,
  type RuntimeSession,
  type SliceRecord,
  type TerminalOutputRecord,
  type RoomListSessionSummary,
  type WorkflowRun,
} from "./cli-types.js"
import type { KernelEvent } from "./ipc.js"
import type { RemoteMachineRecord as KernelRemoteMachineRecord, WorkflowDesignOpForwarded } from "@chariox/kernel-client/kernel-types"
import type { ProviderCatalog } from "./provider-catalog.js"
import type { RelayStatusView } from "./relay-api.js"
import { remoteMachineView } from "./remote-machine-api.js"
import type { RemoteMachineView } from "./kernel-inventory-api.js"
import type { WaitingRoomProjectSummary } from "./waiting-room-projects.js"

type AssistantMessageCompletedEvent = Extract<KernelEvent, { event: "assistant_message_completed" }>
type KernelEventAgentActivityChanged = Extract<KernelEvent, { event: "agent_activity_changed" }>
type KernelEventProviderRunChanged = Extract<KernelEvent, { event: "provider_run_changed" }>
type KernelEventProviderCatalogChanged = Extract<KernelEvent, { event: "provider_catalog_changed" }>
type KernelEventRelayStatusChanged = Extract<KernelEvent, { event: "relay_status_changed" }>
type KernelEventRemoteMachinesChanged = Extract<KernelEvent, { event: "remote_machines_changed" }>
type KernelEventSessionMetadataChanged = Extract<KernelEvent, { event: "session_metadata_changed" }>
type KernelEventRuntimeInteractionsChanged = Extract<KernelEvent, { event: "runtime_interactions_changed" }>
type KernelEventSessionSnapshot = Extract<KernelEvent, { event: "session_snapshot" }>
type KernelEventSlicesChanged = Extract<KernelEvent, { event: "slices_changed" }>
type KernelEventWaitingRoomRowsChanged = Extract<KernelEvent, { event: "room_list_rows_changed" }>
type KernelEventWorkflowDesignOp = Extract<KernelEvent, { event: "workflow_design_op" }>
type KernelEventWorkflowRunUpdated = Extract<KernelEvent, { event: "workflow_run_updated" }>

type KernelEventDispatchControllerDeps = {
  recordDaemonActivity: (activityType: string) => void
  queueTerminalOutputRecords: (records: TerminalOutputRecord[]) => void
  drainTerminalOutputRecords: () => void
  applyRuntimeNotices: (notices: RuntimeNoticeRecord[]) => void
  applyAssistantMessageCompleted: (event: AssistantMessageCompletedEvent) => void
  refreshAssistantMessageHistory: (agentId: string) => Promise<boolean>
  applyKernelSessionSnapshot: (
    session: RuntimeSession,
    providerRun: RuntimeProviderRun | null,
  ) => Promise<void> | void
  applySessionJobs?: (sessionId: string, jobs: import("@chariox/kernel-client/kernel-events").JobView[]) => Promise<void> | void
  applySessionProcesses?: (sessionId: string, processes: import("@chariox/kernel-client/kernel-events").SessionProcess[]) => Promise<void> | void
  applyAgentTaskUpdated?: (sessionId: string, task: Extract<KernelEvent, { event: "agent_work_updated" }>["work"]) => Promise<void> | void
  applyAgentActivityChanged: (
    sessionId: string,
    agentActivity: Record<string, unknown>,
    agentActivityRevision: number | null,
  ) => Promise<void> | void
  applyProviderRunChanged: (
    sessionId: string,
    providerRun: RuntimeProviderRun | null,
  ) => Promise<void> | void
  applySessionMetadataChanged: (
    sessionId: string,
    metadata: Record<string, unknown>,
  ) => Promise<boolean> | boolean
  applyRuntimeInteractionsChanged: (
    sessionId: string,
    activeInteractions: Record<string, unknown>[],
    machineApprovalReceipts: unknown,
  ) => Promise<void> | void
  applyWorkflowRunUpdated: (
    sessionId: string,
    workflowRun: WorkflowRun,
  ) => Promise<void> | void
  applyWorkflowDesignOp: (event: WorkflowDesignOpForwarded) => Promise<void> | void
  scheduleSharedPromptInputHistoryRefresh: () => void
  handleKernelSessionUnavailable: (message: string) => Promise<void> | void
  refreshWaitingRoomData: () => Promise<unknown> | unknown
  applyWaitingRoomRowsChanged: (patch: {
    inventoryVersion: string
    structuralVersion: string
    activityRevision: string
    sessions: RoomListSessionSummary[]
    removedSessionIds: string[]
    sessionsTotal?: number
    sessionsNextCursor?: string | null
    projects: WaitingRoomProjectSummary[]
    removedProjectIds: string[]
  }) => Promise<unknown> | unknown
  applyRelayStatusChanged: (status: RelayStatusView) => Promise<unknown> | unknown
  applyRemoteMachinesChanged: (machines: RemoteMachineView[]) => Promise<unknown> | unknown
  applyProviderCatalogChanged: (catalog: ProviderCatalog) => Promise<unknown> | unknown
  applySlicesChanged: (slices: SliceRecord[]) => Promise<unknown> | unknown
  applyTransportResumed: () => void
  resyncAttachedKernelState: (reason: string) => Promise<unknown> | unknown
  appendNotice: (message: string, tone?: "warning" | "muted") => void
  flashFooter: (message: string, tone: "info" | "error") => void
  applyTransportClosed: (message: string) => void
  recoverAttachedSessionAfterKernelRestart: () => Promise<unknown> | unknown
}

export function createKernelEventDispatchController(
  deps: KernelEventDispatchControllerDeps,
) {
  const MAX_TRACKED_BACKFILL_AGENTS = 512
  const lastBackfilledTurnByAgent = new Map<string, string>()
  const backfillInFlightByAgent = new Map<string, {
    turnId: string
    result: Promise<boolean>
  }>()
  let resyncInFlight: Promise<unknown> | null = null
  const awaitSettled = (pending: Promise<unknown>) => pending.then(() => undefined, () => undefined)
  const restoreBaseline = async (restore: () => unknown) => {
    const pending = Promise.resolve().then(restore)
    resyncInFlight = pending
    try { await pending } finally {
      if (resyncInFlight === pending) resyncInFlight = null
    }
  }

  const resync = (reason: string) => restoreBaseline(() => deps.resyncAttachedKernelState(reason))

  const applySessionSnapshot = async (event: KernelEventSessionSnapshot) => {
    deps.recordDaemonActivity("kernel_session_snapshot")
    if (!isRecord(event.session)) {
      deps.appendNotice("Kernel sent malformed session snapshot.", "warning")
      return
    }
    deps.scheduleSharedPromptInputHistoryRefresh()
    await deps.applyKernelSessionSnapshot(
      normalizeRoomState({
        session: { ...event.session, room_workflows: event.room_workflows } as RuntimeSession,
        agent_activity: isRecord(event.agent_activity)
          ? event.agent_activity as RuntimeSession["agent_activity"]
          : null,
        agent_activity_revision: Number.isSafeInteger(event.agent_activity_revision)
          ? event.agent_activity_revision
          : null,
      }),
      isRecord(event.provider_run) ? (event.provider_run as RuntimeProviderRun) : null,
    )
  }

  const handleKernelEvent = async (event: KernelEvent) => {
    switch (event.event) {
      case "terminal_output":
        deps.recordDaemonActivity("kernel_terminal_output")
        if (!Array.isArray(event.records)) {
          deps.appendNotice("Kernel sent malformed terminal output update.", "warning")
          return
        }
        // The new event stream can lead the history read after a reload. Its
        // deltas only make sense once that baseline fills the disconnected gap.
        if (resyncInFlight) await awaitSettled(resyncInFlight)
        deps.queueTerminalOutputRecords(event.records as TerminalOutputRecord[])
        return
      case "runtime_notices":
        if (!Array.isArray(event.notices)) {
          deps.appendNotice("Kernel sent malformed runtime notices update.", "warning")
          return
        }
        deps.applyRuntimeNotices(event.notices as RuntimeNoticeRecord[])
        return
      case "assistant_message_completed":
        deps.drainTerminalOutputRecords()
        deps.applyAssistantMessageCompleted(event)
        if (typeof event.agent_id === "string") {
          void deps.refreshAssistantMessageHistory(event.agent_id).catch(() => false)
        }
        return
      // These feed events serve live turn/audit views; this TUI reads those on demand.
      case "agent_turn_changed":
      case "home_extension_audit_appended":
      case "home_extension_audit_lagged":
        return
      case "session_jobs_changed":
        if (!event.session_id || !Array.isArray(event.jobs)) {
          deps.appendNotice("Kernel sent malformed session jobs update.", "warning")
          return
        }
        await deps.applySessionJobs?.(event.session_id, event.jobs)
        return
      case "session_processes_changed":
        if (!event.session_id || !Array.isArray(event.processes)) {
          deps.appendNotice("Kernel sent malformed session processes update.", "warning")
          return
        }
        await deps.applySessionProcesses?.(event.session_id, event.processes)
        return
      case "session_snapshot":
        await applySessionSnapshot(event)
        return
      case "agent_work_updated":
        deps.recordDaemonActivity("kernel_agent_work_updated")
        if (!event.session_id || !isRecord(event.work) || typeof event.work.work_id !== "string" || !Number.isSafeInteger(event.work.revision)) {
          deps.appendNotice("Kernel sent a malformed agent state update.", "warning")
          return
        }
        await deps.applyAgentTaskUpdated?.(event.session_id, event.work)
        return
      case "agent_activity_changed":
        deps.recordDaemonActivity("kernel_agent_activity_changed")
        await applyAgentActivityChanged(event)
        return
      case "agent_tree_changed":
        // The Sub-agents view reads the tree again on this event (cli-sub-agents-composition).
        deps.recordDaemonActivity("kernel_agent_tree_changed")
        return
      case "provider_run_changed":
        deps.recordDaemonActivity("kernel_provider_run_changed")
        await applyProviderRunChanged(event)
        return
      case "client_catalog_changed":
        void invalidateClientInventories()
        deps.recordDaemonActivity("kernel_client_catalog_changed")
        return
      case "component_updates_changed":
        // The TUI has no provider update panel; the web client follows these rows.
        return
      case "provider_catalog_changed":
        void invalidateClientInventories()
        deps.recordDaemonActivity("kernel_provider_catalog_changed")
        await applyProviderCatalogChanged(event)
        return
      case "slices_changed":
        deps.recordDaemonActivity("kernel_slices_changed")
        await applySlicesChanged(event)
        return
      case "session_metadata_changed":
        deps.recordDaemonActivity("kernel_session_metadata_changed")
        await applySessionMetadataChanged(event)
        return
      case "runtime_interactions_changed":
        deps.recordDaemonActivity("kernel_runtime_interactions_changed")
        await applyRuntimeInteractionsChanged(event)
        return
      case "kernel_browser_frame":
        // MD-DISPLAY-04: raster presentation is consumed by an admitted display viewer.
        return
      case "heartbeat":
        deps.recordDaemonActivity("kernel_heartbeat")
        return
      case "subscription_ended":
        // Only a relay viewer's lane needs to resume; the daemon socket this client reads ends with its subscription.
        deps.recordDaemonActivity("kernel_subscription_ended")
        return
      case "room_workflows_changed":
        // The room workflow composition subscribes to these itself.
        deps.recordDaemonActivity("kernel_room_workflows_changed")
        return
      case "skills_changed":
        // Skills surfaces reread the catalog when they open; no TUI state to patch.
        deps.recordDaemonActivity("kernel_skills_changed")
        return
      case "passkey_prompts_changed":
        // The passkey popup composition subscribes to these itself.
        deps.recordDaemonActivity("kernel_passkey_prompts_changed")
        return
      case "session_unavailable":
        await deps.handleKernelSessionUnavailable(event.message)
        return
      case "room_list_changed":
        void deps.refreshWaitingRoomData()
        return
      case "call_transcript":
      case "kernel_resource_changed":
        // The TUI reads the Vault, accounts and Apps by request; it never watches kernel resources.
        return
      case "ui_action_requested":
      case "ui_action_cancelled":
        // Only a shell tab registers a UI surface; the TUI never opens a ui_surface subscription.
        return
      case "relay_status_changed":
        deps.recordDaemonActivity("kernel_relay_status_changed")
        await applyRelayStatusChanged(event)
        return
      case "remote_machines_changed":
        deps.recordDaemonActivity("kernel_remote_machines_changed")
        await applyRemoteMachinesChanged(event)
        return
      case "room_list_rows_changed":
        await applyWaitingRoomRowsChanged(event)
        return
      case "workflow_design_op":
        deps.recordDaemonActivity("kernel_workflow_design_op")
        await applyWorkflowDesignOp(event)
        return
      case "workflow_run_updated":
        deps.recordDaemonActivity("kernel_workflow_run_updated")
        await applyWorkflowRunUpdated(event)
        return
      case "transport_resumed":
        if (resyncInFlight) await awaitSettled(resyncInFlight)
        deps.applyTransportResumed()
        deps.scheduleSharedPromptInputHistoryRefresh()
        await resync("transport_resumed")
        return
      case "replay_gap":
        deps.recordDaemonActivity("kernel_replay_gap")
        deps.appendNotice("Missed retained kernel events, refreshed session state.", "warning")
        deps.flashFooter("Missed retained kernel events, refreshed session state.", "info")
        void resync("replay_gap").catch((error) => {
          const message = error instanceof Error ? error.message : String(error)
          deps.appendNotice(`Failed to refresh session state after replay gap: ${message}`, "warning")
        })
        return
      case "transport_closed":
        deps.applyTransportClosed(event.message)
        await restoreBaseline(() => deps.recoverAttachedSessionAfterKernelRestart())
        return
    }
  }

  return {
    handleKernelEvent,
  }

  async function applyAgentActivityChanged(event: KernelEventAgentActivityChanged) {
    if (!event.session_id) {
      deps.appendNotice("Kernel sent agent activity without a session id.", "warning")
      return
    }
    if (!isRecord(event.agent_activity)) {
      deps.appendNotice(`Kernel sent malformed agent activity for session ${event.session_id}.`, "warning")
      return
    }
    await deps.applyAgentActivityChanged(
      event.session_id,
      event.agent_activity,
      Number.isSafeInteger(event.agent_activity_revision)
        ? event.agent_activity_revision
        : null,
    )
    const backfills: Promise<void>[] = []
    for (const [agentId, activity] of Object.entries(event.agent_activity)) {
      const completedTurn = isRecord(activity) ? activity.last_completed_turn : null
      if (!isRecord(completedTurn) || typeof completedTurn.turn_id !== "string") {
        continue
      }
      backfills.push(backfillAssistantMessageHistory(agentId, completedTurn.turn_id))
    }
    await Promise.all(backfills)
  }

  async function backfillAssistantMessageHistory(agentId: string, turnId: string) {
    if (lastBackfilledTurnByAgent.get(agentId) === turnId) {
      return
    }
    const inFlight = backfillInFlightByAgent.get(agentId)
    if (inFlight?.turnId === turnId) {
      if (!await inFlight.result) {
        await backfillAssistantMessageHistory(agentId, turnId)
      }
      return
    }

    const entry = {
      turnId,
      result: Promise.resolve(false),
    }
    entry.result = deps.refreshAssistantMessageHistory(agentId).then((refreshed) => {
      if (refreshed && backfillInFlightByAgent.get(agentId) === entry) {
        lastBackfilledTurnByAgent.delete(agentId)
        lastBackfilledTurnByAgent.set(agentId, turnId)
        while (lastBackfilledTurnByAgent.size > MAX_TRACKED_BACKFILL_AGENTS) {
          const oldest = lastBackfilledTurnByAgent.keys().next().value
          if (oldest === undefined) {
            break
          }
          lastBackfilledTurnByAgent.delete(oldest)
        }
      }
      return refreshed
    }, () => false).finally(() => {
      if (backfillInFlightByAgent.get(agentId) === entry) {
        backfillInFlightByAgent.delete(agentId)
      }
    })
    backfillInFlightByAgent.set(agentId, entry)
    await entry.result
  }

  async function applyProviderRunChanged(event: KernelEventProviderRunChanged) {
    if (!event.session_id) {
      deps.appendNotice("Kernel sent provider run update without a session id.", "warning")
      return
    }
    const providerRun = event.provider_run
    if (providerRun !== null && !isRecord(providerRun)) {
      deps.appendNotice(`Kernel sent malformed provider run update for session ${event.session_id}.`, "warning")
      return
    }
    await deps.applyProviderRunChanged(event.session_id, providerRun as RuntimeProviderRun | null)
  }

  async function applySessionMetadataChanged(event: KernelEventSessionMetadataChanged) {
    if (!event.session_id) {
      deps.appendNotice("Kernel sent session metadata without a session id.", "warning")
      return
    }
    if (!isRecord(event.metadata)) {
      deps.appendNotice(`Kernel sent malformed metadata for session ${event.session_id}.`, "warning")
      return
    }
    const focusChanged = await deps.applySessionMetadataChanged(event.session_id, event.metadata)
    if (focusChanged) {
      await resync("focused_agent_changed")
    }
  }

  async function applyRuntimeInteractionsChanged(event: KernelEventRuntimeInteractionsChanged) {
    if (!event.session_id) {
      deps.appendNotice("Kernel sent runtime interactions without a session id.", "warning")
      return
    }
    if (!Array.isArray(event.active_interactions) || event.active_interactions.some((interaction) => !isRecord(interaction))) {
      deps.appendNotice(`Kernel sent malformed runtime interactions for session ${event.session_id}.`, "warning")
      return
    }
    await deps.applyRuntimeInteractionsChanged(event.session_id, event.active_interactions, event.machine_approval_receipts)
  }

  async function applyWorkflowRunUpdated(event: KernelEventWorkflowRunUpdated) {
    if (!event.session_id) {
      deps.appendNotice("Kernel sent workflow run update without a session id.", "warning")
      return
    }
    if (!isRecord(event.workflow_run) || typeof event.workflow_run.id !== "string") {
      deps.appendNotice(`Kernel sent malformed workflow run update for session ${event.session_id}.`, "warning")
      return
    }
    await deps.applyWorkflowRunUpdated(event.session_id, event.workflow_run as unknown as WorkflowRun)
  }

  async function applyWorkflowDesignOp(event: KernelEventWorkflowDesignOp) {
    const designOp = event.design_op
    if (!isRecord(designOp) || typeof designOp.session_id !== "string" || !isRecord(designOp.op)) {
      deps.appendNotice("Kernel sent malformed workflow design update.", "warning")
      return
    }
    await deps.applyWorkflowDesignOp(designOp as unknown as WorkflowDesignOpForwarded)
  }

  async function applyWaitingRoomRowsChanged(event: KernelEventWaitingRoomRowsChanged) {
    if (!event.inventory_version) {
      deps.appendNotice("Kernel sent waiting-room row update without an inventory version.", "warning")
      return
    }
    if (!Array.isArray(event.sessions) || event.sessions.some((session) => !isRecord(session) || typeof session.id !== "string")) {
      deps.appendNotice("Kernel sent malformed waiting-room row update.", "warning")
      return
    }
    if (!Array.isArray(event.removed_session_ids) || event.removed_session_ids.some((sessionId) => typeof sessionId !== "string")) {
      deps.appendNotice("Kernel sent malformed waiting-room removed-session update.", "warning")
      return
    }
    if (!Array.isArray(event.projects) || event.projects.some((project) => !isRecord(project) || typeof project.id !== "string")) {
      deps.appendNotice("Kernel sent malformed waiting-room project update.", "warning")
      return
    }
    if (!Array.isArray(event.removed_project_ids) || event.removed_project_ids.some((projectId) => typeof projectId !== "string")) {
      deps.appendNotice("Kernel sent malformed waiting-room removed-project update.", "warning")
      return
    }
    if (event.sessions_total !== undefined && (!Number.isSafeInteger(event.sessions_total) || event.sessions_total < 0)) {
      deps.appendNotice("Kernel sent malformed waiting-room session count.", "warning")
      return
    }
    if (event.sessions_next_cursor !== undefined && event.sessions_next_cursor !== null && typeof event.sessions_next_cursor !== "string") {
      deps.appendNotice("Kernel sent malformed waiting-room session cursor.", "warning")
      return
    }
    await deps.applyWaitingRoomRowsChanged({
      ...(event.sessions_total !== undefined ? { sessionsTotal: event.sessions_total } : {}),
      ...(event.sessions_next_cursor !== undefined ? { sessionsNextCursor: event.sessions_next_cursor } : {}),
      inventoryVersion: event.inventory_version,
      structuralVersion: event.structural_version,
      activityRevision: event.activity_revision,
      sessions: event.sessions as unknown as RoomListSessionSummary[],
      removedSessionIds: event.removed_session_ids,
      projects: event.projects as unknown as WaitingRoomProjectSummary[],
      removedProjectIds: event.removed_project_ids,
    })
  }

  async function applyRelayStatusChanged(event: KernelEventRelayStatusChanged) {
    if (!isRecord(event.status)) {
      deps.appendNotice("Kernel sent malformed relay status update.", "warning")
      return
    }
    if (typeof event.status.configured !== "boolean" || typeof event.status.connected !== "boolean") {
      deps.appendNotice("Kernel sent malformed relay status flags.", "warning")
      return
    }
    await deps.applyRelayStatusChanged(event.status as unknown as RelayStatusView)
  }

  async function applyRemoteMachinesChanged(event: KernelEventRemoteMachinesChanged) {
    if (!Array.isArray(event.machines) || event.machines.some((machine) => !isRemoteMachineRecord(machine))) {
      deps.appendNotice("Kernel sent malformed remote-machine update.", "warning")
      return
    }
    await deps.applyRemoteMachinesChanged((event.machines as unknown as KernelRemoteMachineRecord[]).map(remoteMachineView))
  }

  async function applyProviderCatalogChanged(event: KernelEventProviderCatalogChanged) {
    if (!isRecord(event.catalog) || !Array.isArray(event.catalog.all) || !isRecord(event.catalog.default) || !Array.isArray(event.catalog.connected)) {
      deps.appendNotice("Kernel sent malformed provider catalog update.", "warning")
      return
    }
    await deps.applyProviderCatalogChanged(event.catalog as unknown as ProviderCatalog)
  }

  async function applySlicesChanged(event: KernelEventSlicesChanged) {
    if (!Array.isArray(event.slices) || event.slices.some((slice) => !isRecord(slice) || typeof slice.id !== "string")) {
      deps.appendNotice("Kernel sent malformed slice-list update.", "warning")
      return
    }
    await deps.applySlicesChanged(event.slices as unknown as SliceRecord[])
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value)
}

function isRemoteMachineRecord(value: unknown): value is Record<string, unknown> {
  if (!isRecord(value)) {
    return false
  }
  const trustStatus = value.trust_status
  return typeof value.machine_id === "string"
    && typeof value.display_name === "string"
    && (trustStatus === "approved" || trustStatus === "pending")
    && (value.presence === "online" || value.presence === "reconnecting")
    && typeof value.pending === "boolean"
    && typeof value.kernel_count === "number"
    && Number.isSafeInteger(value.kernel_count)
    && value.kernel_count >= 0
}
