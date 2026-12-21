import assert from "node:assert/strict"
import test from "node:test"

import type {
  RuntimeProviderRun,
  RuntimeSession,
  TerminalOutputRecord,
} from "./cli-types.js"
import { createKernelEventDispatchController } from "./kernel-event-dispatch-controller.js"
import { clientInventoryEpoch } from "./client-inventory-cache.js"
import type { AgentTaskExecution, SliceRecord } from "@chariox/kernel-client/kernel-types"
import type { ProviderCatalog } from "./provider-catalog.js"

test("kernel event dispatch applies normalized session snapshots with agent activity", async () => {
  const run = providerRun("run-1")
  const nextSession = session({
    agents: [{ id: "agent-1" } as RuntimeSession["agents"][number]],
  })
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "session_snapshot",
    session: nextSession as unknown as Record<string, unknown>,
    provider_run: run as unknown as Record<string, unknown>,
    agent_activity: {
      "agent-1": {
        status: "working",
        prompt_status: "running",
        busy: true,
        unread_idle_output: false,
      },
    },
    agent_activity_revision: 7,
  })

  assert.equal(harness.snapshots.length, 1)
  assert.equal(harness.snapshots[0]?.session.id, "session-1")
  assert.deepEqual(harness.snapshots[0]?.session.agent_activity, {
    "agent-1": {
      status: "working",
      prompt_status: "running",
      busy: true,
      unread_idle_output: false,
    },
  })
  assert.equal(harness.snapshots[0]?.session.agent_activity_revision, 7)
  assert.equal(harness.snapshots[0]?.providerRun?.id, "run-1")
  assert.deepEqual(harness.calls, [
    "activity:kernel_session_snapshot",
    "refresh-prompt-input-history",
    "apply-session-snapshot:session-1:run-1",
  ])
})

test("kernel event dispatch clears stale embedded activity when snapshot activity is absent", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "session_snapshot",
    session: {
      ...session(),
      agent_activity: { "agent-stale": { status: "working", busy: true } },
      agent_activity_revision: 4,
    } as unknown as Record<string, unknown>,
    provider_run: null,
    agent_activity: null as unknown as Record<string, unknown>,
    agent_activity_revision: 7,
  })

  assert.equal(harness.snapshots.length, 1)
  assert.equal(harness.snapshots[0]?.session.agent_activity, undefined)
  assert.equal(harness.snapshots[0]?.session.agent_activity_revision, undefined)
  assert.deepEqual(harness.calls, [
    "activity:kernel_session_snapshot",
    "refresh-prompt-input-history",
    "apply-session-snapshot:session-1:null",
  ])
})

test("kernel event dispatch refreshes waiting-room inventory asynchronously", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "room_list_changed",
    inventory_version: "v2",
  })

  assert.deepEqual(harness.calls, ["refresh-waiting-room"])
})

test("kernel event dispatch applies waiting-room row patches without refreshing inventory", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "room_list_rows_changed",
    inventory_version: "v2",
    structural_version: "structure-v2",
    activity_revision: "activity-v2",
    schema_version: 1,
    generated_at_ms: 2,
    projects: [{
      id: "project-1",
      owner_user_id: "owner-1",
      workspace_id: "/workspace",
      name: "Workspace",
      kind: "default",
      status: "active",
      created_at_ms: 1,
      updated_at_ms: 2,
      session_count: 1,
      last_session_activity_at_ms: 2,
      joined_collaborator_count: 0,
      pending_collaboration_invite_count: 0,
    }],
    removed_project_ids: ["project-2"],
    sessions: [{
      id: "session-1",
      project_id: "project-1",
      workspace_id: "/workspace",
      worktree_id: "/workspace/tree",
      status: "Created",
      created_at_ms: 1,
      connected_cli_count: 0,
    }],
    removed_session_ids: ["session-2"],
  })

  assert.deepEqual(harness.calls, [
    "apply-waiting-room-rows:v2:session-1:session-2:project-1:project-2",
  ])
})

