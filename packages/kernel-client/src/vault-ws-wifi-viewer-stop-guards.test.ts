import assert from "node:assert/strict"
import { EventEmitter } from "node:events"
import test from "node:test"
import type { IncomingMessage } from "node:http"
import type WebSocket from "ws"
import { createDefaultShellContext, parseShellCommand } from "./shell-core.js"
import { executeStopCommand } from "./shell-stop-command.js"
import { buildHostedCloudViewUrl, scopedSliceViewerTarget } from "./slice-screen-viewer.js"
import { parseVaultUnlockDurationArgument, vaultUnlockDefaultFromStatus } from "./vault-unlock-duration.js"
import { KernelRequestLifetime, waitForKernelRequestReplay } from "./websocket-request-lifetime.js"
import { kernelUpgradeRejectionHandler } from "./websocket-upgrade-rejection.js"
import { mergeWifiNetworksInOrder, wifiPanelRows } from "./wifi-panel.js"

test("vaultUnlockDefaultFromStatus enforces own-property plain records and safe integer minutes", () => {
  assert.equal(parseVaultUnlockDurationArgument(123 as unknown as string), null)
  const inherited = Object.create({
    CredentialVaultStatus: { unlock: { default: { kind: "once" } } },
  })
  assert.throws(() => vaultUnlockDefaultFromStatus(inherited), /did not say/)
  assert.throws(
    () => vaultUnlockDefaultFromStatus({
      CredentialVaultStatus: { unlock: { default: { kind: "minutes", minutes: Number.MAX_SAFE_INTEGER + 10 } } },
    }),
    /did not say/,
  )
  assert.throws(
    () => vaultUnlockDefaultFromStatus({
      CredentialVaultStatus: { unlock: { default: ["once"] } },
    }),
    /did not say/,
  )
  assert.deepEqual(
    vaultUnlockDefaultFromStatus({
      CredentialVaultStatus: { unlock: { default: { kind: "minutes", minutes: 90 } } },
    }),
    { kind: "minutes", minutes: 90 },
  )
})

test("waitForKernelRequestReplay clamps non-finite, negative, and oversized delays without ERR_OUT_OF_RANGE", async () => {
  const lifetime = new KernelRequestLifetime()
  const signal = lifetime.capture()
  await waitForKernelRequestReplay(Number.NaN, signal)
  await waitForKernelRequestReplay(-50, signal)
  await waitForKernelRequestReplay(Number.POSITIVE_INFINITY, signal)

  const hugeLifetime = new KernelRequestLifetime()
  const hugeSignal = hugeLifetime.capture()
  const waiting = waitForKernelRequestReplay(1e15, hugeSignal)
  hugeLifetime.retire("closing")
  await assert.rejects(waiting, /closing/)
})

test("kernelUpgradeRejectionHandler ignores post-finish and non-text chunks and bounds 401 body", () => {
  const rejected: Array<{ message: string; auth: boolean }> = []
  let destroyed = 0
  let terminated = 0
  const socket = { terminate: () => { terminated += 1 } } as unknown as WebSocket
  const response = Object.assign(new EventEmitter(), {
    statusCode: 401,
    setEncoding: () => response,
    destroy: () => { destroyed += 1 },
  }) as unknown as IncomingMessage
  const handler = kernelUpgradeRejectionHandler(socket, (message, auth) => {
    rejected.push({ message, auth })
  })
  handler({}, response)
  response.emit("data", 42)
  response.emit("data", Buffer.from("A".repeat(4096), "utf8"))
  response.emit("data", "B".repeat(5000))
  response.emit("data", "C".repeat(100))
  response.emit("end")

  assert.equal(rejected.length, 1)
  assert.equal(rejected[0]?.auth, true)
  assert.equal(rejected[0]?.message.length, 8192)
  assert.equal(rejected[0]?.message.startsWith("A".repeat(4096) + "B".repeat(4096)), true)
  assert.equal(destroyed, 1)
  assert.equal(terminated, 1)
})

test("buildHostedCloudViewUrl rejects unsafe schemes, credentials, and delimiter injection", () => {
  assert.throws(
    () => buildHostedCloudViewUrl("ftp://cloud.test/api", { sessionId: "s", agentId: "a", sliceId: "sl" }),
    /http or https/,
  )
  assert.throws(
    () => buildHostedCloudViewUrl("file:///etc/passwd", { sessionId: "s", agentId: "a", sliceId: "sl" }),
    /http or https/,
  )
  assert.throws(
    () => buildHostedCloudViewUrl("https://user:pass@cloud.test/api", { sessionId: "s", agentId: "a", sliceId: "sl" }),
    /without credentials/,
  )
  assert.throws(
    () => buildHostedCloudViewUrl("https://cloud.test/api", { sessionId: "s:evil", agentId: "a", sliceId: "sl" }),
    /Invalid hosted Cloud view sessionId/,
  )
  assert.throws(
    () => buildHostedCloudViewUrl("https://cloud.test/api", { sessionId: "s", agentId: "a\nb", sliceId: "sl" }),
    /Invalid hosted Cloud view agentId/,
  )
  assert.deepEqual(
    scopedSliceViewerTarget({
      sessionId: "s1",
      attachmentId: "att1",
      agentId: "a1",
      sliceId: "   ",
      binding: { session_id: "s1", slice_id: "   ", bound_at_ms: 1 } as never,
    }),
    { target: null, error: "Selkies slice screen requires a slice id" },
  )
})

test("wifiPanelRows and mergeWifiNetworksInOrder clamp strength and survive non-array inputs", () => {
  assert.deepEqual(mergeWifiNetworksInOrder(null as unknown as string[], null as unknown as never), [])
  const rows = wifiPanelRows(
    ["Home", 42 as unknown as string],
    [
      null as unknown as never,
      { ssid: "Home", strength: Number.NaN, security: "password", connected: false, saved: true },
      { ssid: "Guest", strength: 145.6, security: "open", connected: true, saved: false },
      { ssid: "Weak", strength: -12, security: "enterprise", connected: false, saved: false },
    ],
    null,
  )
  assert.deepEqual(rows.map((r) => [r.ssid, r.caption]), [
    ["Guest", "Connected · Open · 100%"],
    ["Home", "Saved · Password · 0%"],
    ["Weak", "Enterprise · Setup unavailable · 0%"],
  ])
})

test("executeStopCommand rejects inherited response variants and malformed payloads", async () => {
  const context = {
    ...createDefaultShellContext({ workspace: "/repo", worktree: "/repo" }),
    sessionId: "room",
    attachmentId: "terminal",
    agentId: "agent",
  }
  const inheritedNothing = Object.create({ NothingToStop: { session_id: "room" } })
  await assert.rejects(
    executeStopCommand(parseShellCommand("stop"), context, {
      client: { send: async () => inheritedNothing },
    }),
    /expected PromptCancelled/,
  )
  await assert.rejects(
    executeStopCommand(parseShellCommand("stop work w1 1"), context, {
      client: { send: async () => ({ AgentWorkUpdated: { session_id: "room", work: {} } }) },
    }),
    /malformed AgentWorkUpdated/,
  )
  await assert.rejects(
    executeStopCommand(parseShellCommand("stop"), context, {
      client: { send: async () => ({ PromptCancelled: {} }) },
    }),
    /malformed PromptCancelled/,
  )
})
