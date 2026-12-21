// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { BrowserKernelClient, type BrowserKernelBootstrap } from "./browser-kernel-client.js"
import { BrowserKernelLocalDirect } from "./browser-kernel-local-direct.js"
import {
  createRelayKeypair,
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
} from "./relay-crypto.js"

type RecordedCommand = {
  readonly carrier: "relay" | "direct"
  readonly commandId: string
  readonly kind: string
  readonly request: Record<string, unknown>
}

class FakePeer extends EventTarget {
  remote: RTCSessionDescriptionInit | null = null
  connectionState: RTCPeerConnectionState = "new"
  closed = false
  onRemote: ((description: RTCSessionDescriptionInit) => void) | null = null
  async setRemoteDescription(description: RTCSessionDescriptionInit): Promise<void> {
    this.remote = description
    this.onRemote?.(description)
  }
  close(): void { this.closed = true }
  fail(): void {
    this.connectionState = "failed"
    this.dispatchEvent(new Event("connectionstatechange"))
  }
}

class FakeChannel extends EventTarget {
  binaryType = "arraybuffer"
  bufferedAmount = 0
  onFrame: ((frame: Record<string, unknown>) => void | Promise<void>) | null = null
  private parts: Uint8Array[] = []

  send(bytes: Uint8Array): void {
    const kind = bytes[0]
    if (kind === 2) { this.dispatchEvent(new MessageEvent("message", { data: new Uint8Array([3]).buffer })); return }
    if (kind === 3) return
    this.parts.push(bytes.slice(1))
    if (kind === 1) return
    const total = this.parts.reduce((sum, part) => sum + part.length, 0)
    const whole = new Uint8Array(total)
    let offset = 0
    for (const part of this.parts) { whole.set(part, offset); offset += part.length }
    this.parts = []
    void this.onFrame?.(JSON.parse(new TextDecoder().decode(whole)) as Record<string, unknown>)
  }

  open(): void { this.dispatchEvent(new Event("open")) }
  close(): void { this.dispatchEvent(new Event("close")) }

  receive(frame: unknown): void {
    const bytes = new TextEncoder().encode(JSON.stringify(frame))
    const message = new Uint8Array(bytes.length + 1)
    message[0] = 0
    message.set(bytes, 1)
    this.dispatchEvent(new MessageEvent("message", { data: message.buffer }))
  }
}

class FakeRelayWebSocket extends EventTarget {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSING = 2
  static readonly CLOSED = 3
  readonly CONNECTING = 0
  readonly OPEN = 1
  readonly CLOSING = 2
  readonly CLOSED = 3
  binaryType: BinaryType = "arraybuffer"
  readyState = FakeRelayWebSocket.CONNECTING
  readonly openedAtMs = performance.now()
  readonly sent: string[] = []
  private readonly closeCode = 1000

  constructor(
    readonly url: string,
    _protocols?: string | string[],
    private readonly onFrame?: (socket: FakeRelayWebSocket, frame: Record<string, unknown>) => void | Promise<void>,
  ) {
    super()
    queueMicrotask(() => {
      if (this.readyState !== FakeRelayWebSocket.CONNECTING) return
      this.readyState = FakeRelayWebSocket.OPEN
      this.dispatchEvent(new Event("open"))
    })
  }

  send(data: string): void {
    if (this.readyState !== FakeRelayWebSocket.OPEN) throw new Error("socket is not open")
    this.sent.push(data)
    void this.onFrame?.(this, JSON.parse(data) as Record<string, unknown>)
  }

  receive(frame: unknown): void {
    if (this.readyState !== FakeRelayWebSocket.OPEN) return
    this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(frame) }))
  }

  close(code = this.closeCode, reason = ""): void {
    if (this.readyState === FakeRelayWebSocket.CLOSED) return
    this.readyState = FakeRelayWebSocket.CLOSED
    const event = Object.assign(new Event("close"), { code, reason, wasClean: code === 1000 })
    this.dispatchEvent(event)
  }
}