test("kernel event dispatch applies provider catalog and slice-list cache patches", async () => {
  const harness = createHarness()
  const catalog: ProviderCatalog = {
    all: [],
    default: {},
    connected: ["opencode"],
    source: "daemon",
  }
  const slice = sliceRecord("slice-1")

  await harness.controller.handleKernelEvent({
    event: "provider_catalog_changed",
    generated_at_ms: 2,
    catalog,
  })
  await harness.controller.handleKernelEvent({
    event: "slices_changed",
    generated_at_ms: 3,
    slices: [slice],
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_provider_catalog_changed",
    "apply-provider-catalog:daemon:opencode",
    "activity:kernel_slices_changed",
    "apply-slices:slice-1",
  ])
})

test("kernel event dispatch applies relay and remote-machine patches without refreshing inventory", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "relay_status_changed",
    status: {
      configured: true,
      connected: true,
      relay_token_configured: true,
      daemon_id: "kernel-1",
      machine_id: "machine-1",
      machine_alias: "laptop",
    },
  })
  await harness.controller.handleKernelEvent({
    event: "remote_machines_changed",
    machines: [{
      machine_id: "machine-2",
      machine_alias: "worker",
      display_name: "worker",
      trust_status: "approved",
      presence: "online",
      pending: false,
      kernel_count: 1,
      available_providers: ["opencode"],
    }],
    offline_machines: [],
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_relay_status_changed",
    "apply-relay-status:kernel-1:connected",
    "activity:kernel_remote_machines_changed",
    "apply-remote-machines:machine-2",
  ])
})

test("kernel event dispatch applies workflow design ops without resyncing", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "workflow_design_op",
    design_op: {
      session_id: "session-1",
      origin_client_id: "client-1",
      op_id: "op-1",
      kernel_sequence: 1,
      op: {
        kind: "workflow_create",
        workflow: {
          id: "workflow-1",
          alias: "Review",
        },
      },
    },
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_workflow_design_op",
    "apply-workflow-design-op:session-1:workflow_create",
  ])
})

test("kernel event dispatch applies workflow run updates without resyncing", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "workflow_run_updated",
    session_id: "session-1",
    workflow_run: {
      id: "run-1",
      workflow_id: "workflow-1",
      endpoint_id: "endpoint-1",
      entry_node_id: "node-1",
      status: "Running",
      invocation_prompt: null,
      active_node_run_id: null,
      node_runs: [],
      messages: [],
      created_at_ms: 1,
      started_at_ms: null,
      completed_at_ms: null,
    },
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_workflow_run_updated",
    "apply-workflow-run:session-1:run-1",
  ])
})

test("kernel event dispatch applies agent task updates and refuses malformed ones", async () => {
  const harness = createHarness()
  const task: AgentTaskExecution = {
    work_id: "task-1", room_id: "session-1", owner_user_id: "owner", agent_id: "agent-1", prompt_id: "task-1",
    provider_run_id: null, revision: 3, blocked_revision: 0, state: "waiting", reason: "build", obligations: [],
    wait: null, last_progress_at_ms: 1, correction_used: false,
    pending_prompt_id: null,
  }

  await harness.controller.handleKernelEvent({ event: "agent_work_updated", session_id: "session-1", work: task })
  await harness.controller.handleKernelEvent({
    event: "agent_work_updated",
    session_id: "session-1",
    work: { ...task, revision: 0.5 },
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_agent_work_updated",
    "apply-agent-task:session-1:task-1:3",
    "activity:kernel_agent_work_updated",
    "notice:Kernel sent a malformed agent state update.:warning",
  ])
})

test("kernel event dispatch applies agent activity deltas without resyncing", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "agent_activity_changed",
    session_id: "session-1",
    agent_activity: { "agent-1": { status: "working", busy: true } },
    agent_activity_revision: 9,
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_agent_activity_changed",
    "apply-agent-activity:session-1:agent-1:9",
  ])
})

test("kernel event dispatch records a sub-agent tree change for the Sub-agents view", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({ event: "agent_tree_changed", session_id: "session-1", root: "agent-1", rev: 4 })

  assert.deepEqual(harness.calls, ["activity:kernel_agent_tree_changed"])
})

