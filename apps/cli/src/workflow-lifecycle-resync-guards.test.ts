import assert from "node:assert/strict"
import test from "node:test"

import type {
  RuntimeProviderRun,
  RuntimeSession,
  WorkflowDefinition,
  WorkflowEndpointRuntimeInstance,
  WorkflowRun,
} from "./cli-types.js"
import { createKernelResyncController } from "./kernel-resync-controller.js"
import { createWorkflowCommandContext } from "./workflow-command-context.js"
import { createWorkflowDefinitionController } from "./workflow-definition-controller.js"
import {
  buildWorkflowEndpointPoolStatus,
  formatWorkflowEndpointPoolSummary,
  workflowEndpointCapacity,
} from "./workflow-endpoint-pool-projection.js"
import {
  handleWorkflowAliasCommand,
  handleWorkflowDeleteCommand,
  handleWorkflowFromAgentCommand,
  handleWorkflowListCommand,
  handleWorkflowNewCommand,
  handleWorkflowShowCommand,
  type WorkflowLifecycleCommandContext,
  type WorkflowLifecycleCommandDeps,
} from "./workflow-lifecycle-command-handlers.js"

function makeSession(id: string, overrides: Partial<RuntimeSession> = {}): RuntimeSession {
  return {
    id,
    project_id: "project-default",
    alias: null,
    workspace_id: "workspace-1",
    worktree_id: "worktree-1",
    created_at_ms: 1,
    status: "active",
    active_provider_run_id: null,
    connected_cli_count: 0,
    active_prompt: null,
    queued_prompts: [],
    focused_agent_id: null,
    agents: [],
    config_state: { version: 1, values: {} },
    ...overrides,
  }
}

function makeWorkflow(id: string, alias: string | null = null): WorkflowDefinition {
  return { id, alias, nodes: [], edges: [], endpoints: [] }
}

function makeProviderRun(id: string): RuntimeProviderRun {
  return {
    id,
    session_id: "session-1",
    agent_instance_id: "agent-1",
    adapter_key: "codex",
    provider: "codex",
    account_profile: "default",
    model: "gpt-5",
    variant: null,
    usage_tokens_total: null,
    state: "Running",
  }
}