type ColdOpenHarnessOptions = {
  readonly requestLease?: () => Promise<{ readonly relayToken: string }>
  readonly beforeOffer?: () => Promise<void>
  readonly beforeDirectOpen?: () => Promise<void>
  readonly grantError?: { readonly code: string; readonly message: string; readonly retryable: boolean } | null
  readonly grantDelayMs?: number
  readonly holdRequestKind?: string
  readonly holdRelayConnect?: () => Promise<void>
}

async function createColdOpenHarness(
  t: test.TestContext,
  options: ColdOpenHarnessOptions = {},
) {
  const kernel = await createRelayKeypair()
  const binding = await createRelayKeypair()
  const trafficSockets: FakeRelayWebSocket[] = []
  const grantSockets: FakeRelayWebSocket[] = []
  const peers: FakePeer[] = []
  const channels: FakeChannel[] = []
  const commands: RecordedCommand[] = []
  let leaseCalls = 0
  let offerCalls = 0
  let grantSeq = 0
  const heldReplies: Array<() => void> = []

  const answerEnvelope = async (
    carrier: "relay" | "direct",
    requestId: string,
    encrypted: EncryptedRelayPayload,
    sendReply: (frame: unknown) => void,
  ) => {
    const plaintext = JSON.parse(await decryptRelayPayload(kernel.privateKey, encrypted)) as
      | { readonly command_id: string; readonly request: Record<string, unknown> }
      | { readonly local_browser_connect?: { readonly offer: string }; readonly local_browser_renew?: { readonly grant: string; readonly sequence: number } }
    if ("local_browser_connect" in plaintext && plaintext.local_browser_connect) {
      if (options.grantDelayMs) await new Promise((resolve) => setTimeout(resolve, options.grantDelayMs))
      if (options.grantError) {
        sendReply({ kind: "client_response", request_id: requestId, encrypted_response: null, error: options.grantError })
        return
      }
      const grantId = `grant-${++grantSeq}`
      const answer = `answer-${grantId}`
      const body = {
        LocalBrowserConnectIssued: {
          answer,
          grant: grantId,
          kernel_id: "daemon-1",
          endpoint_epoch: "epoch-1",
          expires_at_ms: Date.now() + 30_000,
          expires_in_ms: 30_000,
        },
      }
      sendReply({
        kind: "client_response",
        request_id: requestId,
        error: null,
        encrypted_response: await encryptRelayPayloadWithKeypair(encrypted.sender_public_key, kernel, JSON.stringify(body)),
      })
      return
    }
    if ("local_browser_renew" in plaintext && plaintext.local_browser_renew) {
      const body = {
        LocalBrowserLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000,
          expires_in_ms: 30_000,
          next_sequence: plaintext.local_browser_renew.sequence + 1,
        },
      }
      sendReply({
        kind: "client_response",
        request_id: requestId,
        error: null,
        encrypted_response: await encryptRelayPayloadWithKeypair(encrypted.sender_public_key, kernel, JSON.stringify(body)),
      })
      return
    }
    if ("GetDaemonHealth" in plaintext) {
      sendReply({
        kind: "client_response",
        request_id: requestId,
        error: null,
        encrypted_response: await encryptRelayPayloadWithKeypair(encrypted.sender_public_key, kernel, JSON.stringify({ DaemonHealth: { ok: true } })),
      })
      return
    }
    const envelope = plaintext as { readonly command_id: string; readonly request: Record<string, unknown> }
    const kind = Object.keys(envelope.request)[0] ?? "unknown"
    commands.push({ carrier, commandId: envelope.command_id, kind, request: envelope.request })
    const reply = async () => {
      const body = kind === "AttachSessionView"
        ? { SessionViewAttached: { session_id: "s1", transcript: [{ text: "first transcript line" }] } }
        : kind === "SubmitPrompt"
          ? { PromptSubmitted: { accepted: true } }
          : kind === "ListSessions"
            ? { SessionsListed: { sessions: [{ id: "s1" }] } }
            : { Ok: true }
      sendReply({
        kind: "client_response",
        request_id: requestId,
        error: null,
        encrypted_response: await encryptRelayPayloadWithKeypair(encrypted.sender_public_key, kernel, JSON.stringify(body)),
      })
    }
    if (options.holdRequestKind === kind) {
      heldReplies.push(() => { void reply() })
      return
    }
    await reply()
  }

  const OriginalWebSocket = globalThis.WebSocket
  class PatchedWebSocket extends FakeRelayWebSocket {
    constructor(url: string, protocols?: string | string[]) {
      super(url, protocols, async (socket, frame) => {
        if (frame.kind === "client_connect") {
          const isLease = frame.auth_token === "lease-token"
          if (isLease) grantSockets.push(socket)
          else {
            trafficSockets.push(socket)
            if (options.holdRelayConnect) await options.holdRelayConnect()
          }
          socket.receive({
            kind: "client_connected",
            target: frame.target,
            daemon_public_key: kernel.publicKeyBase64,
          })
          return
        }
        if (frame.kind === "client_subscribe") {
          socket.receive({
            kind: "client_response",
            request_id: frame.request_id,
            error: null,
            encrypted_response: await encryptRelayPayloadWithKeypair(
              String(frame.client_public_key),
              kernel,
              JSON.stringify({ subscribed: true }),
            ),
          })
          return
        }
        if (frame.kind === "client_request") {
          await answerEnvelope(
            "relay",
            String(frame.request_id),
            frame.encrypted_request as EncryptedRelayPayload,
            (reply) => socket.receive(reply),
          )
        }
      })
    }
  }
  globalThis.WebSocket = PatchedWebSocket as unknown as typeof WebSocket
  t.after(() => { globalThis.WebSocket = OriginalWebSocket })

  const direct = new BrowserKernelLocalDirect({
    bindingKeypair: async () => binding,
    requestLease: async () => {
      leaseCalls += 1
      if (options.requestLease) return options.requestLease()
      return { relayToken: "lease-token" }
    },
    storage: null,
    origin: () => "https://cloud.example.test",
    pageVisible: () => true,
    setTimeout: (callback, delayMs) => {
      const handle = setTimeout(callback, delayMs)
      handle.unref?.()
      return handle
    },
    createDataChannelOffer: async () => {
      offerCalls += 1
      if (options.beforeOffer) await options.beforeOffer()
      const peer = new FakePeer()
      const channel = new FakeChannel()
      peers.push(peer)
      channels.push(channel)
      peer.onRemote = ({ sdp: answer }) => {
        const grantId = String(answer).replace(/^answer-/, "")
        const challenge = `challenge-${grantId}`
        void Promise.resolve(options.beforeDirectOpen?.()).then(() => {
          setTimeout(() => {
            if (peer.closed) return
            channel.open()
            channel.receive({
              kind: "local_challenge",
              kernel_id: "daemon-1",
              endpoint_epoch: "epoch-1",
              challenge,
            })
          }, 0)
        })
        channel.onFrame = async (frame) => {
          if (frame.kind === "local_connect") {
            const proof = frame.proof as EncryptedRelayPayload
            const parsed = JSON.parse(await decryptRelayPayload(kernel.privateKey, proof)) as { grant: string; challenge: string }
            channel.receive({
              kind: "local_connected",
              daemon_public_key: kernel.publicKeyBase64,
              proof: await encryptRelayPayloadWithKeypair(
                proof.sender_public_key,
                kernel,
                JSON.stringify({ grant: parsed.grant, challenge: parsed.challenge }),
              ),
            })
            return
          }
          if (frame.kind === "client_subscribe") {
            channel.receive({
              kind: "client_response",
              request_id: frame.request_id,
              error: null,
              encrypted_response: await encryptRelayPayloadWithKeypair(
                String(frame.client_public_key),
                kernel,
                JSON.stringify({ subscribed: true }),
              ),
            })
            return
          }
          if (frame.kind === "client_request") {
            await answerEnvelope(
              "direct",
              String(frame.request_id),
              frame.encrypted_request as EncryptedRelayPayload,
              (reply) => channel.receive(reply),
            )
          }
        }
      }
      return { peer: peer as unknown as RTCPeerConnection, channel: channel as unknown as RTCDataChannel, sdp: `offer-${offerCalls}` }
    },
  })

  const bootstrap: BrowserKernelBootstrap = {
    relayUrl: "wss://relay.example.test/socket",
    relayToken: "traffic-token",
    relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
    localConnectionAvailable: true,
    target: {
      kernelRef: "daemon-1",
      daemonId: "daemon-1",
      name: "local",
      status: "online",
      localDaemonProtocolVersion: 1016,
    },
  }
  const client = new BrowserKernelClient(bootstrap, {
    relayKeypair: async () => binding,
    localDirect: direct,
  })
  t.after(async () => { await client.close() })

  return {
    client,
    direct,
    trafficSockets,
    grantSockets,
    peers,
    channels,
    commands,
    heldReplies,
    get leaseCalls() { return leaseCalls },
    get offerCalls() { return offerCalls },
  }
}

