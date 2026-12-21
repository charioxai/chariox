import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { promisify } from "node:util"

import type { AgentInstance, RuntimeSession } from "./cli-types.js"
import {
  handleAgentSpawnCommand,
  type AgentSpawnCommandHandlerDeps,
} from "./agent-spawn-command-handlers.js"
import {
  handleAgentSubstituteCommand,
  type AgentSubstituteCommandHandlerDeps,
} from "./agent-substitute-command-handlers.js"
import { handleAppSlashCommand } from "./app-command-handler.js"
import { AppDevLoop } from "./app-dev-loop.js"
import { AppPublisherEnrollment } from "./app-publisher-file.js"

const execFileAsync = promisify(execFile)

function makeAgent(id = "agent-1"): AgentInstance {
  return {
    id,
    agent_ref: id,
    session_id: "session-1",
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
  }
}

function makeSession(): RuntimeSession {
  return {
    id: "session-1",
    project_id: "project-default",
    alias: null,
    workspace_id: "ws-1",
    worktree_id: "/tmp",
    created_at_ms: 1,
    status: "active",
    active_provider_run_id: null,
    connected_cli_count: 0,
    active_prompt: null,
    queued_prompts: [],
    focused_agent_id: "agent-1",
    agents: [makeAgent()],
    config_state: { version: 1, values: {} },
  }
}

test("app-command-handler rejects non-regular FIFOs without blocking", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chx-app-file-guard-"))
  t.after(() => rm(dir, { recursive: true, force: true }))

  const fifo = join(dir, "pipe.fifo")
  await execFileAsync("mkfifo", [fifo])

  let sent = 0
  const deps = {
    currentAppSessionId: () => "session-1",
    sendAppRequest: async () => {
      sent += 1
      return { AppFileGranted: { files: 1 } }
    },
    appendNotice: () => {},
    flashFooter: () => {},
  }

  await assert.rejects(
    handleAppSlashCommand(deps, {
      kind: "app",
      raw: `/app file grant op-1 "${fifo}"`,
      args: ["file", "grant", "op-1", fifo],
    }),
    /must be a regular file/,
  )
  assert.equal(sent, 0)
})

test(
  "app-command-handler reads Linux zero-stat /proc files safely with bounded chunked reads",
  { skip: process.platform !== "linux" },
  async () => {
    // /proc/version has stat.size === 0 on Linux yet non-empty content; bounded chunked read must deliver real bytes
    let capturedBase64 = ""
    const notices: string[] = []
    await handleAppSlashCommand({
      currentAppSessionId: () => "session-1",
      sendAppRequest: async (req) => {
        const grant = req.GrantAppFile as { files?: Array<{ contents_base64?: string }> } | undefined
        capturedBase64 = grant?.files?.[0]?.contents_base64 ?? ""
        return { AppFileGranted: { files: 1 } }
      },
      appendNotice: (msg) => notices.push(msg),
      flashFooter: () => {},
    }, {
      kind: "app",
      raw: '/app file grant op-2 "/proc/version"',
      args: ["file", "grant", "op-2", "/proc/version"],
    })
    assert.equal(Buffer.from(capturedBase64, "base64").length > 0, true)
    assert.match(notices[0] ?? "", /Shared 1 file/)
  },
)

test("agent-substitute-command-handlers rejects malformed flags, partial-digit indices, negative indices, and timeout overflow", async () => {
  const footers: string[] = []
  let updates = 0
  const deps: AgentSubstituteCommandHandlerDeps = {
    sessionState: () => makeSession(),
    focusedAgentId: () => "agent-1",
    flashFooter: (message, tone) => footers.push(`${tone}:${message}`),
    updateAgentSubstitutes: async () => {
      updates += 1
      return { agent: makeAgent(), session: makeSession() }
    },
    applySessionState: () => {},
    refreshAgentPanes: async () => {},
    resolveSessionAgent: () => ({ agent: makeAgent() }),
    formatAgentLabel: () => "Builder",
  }

  await handleAgentSubstituteCommand(deps, ["substitute", "list", "--agent"])
  await handleAgentSubstituteCommand(deps, ["substitute", "list", "extra"])
  await handleAgentSubstituteCommand(deps, ["substitute", "add", "codex", "gpt-5", "--variant", "--kernel", "k1"])
  await handleAgentSubstituteCommand(deps, ["substitute", "add", "codex", "gpt-5", "--unknown", "x"])
  await handleAgentSubstituteCommand(deps, ["substitute", "remove", "1abc"])
  await handleAgentSubstituteCommand(deps, ["substitute", "remove", "-1"])
  await handleAgentSubstituteCommand(deps, ["substitute", "move", "0", "2", "extra"])
  await handleAgentSubstituteCommand(deps, ["substitute", "clear", "extra"])
  await handleAgentSubstituteCommand(deps, ["substitute", "timeout", "9999999999999999m"])
  assert.equal(updates, 0)
  assert.equal(footers.length, 9)
  assert.equal(footers.every((f) => f.startsWith("error:")), true)
})