test("kernel event dispatch backfills durable history from a completed activity projection", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "agent_activity_changed",
    session_id: "session-1",
    agent_activity: {
      "agent-1": {
        status: "idle",
        prompt_status: "none",
        busy: false,
        last_completed_turn: {
          turn_id: "turn-1",
          prompt_id: "prompt-1",
          provider_run_id: "run-1",
          agent_id: "agent-1",
          completed_at_ms: 1,
          settlement_status: "completed",
          changed_paths: [],
          undo_available: false,
        },
      },
    },
    agent_activity_revision: 10,
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_agent_activity_changed",
    "apply-agent-activity:session-1:agent-1:10",
    "refresh-assistant-history:agent-1",
  ])
})

test("kernel event dispatch retries failed history backfills and deduplicates successful ones", async () => {
  const refreshAttempts: string[] = []
  const harness = createHarness({
    refreshAssistantMessageHistory: async (agentId) => {
      refreshAttempts.push(agentId)
      return refreshAttempts.length > 1
    },
  })
  const dispatchCompletedTurn = (agentActivityRevision: number) => (
    harness.controller.handleKernelEvent({
      event: "agent_activity_changed",
      session_id: "session-1",
      agent_activity: {
        "agent-1": {
          status: "idle",
          prompt_status: "none",
          busy: false,
          last_completed_turn: {
            turn_id: "turn-1",
            prompt_id: "prompt-1",
            provider_run_id: "run-1",
            agent_id: "agent-1",
            completed_at_ms: 1,
            settlement_status: "completed",
            changed_paths: [],
            undo_available: false,
          },
        },
      },
      agent_activity_revision: agentActivityRevision,
    })
  )

  await dispatchCompletedTurn(10)
  await dispatchCompletedTurn(11)
  await dispatchCompletedTurn(12)

  assert.deepEqual(refreshAttempts, ["agent-1", "agent-1"])
})

test("kernel event dispatch retries a failed backfill awaited by a concurrent duplicate", async () => {
  const refreshAttempts: string[] = []
  const refreshResolvers: Array<(refreshed: boolean) => void> = []
  const harness = createHarness({
    refreshAssistantMessageHistory: (agentId) => {
      refreshAttempts.push(agentId)
      return new Promise((resolve) => refreshResolvers.push(resolve))
    },
  })
  const dispatchCompletedTurn = (agentActivityRevision: number) => (
    harness.controller.handleKernelEvent({
      event: "agent_activity_changed",
      session_id: "session-1",
      agent_activity: {
        "agent-1": {
          status: "idle",
          prompt_status: "none",
          busy: false,
          last_completed_turn: {
            turn_id: "turn-1",
            prompt_id: "prompt-1",
            provider_run_id: "run-1",
            agent_id: "agent-1",
            completed_at_ms: 1,
            settlement_status: "completed",
            changed_paths: [],
            undo_available: false,
          },
        },
      },
      agent_activity_revision: agentActivityRevision,
    })
  )

  const firstDispatch = dispatchCompletedTurn(10)
  await Promise.resolve()
  assert.deepEqual(refreshAttempts, ["agent-1"])

  const duplicateDispatch = dispatchCompletedTurn(11)
  await Promise.resolve()
  assert.deepEqual(refreshAttempts, ["agent-1"])

  refreshResolvers[0]?.(false)
  await new Promise<void>((resolve) => setImmediate(resolve))
  assert.deepEqual(refreshAttempts, ["agent-1", "agent-1"])

  refreshResolvers[1]?.(true)
  await Promise.all([firstDispatch, duplicateDispatch])
  await dispatchCompletedTurn(12)
  assert.deepEqual(refreshAttempts, ["agent-1", "agent-1"])
})

test("kernel event dispatch applies provider run deltas without resyncing", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "provider_run_changed",
    session_id: "session-1",
    provider_run: { id: "run-2", session_id: "session-1", agent_instance_id: "agent-1" },
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_provider_run_changed",
    "apply-provider-run:session-1:run-2",
  ])
})

test("kernel event dispatch reconciles pane ownership after a focused-agent delta", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "session_metadata_changed",
    session_id: "session-1",
    metadata: { alias: "ops", focused_agent_id: "agent-1" },
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_session_metadata_changed",
    "apply-session-metadata:session-1:alias,focused_agent_id",
    "resync:focused_agent_changed",
  ])
})

