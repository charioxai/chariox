import assert from "node:assert/strict"
import test from "node:test"

import type { RuntimeInteraction, RuntimeSession } from "./cli-types.js"
import { handleKernelSlashCommand } from "./kernel-command-handlers.js"
import { handleLinkedKernelSlashCommand } from "./linked-kernel-command-handlers.js"
import { createFocusedInteractionChoiceController } from "./focused-interaction-choice-controller.js"
import { createKernelSecurityRefresh } from "./kernel-security-refresh.js"
import { kernelApprovals } from "./kernel-approval-controller.js"

function makeSession(id = "session-1", activeInteractions: RuntimeInteraction[] = []): RuntimeSession {
  return {
    id,
    project_id: "project-default",
    alias: null,
    workspace_id: "ws-1",
    worktree_id: "/tmp",
    created_at_ms: 1,
    status: "active",
    active_provider_run_id: null,
    connected_cli_count: 1,
    agents: [],
    prompt_queue: [],
    active_prompt: null,
    active_interactions: activeInteractions,
    workflows: [],
    workflow_runs: [],
    workflow_schedules: [],
  } as unknown as RuntimeSession
}

test("kernel-command-handlers guards non-finite access timestamps and rejects invalid sudo args", async () => {
  const notices: string[] = []
  const flashes: string[] = []
  const deps = {
    isAttached: () => true,
    sessionState: () => makeSession("session-1"),
    flashFooter: (message: string, tone: "info" | "error") => flashes.push(`${tone}:${message}`),
    appendNotice: (message: string) => notices.push(message),
    transitionToNoSession: () => {},
    listKernelAccessGrants: async () => ({
      grants: [{
        grant_id: "g-1",
        holder_executable: "/bin/tool",
        holder_pid: 42,
        term: "timed",
        expires_at_ms: Number.NaN,
      }] as never,
      durable_identities: [{
        identity_id: "id-1",
        holder_executable: "/bin/tool",
        approved_at_ms: 1e20,
      }] as never,
      sudo_turns: [{
        entry_id: "sudo:1",
        agent_id: "a1",
        session_id: "session-1",
        expires_at_ms: Number.POSITIVE_INFINITY,
      }] as never,
    }),
  }

  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/kernel access list", args: ["access", "list"] })
  assert.match(notices[0] ?? "", /expires unknown-time/)
  assert.match(notices[0] ?? "", /approved unknown-time/)
  assert.match(notices[0] ?? "", /window until unknown-time/)

  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/kernel sudo bogus", args: ["sudo", "bogus"] })
  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/kernel sudo status extra", args: ["sudo", "status", "extra"] })
  assert.equal(flashes.slice(-2).every((f) => f.startsWith("error:usage:")), true)
})

test("linked-kernel-command-handlers rejects extra args on linked and unlink", async () => {
  let calls = 0
  const flashes: string[] = []
  const deps = {
    joinKernelLink: async () => { calls += 1; throw new Error("unexpected") },
    listGatewayKernels: async () => { calls += 1; return [] },
    forgetGatewayKernel: async () => { calls += 1 },
    flashFooter: (message: string, tone: "info" | "error") => flashes.push(`${tone}:${message}`),
  }

  await handleLinkedKernelSlashCommand(deps, ["linked", "extra"])
  await handleLinkedKernelSlashCommand(deps, ["unlink", "box", "extra"])
  assert.equal(calls, 0)
  assert.deepEqual(flashes, ["error:usage: /kernel linked", "error:usage: /kernel unlink <name>"])
})

test("focused-interaction-choice-controller skips stale session application after Room switch", async () => {
  let currentSessionId = "session-1"
  let applied = 0
  const flashes: string[] = []
  const interaction = {
    id: "int-1",
    surface: "card",
    kind: "permission",
    requested_at_ms: 100,
    choices: [{ id: "allow", label: "Allow" }],
  } as unknown as RuntimeInteraction

  const controller = createFocusedInteractionChoiceController({
    getFocusedInteraction: () => interaction,
    isAttached: () => true,
    getSessionId: () => currentSessionId,
    getActiveInteractions: () => [],
    getSelectedIndex: () => 0,
    setSelectedIndex: () => {},
    getCustomReply: () => "",
    setCustomReply: () => {},
    clearCustomReply: () => {},
    isCustomEditing: () => false,
    setCustomEditing: () => {},
    renderAgentInteractions: () => {},
    applyResponseLayout: () => {},
    respondToInteraction: async () => {
      currentSessionId = "session-2"
      return makeSession("session-1")
    },
    applySessionState: () => { applied += 1 },
    flashFooter: (msg, tone) => flashes.push(`${tone}:${msg}`),
  })

  await controller.submitChoice(0)
  assert.equal(applied, 0)
  assert.deepEqual(flashes, ["info:Sending response…"])
})

test("kernel-security-refresh rejects inherited prototype fields on vault and grants replies", async () => {
  const notices: string[] = []
  const inheritedVault = Object.create({ unlocked: true }) as Record<string, unknown>
  const inheritedAccess = Object.create({ grants: [] }) as { grants: readonly unknown[] }
  const refresher = createKernelSecurityRefresh({
    readVault: async () => inheritedVault,
    readGrants: async () => inheritedAccess,
    notify: (msg) => notices.push(msg),
  })

  await refresher.refresh()
  assert.deepEqual(notices, [
    "Checking Vault and access status…",
    "Vault and access status unavailable; reconnect to check",
  ])
})

test("kernel-approval-controller orders non-finite requested_at_ms deterministically", () => {
  const interactions = [
    {
      id: "b-nan",
      surface: "card",
      card_type: "app_install",
      kernel_operation_id: "op-2",
      kind: "permission",
      requested_at_ms: Number.NaN,
      choices: [{ id: "allow", label: "Allow" }],
    },
    {
      id: "a-finite",
      surface: "card",
      card_type: "app_install",
      kernel_operation_id: "op-1",
      kind: "permission",
      requested_at_ms: 100,
      choices: [{ id: "allow", label: "Allow" }],
    },
  ] as unknown as RuntimeInteraction[]
  const sorted = kernelApprovals(makeSession("session-1", interactions))
  assert.deepEqual(sorted.map((item) => item.id), ["a-finite", "b-nan"])
})
