import assert from "node:assert/strict"
import test from "node:test"

import type { CloudClient } from "./cloud-client.js"
import type { LocalIpcClient } from "./ipc.js"
import type { RuntimeSession, WorkflowDefinition } from "./cli-types.js"
import {
  handleConnectorSlashCommand,
  handleExtensionSlashCommand,
  parseMcpInstallConfig,
  type CapabilityCommandHandlerDeps,
} from "./capability-command-handlers.js"
import { cloudShellClient } from "./cloud-shell-client.js"
import {
  createHistoryScrollRestoreController,
  type HistoryScrollRestoreScrollbox,
} from "./history-scroll-restore-controller.js"
import { buildWorkflowInspectorProjection } from "./workflow-inspector-projection.js"
import {
  handleWorkflowNodeCommand,
  type WorkflowNodeCommandContext,
  type WorkflowNodeCommandDeps,
} from "./workflow-node-command-handlers.js"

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

test("workflow inspector projection handles non-finite timestamps and prototype agent ids without throwing", () => {
  const workflow: WorkflowDefinition = {
    id: "wf-1",
    alias: "Main",
    nodes: [{ id: "node-1", agent_id: "toString", public_label: "Builder" }],
    edges: [],
    endpoints: [],
  }
  const session = makeSession("s1", {
    agents: [{
      id: "toString",
      agent_ref: "toString",
      session_id: "s1",
      alias: "Builder",
      provider: "codex",
      model: "gpt-5",
      state: "Idle",
      is_processing: false,
      grid_row: 0,
      grid_col: 0,
      grid_row_span: 1,
      grid_col_span: 1,
      worktree_id: null,
      created_at_ms: 1,
      last_activity_at_ms: 1,
    }],
    workflows: [workflow],
    workflow_runs: [{
      id: "run-1",
      workflow_id: "wf-1",
      endpoint_id: "ep-1",
      entry_node_id: "node-1",
      status: "Failed",
      invocation_prompt: null,
      active_node_run_id: null,
      node_runs: [{
        id: "nr-1",
        node_id: "node-1",
        agent_id: "toString",
        status: "Failed",
        summary: "err",
        created_at_ms: Number.NaN,
        started_at_ms: null,
        completed_at_ms: null,
        turn_envelope: {
          delivery_token: "tok-1",
          state: "failed",
          prepared_at_ms: 1,
          mailbox_content: null,
          handoff_payloads_json: null,
          runtime_tool_calls: [{
            tool_name: "read",
            arguments_json: "{}",
            result_json: null,
            ok: false,
            timestamp_ms: Number.POSITIVE_INFINITY,
          }],
        },
      }],
      failure_events: [{
        kind: "Validation",
        source_node_run_id: "nr-1",
        edge_ids: [],
        message: "bad",
        timestamp_ms: Number.NaN,
      }],
      messages: [],
      created_at_ms: Number.NaN,
      started_at_ms: null,
      completed_at_ms: null,
    }],
  })

  const logs = buildWorkflowInspectorProjection({
    session,
    selectedWorkflowId: "wf-1",
    selectedWorkflowNodeId: "node-1",
    inspectorMode: "logs",
    nodeInstructionsEditor: null,
    agentPaneEntries: {},
    updateNodeInstructionsDraft: () => {},
    setNodeInstructionsInputRef: () => {},
  })
  assert.match(logs?.body ?? "", /unknown-time/)

  const trace = buildWorkflowInspectorProjection({
    session,
    selectedWorkflowId: "wf-1",
    selectedWorkflowNodeId: "node-1",
    inspectorMode: "trace",
    nodeInstructionsEditor: null,
    agentPaneEntries: {},
    updateNodeInstructionsDraft: () => {},
    setNodeInstructionsInputRef: () => {},
  })
  assert.deepEqual(trace?.transcriptEntries, [])
})

test("workflow node command handlers reject partial-digit max-turns, extra args, and flag values", async () => {
  const footers: string[] = []
  let mutated = 0
  const deps: WorkflowNodeCommandDeps = {
    sessionState: () => makeSession("s1"),
    resolveSessionAgent: () => ({ agent: null }),
    resolveWorkflow: async () => ({ workflow: { id: "wf-1", alias: null, nodes: [], edges: [], endpoints: [] } }),
    addWorkflowNode: async () => {
      mutated += 1
      throw new Error("should not run")
    },
    removeWorkflowNode: async () => {
      mutated += 1
      throw new Error("should not run")
    },
    setWorkflowNodeMaxTurns: async () => {
      mutated += 1
      throw new Error("should not run")
    },
    applySessionState: () => {},
    selectWorkflowCanvas: () => {},
    upsertWorkflowDefinition: () => {},
    formatAgentLabel: () => "agent",
    currentWorkspaceTarget: () => "/tmp/ws",
    flashFooter: (message, tone) => footers.push(`${tone}:${message}`),
  }
  const context: WorkflowNodeCommandContext = {
    workflowRefOrSelected: (ref) => ref ?? "wf-1",
    firstWorkflowArgIsExplicit: () => false,
  }

  await handleWorkflowNodeCommand(deps, context, ["node", "max-turns", "node-1", "5abc"])
  await handleWorkflowNodeCommand(deps, context, ["node", "max-turns", "wf-1", "node-1", "5", "extra"])
  await handleWorkflowNodeCommand(deps, context, ["node", "remove", "wf-1", "node-1", "extra"])
  await handleWorkflowNodeCommand(deps, context, ["node", "add", "wf-1", "agent-1", "extra"])
  await handleWorkflowNodeCommand(deps, context, ["node", "intermediate-output-schema", "wf-1", "node-1", "   "])
  assert.equal(mutated, 0)
  assert.equal(footers.length, 5)
  assert.equal(footers.every((f) => f.startsWith("error:")), true)
})