test("agent-spawn-command-handlers guards non-finite deadlines and rejects oversized numeric spawn counts", async () => {
  const footers: string[] = []
  let spawned = 0
  const deps: AgentSpawnCommandHandlerDeps = {
    currentWorkspaceTarget: () => "ws-1",
    currentWorktreeTarget: () => "/tmp",
    currentModelId: () => "gpt-5",
    currentVariantId: () => "medium",
    currentProviderId: () => "codex",
    flashFooter: (message, tone) => footers.push(`${tone}:${message}`),
    formatError: (err) => (err instanceof Error ? err.message : String(err)),
    applySessionState: () => {},
    refreshAgentPanes: async () => {},
    rebuildTranscript: () => {},
    launchAgentProviderRun: async () => ({
      id: "run-1",
      session_id: "session-1",
      agent_instance_id: "agent-1",
      adapter_key: "codex",
      provider: "codex",
      account_profile: "default",
      model: "gpt-5",
      variant: null,
      usage_tokens_total: null,
      state: "Running",
    }),
    setProviderRunState: () => {},
    refreshSessionState: async () => makeSession(),
    spawnAgent: async (_provider, alias) => {
      spawned += 1
      return {
        agent: { ...makeAgent(), alias: alias ?? null },
        session: makeSession(),
        deadline_ms: Number.POSITIVE_INFINITY,
      }
    },
    refreshSplitPaneFocusRepaint: () => {},
  }

  // Out-of-range numeric counts must be rejected instead of falling through as an alias
  await handleAgentSpawnCommand(deps, ["0"])
  await handleAgentSpawnCommand(deps, ["65"])
  await handleAgentSpawnCommand(deps, ["99999999999999999999"])
  assert.equal(spawned, 0)
  assert.deepEqual(footers, [
    "error:spawn count must be between 1 and 64",
    "error:spawn count must be between 1 and 64",
    "error:spawn count must be between 1 and 64",
  ])

  // Non-finite deadline_ms must not throw RangeError in footer formatting
  await handleAgentSpawnCommand(deps, ["worker"])
  assert.equal(spawned, 1)
  assert.equal(footers[3]?.startsWith("info:spawned "), true)
  assert.equal(footers[3]?.includes("deadline"), false)
})

test("AppPublisherEnrollment rejects prototype error codes and inherited status envelopes", async () => {
  const enrollment = new AppPublisherEnrollment(
    async () => ({ AppRequestFailed: { code: "toString" } }),
    () => {},
  )
  await assert.rejects(enrollment.status("rev-1"), /Publisher request failed\. Review rev-1\./)

  const inheritedEnrollment = new AppPublisherEnrollment(
    async () => Object.create({ AppPublisherEnrollmentStatus: { operation: { request_id: "rev-2", phase: "pending" } } }),
    () => {},
  )
  await assert.rejects(inheritedEnrollment.status("rev-2"), /invalid publisher review receipt/)
})

test("AppDevLoop rejects symlinked workspace inside root and detects non-adjacent installation cursor cycles", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "chx-app-dev-guard-"))
  const outside = await mkdtemp(join(tmpdir(), "chx-app-dev-outside-"))
  t.after(() => Promise.all([
    rm(root, { recursive: true, force: true }),
    rm(outside, { recursive: true, force: true }),
  ]))

  await writeFile(join(root, "app.json"), "{}")
  await mkdir(join(root, "bundle"))
  const insideDir = join(root, "inside-tmp")
  await mkdir(insideDir)
  const symlinkWorkspace = join(outside, "link-into-root")
  await symlink(insideDir, symlinkWorkspace)

  const loop = new AppDevLoop({
    send: async () => ({}),
    installer: {
      install: async () => { throw new Error("unused") },
      update: async () => { throw new Error("unused") },
      status: async () => { throw new Error("unused") },
      cancel: async () => undefined,
      retained: () => undefined,
      discardRetained: () => false,
    },
    notice: () => {},
    currentSession: () => "session-1",
    isKernelLocal: () => false,
    workspace: async () => symlinkWorkspace,
    debounceMs: Number.NaN,
    pollMs: Number.NaN,
  })
  await assert.rejects(loop.start(root), /must be outside the App directory/)

  // Non-adjacent cursor cycle (c1 -> c2 -> c1) must fail fast instead of looping 1000 pages
  let pages = 0
  const notices: string[] = []
  const cycleLoop = new AppDevLoop({
    send: async () => {
      pages += 1
      return {
        AppInstallationsListed: {
          installations: [],
          next_cursor: pages % 2 === 1 ? "cursor-a" : "cursor-b",
        },
      }
    },
    installer: {
      install: async () => { throw new Error("unused") },
      update: async () => { throw new Error("unused") },
      status: async () => { throw new Error("unused") },
      cancel: async () => undefined,
      retained: () => undefined,
      discardRetained: () => false,
    },
    pack: async () => ({
      appId: "app-1",
      version: "0.1.0",
      packageDigest: "sha256:0123456789abcdef0123456789abcdef",
      packagePath: join(outside, "pkg.cxapp"),
      size: 10,
      files: 1,
    }),
    watch: () => ({ close() {} }),
    notice: (msg) => notices.push(msg),
    currentSession: () => "session-1",
    isKernelLocal: () => false,
    debounceMs: 0,
    pollMs: 0,
  })
  await cycleLoop.start(root)
  await cycleLoop.settled()
  await cycleLoop.stop()
  assert.equal(pages, 3)
  assert.equal(notices.some((n) => n.includes("repeated App installation cursor")), true)
})