async function waitFor(condition: () => boolean, timeoutMs = 2_000, message = "condition timed out"): Promise<void> {
  const deadline = performance.now() + timeoutMs
  while (performance.now() < deadline) {
    if (condition()) return
    await new Promise((resolve) => setTimeout(resolve, 10))
  }
  assert.fail(message)
}

test("row 252/300 (a): cold open with slow or unanswered direct offer/STUN opens relay and delivers first transcript immediately", async (t) => {
  let releaseOffer!: () => void
  const offerGate = new Promise<void>((resolve) => { releaseOffer = resolve })
  t.after(() => releaseOffer())

  const h = await createColdOpenHarness(t, {
    beforeOffer: () => offerGate,
  })

  const startedAt = performance.now()
  const firstTranscript = await Promise.race([
    h.client.send<{ SessionViewAttached?: { transcript?: Array<{ text: string }> } }>({ AttachSessionView: { session_id: "s1" } }),
    new Promise<never>((_, reject) => setTimeout(() => reject(new Error("cold open stalled waiting for direct setup / directAttemptBudgetMs")), 400)),
  ])
  const elapsedMs = performance.now() - startedAt

  assert.equal(firstTranscript.SessionViewAttached?.transcript?.[0]?.text, "first transcript line")
  assert.ok(elapsedMs < 400, `expected immediate relay delivery, got ${elapsedMs.toFixed(1)} ms`)
  assert.equal(h.trafficSockets.length, 1, "relay traffic socket opened immediately")
  assert.equal(h.client.localConnectionStatus(), "relay")
  assert.equal(h.commands.length, 1)
  assert.equal(h.commands[0]?.carrier, "relay")
  await waitFor(() => h.leaseCalls === 1 && h.offerCalls === 1, 500, "direct attempt should run in parallel")
})