test("history scroll restore never collides generation ids after cancel + restart and normalizes NaN options", async () => {
  const timers: Array<() => void> = []
  const scrollbox: HistoryScrollRestoreScrollbox = {
    height: 80,
    scrollHeight: 220,
    scrollLeft: 0,
    scrollTop: 0,
    scrollTo(position) {
      this.scrollTop = position.y
    },
    requestRender() {},
  }
  const controller = createHistoryScrollRestoreController({
    scheduleTimer: (callback) => {
      timers.push(callback)
    },
    getScrollbox: () => scrollbox,
    setLastScrollTop: () => {},
    maxAttempts: Number.NaN,
    frameDelayMs: Number.NaN,
  })

  // Start restore #1 (previousScrollHeight=120 -> target 100), cancel it, then start restore #2 (previousScrollHeight=180 -> target 40)
  const first = controller.restorePrependedHistory({
    scrollbox,
    previousScrollTop: 0,
    previousScrollHeight: 120,
    previousViewportHeight: 80,
  })
  controller.cancel()
  const second = controller.restorePrependedHistory({
    scrollbox,
    previousScrollTop: 0,
    previousScrollHeight: 180,
    previousViewportHeight: 80,
  })

  // Fire stale timer from restore #1 first; it must NOT apply 100 or stop restore #2
  assert.equal(timers.length, 2)
  timers.shift()?.()
  await first
  assert.equal(scrollbox.scrollTop, 0)
  assert.equal(controller.isRestoring(), true)

  // Now run restore #2 to completion
  while (timers.length > 0) {
    timers.shift()?.()
  }
  await second
  assert.equal(scrollbox.scrollTop, 40)
  assert.equal(controller.isRestoring(), false)
})

test("cloudShellClient rejects prototype-inherited commands and malformed payloads", async () => {
  const fakeCloud = {
    ensureAuthenticated: async () => {},
    profile: async () => null,
    collaboration: {
      acceptSessionInvite: async () => ({}),
      sessionMembers: async () => [],
      collaborators: async () => [],
    },
  } as unknown as CloudClient
  const shell = cloudShellClient(fakeCloud, {} as LocalIpcClient)!

  await assert.rejects(shell.send(null as unknown as Record<string, unknown>), /Unsupported client Cloud account command/)
  const inherited = Object.create({ CloudRelayStatus: {} })
  await assert.rejects(shell.send(inherited), /Unsupported client Cloud account command/)
  await assert.rejects(
    shell.send({ AcceptCloudSessionInvite: { invite_token: "   " } }),
    /requires an invite_token/,
  )
  await assert.rejects(
    shell.send({ ListCloudSessionMembers: { session_id: "" } }),
    /requires a session_id/,
  )
})

test("capability command handlers reject malformed JSON inputs, flag-like MCP values, and invalid audit limits", async () => {
  assert.equal(parseMcpInstallConfig(["install", "foo", "--command", "--url", "https://example.test"]), null)
  // Flags inside --arg must still be accepted for stdio servers
  const validStdio = parseMcpInstallConfig(["install", "foo", "--command", "npx", "--arg", "--yes"])
  assert.equal(validStdio?.transport.type, "stdio")

  const footers: string[] = []
  let invoked = 0
  const deps: CapabilityCommandHandlerDeps = {
    flashFooter: (message, tone) => footers.push(`${tone}:${message}`),
    appendNotice: () => {},
    resolveSessionAgent: () => ({ agent: null }),
    testConnector: async () => {
      invoked += 1
      return {}
    },
    listHomeExtensionAudit: async () => {
      invoked += 1
      return []
    },
  }

  await handleConnectorSlashCommand(deps, {
    kind: "connector",
    raw: "/connector test github list --input {bad",
    args: ["test", "github", "list", "--input", "{bad"],
  })
  await handleConnectorSlashCommand(deps, {
    kind: "connector",
    raw: "/connector test github list --input [1,2]",
    args: ["test", "github", "list", "--input", "[1,2]"],
  })
  await handleExtensionSlashCommand(deps, {
    kind: "extension",
    raw: "/extension audit agent-1 --limit 10abc",
    args: ["audit", "agent-1", "--limit", "10abc"],
  })

  assert.equal(invoked, 0)
  assert.equal(footers.length, 3)
  assert.equal(footers.every((f) => f.startsWith("error:")), true)
})
