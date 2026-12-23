import assert from "node:assert/strict"
import { EventEmitter } from "node:events"
import { Writable } from "node:stream"
import test from "node:test"
import type { ChildProcess } from "node:child_process"
import { WebSocketServer } from "ws"
import { createRelayKeypair, RelayClientIdentity } from "./relay-crypto.js"
import { SubAgentsController } from "./sub-agents-controller.js"
import { TerminalLocalDirect } from "./terminal-local-direct.js"
import { TerminalRtcSocket } from "./terminal-rtc-socket.js"
import { stitchPrependedTranscriptHistory } from "./transcript-history-stitching.js"
import { reconcileMountedTranscriptPane, type TranscriptPaneEntry, type TranscriptPaneRenderable } from "./transcript-pane-reconcile.js"

test("stitchPrependedTranscriptHistory handles circular externalObservation and non-string text safely", () => {
  const circular: Record<string, unknown> = { passive_telemetry: false }
  circular.self = circular
  const stitched = stitchPrependedTranscriptHistory(
    [{
      id: 1,
      role: "assistant",
      text: "part-1",
      externalObservation: circular as never,
      historyEntryIndex: 1,
      historyFragmentStart: 0,
      historyFragmentEnd: 6,
      historyTotalChars: 12,
    }],
    [{
      id: 2,
      role: "assistant",
      text: "part-2",
      externalObservation: circular as never,
      historyEntryIndex: 1,
      historyFragmentStart: 6,
      historyFragmentEnd: 12,
      historyTotalChars: 12,
    }],
  )
  assert.equal(stitched.length, 2)
  assert.deepEqual(stitchPrependedTranscriptHistory(null as unknown as never, null as unknown as never), [])
})

test("reconcileMountedTranscriptPane guards non-finite scrollbox metrics without NaN scrollTo", () => {
  const scrolled: Array<{ x: number; y: number }> = []
  const scrollbox = {
    scrollTop: Number.NaN,
    scrollLeft: Number.POSITIVE_INFINITY,
    scrollHeight: Number.NaN,
    height: Number.NaN,
    remove: () => {},
    scrollTo: (pos: { x: number; y: number }) => { scrolled.push(pos) },
    requestRender: () => {},
  }
  const renderables = new Map<number, TranscriptPaneRenderable<TranscriptPaneEntry>>()
  reconcileMountedTranscriptPane({
    scrollbox,
    currentEntries: [],
    nextEntries: [{ id: 1, role: "assistant", text: "hi" }],
    renderables,
    clampScrollTop: (y) => y,
    rebuild: () => { assert.fail("should not rebuild") },
    mountEntry: () => {},
  })
  assert.deepEqual(scrolled, [{ x: 0, y: 0 }])
})

test("SubAgentsController guards NaN rev, negative/NaN card wrapping, and NaN focus moves", () => {
  const controller = new SubAgentsController({
    send: async () => ({}) as never,
    changed: () => {},
    sessionId: () => "s1",
  })
  controller.apply({
    root: "room",
    rev: Number.NaN,
    nodes: [{ agent_id: "a1", parent_agent_id: "room", kernel_id: null, alias: "a1", provider: "p", model: null, depth: 1, state: "running", outcome: null, deadline_ms: null, created_at_ms: 1, needs_user: false }],
    totals: { live: 1, running: 1, needs_user: 0 },
  })
  assert.equal(controller.available, false)

  controller.apply({
    root: "room",
    rev: 1,
    nodes: [
      { agent_id: "a1", parent_agent_id: "room", kernel_id: null, alias: "a1", provider: "p", model: null, depth: 1, state: "running", outcome: null, deadline_ms: null, created_at_ms: 1, needs_user: false },
      { agent_id: "a2", parent_agent_id: "room", kernel_id: null, alias: "a2", provider: "p", model: null, depth: 1, state: "running", outcome: null, deadline_ms: null, created_at_ms: 2, needs_user: false },
    ],
    totals: { live: 2, running: 2, needs_user: 0 },
  })
  controller.openCard()
  controller.moveCard(-5)
  assert.equal(controller.selectedIndex, 1)
  controller.moveCard(Number.NaN)
  assert.equal(controller.selectedIndex, 1)

  controller.chooseRow("a1")
  controller.moveFocus(Number.NaN)
  assert.equal(controller.focusedPanelId, "a1")
})