test("row 252/300 (b): cold open delivers first request over relay immediately then promotes to direct without duplicate sends or lost in-flight replies", async (t) => {
  let releaseDirect!: () => void
  const directGate = new Promise<void>((resolve) => { releaseDirect = resolve })
  t.after(() => releaseDirect())

  const h = await createColdOpenHarness(t, {
    beforeDirectOpen: () => directGate,
    holdRequestKind: "SubmitPrompt",
  })

  // 1. Cold open: first request arrives immediately over relay while direct is still pending.
  const first = await Promise.race([
    h.client.send<{ SessionViewAttached?: { session_id: string } }>({ AttachSessionView: { session_id: "s1" } }),
    new Promise<never>((_, reject) => setTimeout(() => reject(new Error("cold open waited on direct setup")), 400)),
  ])
  assert.equal(first.SessionViewAttached?.session_id, "s1")
  assert.equal(h.client.localConnectionStatus(), "relay")
  assert.equal(h.commands[0]?.carrier, "relay")

  // 2. Start a non-portable in-flight command over relay, then allow direct channel to open.
  const inFlight = h.client.send<{ PromptSubmitted?: { accepted: boolean } }>({ SubmitPrompt: { session_id: "s1", prompt: "once" } })
  await waitFor(() => h.heldReplies.length === 1, 500, "in-flight prompt should reach kernel over relay")
  releaseDirect()

  // Allow direct probe to complete and localRetry's first 100ms tick to observe the in-flight prompt.
  await new Promise((resolve) => setTimeout(resolve, 200))
  assert.equal(h.client.localConnectionStatus(), "relay", "in-flight non-portable prompt keeps relay until settled")

  // Release the held reply: it must resolve cleanly without loss or duplication.
  h.heldReplies.shift()!()
  const promptReply = await inFlight
  assert.equal(promptReply.PromptSubmitted?.accepted, true)

  // 3. Once idle, the link automatically promotes to the direct carrier.
  await waitFor(() => h.client.localConnectionStatus() === "local", 2_500, "link should promote to direct carrier")

  // 4. Subsequent traffic travels over the direct carrier.
  const listed = await h.client.send<{ SessionsListed?: { sessions: Array<{ id: string }> } }>({ ListSessions: null })
  assert.equal(listed.SessionsListed?.sessions[0]?.id, "s1")
  assert.equal(h.commands.at(-1)?.carrier, "direct")

  // 5. Zero duplicate sends across relay + direct.
  const commandIds = h.commands.map((command) => command.commandId)
  assert.equal(new Set(commandIds).size, commandIds.length, "no command may be sent twice during or after upgrade")
  assert.deepEqual(
    h.commands.map((command) => [command.kind, command.carrier]),
    [
      ["AttachSessionView", "relay"],
      ["SubmitPrompt", "relay"],
      ["ListSessions", "direct"],
    ],
  )

  // 6. Direct failure/close cleanly falls back to relay without breaking the session.
  const activePeer = h.peers.find((peer) => !peer.closed)
  assert.ok(activePeer, "an active direct peer exists")
  activePeer.fail()
  await waitFor(() => h.client.localConnectionStatus() === "relay", 1_000, "direct failure must fall back to relay")
  const afterFallback = await h.client.send<{ SessionsListed?: { sessions: Array<{ id: string }> } }>({ ListSessions: null })
  assert.equal(afterFallback.SessionsListed?.sessions[0]?.id, "s1")
  assert.equal(h.commands.at(-1)?.carrier, "relay")
})

