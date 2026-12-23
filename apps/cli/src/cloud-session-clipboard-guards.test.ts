import assert from "node:assert/strict"
import test from "node:test"

import type { RuntimeSession } from "./cli-types.js"
import type { RelayCloudProfile } from "./preferences.js"
import {
  handleCloudSessionCommand,
  parseCollaborationLevel,
} from "./cloud-session-command-handlers.js"
import {
  startHostedCloudLink,
  waitForHostedCloudRelayConnection,
} from "./cloud-command-lifecycle.js"
import { createClipboardController } from "./clipboard-controller.js"
import { createCliExitController } from "./cli-exit-controller.js"

function makeProfile(): RelayCloudProfile {
  return {
    apiUrl: "https://cloud.example",
    accountSlug: "acct",
    userId: "user-1",
    email: "user@example.com",
    displayName: "User",
    machineId: "machine-1",
    machineAlias: "box",
    relayUrl: "wss://relay.example",
    sessionToken: "tok",
    tokenExpiresAtMs: Date.now() + 60_000,
  } as unknown as RelayCloudProfile
}

function makeSession(id = "session-1"): RuntimeSession {
  return {
    id,
    project_id: "project-default",
    alias: "demo",
    workspace_id: "ws-1",
    worktree_id: "/tmp",
    created_at_ms: 1,
    status: "active",
    active_provider_run_id: null,
    connected_cli_count: 1,
    agents: [],
    prompt_queue: [],
    active_prompt: null,
    workflows: [],
    workflow_runs: [],
    workflow_schedules: [],
  } as unknown as RuntimeSession
}

test("cloud-session-command-handlers rejects invalid max-uses, dangling --level, malformed replies, and Room switches", async () => {
  assert.equal(parseCollaborationLevel(["--level"]), null)
  assert.equal(parseCollaborationLevel(["--level", "full"]), "full")

  let created = 0
  const flashes: string[] = []
  const baseDeps = {
    isAttached: () => true,
    sessionState: () => makeSession("session-1"),
    applySessionState: () => {},
    attachBinding: async () => {},
    flashFooter: (message: string, tone: "info" | "error") => flashes.push(`${tone}:${message}`),
    appendNotice: () => {},
    createSessionInvite: async () => {
      created += 1
      return {
        invite: { invite_token: "local-tok", invite: { invite_id: "loc-1" } },
        session: makeSession("session-1"),
      }
    },
    createCloudSessionInvite: async () => ({ invite: null }),
  }

  for (const badArgs of [
    ["--max-uses", "bogus"],
    ["--max-uses", "0"],
    ["--max-uses", "5abc"],
    ["--max-uses"],
    ["--level"],
    ["--unknown"],
    ["1", "2"],
  ]) {
    await handleCloudSessionCommand(baseDeps, makeProfile(), "invite", "create", badArgs)
  }
  assert.equal(created, 0)
  assert.equal(flashes.length, 7)
  assert.equal(flashes.every((entry) => entry.startsWith("error:usage:")), true)

  // Missing cloud invite payload flashes clean error instead of throwing TypeError
  await handleCloudSessionCommand(baseDeps, makeProfile(), "invite", "create", ["--max-uses", "2"])
  assert.equal(flashes.at(-1), "error:cloud invite response was incomplete")

  // Cross-Room switch during createSessionInvite skips applySessionState
  let currentId = "session-1"
  let applied = 0
  await handleCloudSessionCommand({
    ...baseDeps,
    sessionState: () => makeSession(currentId),
    applySessionState: () => { applied += 1 },
    createSessionInvite: async () => {
      currentId = "session-2"
      return {
        invite: { invite_token: "local-tok", invite: { invite_id: "loc-1" } },
        session: makeSession("session-1"),
      }
    },
  }, makeProfile(), "invite", "create", [])
  assert.equal(applied, 0)
})