test("TerminalRtcSocket ignores non-object bridge events and bounds measureRttMs samples", async () => {
  const writes: string[] = []
  const fakeChild = Object.assign(new EventEmitter(), {
    stdin: new Writable({
      write(chunk, _enc, cb) {
        writes.push(chunk.toString("utf8"))
        cb()
      },
    }),
    exitCode: null,
    killed: false,
    kill: () => true,
  }) as unknown as ChildProcess

  const socket = new TerminalRtcSocket(fakeChild)
  assert.doesNotThrow(() => socket.handleBridgeEvent(null as unknown as Record<string, unknown>))
  assert.doesNotThrow(() => socket.handleBridgeEvent([] as unknown as Record<string, unknown>))

  const rttPromise = socket.measureRttMs(Number.NaN, 50)
  socket.handleBridgeEvent({ event: "pong", id: 1, rtt_ms: 12.5 })
  assert.equal(await rttPromise, 12.5)
  assert.equal(writes.length, 1)
  socket.close(1000, "done", Number.NaN)
})

test("TerminalLocalDirect rejects NaN grant expiry and non-object relay frames", async () => {
  const clientIdentity = new RelayClientIdentity(createRelayKeypair().privateKey)
  const kernelIdentity = new RelayClientIdentity(createRelayKeypair().privateKey)
  const wss = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await new Promise<void>((resolve) => wss.once("listening", () => resolve()))
  const address = wss.address()
  assert(address && typeof address === "object")

  let mode: "nan-expiry" | "null-frame" = "nan-expiry"
  wss.on("connection", (ws) => {
    ws.on("message", (raw) => {
      const msg = JSON.parse(String(raw)) as Record<string, unknown>
      if (msg.kind === "client_connect") {
        if (mode === "null-frame") {
          ws.send("null")
          return
        }
        ws.send(JSON.stringify({
          kind: "client_connected",
          daemon_public_key: kernelIdentity.publicKeyBase64,
          target: { daemon_id: "daemon-1" },
        }))
        return
      }
      if (msg.kind === "client_request") {
        // Missing/NaN expires_at_ms serialized as null would have bypassed <= Date.now() if non-number or NaN.
        const body = {
          LocalTerminalConnectIssued: {
            endpoint: "ws://127.0.0.1:65530/v1/browser",
            grant: "g1",
            kernel_id: "daemon-1",
            endpoint_epoch: "e1",
            paired_origin: "http://127.0.0.1:3000",
            expires_at_ms: "not-a-number",
          },
        }
        ws.send(JSON.stringify({
          kind: "client_response",
          request_id: msg.request_id,
          encrypted_response: kernelIdentity.encrypt(clientIdentity.publicKeyBase64, JSON.stringify(body)),
        }))
      }
    })
  })

  try {
    const direct = new TerminalLocalDirect({
      relayUrl: `ws://127.0.0.1:${address.port}`,
      token: () => "tok",
      target: { daemon_id: "daemon-1" },
      identity: clientIdentity,
      eligible: () => true,
      retryCarrier: () => {},
    })
    assert.equal(await direct.open(kernelIdentity.publicKeyBase64), null)
    direct.close()

    mode = "null-frame"
    const directNull = new TerminalLocalDirect({
      relayUrl: `ws://127.0.0.1:${address.port}`,
      token: () => "tok",
      target: { daemon_id: "daemon-1" },
      identity: clientIdentity,
      eligible: () => true,
      retryCarrier: () => {},
    })
    assert.equal(await directNull.open(kernelIdentity.publicKeyBase64), null)
    directNull.close()
  } finally {
    await new Promise<void>((resolve) => wss.close(() => resolve()))
  }
})