test("row 252/300 (c): kernel without direct port or refused lease opens relay with zero delay and stays cleanly on relay", async (t) => {
  // Subcase 1: lease request slowly refused
  {
    const h = await createColdOpenHarness(t, {
      requestLease: async () => {
        await new Promise((resolve) => setTimeout(resolve, 600))
        throw new Error("local lease unavailable")
      },
    })
    const startedAt = performance.now()
    const reply = await Promise.race([
      h.client.send<{ AttachSessionView?: unknown; SessionViewAttached?: { session_id: string } }>({ AttachSessionView: { session_id: "s1" } }),
      new Promise<never>((_, reject) => setTimeout(() => reject(new Error("relay waited on slow lease refusal")), 300)),
    ])
    assert.equal(reply.SessionViewAttached?.session_id, "s1")
    assert.ok(performance.now() - startedAt < 300, "relay opened without waiting for lease refusal")
    assert.equal(h.client.localConnectionStatus(), "relay")
    await h.client.close()
  }

  // Subcase 2: kernel without direct port refuses local_browser_connect
  {
    const h = await createColdOpenHarness(t, {
      grantDelayMs: 600,
      grantError: { code: "local_browser_unavailable", message: "direct port unavailable", retryable: false },
    })
    const startedAt = performance.now()
    const reply = await Promise.race([
      h.client.send<{ SessionViewAttached?: { session_id: string } }>({ AttachSessionView: { session_id: "s1" } }),
      new Promise<never>((_, reject) => setTimeout(() => reject(new Error("relay waited on kernel grant refusal")), 300)),
    ])
    assert.equal(reply.SessionViewAttached?.session_id, "s1")
    assert.ok(performance.now() - startedAt < 300, "relay opened without waiting for kernel grant refusal")
    assert.equal(h.client.localConnectionStatus(), "relay")
    assert.equal(h.direct.blockedReason("daemon-1"), null)
  }
})