test("kernel event dispatch applies non-focus session metadata without resyncing", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "session_metadata_changed",
    session_id: "session-1",
    metadata: { alias: "ops" },
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_session_metadata_changed",
    "apply-session-metadata:session-1:alias",
  ])
})

test("streaming metadata that repeats the current focus does not drain output for a resync", async () => {
  const harness = createHarness({ focusChanged: false })
  await harness.controller.handleKernelEvent({ event: "session_metadata_changed", session_id: "session-1",
    metadata: { focused_agent_id: "agent-1", last_activity_at_ms: 2 } })
  assert.deepEqual(harness.calls, ["activity:kernel_session_metadata_changed", "apply-session-metadata:session-1:focused_agent_id,last_activity_at_ms"])
})

test("kernel event dispatch applies runtime interaction deltas without resyncing", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "runtime_interactions_changed",
    session_id: "session-1",
    machine_approval_receipts: [],
    active_interactions: [{
      id: "interaction-1",
      agent_id: "agent-1",
      kind: "permission",
      level: "warning",
      message: "Approve?",
      choices: [{ id: "approve", label: "Approve", reply: "approve" }],
    }],
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_runtime_interactions_changed",
    "apply-runtime-interactions:session-1:1",
  ])
})

test("kernel event dispatch forwards machine approval receipts with the interactions, so an approved request stays visible", async () => {
  const harness = createHarness()
  const receipt = { id: "machine-acquisition-1", shown_in_agent_id: "agent-1", message: "Acquire small", state: "approving", expires_at_ms: null }

  await harness.controller.handleKernelEvent({
    event: "runtime_interactions_changed",
    session_id: "session-1",
    active_interactions: [],
    machine_approval_receipts: [receipt],
  })

  assert.deepEqual(harness.receipts, [[receipt]])
})

test("kernel event dispatch handles replay gaps through notice, footer, and resync", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "replay_gap",
    session_id: "session-1",
    requested_from_event_id: 4,
    first_retained_event_id: 9,
    latest_event_id: 12,
    message: "gap",
  })

  assert.deepEqual(harness.calls, [
    "activity:kernel_replay_gap",
    "notice:Missed retained kernel events, refreshed session state.:warning",
    "footer:Missed retained kernel events, refreshed session state.:info",
    "resync:replay_gap",
  ])
})

test("kernel event dispatch recovers after transport close", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "transport_closed",
    message: "connection lost",
  })

  assert.deepEqual(harness.calls, [
    "transport-closed:connection lost",
    "recover-after-restart",
  ])
})

test("reconnected deltas and resync wait for the transferred attachment recovery baseline", async () => {
  let release!: () => void
  const recovery = new Promise<void>(resolve => { release = resolve })
  const harness = createHarness({ recovery: () => recovery })
  const closed = harness.controller.handleKernelEvent({ event: "transport_closed", message: "reload" })
  const resumed = harness.controller.handleKernelEvent({ event: "transport_resumed", session_id: "session-1", resumed_from_event_id: null })
  const output = harness.controller.handleKernelEvent({ event: "terminal_output", records: [{ timestamp_ms: 1, agent_id: "agent-1", kind: "provider_output", bytes: [65] }] })
  try {
    for (let i = 0; i < 5; i++) await Promise.resolve()
    assert.equal(harness.terminalRecords.length, 0, "deltas must wait for recovery history")
    assert.ok(!harness.calls.includes("resync:transport_resumed"), "resync must not race attachment recovery")
  } finally { release(); await Promise.all([closed, resumed, output]) }
})

test("kernel event dispatch routes terminal output records and heartbeats", async () => {
  const harness = createHarness()
  const record: TerminalOutputRecord = {
    timestamp_ms: 1,
    agent_id: "agent-1",
    kind: "provider_output",
    bytes: [...Buffer.from("hello", "utf8")],
  }

  await harness.controller.handleKernelEvent({
    event: "terminal_output",
    records: [record as unknown as Record<string, unknown>],
  })
  await harness.controller.handleKernelEvent({
    event: "heartbeat",
    session_id: "session-1",
  })

  assert.deepEqual(harness.terminalRecords, [[record]])
  assert.deepEqual(harness.calls, [
    "activity:kernel_terminal_output",
    "queue-terminal-records:1",
    "activity:kernel_heartbeat",
  ])
})