test("workflow lifecycle handlers reject blank/extra args and skip stale cross-Room updates", async () => {
  let activeSession = makeSession("session-1")
  const calls: string[] = []
  const deps: WorkflowLifecycleCommandDeps & {
    createAgentWorkflow: (agentId: string, reason: "trigger" | "deploy", alias?: string | null) => Promise<{
      workflow: WorkflowDefinition
      endpoint: { id: string }
      session: RuntimeSession
    }>
    resolveSessionAgent: (reference?: string | null) => { agent?: { id: string } | null } | null
  } = {
    sessionState: () => activeSession,
    workflowScreenActive: () => false,
    showWorkflowScreen: () => calls.push("show"),
    selectedWorkflowId: () => "wf-1",
    selectWorkflowCanvas: (id) => calls.push(`select:${id}`),
    replaceWorkflowDefinitions: () => calls.push("replace"),
    upsertWorkflowDefinition: () => calls.push("upsert"),
    createWorkflow: async () => {
      activeSession = makeSession("session-2")
      return { workflow: makeWorkflow("wf-new"), session: makeSession("session-1") }
    },
    listWorkflows: async () => {
      activeSession = makeSession("session-2")
      return [makeWorkflow("wf-1")]
    },
    resolveWorkflow: async () => ({ workflow: makeWorkflow("wf-1") }),
    assignWorkflowAlias: async () => {
      activeSession = makeSession("session-2")
      return makeWorkflow("wf-1", "alias-1")
    },
    deleteWorkflow: async () => {
      activeSession = makeSession("session-2")
      return { workflow: makeWorkflow("wf-1"), session: makeSession("session-1") }
    },
    createAgentWorkflow: async () => {
      activeSession = makeSession("session-2")
      return {
        workflow: makeWorkflow("wf-agent"),
        endpoint: { id: "ep-1" },
        session: makeSession("session-1"),
      }
    },
    resolveSessionAgent: () => ({ agent: { id: "agent-1" } }),
    applySessionState: () => calls.push("apply"),
    flashFooter: (msg, tone) => calls.push(`footer:${tone}:${msg}`),
  }
  const context: WorkflowLifecycleCommandContext = {
    workflowRefOrSelected: (ref) => ref ?? "wf-1",
  }

  // Reject blank explicit refs and extra trailing arguments
  await handleWorkflowDeleteCommand(deps, context, ["delete", "   "])
  await handleWorkflowDeleteCommand(deps, context, ["delete", "wf-1", "extra"])
  await handleWorkflowShowCommand(deps, context, ["show", "wf-1", "extra"])
  await handleWorkflowNewCommand(deps, ["new", "   "])
  await handleWorkflowNewCommand(deps, ["new", "a", "extra"])
  await handleWorkflowFromAgentCommand(deps, ["from-agent", "builder", "trigger", "http", "a", "extra"])
  await handleWorkflowAliasCommand(deps, ["wf-1", "alias", "extra"])
  assert.equal(calls.every((c) => c.startsWith("footer:error:")), true)
  assert.equal(calls.length, 7)

  // Stale responses after Room switch must not mutate the new Room
  calls.length = 0
  activeSession = makeSession("session-1")
  await handleWorkflowDeleteCommand(deps, context, ["delete", "wf-1"])
  activeSession = makeSession("session-1")
  await handleWorkflowListCommand(deps)
  activeSession = makeSession("session-1")
  await handleWorkflowNewCommand(deps, ["new", "fresh"])
  activeSession = makeSession("session-1")
  await handleWorkflowFromAgentCommand(deps, ["from-agent", "builder", "deploy"])
  activeSession = makeSession("session-1")
  await handleWorkflowAliasCommand(deps, ["wf-1", "main"])
  assert.deepEqual(calls, [])
})

test("workflow definition controller validates malformed payloads and skips stale Room mutations", async () => {
  let currentSessionId = "session-1"
  let mutated = 0
  let nextResponse: Record<string, unknown> = {}
  const controller = createWorkflowDefinitionController({
    sessionId: () => currentSessionId,
    createWorkflowDesignId: () => "wf-1",
    applySessionState: () => { mutated += 1 },
    setSelectedWorkflowId: () => { mutated += 1 },
    setSelectedWorkflowNodeId: () => { mutated += 1 },
    rebuildTranscript: () => { mutated += 1 },
    applyResponseLayout: () => { mutated += 1 },
    applyWorkflowDesignOp: async () => {
      currentSessionId = "session-2"
      return { session: makeSession("session-1", { workflows: [makeWorkflow("wf-1", "v2")] }) }
    },
    sendRequest: async () => nextResponse,
  })

  await assert.rejects(controller.resolveWorkflow("   "), /workflow reference is required/)
  await assert.rejects(controller.deleteWorkflow("   "), /workflow reference is required/)
  await assert.rejects(controller.assignWorkflowAlias("wf-1", "   "), /required/)
  await assert.rejects(controller.createAgentWorkflow("   ", "trigger"), /agent id is required/)

  nextResponse = { WorkflowsListed: { workflows: "bad" } }
  await assert.rejects(controller.listWorkflows(), /malformed workflow list/)

  nextResponse = { WorkflowResolved: { workflow: null } }
  await assert.rejects(controller.resolveWorkflow("wf-1"), /malformed workflow/)

  // Cross-Room switch during createWorkflow skips UI mutations
  currentSessionId = "session-1"
  await controller.createWorkflow("alpha")
  assert.equal(mutated, 0)
})

