import assert from "node:assert/strict"
import test from "node:test"
import type { AppInstallPrompt } from "@chariox/kernel-client/kernel-types"

import { createAccessCommandController } from "./access-command-controller.js"
import {
  handleAgentModeCommand,
  handleAgentPermissionsCommand,
  type AgentConfigCommandHandlerDeps,
} from "./agent-config-command-handlers.js"
import { handleAgentFocusCommand, type AgentLifecycleCommandHandlerDeps } from "./agent-lifecycle-command-handlers.js"
import { handleAgentMoveCommand, type AgentMoveCommandHandlerDeps } from "./agent-move-command-handlers.js"
import { appInstallSummary } from "./app-install-summary.js"
import type { AgentInstance, RuntimeProviderRun, RuntimeSession } from "./cli-types.js"

test("appInstallSummary uses own-property lookups and tolerates malformed review", () => {
  const summary = appInstallSummary({
    request_id: "r1",
    operation: "toString" as unknown as AppInstallPrompt["operation"],
    review: {
      appId: "com.example.test",
      capabilities: {
        workflows: ["toString"],
        voice: ["constructor"],
      },
    },
  })
  assert.equal(summary.action, "Install")
  assert.equal(summary.heading, "Install com.example.test")
  assert.deepEqual(summary.access, ["toString workflows", "Use voice (constructor)"])

  const missingReview = appInstallSummary({
    request_id: "r2",
    operation: "install",
    review: null as unknown as Record<string, unknown>,
  })
  assert.equal(missingReview.heading, "Install unknown app")
})

test("createAccessCommandController rejects blank args and prototype-inherited or null responses", async () => {
  const controller = createAccessCommandController({
    client: {
      localDaemonProtocolVersion: 600,
      send: async () => Object.create({ KernelBrowser: { result: { tabs: [] } } }),
    },
    appendNotice: () => {},
  })

  await assert.rejects(controller.handle(["grant-computer", "   ", "s", "g"]), /Usage/)
  await assert.rejects(controller.handle(["revoke-computer", "  all  "]), /Usage/)
  await assert.rejects(controller.handle(["grant-computer", "ag1", "s", "g"]), /grant failed/)
  await assert.rejects(controller.handle(["tabs"]), /tab inventory unavailable/)
})

test("handleAgentMoveCommand rejects blank args and distinguishes cancelled remote-to-remote move", async () => {
  const flashed: Array<{ message: string; tone: string }> = []
  let status: { state: "waiting_for_turn" } | null = { state: "waiting_for_turn" }
  const deps: AgentMoveCommandHandlerDeps = {
    flashFooter: (message, tone) => { flashed.push({ message, tone }) },
    formatError: (error) => String(error),
    resolveSessionAgent: () => ({
      agent: {
        id: "ag1",
        agent_ref: "worker",
        remote_execution: { worker_kernel_id: "kernel-a" },
      } as unknown as AgentInstance,
      error: null,
    }),
    formatAgentLabel: () => "worker",
    refreshSessionState: async () => {
      const currentStatus = status
      status = null
      return {
        id: "room-1",
        agents: [{
          id: "ag1",
          agent_move: currentStatus,
          remote_execution: { worker_kernel_id: "kernel-a" },
        }],
      } as unknown as RuntimeSession
    },
    applySessionState: () => {},
    refreshAgentPanes: async () => {},
    rebuildTranscript: () => {},
    sessionState: () => ({ id: "room-1" } as unknown as RuntimeSession),
    moveAgent: async () => ({ id: "ag1", agent_move: { state: "waiting_for_turn" } } as unknown as AgentInstance),
    cancelAgentMove: async () => {},
    pause: async () => { await new Promise((resolve) => setTimeout(resolve, 0)) },
  }

  await handleAgentMoveCommand(deps, ["move", "   "])
  assert.equal(flashed.at(-1)?.tone, "error")

  await handleAgentMoveCommand(deps, ["move", "kernel-b", "   "])
  assert.equal(flashed.at(-1)?.tone, "error")

  await handleAgentMoveCommand(deps, ["move", "kernel-b"])
  for (let i = 0; i < 100 && !flashed.some((e) => e.message.includes("cancelled")); i += 1) {
    await new Promise((resolve) => setTimeout(resolve, 2))
  }
  assert.ok(
    flashed.some((e) => e.message === "move of worker to kernel-b cancelled"),
    `expected cancelled notice for unchanged remote worker, got: ${JSON.stringify(flashed)}`,
  )
})