test("kernel event dispatch ignores an unknown future event and keeps handling known events", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "future_kernel_event",
    session_id: "session-1",
  } as never)
  await harness.controller.handleKernelEvent({
    event: "heartbeat",
    session_id: "session-1",
  })

  assert.deepEqual(harness.calls, ["activity:kernel_heartbeat"])
})

test("kernel event dispatch reconciles snapshots and shared history after transport resume", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "transport_resumed",
    session_id: "session-1",
    resumed_from_event_id: 42,
  })

  assert.deepEqual(harness.calls, [
    "transport-resumed",
    "refresh-prompt-input-history",
    "resync:transport_resumed",
  ])
})

test("reconnected output waits for its durable history baseline before rendering", async () => {
  let finish!: () => void
  const baseline = new Promise<void>(resolve => { finish = resolve })
  const harness = createHarness({ resync: () => baseline })
  const resumed = harness.controller.handleKernelEvent({ event: "transport_resumed", session_id: "session-1", resumed_from_event_id: 42 })
  const output = harness.controller.handleKernelEvent({ event: "terminal_output", records: [{ sequence: 50, bytes: [65] }] as TerminalOutputRecord[] })
  await Promise.resolve()
  assert.equal(harness.terminalRecords.length, 0)
  finish()
  await Promise.all([resumed, output])
  assert.equal(harness.terminalRecords.length, 1)
})

test("kernel event dispatch reconciles durable history after assistant completion", async () => {
  const harness = createHarness()

  await harness.controller.handleKernelEvent({
    event: "assistant_message_completed",
    session_id: "session-1",
    provider_run_id: "run-1",
    agent_id: "agent-1",
    message_id: "message-1",
    completed_at_ms: 1,
  })

  assert.deepEqual(harness.calls, [
    "drain-terminal-records",
    "assistant-completed:agent-1",
    "refresh-assistant-history:agent-1",
  ])
})

test("OF-06 remote job events update their Room without reloading its history", async () => {
  const harness = createHarness()
  await harness.controller.handleKernelEvent({ event: "session_jobs_changed", session_id: "session-1", jobs: [] })
  assert.deepEqual(harness.calls, ["apply-jobs:session-1:0"])
})