test("workflow command context rejects blank explicit refs and blank selected ids", () => {
  const ctx = createWorkflowCommandContext({
    selectedWorkflowId: () => "   ",
    sessionState: () => makeSession("session-1", { workflows: [makeWorkflow("wf-1", "main")] }),
  })
  assert.equal(ctx.selectedWorkflowRef(), null)
  assert.equal(ctx.workflowRefOrSelected(undefined), null)
  assert.equal(ctx.workflowRefOrSelected("   "), null)
  assert.equal(ctx.isKnownWorkflowReference("   "), false)

  const ctxWithSelected = createWorkflowCommandContext({
    selectedWorkflowId: () => "wf-1",
    sessionState: () => makeSession("session-1"),
  })
  assert.equal(ctxWithSelected.workflowRefOrSelected("   "), null)
  assert.equal(ctxWithSelected.workflowRefOrSelected(undefined), "wf-1")
})

test("workflow endpoint pool projection clamps invalid capacities and sanitizes summary counts", () => {
  assert.equal(workflowEndpointCapacity({ id: "ep-1", max_instances: Number.NaN }), 1)
  assert.equal(workflowEndpointCapacity({ id: "ep-1", max_instances: 0 }), 1)
  assert.equal(workflowEndpointCapacity({ id: "ep-1", max_instances: -3 }), 1)
  assert.equal(workflowEndpointCapacity({ id: "ep-1", max_instances: 999 }), 32)

  const instances: WorkflowEndpointRuntimeInstance[] = [{
    id: "inst-1",
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    workflow_revision: 1,
    ordinal: 1,
    primary: true,
    node_agent_ids: {},
    worktree_id: "wt-1",
    status: "busy",
    active_run_id: "",
    created_at_ms: 1,
    updated_at_ms: 1,
  }]
  const runs: WorkflowRun[] = [{
    id: "",
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    entry_node_id: "n-1",
    status: "Running",
    invocation_prompt: null,
    active_node_run_id: null,
    node_runs: [],
    messages: [],
    created_at_ms: 1,
    started_at_ms: null,
    completed_at_ms: null,
  }]
  const pool = buildWorkflowEndpointPoolStatus("wf-1", { id: "ep-1", max_instances: Number.NaN }, instances, runs)
  assert.equal(pool.capacity, 1)
  assert.deepEqual(pool.activeRunIds, [])
  assert.equal(
    formatWorkflowEndpointPoolSummary({
      capacity: Number.NaN,
      registered: -2,
      busyCount: Number.POSITIVE_INFINITY,
      staleCount: -1,
      activeRunIds: [],
    }),
    "0/1 busy • 0 registered • 0 active runs",
  )
})

test("kernel resync controller starts a fresh resync after a Room switch instead of coalescing onto stale binding", async () => {
  let sessionId = "session-1"
  let attachmentId = "att-1"
  let providerRun: RuntimeProviderRun | null = makeProviderRun("run-1")
  let releaseFirst!: () => void
  const firstGate = new Promise<void>((resolve) => { releaseFirst = resolve })
  const started: string[] = []
  const completed: string[] = []
  const refreshed: string[] = []

  const controller = createKernelResyncController({
    getAttachment: () => ({ id: attachmentId }),
    isAttached: () => true,
    getSessionId: () => sessionId,
    getSessionStateSnapshot: () => makeSession(sessionId),
    catchUpAttachedSession: async (sid) => {
      if (sid === "session-1") await firstGate
    },
    getSessionState: async (sid) => makeSession(sid, { active_provider_run_id: sid === "session-2" ? "run-2" : null }),
    getActiveProviderRunId: (session) => session.active_provider_run_id ?? null,
    getProviderRunState: () => providerRun,
    tryGetProviderRun: async (id) => {
      // Simulate live event already applying run-2 before tryGetProviderRun resolves
      providerRun = makeProviderRun(id)
      return makeProviderRun(id)
    },
    sameProviderRun: (a, b) => a.id === b.id,
    projectSession: (session) => session,
    shouldRefreshAgentPanesForSessionChange: () => false,
    applySession: () => {},
    applyProviderRun: (run) => { providerRun = run },
    refreshAgentPanes: async () => {},
    clearLocalBusyStateForAuthoritativeIdle: () => {},
    onProviderRunCleared: () => {},
    onProviderRunRefreshed: (run) => refreshed.push(run.id),
    onResyncStart: (sid, att, reason) => started.push(`${sid}:${att}:${reason}`),
    onResyncComplete: (reason) => completed.push(reason),
    onResyncFailed: (_reason, error) => { throw error },
  })

  const first = controller.resync("old_room")
  sessionId = "session-2"
  attachmentId = "att-2"
  const second = controller.resync("new_room")
  assert.notEqual(first, second)

  await second
  releaseFirst()
  await first

  assert.deepEqual(started, ["session-1:att-1:old_room", "session-2:att-2:new_room"])
  assert.deepEqual(completed, ["new_room"])
  // Live event already installed run-2 during tryGetProviderRun, so onProviderRunRefreshed must not duplicate
  assert.deepEqual(refreshed, [])
  assert.equal(controller.isInFlight(), false)
})

