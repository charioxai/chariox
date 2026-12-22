import assert from "node:assert/strict"
import { tmpdir } from "node:os"
import test from "node:test"

import {
  draftConfiguration,
  parseSetupOptions,
} from "./deployed-workflow-setup-options.js"
import { LocalIpcError, type LocalIpcClient } from "./ipc.js"
import { openCodeNativePermissionChoice } from "./native-tui/opencode-permission.js"
import {
  requestNativeProviderRunLaunch,
  waitForNativeProviderRunReady,
} from "./native-tui/provider-run-control.js"
import {
  extractDroppedPromptAttachments,
  parsePromptAttachmentPaths,
} from "./prompt-attachments.js"
import { describeCliError, getPollRecoveryDecision } from "./runtime.js"

test("prompt-attachments ignores malformed file:// URLs and NUL paths instead of throwing", () => {
  assert.deepEqual(parsePromptAttachmentPaths("file://remote-host/etc/passwd", tmpdir()), [])
  assert.equal(extractDroppedPromptAttachments("", "file:///bad%ZZ", tmpdir()), null)
  assert.deepEqual(parsePromptAttachmentPaths("/tmp/a\0b.txt", tmpdir()), [])
})

test("runtime describeCliError avoids prototype provider names and getPollRecoveryDecision guards NaN failures", () => {
  const described = describeCliError(new Error("constructor account `acct`: not authenticated"))
  assert.equal(
    described,
    "Constructor is signed out. Choose Sign in in Provider Accounts, then try again.",
  )

  const nanDecision = getPollRecoveryDecision(
    "polling",
    new LocalIpcError("connection lost", "transport_error"),
    Number.NaN,
  )
  assert.equal(nanDecision.retry, false)
  assert.equal(nanDecision.delayMs, 0)

  const zeroDecision = getPollRecoveryDecision(
    "polling",
    new LocalIpcError("connection lost", "transport_error"),
    0,
  )
  assert.equal(zeroDecision.retry, true)
  assert.equal(zeroDecision.delayMs, 250)
})

test("deployed-workflow-setup-options reports trailing unknown flags cleanly and rejects invalid revisions", () => {
  assert.throws(
    () => parseSetupOptions(["--unknown-flag"], { requireDeployment: false, allowTransport: false }),
    /unknown deployments setup option --unknown-flag/,
  )

  assert.throws(
    () => draftConfiguration("ep-1", Number.NaN, {
      slug: "demo",
      mode: "hosted_container",
      transport: "human_http",
      region: "eu-central",
      access: { kind: "current_account" },
      agentApp: false,
      appRoute: "/app/*",
      manipulationLevel: "state_and_overlay",
      replicas: 1,
    }),
    /revision must be a non-negative integer/,
  )
})

test("openCodeNativePermissionChoice handles null bodies and skips blank string fields", () => {
  assert.equal(openCodeNativePermissionChoice(null as never), null)
  assert.equal(openCodeNativePermissionChoice([] as never), null)
  assert.equal(openCodeNativePermissionChoice({ reply: "   ", decision: " deny " }), "deny")
})

test("provider-run-control rejects null launch responses cleanly and clamps 0/NaN pollIntervalMs", async () => {
  const nullClient = {
    send: async () => null,
  } as unknown as LocalIpcClient

  await assert.rejects(
    () => requestNativeProviderRunLaunch(nullClient, {
      sessionId: "s1",
      provider: "codex",
      model: "m1",
      effort: "medium",
      agentId: "a1",
    }),
    /expected ProviderRunLaunchAccepted response/,
  )

  let polls = 0
  const spinClient = {
    send: async () => {
      polls += 1
      return {
        ProviderRun: {
          provider_run: {
            id: "run-1",
            state: "Starting",
          },
        },
      }
    },
  } as unknown as LocalIpcClient

  await assert.rejects(
    () => waitForNativeProviderRunReady(spinClient, "run-1", { timeoutMs: 35, pollIntervalMs: 0 }),
    /timed out waiting for Codex provider run/,
  )
  assert.ok(polls <= 5, `pollIntervalMs=0 must be clamped instead of spinning (saw ${polls} polls in 35ms)`)
})