function createHarness(options: {
  refreshAssistantMessageHistory?: (agentId: string) => Promise<boolean>
  focusChanged?: boolean
  resync?: () => Promise<void>
  recovery?: () => Promise<void>
} = {}) {
  const calls: string[] = []
  const receipts: unknown[] = []
  const snapshots: Array<{
    session: RuntimeSession
    providerRun: RuntimeProviderRun | null
  }> = []
  const terminalRecords: TerminalOutputRecord[][] = []
  const controller = createKernelEventDispatchController({
    recordDaemonActivity: (activityType) => {
      calls.push(`activity:${activityType}`)
    },
    queueTerminalOutputRecords: (records) => {
      terminalRecords.push(records)
      calls.push(`queue-terminal-records:${records.length}`)
    },
    drainTerminalOutputRecords: () => {
      calls.push("drain-terminal-records")
    },
    applyRuntimeNotices: (notices) => {
      calls.push(`runtime-notices:${notices.length}`)
    },
    applyAssistantMessageCompleted: (event) => {
      calls.push(`assistant-completed:${event.agent_id ?? "null"}`)
    },
    refreshAssistantMessageHistory: options.refreshAssistantMessageHistory ?? (async (agentId: string) => {
      calls.push(`refresh-assistant-history:${agentId}`)
      return true
    }),
    applyKernelSessionSnapshot: (nextSession, nextProviderRun) => {
      snapshots.push({ session: nextSession, providerRun: nextProviderRun })
      calls.push(`apply-session-snapshot:${nextSession.id}:${nextProviderRun?.id ?? "null"}`)
    },
    applySessionJobs: (sessionId, jobs) => { calls.push(`apply-jobs:${sessionId}:${jobs.length}`) },
    applyAgentActivityChanged: (sessionId, agentActivity, agentActivityRevision) => {
      calls.push(`apply-agent-activity:${sessionId}:${Object.keys(agentActivity).sort().join(",")}:${agentActivityRevision ?? "none"}`)
    },
    applyProviderRunChanged: (sessionId, providerRun) => {
      calls.push(`apply-provider-run:${sessionId}:${providerRun?.id ?? "null"}`)
    },
    applySessionMetadataChanged: (sessionId, metadata) => {
      calls.push(`apply-session-metadata:${sessionId}:${Object.keys(metadata).sort().join(",")}`)
      return options.focusChanged ?? Object.prototype.hasOwnProperty.call(metadata, "focused_agent_id")
    },
    applyRuntimeInteractionsChanged: (sessionId, activeInteractions, machineApprovalReceipts) => {
      calls.push(`apply-runtime-interactions:${sessionId}:${activeInteractions.length}`)
      receipts.push(machineApprovalReceipts)
    },
    applyWorkflowRunUpdated: (sessionId, workflowRun) => {
      calls.push(`apply-workflow-run:${sessionId}:${workflowRun.id}`)
    },
    applyAgentTaskUpdated: (sessionId, task) => {
      calls.push(`apply-agent-task:${sessionId}:${task.work_id}:${task.revision}`)
    },
    applyWorkflowDesignOp: (event) => {
      calls.push(`apply-workflow-design-op:${event.session_id}:${event.op.kind}`)
    },
    scheduleSharedPromptInputHistoryRefresh: () => {
      calls.push("refresh-prompt-input-history")
    },
    handleKernelSessionUnavailable: (message) => {
      calls.push(`session-unavailable:${message}`)
    },
    refreshWaitingRoomData: () => {
      calls.push("refresh-waiting-room")
    },
    applyWaitingRoomRowsChanged: (patch) => {
      calls.push(`apply-waiting-room-rows:${patch.inventoryVersion}:${patch.sessions.map((session) => session.id).join(",")}:${patch.removedSessionIds.join(",")}:${patch.projects.map((project) => project.id).join(",")}:${patch.removedProjectIds.join(",")}`)
    },
    applyRelayStatusChanged: (status) => {
      calls.push(`apply-relay-status:${status.daemon_id}:${status.connected ? "connected" : "disconnected"}`)
    },
    applyRemoteMachinesChanged: (machines) => {
      calls.push(`apply-remote-machines:${machines.map((machine) => machine.machine_id).join(",")}`)
    },
    applyProviderCatalogChanged: (catalog) => {
      calls.push(`apply-provider-catalog:${catalog.source ?? "daemon"}:${catalog.connected.join(",")}`)
    },
    applySlicesChanged: (slices) => {
      calls.push(`apply-slices:${slices.map((slice) => slice.id).join(",")}`)
    },
    applyTransportResumed: () => {
      calls.push("transport-resumed")
    },
    resyncAttachedKernelState: (reason) => {
      calls.push(`resync:${reason}`)
      return options.resync?.()
    },
    appendNotice: (message, tone) => {
      calls.push(`notice:${message}:${tone ?? "muted"}`)
    },
    flashFooter: (message, tone) => {
      calls.push(`footer:${message}:${tone}`)
    },
    applyTransportClosed: (message) => {
      calls.push(`transport-closed:${message}`)
    },
    recoverAttachedSessionAfterKernelRestart: () => {
      calls.push("recover-after-restart")
      return options.recovery?.()
    },
  })

  return {
    calls,
    receipts,
    controller,
    snapshots,
    terminalRecords,
  }
}

function session(overrides: Partial<RuntimeSession> = {}): RuntimeSession {
  return {
    id: "session-1",
    project_id: "project-default",
    workspace_id: "/workspace",
    worktree_id: "/workspace",
    created_at_ms: 1,
    status: "Created",
    active_provider_run_id: null,
    connected_cli_count: 0,
    active_prompt: null,
    queued_prompts: [],
    focused_agent_id: null,
    agents: [],
    config_state: { values: {} } as RuntimeSession["config_state"],
    ...overrides,
  }
}

function providerRun(id: string): RuntimeProviderRun {
  return {
    id,
    session_id: "session-1",
    agent_instance_id: null,
    adapter_key: "opencode",
    provider: "opencode",
    account_profile: "default",
    model: "model",
    variant: null,
    usage_tokens_total: null,
    state: "running",
  }
}