test("kernel resync preserves newer stopped or replacement provider-run updates that arrive during deferred fetch", async () => {
  for (const scenario of ["stopped", "replaced"] as const) {
    let providerRun: RuntimeProviderRun | null = makeProviderRun("run-1")
    let resolveFetch!: (run: RuntimeProviderRun | null) => void
    let fetchStarted!: () => void
    const fetchStartedPromise = new Promise<void>((resolve) => { fetchStarted = resolve })
    const fetchPromise = new Promise<RuntimeProviderRun | null>((resolve) => { resolveFetch = resolve })
    const appliedRuns: Array<RuntimeProviderRun | null> = []
    const refreshed: string[] = []

    const controller = createKernelResyncController({
      getAttachment: () => ({ id: "att-1" }),
      isAttached: () => true,
      getSessionId: () => "session-1",
      getSessionStateSnapshot: () => makeSession("session-1", { active_provider_run_id: "run-1" }),
      catchUpAttachedSession: async () => {},
      getSessionState: async () => makeSession("session-1", { active_provider_run_id: "run-1" }),
      getActiveProviderRunId: (session) => session.active_provider_run_id ?? null,
      getProviderRunState: () => providerRun,
      tryGetProviderRun: async () => {
        fetchStarted()
        return fetchPromise
      },
      sameProviderRun: (a, b) => a.id === b.id && a.state === b.state,
      projectSession: (session) => session,
      shouldRefreshAgentPanesForSessionChange: () => false,
      applySession: () => {},
      applyProviderRun: (run) => {
        appliedRuns.push(run)
        providerRun = run
      },
      refreshAgentPanes: async () => {},
      clearLocalBusyStateForAuthoritativeIdle: () => {},
      onProviderRunCleared: () => {},
      onProviderRunRefreshed: (run) => refreshed.push(run.id),
      onResyncStart: () => {},
      onResyncComplete: () => {},
      onResyncFailed: (_reason, error) => { throw error },
    })

    const resyncPromise = controller.resync("replay_gap")
    await fetchStartedPromise

    // Live provider_run_changed arrives while tryGetProviderRun is still in flight
    providerRun = scenario === "stopped"
      ? { ...makeProviderRun("run-1"), state: "Ended" }
      : makeProviderRun("run-2")

    // Older tryGetProviderRun response resolves with stale Running run-1
    resolveFetch(makeProviderRun("run-1"))
    await resyncPromise

    assert.deepEqual(appliedRuns, [])
    assert.deepEqual(refreshed, [])
    if (scenario === "stopped") {
      assert.equal(providerRun?.id, "run-1")
      assert.equal(providerRun?.state, "Ended")
    } else {
      assert.equal(providerRun?.id, "run-2")
      assert.equal(providerRun?.state, "Running")
    }
  }
})
