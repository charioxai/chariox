import assert from "node:assert/strict"
import test from "node:test"

import { createDefaultShellContext } from "@chariox/kernel-client/shell-core"

import type { RuntimeSession } from "./cli-types.js"
import type { LocalIpcClient } from "./ipc.js"
import {
  createWorkspaceShellSubmitController,
  deriveWorkspaceShellContextForSession,
  submitWorkspaceShellCommand,
} from "./workspace-shell-controller.js"
import type { WorkspaceShellEntry } from "./workspace-shell.js"

function session(overrides: Partial<RuntimeSession> = {}): RuntimeSession {
  return {
    id: "s1",
    alias: null,
    status: "Active",
    workspace_id: "workspace",
    worktree_id: "worktree",
    active_provider_run_id: null,
    connected_cli_count: 0,
    active_prompt: null,
    queued_prompts: [],
    focused_agent_id: null,
    agents: [],
    config_state: { version: 1, values: {} },
    ...overrides,
  } as RuntimeSession
}

test("deriveWorkspaceShellContextForSession syncs attached session context without dropping shell defaults", () => {
  const previous = createDefaultShellContext({
    workspace: "old-workspace",
    worktree: "old-worktree",
    sessionId: "old-session",
    attachmentId: "old-attachment",
    agentId: "old-agent",
  })

  const next = deriveWorkspaceShellContextForSession(previous, session({
    id: "s2",
    workspace_id: "",
    worktree_id: "next-worktree",
    focused_agent_id: "agent-1",
    agents: [{ id: "agent-1" } as RuntimeSession["agents"][number]],
  }), "attachment-2")

  assert.equal(next.workspace, "old-workspace")
  assert.equal(next.worktree, "next-worktree")
  assert.equal(next.sessionId, "s2")
  assert.equal(next.attachmentId, "attachment-2")
  assert.equal(next.agentId, "agent-1")
  assert.equal(next.provider, previous.provider)
  assert.equal(next.model, previous.model)
  assert.equal(next.effort, previous.effort)
})

test("deriveWorkspaceShellContextForSession ignores stale focused agent ids", () => {
  const previous = createDefaultShellContext({
    workspace: "old-workspace",
    worktree: "old-worktree",
    agentId: "old-agent",
  })

  const next = deriveWorkspaceShellContextForSession(previous, session({
    id: "s2",
    focused_agent_id: "stale-agent",
    agents: [{ id: "agent-1" } as RuntimeSession["agents"][number]],
  }), "attachment-2")

  assert.equal(next.agentId, undefined)
})

test("deriveWorkspaceShellContextForSession has no current agent while the session has no focus", () => {
  const previous = createDefaultShellContext({ sessionId: "s2", agentId: "agent-1" })

  const next = deriveWorkspaceShellContextForSession(previous, session({
    id: "s2",
    focused_agent_id: null,
    agents: [{ id: "agent-1" } as RuntimeSession["agents"][number]],
  }), "attachment-2")

  assert.equal(next.agentId, undefined)
})

test("submitWorkspaceShellCommand records shell output and refreshes selected workflow", async () => {
  const initialContext = createDefaultShellContext({ sessionId: "s1" })
  const nextContext = { ...initialContext, workflowId: "wf2" }
  const entries: WorkspaceShellEntry[] = []
  let storedContext = initialContext
  let appliedSession: RuntimeSession | null = null
  let selectedWorkflowId: string | null = null
  let selectedWorkflowNodeId: string | null | "unset" = "unset"
  let transcriptRebuilt = false
  let footerFlash: { message: string; tone: "info" | "error" } | null = null
  const openRoomViewer = async () => ({ url: "https://cloud.test/view", opened: true })

  const result = await submitWorkspaceShellCommand("@ workflow list", {
    client: {} as LocalIpcClient,
    clientId: "cli-1",
    openRoomViewer,
    executeShellLine: async (line, context, deps, write) => {
      assert.equal(line, "workflow list")
      assert.equal(context, initialContext)
      assert.equal(deps.clientId, "cli-1")
      assert.equal(deps.openRoomViewer, openRoomViewer)
      write?.("Workflow list\n")
      return { ok: true, context: nextContext }
    },
    workspaceShellContext: () => storedContext,
    setWorkspaceShellContext: (context) => {
      storedContext = context
    },
    nextEntryId: () => 7,
    setWorkspaceShellEntries: (updater) => {
      entries.splice(0, entries.length, ...updater(entries))
    },
    sessionState: () => session({ workflows: [{ id: "wf2", alias: "Next", nodes: [] }] }),
    refreshSessionState: async () => session({ workflows: [{ id: "wf2", alias: "Next", nodes: [] }] }),
    applySessionState: (nextSession) => {
      appliedSession = nextSession
    },
    selectedWorkflowId: () => selectedWorkflowId,
    setSelectedWorkflowId: (workflowId) => {
      selectedWorkflowId = workflowId
    },
    setSelectedWorkflowNodeId: (nodeId) => {
      selectedWorkflowNodeId = nodeId
    },
    rebuildTranscript: () => {
      transcriptRebuilt = true
    },
    flashFooter: (message, tone) => {
      footerFlash = { message, tone }
    },
  })

  assert.equal(result.ok, true)
  assert.equal(result.output, "Workflow list")
  assert.equal(storedContext, nextContext)
  assert.deepEqual(entries, [{ id: 7, command: "workflow list", output: "Workflow list", ok: true }])
  assert.equal((appliedSession as RuntimeSession | null)?.id, "s1")
  assert.equal(selectedWorkflowId, "wf2")
  assert.equal(selectedWorkflowNodeId, null)
  assert.equal(transcriptRebuilt, true)
  assert.deepEqual(footerFlash, { message: "shell command completed", tone: "info" })
})