function sliceRecord(id: string): SliceRecord {
  return {
    id,
    name: id,
    owner_kernel_id: "kernel-1",
    owner_machine_id: "machine-1",
    backend: "local_docker",
    os: "linux",
    status: "running",
    worker_kernel_ref: "kernel-1",
    created_at_ms: 1,
    updated_at_ms: 1,
  }
}

// MP-08 / MP-09 / MP-10 / MP-11 A12: no full-room/history refresh for compact task events.
test("compact task event reaches the projection without history refresh", async () => {
  const harness=createHarness()
  await harness.controller.handleKernelEvent({event:"agent_work_updated",session_id:"session-1",work:{work_id:"task",revision:8} as never})
  assert.deepEqual(harness.calls,["activity:kernel_agent_work_updated","apply-agent-task:session-1:task:8"])
})

// MP-08 / MP-10 / MP-11: a pushed revision retires persisted catalog snapshots.
test("kernel catalog changes invalidate client inventories", async () => {
  const harness = createHarness()
  const previous = clientInventoryEpoch()
  await harness.controller.handleKernelEvent({ event: "client_catalog_changed", revision: 7 })
  assert.equal(clientInventoryEpoch(), previous + 1)
  assert.deepEqual(harness.calls, ["activity:kernel_client_catalog_changed"])
})

test("optional incremental session feeds do not replace CLI snapshot state", async () => {
  const harness = createHarness()
  await harness.controller.handleKernelEvent({ event: "agent_turn_changed", session_id: "session-1", agent_id: "agent-1", history_revision: 1, turn: {} as never })
  await harness.controller.handleKernelEvent({ event: "home_extension_audit_appended", session_id: "session-1", agent_id: "agent-1", audit_event: {} })
  assert.equal(harness.snapshots.length, 0)
})

test("kernel event dispatch rejects malformed snapshots, arrays, and non-integer kernel_count", async () => {
  const harness = createHarness()
  await harness.controller.handleKernelEvent({
    event: "session_snapshot",
    session: null as unknown as Record<string, unknown>,
    provider_run: null,
    agent_activity: {},
    agent_activity_revision: 0,
  })
  await harness.controller.handleKernelEvent({
    event: "terminal_output",
    records: "not-array" as unknown as TerminalOutputRecord[],
  })
  await harness.controller.handleKernelEvent({
    event: "runtime_notices",
    notices: null as unknown as [],
  })
  await harness.controller.handleKernelEvent({
    event: "remote_machines_changed",
    machines: [{
      machine_id: "m1",
      display_name: "M1",
      trust_status: "approved",
      presence: "online",
      pending: false,
      kernel_count: Number.NaN,
    }],
  } as never)

  assert.equal(harness.snapshots.length, 0)
  assert.equal(harness.terminalRecords.length, 0)
  assert.equal(harness.calls.filter((call) => call.startsWith("notice:")).length, 4)
})

test("kernel event dispatch delivers terminal output and notices safely when resync or backfill rejects", async () => {
  let rejectResync!: (error: Error) => void
  const harness = createHarness({
    resync: () => new Promise<void>((_, reject) => { rejectResync = reject }),
    refreshAssistantMessageHistory: async () => {
      throw new Error("history timeout")
    },
  })

  await harness.controller.handleKernelEvent({ event: "replay_gap" } as never)
  const outputPromise = harness.controller.handleKernelEvent({
    event: "terminal_output",
    records: [{ id: 1 } as unknown as TerminalOutputRecord],
  })
  rejectResync(new Error("resync offline"))
  await outputPromise
  await new Promise((resolve) => setImmediate(resolve))

  assert.equal(harness.terminalRecords.length, 1)
  assert.ok(harness.calls.some((call) => call.includes("Failed to refresh session state after replay gap: resync offline")))

  await harness.controller.handleKernelEvent({
    event: "agent_activity_changed",
    session_id: "session-1",
    agent_activity: {
      "agent-1": { last_completed_turn: { turn_id: "t-1" } },
    },
    agent_activity_revision: Number.NaN,
  } as never)
  assert.ok(harness.calls.includes("apply-agent-activity:session-1:agent-1:none"))
})