test("handleAgentFocusCommand rejects blank/extra args and drops stale refresh after Room switch", async () => {
  const ag1 = { id: "ag1", agent_ref: "ag1", provider: "vendor", model: "m1", effort: "low" } as unknown as AgentInstance
  let currentRoomId = "room-1"
  const applied: string[] = []
  const flashed: Array<{ message: string; tone: string }> = []
  let releaseLaunch!: () => void

  const deps: AgentLifecycleCommandHandlerDeps = {
    isAttached: () => true,
    sessionState: () => ({ id: currentRoomId, agents: [ag1], focused_agent_id: "ag1" } as unknown as RuntimeSession),
    currentModelId: () => "m1",
    currentVariantId: () => "low",
    providerRunState: () => null,
    multiAgentResponseLayout: () => "individual",
    maxAgentsPerScreen: () => 4,
    flashFooter: (message, tone) => { flashed.push({ message, tone }) },
    appendNotice: () => {},
    formatError: (e) => String(e),
    applySessionState: (s) => { applied.push(s.id) },
    refreshAgentPanes: async () => {},
    rebuildTranscript: () => {},
    cycleAgentFocus: async () => ({ agent: ag1, session: { id: "room-1", agents: [ag1], focused_agent_id: "ag1" } as unknown as RuntimeSession }),
    launchAgentProviderRun: async () => {
      await new Promise<void>((resolve) => { releaseLaunch = resolve })
      return { id: "run-1" } as unknown as RuntimeProviderRun
    },
    setProviderRunState: () => { applied.push("set-run") },
    refreshSessionState: async (id) => ({ id, agents: [ag1], focused_agent_id: "ag1" } as unknown as RuntimeSession),
    destroyAgent: async () => ({ id: "room-1", agents: [] } as unknown as RuntimeSession),
    focusAgent: async () => ({ agent: ag1, session: { id: "room-1", agents: [ag1], focused_agent_id: "ag1" } as unknown as RuntimeSession }),
    resolveSessionAgent: () => ({ agent: ag1, error: null }),
    formatAgentLabel: () => "ag1",
    refreshSplitPaneFocusRepaint: () => {},
  }

  await handleAgentFocusCommand(deps, ["focus", "   "])
  assert.equal(flashed.at(-1)?.tone, "error")
  await handleAgentFocusCommand(deps, ["focus", "ag1", "extra"])
  assert.equal(flashed.at(-1)?.tone, "error")

  const pending = handleAgentFocusCommand(deps, ["focus", "ag1"])
  for (let i = 0; i < 50 && !releaseLaunch; i += 1) {
    await new Promise((resolve) => setTimeout(resolve, 1))
  }
  applied.length = 0
  currentRoomId = "room-2"
  releaseLaunch()
  await pending
  assert.deepEqual(applied, [], "room switch during focus launch must not apply stale provider run or session")
})

test("handleAgentModeCommand and handleAgentPermissionsCommand parse value-only and agent-only forms accurately", async () => {
  const ag1 = { id: "ag1", agent_ref: "ag1", execution_mode_override: "build", permission_level_override: "yolo" } as unknown as AgentInstance
  const ag2 = { id: "ag2", agent_ref: "ag2", execution_mode_override: "plan", permission_level_override: "required" } as unknown as AgentInstance
  const resolvedRefs: Array<string | null | undefined> = []
  const updates: Array<{ agentId: string; options: Record<string, unknown> }> = []
  const flashed: string[] = []
  const baseSession = { id: "s1", agents: [ag1, ag2], config_state: { version: 0, values: {} } } as unknown as RuntimeSession

  const deps: AgentConfigCommandHandlerDeps = {
    sessionState: () => baseSession,
    focusedAgentId: () => "ag1",
    flashFooter: (message) => { flashed.push(message) },
    formatError: (e) => String(e),
    applySessionState: () => {},
    refreshAgentPanes: async () => {},
    resolveSessionAgent: (ref) => {
      resolvedRefs.push(ref)
      const match = [ag1, ag2].find((a) => a.id === ref)
      return match ? { agent: match, error: null } : { agent: null, error: `not found: ${ref}` }
    },
    formatAgentLabel: (a) => a?.agent_ref ?? "",
    updateAgentConfig: async (_sessionId, agentId, options) => {
      updates.push({ agentId, options })
      return { agent: agentId === "ag1" ? ag1 : ag2, session: baseSession }
    },
  }

  // Value-only targets focused agent (ag1), NOT agent named "plan"/"required"
  await handleAgentModeCommand(deps, ["mode", "plan"])
  assert.equal(resolvedRefs.at(-1), "ag1")
  assert.equal(updates.at(-1)?.agentId, "ag1")
  assert.deepEqual(updates.at(-1)?.options, { executionMode: "plan", clearExecutionMode: false })

  await handleAgentPermissionsCommand(deps, ["permissions", "required"])
  assert.equal(resolvedRefs.at(-1), "ag1")
  assert.equal(updates.at(-1)?.agentId, "ag1")
  assert.deepEqual(updates.at(-1)?.options, { permissionLevel: "required", clearPermissionLevel: false })

  // Agent-only inspects the named agent (ag2), NOT the focused agent (ag1)
  await handleAgentModeCommand(deps, ["mode", "ag2"])
  assert.equal(resolvedRefs.at(-1), "ag2")
  assert.equal(flashed.at(-1), "ag2 mode: plan (agent)")

  await handleAgentPermissionsCommand(deps, ["permissions", "ag2"])
  assert.equal(resolvedRefs.at(-1), "ag2")
  assert.equal(flashed.at(-1), "ag2 permissions: required (agent)")
})