test("submitWorkspaceShellCommand rejects empty shell marker before executing", async () => {
  const context = createDefaultShellContext()
  let footerFlash: { message: string; tone: "info" | "error" } | null = null

  const result = await submitWorkspaceShellCommand("@   ", {
    client: {} as LocalIpcClient,
    executeShellLine: async () => {
      throw new Error("should not execute")
    },
    workspaceShellContext: () => context,
    setWorkspaceShellContext: () => {},
    nextEntryId: () => 1,
    setWorkspaceShellEntries: () => {},
    sessionState: () => session(),
    refreshSessionState: async () => session(),
    applySessionState: () => {},
    selectedWorkflowId: () => null,
    setSelectedWorkflowId: () => {},
    setSelectedWorkflowNodeId: () => {},
    rebuildTranscript: () => {},
    flashFooter: (message, tone) => {
      footerFlash = { message, tone }
    },
  })

  assert.equal(result.ok, false)
  assert.equal(result.output, "usage: @ <chariox-shell command>")
  assert.equal(result.context, context)
  assert.deepEqual(footerFlash, { message: "usage: @ <chariox-shell command>", tone: "error" })
})

test("workspace shell submit controller binds submit dependencies", async () => {
  const context = createDefaultShellContext()
  const controller = createWorkspaceShellSubmitController({
    client: {} as LocalIpcClient,
    executeShellLine: async (_line, currentContext) => ({ ok: true, context: currentContext }),
    workspaceShellContext: () => context,
    setWorkspaceShellContext: () => {},
    nextEntryId: () => 1,
    setWorkspaceShellEntries: () => {},
    sessionState: () => session(),
    refreshSessionState: async () => session(),
    applySessionState: () => {},
    selectedWorkflowId: () => null,
    setSelectedWorkflowId: () => {},
    setSelectedWorkflowNodeId: () => {},
    rebuildTranscript: () => {},
    flashFooter: () => {},
  })

  const result = await controller.submit("@ help")

  assert.equal(result.ok, true)
  assert.equal(result.context, context)
})

// MP-08 / MP-09 / MP-10 / MP-11 G03: recovery can replace an attachment before an effect or pending command settles.
test("workspace commands use the recovered attachment and cannot restore a stale one", async () => {
  let attachment = "recovered-attachment"
  let context = createDefaultShellContext({ sessionId: "s1", attachmentId: "retired-attachment" })
  const current = session({ connected_cli_count: 1 })
  const result = await submitWorkspaceShellCommand("@ session status", {
    client: {} as LocalIpcClient,
    attachmentId: () => attachment,
    workspaceShellContext: () => context,
    setWorkspaceShellContext: next => { context = next },
    executeShellLine: async (_line, admitted) => {
      assert.equal(admitted.attachmentId, "recovered-attachment", "do not send the retired attachment after reconnect")
      attachment = "second-recovery"
      return { ok: true, context: admitted }
    },
    nextEntryId: () => 1, setWorkspaceShellEntries: () => {},
    sessionState: () => current, refreshSessionState: async () => current, applySessionState: () => {},
    selectedWorkflowId: () => null, setSelectedWorkflowId: () => {}, setSelectedWorkflowNodeId: () => {},
    rebuildTranscript: () => {}, flashFooter: () => {},
  })
  assert.equal(result.context.attachmentId, "second-recovery", "a late old command result must not overwrite recovery")
  assert.equal(context.attachmentId, "second-recovery")
})

test("submitWorkspaceShellCommand does not apply stale session refresh or select workflow after Room switch", async () => {
  let current = session({ id: "s1", workflows: [{ id: "wf1", alias: "One", nodes: [] }] })
  const applied: RuntimeSession[] = []
  const selectedWorkflows: string[] = []
  const initialContext = createDefaultShellContext({ sessionId: "s1" })

  await submitWorkspaceShellCommand("@ workflow list", {
    client: {} as LocalIpcClient,
    executeShellLine: async () => ({ ok: true, context: { ...initialContext, workflowId: "wf1" } }),
    workspaceShellContext: () => initialContext,
    setWorkspaceShellContext: () => {},
    nextEntryId: () => 1,
    setWorkspaceShellEntries: () => {},
    sessionState: () => current,
    refreshSessionState: async () => {
      current = session({ id: "s2", workflows: [{ id: "wf1", alias: "Collision", nodes: [] }] })
      return session({ id: "s1" })
    },
    applySessionState: (next) => {
      applied.push(next)
    },
    selectedWorkflowId: () => null,
    setSelectedWorkflowId: (wfId) => {
      selectedWorkflows.push(wfId)
    },
    setSelectedWorkflowNodeId: () => {},
    rebuildTranscript: () => {},
    flashFooter: () => {},
  })

  assert.deepEqual(applied, [])
  assert.deepEqual(selectedWorkflows, [])
})