test("cloud-command-lifecycle normalizes NaN relay connect timeout/poll and non-finite device login expiry", async () => {
  let polls = 0
  const status = await waitForHostedCloudRelayConnection(
    {
      appendNotice: () => {},
      flashFooter: () => {},
      formatError: String,
      cloudRelayConnectTimeoutMs: Number.NaN,
      cloudRelayConnectPollMs: Number.NaN,
      getRelayStatus: async () => {
        polls += 1
        return {
          configured: true,
          connected: true,
          relay_token_configured: true,
          daemon_id: "d1",
          machine_id: "m1",
        }
      },
    },
    {
      configured: true,
      connected: true,
      relay_token_configured: true,
      daemon_id: "d1",
      machine_id: "m1",
    },
  )
  assert.equal(status?.connected, true)
  assert.equal(polls, 0)

  const notices: string[] = []
  await startHostedCloudLink({
    appendNotice: (msg) => notices.push(msg),
    flashFooter: () => {},
    formatError: String,
    getRelayStatus: async () => ({
      configured: false,
      connected: false,
      relay_token_configured: false,
      daemon_id: "d1",
      machine_id: "m1",
    }),
    saveCloudRelayProfile: async () => {},
    startCloudDeviceLogin: async () => ({
      apiUrl: "https://cloud.example",
      deviceCode: "dev",
      userCode: "CODE-1",
      verificationUrl: "https://cloud.example/activate",
      expiresAtMs: Number.NaN,
      intervalSeconds: Number.NaN,
    }),
    pollCloudDeviceLogin: async () => {
      throw new Error("should not poll when expiresAtMs is NaN")
    },
  })
  assert.equal(notices.at(-1), "cloud login expired")
})

test("clipboard-controller ignores NaN prompt selection so terminal selection fallback still works", () => {
  const copied: string[] = []
  const controller = createClipboardController({
    renderer: {
      copyToClipboardOSC52: () => true,
      getSelection: () => ({ getSelectedText: () => "terminal-copy" }),
      clearSelection: () => {},
    },
    promptInput: () => ({
      plainText: "prompt text",
      getSelection: () => ({ start: Number.NaN, end: 4 }),
    }),
    flashFooter: () => {},
    copyText: async (text) => {
      copied.push(text)
      return "copied"
    },
  })
  assert.equal(controller.copyPromptSelection(), false)
  assert.equal(controller.copyCapturedSelection(), true)
  assert.deepEqual(copied, ["terminal-copy"])
})

test("cli-exit-controller keeps closing true while exiting after fatal cleanup failure", async () => {
  let closing = false
  let cleanups = 0
  let finishRestore!: () => void
  const restorePromise = new Promise<void>((resolve) => { finishRestore = resolve })

  const controller = createCliExitController({
    isClosing: () => closing,
    setClosing: (next) => { closing = next },
    getCreatedSession: () => false,
    getConnectedClientCount: () => 1,
    getAttachment: () => ({ id: "att-1", session_id: "s1" }),
    getSessionId: () => "s1",
    getPromptDraft: () => "",
    syncPromptTextSnapshot: () => {},
    flushPromptDraftPersist: async () => {},
    persistSessionPromptDraft: async () => {},
    shouldEndSessionOnExit: () => false,
    archiveSession: async () => {},
    detachAttachment: async () => {
      cleanups += 1
      throw new Error("detach failed")
    },
    getCleanupDecision: () => ({ exit: true, exitCode: 1, message: "forcing exit" }),
    restoreTerminalAndExit: async () => restorePromise,
    onForceExitAfterCleanupFailure: () => {},
    onExitRequested: () => {},
    onPromptDraftFlushFailed: () => {},
    onPromptDraftPersistFailed: () => {},
    onCleanupFailed: () => {},
    onCleanupCompleted: () => {},
  })

  const first = controller.requestExit()
  await new Promise((resolve) => setTimeout(resolve, 10))
  // Still closing while restoreTerminalAndExit awaits, so cleanup must not re-run
  assert.equal(closing, true)
  assert.equal(cleanups, 1)
  finishRestore()
  await first
  assert.equal(cleanups, 1)
})