test("row 252/300 (d): direct-only mode still waits for direct without opening relay, and already-direct epochs add event lane directly", async (t) => {
  const h = await createColdOpenHarness(t)
  h.direct.setCarrierMode("daemon-1", "direct")

  const first = await h.client.send<{ SessionViewAttached?: { session_id: string } }>({ AttachSessionView: { session_id: "s1" } })
  assert.equal(first.SessionViewAttached?.session_id, "s1")
  assert.equal(h.trafficSockets.length, 0, "direct-only mode must never open a relay traffic socket")
  assert.equal(h.client.localConnectionStatus(), "local")
  assert.equal(h.commands[0]?.carrier, "direct")

  // Adding the event lane on an already-direct epoch stays on direct without retiring control.
  await h.client.subscribeToKernelEvents("s1", "att-1")
  assert.equal(h.trafficSockets.length, 0, "event lane joins existing direct epoch without opening relay")
  assert.equal(h.client.localConnectionStatus(), "local")
})

test("row 252/300 (e): concurrent cold open of control and event opens both over relay immediately with one parallel direct probe, and upgrades even when direct finishes before slow relay", async (t) => {
  // Subcase 1: concurrent control + event cold open launches only one background direct probe
  {
    let releaseOffer!: () => void
    const offerGate = new Promise<void>((resolve) => { releaseOffer = resolve })
    t.after(() => releaseOffer())
    const h = await createColdOpenHarness(t, { beforeOffer: () => offerGate })
    const [first] = await Promise.race([
      Promise.all([
        h.client.send<{ SessionViewAttached?: { session_id: string } }>({ AttachSessionView: { session_id: "s1" } }),
        h.client.subscribeToKernelEvents("s1", "att-1"),
      ]),
      new Promise<never>((_, reject) => setTimeout(() => reject(new Error("concurrent cold open stalled on direct")), 400)),
    ])
    assert.equal(first.SessionViewAttached?.session_id, "s1")
    assert.equal(h.trafficSockets.length, 2, "both control and event opened over relay immediately")
    await waitFor(() => h.offerCalls === 1, 300)
    await new Promise((resolve) => setTimeout(resolve, 30))
    assert.equal(h.offerCalls, 1, "concurrent cold-open lanes share one background direct probe")
    releaseOffer()
    await waitFor(() => h.client.localConnectionStatus() === "local", 2_000, "both lanes promote to direct")
    await h.client.close()
  }

  // Subcase 2: direct probe finishes BEFORE slow relay connects (must not abort relay, must upgrade after relay connects)
  {
    let releaseRelay!: () => void
    const relayGate = new Promise<void>((resolve) => { releaseRelay = resolve })
    t.after(() => releaseRelay())
    const h = await createColdOpenHarness(t, { holdRelayConnect: () => relayGate })
    const firstPromise = h.client.send<{ SessionViewAttached?: { session_id: string } }>({ AttachSessionView: { session_id: "s1" } })
    await waitFor(() => h.direct.status("daemon-1") === "local", 1_000, "parallel direct probe finishes while relay is still connecting")
    await new Promise((resolve) => setTimeout(resolve, 150))
    assert.equal(h.trafficSockets.length, 1, "relay connect was not aborted while in flight")
    releaseRelay()
    const first = await firstPromise
    assert.equal(first.SessionViewAttached?.session_id, "s1")
    await waitFor(() => h.client.localConnectionStatus() === "local", 2_000, "promotes to direct after relay finishes opening")
  }
})
