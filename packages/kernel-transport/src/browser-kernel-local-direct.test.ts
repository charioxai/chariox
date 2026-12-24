// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  BrowserKernelLocalDirect,
  type OpenLocalSocketInput,
} from "./browser-kernel-local-direct.js"
import { DataChannelSocket, relayStunServers } from "./browser-kernel-data-channel.js"
import { relayMaxMessageBytes } from "./browser-relay-frame-transport.js"
import { localLeaseRenewalMarginMs } from "./browser-kernel-local-lease.js"
import type { OpenBrowserKernelWebSocketInput } from "./browser-kernel-socket-connector.js"
import {
  createRelayKeypair,
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
  type RelayKeypair,
} from "./relay-crypto.js"

/** A 30 s grant is renewed ten seconds before it ends. */
const leaseRenewalDelayMs = 30_000 - localLeaseRenewalMarginMs

const origin = "https://cloud.example.test"

test("automatic local direct without application consent mints a relay grant and admits the data channel with key proofs", async () => {
  const harness = await Harness.create()
  const opened = harness.open()
  await harness.answerGrant()
  const channel = await harness.answerHandshake()
  assert.notEqual(await opened, null)
  assert.equal(harness.connectedKey, harness.kernel.publicKeyBase64)
  assert.equal(harness.direct.status("daemon-1"), "local")
  const proof = JSON.parse(await decryptRelayPayload(
    harness.kernel.privateKey,
    (channel.frames()[0] as { proof: EncryptedRelayPayload }).proof,
  ))
  assert.deepEqual(proof, {
    grant: "grant-1",
    challenge: "challenge-1",
    origin,
    kernel_id: "daemon-1",
    endpoint_epoch: "epoch-1",
  })
  assert.equal(
    (channel.frames()[0] as { proof: EncryptedRelayPayload }).proof.sender_public_key,
    harness.binding.publicKeyBase64,
  )
})

test("an impostor listener cannot answer with the pinned kernel key and blocks local", async () => {
  const harness = await Harness.create()
  const opened = harness.open()
  await harness.answerGrant()
  await harness.answerHandshake({ proofKey: await createRelayKeypair() })
  assert.equal(await opened, null)
  assert.equal(harness.direct.status("daemon-1"), "blocked")
  assert.match(harness.direct.blockedReason("daemon-1") ?? "", /pinned kernel key/)
  // Blocked until the user explicitly retries; no further local probe.
  assert.equal(await harness.open(), null)
  assert.equal(harness.peers.length, 1)
  harness.direct.enable("daemon-1")
  assert.equal(harness.direct.status("daemon-1"), "relay")
})

test("a different kernel behind the channel is a security diagnostic", async () => {
  const harness = await Harness.create()
  const opened = harness.open()
  await harness.answerGrant()
  await harness.answerHandshake({ kernelId: "daemon-2" })
  assert.equal(await opened, null)
  assert.match(harness.direct.blockedReason("daemon-1") ?? "", /not the kernel that issued the grant/)
})

test("kernel refusal and grant errors fall back without blocking", async () => {
  const harness = await Harness.create()
  const opened = harness.open()
  await harness.answerGrant({ error: { code: "local_browser_unavailable", message: "port is unavailable", retryable: false } })
  assert.equal(await opened, null)
  assert.equal(harness.direct.status("daemon-1"), "relay")
  assert.equal(harness.direct.blockedReason("daemon-1"), null)
})

test("no consent or an older kernel never opens a data channel", async () => {
  const harness = await Harness.create()
  harness.direct.disable("daemon-1")
  assert.equal(await harness.open(), null)
  harness.direct.enable("daemon-1")
  assert.equal(await harness.open({ localDaemonProtocolVersion: 923 }), null)
  assert.equal(harness.relaySockets.length, 0)
  assert.equal(harness.peers.length, 0)
})

test("a browser without WebRTC stays on the relay and mints no grant", async () => {
  const harness = await Harness.create({ createDataChannelOffer: undefined })
  assert.equal(await harness.open(), null)
  assert.equal(harness.leaseRequests, 0)
  assert.equal(harness.relaySockets.length, 0)
})

test("an unexpected local close cools down before lifecycle cancellation", async () => {
  const h = await Harness.create()
  const controller = new AbortController()
  const opened = h.open({ signal: controller.signal, onClosed: () => { controller.abort() } })
  await h.answerGrant()
  const socket = await h.answerHandshake()
  await opened
  socket.close()
  assert.equal(controller.signal.aborted, true)
  assert(h.direct.retryDelayMs("daemon-1") > 0)
})

test("a kernel close frame records recovery before retiring the local epoch", async () => {
  const h = await Harness.create()
  const controller = new AbortController()
  let forwarded = 0
  let closed = 0
  const opened = h.open({
    signal: controller.signal,
    onMessage: () => {
      forwarded++
      // The lifecycle retires all admitted lanes synchronously on this frame.
      controller.abort()
    },
    onClosed: () => { closed++ },
  })
  await h.answerGrant()
  const socket = await h.answerHandshake()
  await opened
  socket.receive({ kind: "close", reason: "local browser lease expired" })
  assert.equal(forwarded, 1)
  assert.equal(controller.signal.aborted, true)
  assert.equal(h.direct.status("daemon-1"), "relay")
  assert.equal(h.direct.retryDelayMs("daemon-1"), 2_000, "a link that worked is retried soon")
  // A later WebSocket close cannot start a second cooldown or skip recovery.
  socket.close()
  assert.equal(closed, 1)
  assert.equal(h.direct.retryDelayMs("daemon-1"), 2_000)
  assert.equal(await h.open(), null)
  assert.equal(h.relaySockets.length, 1)
})

test("a kernel that closes the direct link for a hot reload is asked directly again at once, for ten seconds", async () => {
  const h = await Harness.create()
  const controller = new AbortController()
  const opened = h.open({ signal: controller.signal, onMessage: () => { controller.abort() } })
  await h.answerGrant()
  const socket = await h.answerHandshake()
  await opened
  socket.receive({ kind: "close", reason: "daemon shutting down", kernel_reload: true })
  socket.close()
  assert.equal(h.direct.retryDelayMs("daemon-1"), 0)
  // The new program is not on the relay yet: this attempt uses the relay, the next one tries directly again.
  h.now += 250
  const refused = h.open()
  await h.answerGrant({ error: { code: "unavailable", message: "target daemon is not connected", retryable: true } })
  assert.equal(await refused, null)
  assert.equal(h.direct.retryDelayMs("daemon-1"), 250)
  h.now += 250
  const reopened = h.open()
  await h.answerGrant()
  await h.answerHandshake({ channelIndex: 2 })
  assert.notEqual(await reopened, null)
  assert.equal(h.direct.status("daemon-1"), "local")
  // After the window a refused attempt cools down as before: soon, since the direct link has worked.
  h.now += 10_000
  const late = h.open()
  await h.answerGrant({ error: { code: "unavailable", message: "target daemon is not connected", retryable: true } })
  assert.equal(await late, null)
  assert.equal(h.direct.retryDelayMs("daemon-1"), 2_000)
})

test("intentional retirement ignores late kernel close frames without cooling down", async () => {
  const h = await Harness.create()
  const controller = new AbortController()
  let forwarded = 0
  const opened = h.open({ signal: controller.signal, onMessage: () => { forwarded++ } })
  await h.answerGrant()
  const socket = await h.answerHandshake()
  await opened
  socket.receive({ kind: "client_event" })
  assert.equal(h.direct.retryDelayMs("daemon-1"), 0)
  controller.abort()
  socket.receive({ kind: "close", reason: "local browser lease expired" })
  socket.close()
  assert.equal(forwarded, 2)
  assert.equal(h.direct.retryDelayMs("daemon-1"), 0)
})

test("parallel lane failures apply one cooldown period", async () => {
  const h = await Harness.create()
  const first = h.open()
  const second = h.open()
  await h.failPendingGrants(2)
  assert.equal(await first, null)
  assert.equal(await second, null)
  h.now += 31_000
  const retry = h.open()
  await h.failPendingGrants(3)
  assert.equal(await retry, null)
})

test("a renewal retry after a lost response uses a fresh sequence", async () => {
  const h = await Harness.create()
  const opened = h.open()
  await h.answerGrant()
  await h.answerHandshake()
  const carrier = await opened
  assert.notEqual(carrier, null)
  assert.equal(h.leaseRequests, 1)
  h.runTimer(leaseRenewalDelayMs)
  assert.equal((await h.answerRenewal({ error: true })).sequence, 1)
  await waitFor(() => h.timers.length === 1)
  h.runTimer()
  assert.equal((await h.answerRenewal({ nextSequence: 3 })).sequence, 2)
  await waitFor(() => h.timers.length === 1)
  h.runTimer(leaseRenewalDelayMs)
  assert.equal((await h.answerRenewal({ nextSequence: 4 })).sequence, 3)
  assert.equal(carrier!.readyState, WebSocket.OPEN)
})

test("N tabs x M kernels renew with one Cloud lease and one relay lane per tab and kernel per interval", async () => {
  const tabs = 4
  const kernels = 3
  const clientsPerKernel = 3
  const lanes = ["control", "event", "inventory_event"] as const
  const network = await AutoKernelNetwork.create(kernels)
  const directs = await Promise.all(Array.from({ length: tabs }, () => network.tab()))
  const sockets = await Promise.all(directs.flatMap((direct) => network.kernelIds.flatMap((kernelId) =>
    Array.from({ length: clientsPerKernel * lanes.length }, (_, index) => direct.open(network.input(kernelId, lanes[index % lanes.length]!))))))
  assert.equal(sockets.filter((socket) => socket !== null).length, tabs * kernels * clientsPerKernel * lanes.length)
  // Admission: one lease token per tab and kernel however many lanes open.
  assert.equal(network.leaseRequests, tabs * kernels)
  const admission = { leases: network.leaseRequests, relays: network.relayConnections }
  await network.advance(60_000, tabs * kernels)
  const perMinute = { leases: network.leaseRequests - admission.leases, relays: network.relayConnections - admission.relays }
  // One renewal per lease lifetime (every 20 s for a 30 s grant: 3 a minute) for each tab x kernel, never per lane or client. The
  // pre-fix client sent one full Cloud bootstrap per lane every 10 s (216 here) into the proxy-wide 120/min token bucket, and a
  // 10 s renewal interval later still opened 72 relay connections a minute here (T1b); these 36 go to a per-user lease bucket.
  const perLease = 60_000 / leaseRenewalDelayMs
  assert.deepEqual(perMinute, { leases: tabs * kernels * perLease, relays: tabs * kernels * perLease })
  assert.equal(network.renewals, tabs * kernels * clientsPerKernel * lanes.length * perLease)
  assert.ok(sockets.every((socket) => socket?.readyState === WebSocket.OPEN))
})

test("withdrawn consent stops local renewals and closes local sockets", async () => {
  const network = await AutoKernelNetwork.create(1)
  const direct = await network.tab()
  const socket = await direct.open(network.input("daemon-0", "control"))
  direct.disable("daemon-0")
  await network.advance(30_000, 0)
  assert.equal(network.renewals, 0)
  assert.equal(socket?.readyState, WebSocket.CLOSED)
})

test("relay failover never resends a renewal sequence the kernel already applied", async () => {
  const network = await AutoKernelNetwork.create(1)
  const direct = await network.tab()
  const relayUrls = ["wss://relay-a.example", "wss://relay-b.example"]
  const socket = await direct.open(network.input("daemon-0", "control", relayUrls))
  // The first relay delivers the batch to the kernel, then drops before the
  // response; the second relay must carry a fresh sequence.
  network.dropAfterDelivery.add(relayUrls[0]!)
  await network.advance(leaseRenewalDelayMs, 1)
  assert.deepEqual(network.renewalSequences, [1, 2])
  assert.equal(socket?.readyState, WebSocket.OPEN)
  assert.equal(direct.status("daemon-0"), "local")
})

test("a refused renewal closes only the refused lease", async () => {
  const network = await AutoKernelNetwork.create(1)
  const direct = await network.tab()
  const control = await direct.open(network.input("daemon-0", "control"))
  const event = await direct.open(network.input("daemon-0", "event"))
  network.refusedGrants.add("grant-40000")
  await network.advance(leaseRenewalDelayMs, 1)
  assert.equal(control?.readyState, WebSocket.CLOSED)
  assert.equal(event?.readyState, WebSocket.OPEN)
  await network.advance(leaseRenewalDelayMs, 1)
  assert.equal(event?.readyState, WebSocket.OPEN)
})

// T1b (b3, 2026-11-19): every lease renewal is a relay connection, and a hidden staging tab made 135 of them in 10 min.
test("T1b a hidden page renews nothing and opens no direct carrier; shown again, the carrier comes back", async () => {
  const network = await AutoKernelNetwork.create(1)
  const direct = await network.tab()
  const socket = await direct.open(network.input("daemon-0", "control"))
  assert.equal(socket?.readyState, WebSocket.OPEN)
  network.visible = false
  const renewals = network.renewalSequences.length
  await network.advance(leaseRenewalDelayMs, 0)
  assert.equal(network.renewalSequences.length, renewals, "no renewal, so no relay connection, while the page is hidden")
  assert.equal(socket?.readyState, WebSocket.CLOSED, "the direct socket closes and its lane uses the relay")
  assert.equal(await direct.open(network.input("daemon-0", "control")), null, "a hidden page opens no direct carrier")
  network.visible = true
  const logged: string[] = []
  const again = await direct.open({ ...network.input("daemon-0", "control"), logTransport: (_level, event, fields) => { logged.push(`${event} ${JSON.stringify(fields)}`) } })
  assert.notEqual(again, null, `shown again, the direct carrier comes back at once (status ${direct.status("daemon-0")}, retry in ${direct.retryDelayMs("daemon-0")} ms): ${logged.join(" | ")}`)
})

// Row 236 (webperf-r18, review of c#783): a grant's end is written in the kernel's clock. A page whose clock runs ahead saw each fresh
// 30 s grant as nearly over: it renewed every second, and once the end looked past it closed direct sockets the kernel still held.
for (const ahead of [25_000, 31_000]) test(`LEASE-CLOCK a page clock ${ahead / 1000} s ahead of a kernel that states its grants' lifetime renews once per lease interval and keeps its direct sockets`, async () => {
  const network = await AutoKernelNetwork.create(1)
  network.kernelBehindMs = ahead
  network.statesLifetime = true
  const direct = await network.tab()
  const sockets = await Promise.all((["control", "event"] as const).map((lane) => direct.open(network.input(network.kernelIds[0]!, lane))))
  assert.ok(sockets.every((socket) => socket !== null), "admitted")
  const before = network.relayConnections
  await network.advance(60_000, 1)
  assert.equal(network.relayConnections - before, 60_000 / leaseRenewalDelayMs, "one renewal per 20 s, not one a second")
  assert.ok(sockets.every((socket) => socket?.readyState === WebSocket.OPEN), "the kernel's grants never ended: the direct sockets stay open")
})

// c#794 review: a grant can be shorter than 30 s (the kernel bounds it by the caller's identity). The kernel now says how long each grant
// lasts (expires_in_ms); the page renews ten seconds before that, whatever its clock says.
for (const behind of [25_000, -25_000]) test(`LEASE-CLOCK a grant the kernel shortened to 15 s renews before it ends with the page clock ${behind > 0 ? "ahead" : "behind"} by 25 s`, async () => {
  const network = await AutoKernelNetwork.create(1)
  network.kernelBehindMs = behind
  network.grantLifetimeMs = 15_000
  network.statesLifetime = true
  const direct = await network.tab()
  const sockets = await Promise.all((["control", "event"] as const).map((lane) => direct.open(network.input(network.kernelIds[0]!, lane))))
  assert.ok(sockets.every((socket) => socket !== null), "admitted")
  const before = network.relayConnections
  await network.advance(60_000, 1)
  assert.equal(network.relayConnections - before, 60_000 / 5_000, "one renewal ten seconds before each 15 s grant ends")
  assert.ok(sockets.every((socket) => socket?.readyState === WebSocket.OPEN), "no grant ended before its renewal")
})

// c#794 review round 2: kernels before local protocol 1014 (the one Cloud pins today) send no expires_in_ms. Their grant's end, read
// against the page's clock, is all the page has: with the clocks in step a grant shortened to 15 s still renews before it ends.
test("LEASE-CLOCK a kernel that does not state the lifetime: its grant shortened to 15 s renews before it ends with the clocks in step", async () => {
  const network = await AutoKernelNetwork.create(1)
  network.grantLifetimeMs = 15_000
  const direct = await network.tab()
  const sockets = await Promise.all((["control", "event"] as const).map((lane) => direct.open(network.input(network.kernelIds[0]!, lane))))
  assert.ok(sockets.every((socket) => socket !== null), "admitted")
  const before = network.relayConnections
  await network.advance(60_000, 1)
  assert.equal(network.relayConnections - before, 60_000 / 5_000, "one renewal ten seconds before each 15 s grant ends")
  assert.ok(sockets.every((socket) => socket?.readyState === WebSocket.OPEN), "no grant ended before its renewal")
})

/** A fake relay and kernel that admit and renew local sockets automatically. */
class AutoKernelNetwork {
  leaseRequests = 0
  /** Whether the page shows (T1b). */
  visible = true
  relayConnections = 0
  renewals = 0
  readonly renewalSequences: number[] = []
  /** Relays that deliver requests to the kernel, then close before answering. */
  readonly dropAfterDelivery = new Set<string>()
  readonly refusedGrants = new Set<string>()
  /** How far the kernel's clock is behind the page's: the grants' ends it writes are in its own clock. */
  kernelBehindMs = 0
  /** c#794 review: grants the kernel shortens (bounded by the caller's identity) last this long; 0 means the full 30 s. */
  grantLifetimeMs = 0
  /** Whether the kernel states each grant's remaining lifetime (`expires_in_ms`, local protocol 1014); kernels before it do not. */
  statesLifetime = false
  /** The kernel's next acceptable sequence per grant (`leases.rs` `renew_lease`). */
  private readonly expectedSequences = new Map<string, number>()
  // A real epoch time: a grant's end written in a clock behind the page's must still be a plausible time.
  private now = 1_795_000_000_000
  private timers: { at: number; readonly callback: () => void }[] = []
  /** The kernel behind each SDP answer it issued. */
  private readonly answers = new Map<string, string>()
  private offers = 0
  private grants = 0

  private constructor(private readonly kernels: ReadonlyMap<string, RelayKeypair>) {}

  static async create(count: number): Promise<AutoKernelNetwork> {
    const kernels = new Map<string, RelayKeypair>()
    for (let index = 0; index < count; index += 1) kernels.set(`daemon-${index}`, await createRelayKeypair())
    return new AutoKernelNetwork(kernels)
  }

  get kernelIds(): string[] { return [...this.kernels.keys()] }

  async tab(storageMode: "normal" | "absent" | "throwing" = "normal"): Promise<BrowserKernelLocalDirect> {
    const binding = await createRelayKeypair()
    const storage = new Map<string, string>()
    const direct = new BrowserKernelLocalDirect({
      bindingKeypair: async () => binding,
      requestLease: async () => { this.leaseRequests += 1; return { relayToken: "lease-token" } },
      pageVisible: () => this.visible,
      setTimeout: (callback, delayMs) => { const timer = { at: this.now + delayMs, callback }; this.timers.push(timer); return timer as unknown as number },
      clearTimeout: (handle) => { this.timers = this.timers.filter((timer) => timer !== (handle as unknown as (typeof this.timers)[number])) },
      storage: storageMode === "absent" ? null : storageMode === "throwing" ? { getItem: () => { throw new Error("blocked") }, setItem: () => { throw new Error("full") }, removeItem: () => { throw new Error("blocked") } } : { getItem: (key) => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value), removeItem: (key) => storage.delete(key) },
      origin: () => origin,
      nowMs: () => this.now,
      openRelaySocket: async (input) => {
        this.relayConnections += 1
        const kernelId = input.target.daemon_id!
        const kernel = this.kernels.get(kernelId)!
        const socket = new FakeSocket(input.relayUrl)
        socket.onSend = async (payload) => {
          const frame = JSON.parse(payload) as { request_id: string; encrypted_request: EncryptedRelayPayload }
          const request = JSON.parse(await decryptRelayPayload(kernel.privateKey, frame.encrypted_request)) as {
            local_browser_connect?: unknown; local_browser_renew?: { grant: string; sequence: number }
          }
          let body: unknown
          let error: unknown = null
          if (request.local_browser_renew) {
            const { grant, sequence } = request.local_browser_renew
            this.renewals += 1
            this.renewalSequences.push(sequence)
            if (sequence < (this.expectedSequences.get(grant) ?? 1) || this.refusedGrants.has(grant)) {
              error = { code: "local_browser_lease_denied", message: "denied", retryable: false }
            } else {
              this.expectedSequences.set(grant, sequence + 1)
              body = { LocalBrowserLeaseRenewed: { expires_at_ms: this.now - this.kernelBehindMs + (this.grantLifetimeMs || 30_000), ...(this.statesLifetime ? { expires_in_ms: this.grantLifetimeMs || 30_000 } : {}), next_sequence: sequence + 1 } }
            }
            if (this.dropAfterDelivery.has(input.relayUrl)) {
              input.onClosed(socket as unknown as WebSocket, "relay closed", {} as never)
              return
            }
          } else {
            const port = 40_000 + this.grants++
            const answer = `answer-${port}`
            this.answers.set(answer, kernelId)
            body = { LocalBrowserConnectIssued: { answer, grant: `grant-${port}`, kernel_id: kernelId, endpoint_epoch: "epoch", expires_at_ms: this.now - this.kernelBehindMs + (this.grantLifetimeMs || 30_000), ...(this.statesLifetime ? { expires_in_ms: this.grantLifetimeMs || 30_000 } : {}) } }
          }
          input.onMessage(JSON.stringify({ kind: "client_response", request_id: frame.request_id, error,
            encrypted_response: error ? null : await encryptRelayPayloadWithKeypair(frame.encrypted_request.sender_public_key, kernel, JSON.stringify(body)) }))
        }
        input.onConnected(socket as unknown as WebSocket, kernel.publicKeyBase64)
        return socket as unknown as WebSocket
      },
      createDataChannelOffer: async () => {
        const peer = new FakePeer()
        const channel = new FakeChannel()
        const sdp = `offer-${this.offers++}`
        peer.onRemote = ({ sdp: answer }) => {
          const kernelId = this.answers.get(answer!)!
          const kernel = this.kernels.get(kernelId)!
          setTimeout(() => {
            channel.open()
            channel.receive({ kind: "local_challenge", kernel_id: kernelId, endpoint_epoch: "epoch", challenge: `challenge-${answer}` })
          }, 0)
          channel.onFrame = async (frame) => {
            const { proof } = frame as { proof: EncryptedRelayPayload }
            const { grant, challenge } = JSON.parse(await decryptRelayPayload(kernel.privateKey, proof)) as { grant: string; challenge: string }
            channel.receive({ kind: "local_connected", daemon_public_key: kernel.publicKeyBase64,
              proof: await encryptRelayPayloadWithKeypair(proof.sender_public_key, kernel, JSON.stringify({ grant, challenge })) })
          }
        }
        return { peer: peer as unknown as RTCPeerConnection, channel: channel as unknown as RTCDataChannel, sdp }
      },
    })
    for (const kernelId of this.kernels.keys()) direct.enable(kernelId)
    return direct
  }

  input(kernelId: string, lane: OpenLocalSocketInput["lane"], relayUrls = ["wss://relay.example"]): OpenLocalSocketInput {
    return {
      lane, relayUrls, relayToken: "relay-token",
      target: { daemon_id: kernelId }, localDaemonProtocolVersion: 926, attempt: 1,
      targetForLogs: { daemon_id: kernelId }, logTransport: () => {}, onSettled: () => {},
      onConnected: () => {}, onMessage: () => {}, onClosed: () => {},
    }
  }

  /** Advances the clock, waiting after each due timer until all keepers rescheduled. */
  async advance(durationMs: number, keepers: number): Promise<void> {
    const end = this.now + durationMs
    for (let fired = false; ; fired = true) {
      if (fired) await waitFor(() => this.timers.length === keepers)
      const due = this.timers.filter((timer) => timer.at <= end).sort((a, b) => a.at - b.at)
      if (due.length === 0) break
      const at = due[0]!.at
      this.now = at
      const firing = this.timers.filter((timer) => timer.at === at)
      this.timers = this.timers.filter((timer) => timer.at !== at)
      for (const timer of firing) timer.callback()
    }
    this.now = end
  }
}

class Harness {
  now = 1_000
  leaseRequests = 0
  readonly timers: { readonly callback: () => void; readonly delayMs: number }[] = []
  connectedKey: string | null = null
  readonly relaySockets: FakeSocket[] = []
  readonly iceAttempts: RTCIceServer[][] = []
  readonly peers: FakePeer[] = []
  readonly channels: FakeChannel[] = []
  private answeredRelay: FakeSocket | null = null
  private readonly relayInputs: OpenBrowserKernelWebSocketInput[] = []
  readonly direct: BrowserKernelLocalDirect
  private readonly storage = new Map<string, string>()

  private constructor(
    readonly binding: RelayKeypair,
    readonly kernel: RelayKeypair,
    options: Partial<ConstructorParameters<typeof BrowserKernelLocalDirect>[0]> = {},
  ) {
    this.direct = new BrowserKernelLocalDirect({
      bindingKeypair: async () => binding,
      requestLease: async () => { this.leaseRequests += 1; return { relayToken: "lease-token" } },
      setTimeout: (callback, delayMs) => { const timer = { callback, delayMs }; this.timers.push(timer); return timer as unknown as number },
      clearTimeout: (handle) => { const index = this.timers.indexOf(handle as unknown as (typeof this.timers)[number]); if (index >= 0) this.timers.splice(index, 1) },
      storage: {
        getItem: (key) => this.storage.get(key) ?? null,
        setItem: (key, value) => this.storage.set(key, value),
        removeItem: (key) => this.storage.delete(key),
      },
      origin: () => origin,
      nowMs: () => this.now,
      openRelaySocket: async (input) => {
        const socket = new FakeSocket("wss://relay.example")
        this.relaySockets.push(socket)
        this.relayInputs.push(input)
        input.onConnected(socket as unknown as WebSocket, kernel.publicKeyBase64)
        return socket as unknown as WebSocket
      },
      createDataChannelOffer: async (servers) => {
        this.iceAttempts.push([...servers])
        const peer = new FakePeer()
        const channel = new FakeChannel()
        this.peers.push(peer)
        this.channels.push(channel)
        return { peer: peer as unknown as RTCPeerConnection, channel: channel as unknown as RTCDataChannel, sdp: "v=0 offer" }
      },
      ...options,
    })
  }

  reloadedDirect(): BrowserKernelLocalDirect {
    return new BrowserKernelLocalDirect({ bindingKeypair: async () => this.binding,
      storage: { getItem: (key) => this.storage.get(key) ?? null,
        setItem: (key, value) => this.storage.set(key, value), removeItem: (key) => this.storage.delete(key) } })
  }

  static async create(options: Partial<ConstructorParameters<typeof BrowserKernelLocalDirect>[0]> = {}): Promise<Harness> {
    return new Harness(await createRelayKeypair(), await createRelayKeypair(), options)
  }

  open(overrides: Partial<OpenLocalSocketInput> = {}): Promise<WebSocket | null> {
    return this.direct.open({
      lane: "control",
      relayUrls: ["wss://relay.example"],
      relayToken: "relay-token",
      target: { daemon_id: "daemon-1" },
      localDaemonProtocolVersion: 926,
      attempt: 1,
      targetForLogs: { daemon_id: "daemon-1" },
      logTransport: () => {},
      onSettled: () => {},
      onConnected: (_socket, key) => {
        this.connectedKey = key
      },
      onMessage: () => {},
      onClosed: () => {},
      ...overrides,
    })
  }

  /** Runs the single pending lease timer, advancing the clock by its delay. */
  runTimer(expectedDelayMs?: number): void {
    assert.equal(this.timers.length, 1)
    const timer = this.timers.pop()!
    if (expectedDelayMs !== undefined) assert.equal(timer.delayMs, expectedDelayMs)
    this.now += timer.delayMs
    timer.callback()
  }

  async failPendingGrants(count: number): Promise<void> {
    await waitFor(() => this.relaySockets.length === count && this.relaySockets.every(socket => socket.sent.length > 0))
    for (let index = 0; index < this.relaySockets.length; index++) {
      const request = JSON.parse(this.relaySockets[index]!.sent[0]!) as { request_id: string }
      this.relayInputs[index]!.onMessage(JSON.stringify({ kind: "client_response", request_id: request.request_id,
        encrypted_response: null, error: { code: "unavailable", message: "unavailable", retryable: true } }))
    }
  }

  async answerGrant(options: {
    readonly error?: { readonly code: string; readonly message: string; readonly retryable: boolean }
    /** The offer the browser must send and the answer the kernel returns. */
    readonly offer?: string
    readonly answer?: string
  } = {}): Promise<void> {
    await waitFor(() => this.relaySockets.at(-1) !== this.answeredRelay && this.relaySockets.at(-1)?.sent.length === 1)
    const relay = this.relaySockets.at(-1)!
    this.answeredRelay = relay
    const request = JSON.parse(relay.sent[0]!) as {
      readonly request_id: string
      readonly encrypted_request: EncryptedRelayPayload
    }
    assert.equal(request.encrypted_request.sender_public_key, this.binding.publicKeyBase64)
    assert.equal(this.relayInputs.at(-1)!.relayToken, "lease-token")
    assert.deepEqual(
      JSON.parse(await decryptRelayPayload(this.kernel.privateKey, request.encrypted_request)),
      { local_browser_connect: { offer: options.offer ?? "v=0 offer" } },
    )
    const encrypted = options.error ? null : await encryptRelayPayloadWithKeypair(
      this.binding.publicKeyBase64,
      this.kernel,
      JSON.stringify({
        LocalBrowserConnectIssued: {
          answer: options.answer ?? "v=0 answer",
          grant: "grant-1",
          kernel_id: "daemon-1",
          endpoint_epoch: "epoch-1",
          expires_at_ms: this.now + 30_000,
        },
      }),
    )
    this.relayInputs.at(-1)!.onMessage(JSON.stringify({
      kind: "client_response",
      request_id: request.request_id,
      encrypted_response: encrypted,
      error: options.error ?? null,
    }))
  }

  /** Answers the latest relay request as a renewal and returns its sequence. */
  async answerRenewal(options: { readonly error?: boolean; readonly nextSequence?: number }): Promise<{ sequence: number }> {
    await waitFor(() => this.relaySockets.at(-1) !== this.answeredRelay && this.relaySockets.at(-1)?.sent.length === 1)
    const relay = this.relaySockets.at(-1)!
    this.answeredRelay = relay
    const request = JSON.parse(relay.sent[0]!) as { readonly request_id: string; readonly encrypted_request: EncryptedRelayPayload }
    const { local_browser_renew: renew } = JSON.parse(await decryptRelayPayload(this.kernel.privateKey, request.encrypted_request)) as {
      local_browser_renew: { grant: string; sequence: number }
    }
    assert.equal(renew.grant, "grant-1")
    const encrypted = options.error ? null : await encryptRelayPayloadWithKeypair(this.binding.publicKeyBase64, this.kernel,
      JSON.stringify({ LocalBrowserLeaseRenewed: { expires_at_ms: this.now + 30_000, next_sequence: options.nextSequence } }))
    this.relayInputs.at(-1)!.onMessage(JSON.stringify({ kind: "client_response", request_id: request.request_id,
      encrypted_response: encrypted, error: options.error ? { code: "unavailable", message: "lost", retryable: true } : null }))
    return { sequence: renew.sequence }
  }

  async answerHandshake(options: { readonly kernelId?: string; readonly proofKey?: RelayKeypair; readonly channelIndex?: number } = {}): Promise<FakeChannel> {
    const index = options.channelIndex ?? 0
    await waitFor(() => this.peers[index]?.remote != null)
    const channel = this.channels[index]!
    channel.open()
    channel.receive({
      kind: "local_challenge",
      kernel_id: options.kernelId ?? "daemon-1",
      endpoint_epoch: "epoch-1",
      challenge: "challenge-1",
    })
    if (options.kernelId) {
      return channel
    }
    await waitFor(() => channel.frames().length === 1)
    channel.receive({
      kind: "local_connected",
      daemon_public_key: this.kernel.publicKeyBase64,
      proof: await encryptRelayPayloadWithKeypair(
        this.binding.publicKeyBase64,
        options.proofKey ?? this.kernel,
        JSON.stringify({ grant: "grant-1", challenge: "challenge-1" }),
      ),
    })
    return channel
  }
}

class FakeSocket {
  readonly sent: string[] = []
  onSend: ((payload: string) => Promise<void>) | null = null
  readyState: number = WebSocket.CONNECTING
  private readonly handlers = new Map<string, Set<(event: unknown) => void>>()

  constructor(readonly url: string) {}

  addEventListener(type: string, handler: (event: unknown) => void): void {
    const handlers = this.handlers.get(type) ?? new Set()
    handlers.add(handler)
    this.handlers.set(type, handlers)
  }

  removeEventListener(type: string, handler: (event: unknown) => void): void {
    this.handlers.get(type)?.delete(handler)
  }

  send(payload: string): void {
    this.sent.push(payload)
    void this.onSend?.(payload)
  }

  close(): void {
    this.readyState = WebSocket.CLOSED
  }

  emit(type: string, event: unknown): void {
    if (type === "open") this.readyState = WebSocket.OPEN
    for (const handler of [...(this.handlers.get(type) ?? [])]) handler(event)
  }
}

async function waitFor(condition: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 200; attempt += 1) {
    if (condition()) return
    await new Promise((resolve) => setTimeout(resolve, 5))
  }
  assert.fail("condition was not met")
}

for (const mode of ["absent", "throwing"] as const) {
  test(`disabling with ${mode} storage prevents admission and renewal`, async () => {
    const network = await AutoKernelNetwork.create(1)
    const direct = await network.tab(mode)
    const socket = await direct.open(network.input("daemon-0", "control"))
    assert.notEqual(socket, null)
    direct.disable("daemon-0")
    assert.equal(direct.consented("daemon-0"), false)
    assert.equal(await direct.open(network.input("daemon-0", "event")), null)
    await network.advance(30_000, 0)
    assert.equal(network.renewals, 0)
    assert.equal(socket?.readyState, WebSocket.CLOSED)
  })
}




test("the carrier mode is Auto by default, persists per browser and per kernel, and notifies every client", async () => {
  const data = new Map<string, string>()
  const storage = { getItem: (key: string) => data.get(key) ?? null, setItem: (key: string, value: string) => { data.set(key, value) }, removeItem: (key: string) => { data.delete(key) } }
  const make = () => new BrowserKernelLocalDirect({ bindingKeypair: async () => { throw new Error("unused") }, storage })
  const direct = make()
  const changes: Array<[string, boolean]> = []
  direct.onConsentChange((kernel, enabled) => { changes.push([kernel, enabled]) })
  assert.equal(direct.carrierMode("kernel-a"), "auto")
  direct.setCarrierMode("kernel-a", "relay")
  assert.equal(direct.carrierMode("kernel-a"), "relay")
  assert.equal(direct.directOnly("kernel-a"), false)
  direct.setCarrierMode("kernel-a", "direct")
  assert.equal(direct.carrierMode("kernel-a"), "direct")
  assert.equal(direct.consented("kernel-a"), true)
  assert.equal(make().carrierMode("kernel-a"), "direct", "the choice survives a reload")
  assert.equal(make().carrierMode("kernel-b"), "auto", "the choice is per kernel")
  direct.setCarrierMode("kernel-a", "auto")
  assert.equal(make().carrierMode("kernel-a"), "auto")
  assert.deepEqual(changes, [["kernel-a", false], ["kernel-a", true], ["kernel-a", true]])
})

/** A WebRTC peer and channel as the browser exposes them, driven by the test. */
class FakePeer extends EventTarget {
  remote: RTCSessionDescriptionInit | null = null
  connectionState: RTCPeerConnectionState = "new"
  closed = false
  onRemote: ((description: RTCSessionDescriptionInit) => void) | null = null
  async setRemoteDescription(description: RTCSessionDescriptionInit): Promise<void> { this.remote = description; this.onRemote?.(description) }
  close(): void { this.closed = true }
  fail(): void { this.connectionState = "failed"; this.dispatchEvent(new Event("connectionstatechange")) }
}

class FakeChannel extends EventTarget {
  binaryType = "arraybuffer"
  bufferedAmount = 0
  readonly sent: Uint8Array[] = []
  onFrame: ((frame: unknown) => void) | null = null
  send(bytes: Uint8Array): void {
    this.sent.push(bytes.slice())
    if (bytes[0] === 0) void this.onFrame?.(JSON.parse(new TextDecoder().decode(bytes.subarray(1))))
  }
  close(): void { this.dispatchEvent(new Event("close")) }
  open(): void { this.dispatchEvent(new Event("open")) }
  /** Sends a kernel text frame split into fragments of at most `fragment` bytes. */
  receive(frame: unknown, fragment = 16 * 1024): void {
    const bytes = new TextEncoder().encode(JSON.stringify(frame))
    for (let offset = 0; offset < bytes.length; offset += fragment) {
      const chunk = bytes.subarray(offset, offset + fragment)
      const message = new Uint8Array(chunk.length + 1)
      message[0] = offset + fragment < bytes.length ? 1 : 0
      message.set(chunk, 1)
      this.dispatchEvent(new MessageEvent("message", { data: message.buffer }))
    }
  }
  /** The whole text frames the browser sent (single-fragment in these tests). */
  frames(): unknown[] {
    return this.sent.filter(bytes => bytes[0] === 0).map(bytes => JSON.parse(new TextDecoder().decode(bytes.subarray(1))))
  }
}

async function dataChannelHarness(): Promise<{ readonly h: Harness; readonly peer: FakePeer; readonly channel: FakeChannel; readonly iceServers: RTCIceServer[][] }> {
  const peer = new FakePeer()
  const channel = new FakeChannel()
  const iceServers: RTCIceServer[][] = []
  const h = await Harness.create({
    createDataChannelOffer: async (servers) => {
      iceServers.push([...servers])
      return { peer: peer as unknown as RTCPeerConnection, channel: channel as unknown as RTCDataChannel, sdp: "v=0 offer" }
    },
  })
  return { h, peer, channel, iceServers }
}

test("the data-channel offer gathers its public address from the relay host's STUN responder", async () => {
  const { h, iceServers } = await dataChannelHarness()
  void h.open({ localDaemonProtocolVersion: 926 })
  await waitFor(() => iceServers.length === 1)
  assert.deepEqual(iceServers[0], [{ urls: "stun:relay.example:3478" }])
})

test("one STUN server per relay host, IPv6 hosts bracketed", () => {
  assert.deepEqual(relayStunServers(["wss://relay-a.example/", "wss://relay-a.example:8443/x", "wss://[2001:db8::1]/", "not a url"]), [
    { urls: "stun:relay-a.example:3478" }, { urls: "stun:[2001:db8::1]:3478" },
  ])
})

test("a protocol-926 kernel is reached over a WebRTC data channel from a remote browser", async () => {
  const { h, peer, channel } = await dataChannelHarness()
  const opening = h.open({ localDaemonProtocolVersion: 926 })
  await h.answerGrant({ offer: "v=0 offer", answer: "v=0 answer" })
  await waitFor(() => peer.remote !== null)
  assert.deepEqual(peer.remote, { type: "answer", sdp: "v=0 answer" })
  channel.open()
  channel.receive({ kind: "local_challenge", kernel_id: "daemon-1", endpoint_epoch: "epoch-1", challenge: "challenge-1" })
  await waitFor(() => channel.frames().length === 1)
  const connect = channel.frames()[0] as { kind: string; proof: EncryptedRelayPayload }
  assert.equal(connect.kind, "local_connect")
  assert.deepEqual(JSON.parse(await decryptRelayPayload(h.kernel.privateKey, connect.proof)), {
    grant: "grant-1", challenge: "challenge-1", origin, kernel_id: "daemon-1", endpoint_epoch: "epoch-1",
  })
  channel.receive({
    kind: "local_connected",
    daemon_public_key: h.kernel.publicKeyBase64,
    proof: await encryptRelayPayloadWithKeypair(h.binding.publicKeyBase64, h.kernel,
      JSON.stringify({ grant: "grant-1", challenge: "challenge-1" })),
  })
  const socket = await opening
  assert.ok(socket !== null, "the data channel is the lane's carrier")
  assert.equal(h.direct.status("daemon-1"), "local")
  const received: string[] = []
  socket.addEventListener("message", (event) => received.push((event as MessageEvent).data as string))
  const large = { kind: "client_event", subscription_id: "display", event_id: "1", padding: "x".repeat(40_000) }
  channel.receive(large)
  assert.deepEqual(received.map(text => JSON.parse(text)), [large], "fragments are delivered as one frame")
  socket.send(JSON.stringify({ kind: "client_request", request_id: "r1", padding: "y".repeat(20_000) }))
  assert.deepEqual(channel.sent.slice(-2).map(bytes => bytes[0]), [1, 0], "a long frame leaves as MORE then LAST")
})

test("a kernel without the 926 liveness keepalive is not reached over a data channel", async () => {
  const { h, peer } = await dataChannelHarness()
  const opened = await Promise.race([
    h.open({ localDaemonProtocolVersion: 923 }),
    new Promise(resolve => setTimeout(() => resolve("still opening"), 100)),
  ])
  assert.equal(opened, null, "an idle lane would look dead without the kernel's keepalive: the relay carries it")
  assert.equal(peer.remote, null)
})

test("a data channel not connected after 3 s gives way to the relay inside the 5 s budget", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const socket = new DataChannelSocket(new FakePeer() as unknown as RTCPeerConnection, new FakeChannel() as unknown as RTCDataChannel)
  let closed = false
  socket.addEventListener("close", () => { closed = true })
  t.mock.timers.tick(2_999)
  assert.equal(closed, false, "still connecting")
  t.mock.timers.tick(1)
  assert.equal(closed, true, "a symmetric NAT never connects; the lane must reach the relay in time")
})

test("a direct path that goes silent for 2.5 s closes the carrier so the lane moves to the relay", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const channel = new FakeChannel()
  const socket = new DataChannelSocket(new FakePeer() as unknown as RTCPeerConnection, channel as unknown as RTCDataChannel)
  channel.open()
  let closed: string | null = null
  socket.addEventListener("close", (event) => { closed = (event as CloseEvent).reason })
  // The kernel's keepalive arrives every second while the path is alive.
  for (let second = 0; second < 10; second++) {
    channel.dispatchEvent(new MessageEvent("message", { data: new Uint8Array([2]).buffer }))
    t.mock.timers.tick(1_000)
  }
  assert.equal(closed, null, "a quiet but live path stays direct")
  t.mock.timers.tick(1_499)
  assert.equal(closed, null, "2.5 s of silence is not reached yet")
  t.mock.timers.tick(1)
  assert.equal(closed, "direct path silent", "UDP dropped: the lane falls back within the detection budget")
})

test("a response above 8 MiB crosses the data channel whole, as it does over the relay", () => {
  const channel = new FakeChannel()
  const socket = new DataChannelSocket(new FakePeer() as unknown as RTCPeerConnection, channel as unknown as RTCDataChannel)
  channel.open()
  const received: number[] = []
  let closed = false
  socket.addEventListener("message", (event) => received.push(((event as MessageEvent).data as string).length))
  socket.addEventListener("close", () => { closed = true })
  const frame = { kind: "client_response", encrypted_response: "x".repeat(9 * 1024 * 1024) }
  channel.receive(frame, 16 * 1024)
  assert.equal(closed, false, "a healthy direct link is not retired by a large history blob")
  assert.deepEqual(received, [JSON.stringify(frame).length])
})

test("a data channel frame past the relay's message size, base64-wrapped, still closes the carrier", () => {
  const channel = new FakeChannel()
  const socket = new DataChannelSocket(new FakePeer() as unknown as RTCPeerConnection, channel as unknown as RTCDataChannel)
  channel.open()
  let closed = false
  socket.addEventListener("close", () => { closed = true })
  const more = new Uint8Array(16 * 1024 + 1)
  more[0] = 1
  const fragments = Math.ceil((relayMaxMessageBytes / 3) * 4 / (16 * 1024)) + 1024
  for (let index = 0; index < fragments && !closed; index++) channel.dispatchEvent(new MessageEvent("message", { data: more.slice().buffer }))
  assert.equal(closed, true)
})

test("row 252/300 a direct attempt yields to the relay immediately before lease, offer or grant finish", async () => {
  const { h } = await dataChannelHarness()
  let pending = 0
  const opening = h.open({ localDaemonProtocolVersion: 926, onDiscoveryPending: () => { pending++ } })
  assert.equal(pending, 1, "cold open yields to the relay immediately without waiting for directAttemptBudgetMs")
  assert.equal(h.timers.find(timer => timer.delayMs === 3_000), undefined, "no 3 s pre-relay wait timer is armed")
  await waitFor(() => h.relaySockets.at(-1)?.sent.length === 1)
  void opening
})

test("row 252/300 a direct attempt that yielded immediately still completes in parallel", async () => {
  const { h, peer, channel } = await dataChannelHarness()
  let pending = 0
  const opening = h.open({ localDaemonProtocolVersion: 926, onDiscoveryPending: () => { pending++ } })
  assert.equal(pending, 1)
  await h.answerGrant({ offer: "v=0 offer", answer: "v=0 answer" })
  await waitFor(() => peer.remote !== null)
  channel.open()
  channel.receive({ kind: "local_challenge", kernel_id: "daemon-1", endpoint_epoch: "epoch-1", challenge: "challenge-1" })
  await waitFor(() => channel.frames().length === 1)
  channel.receive({
    kind: "local_connected",
    daemon_public_key: h.kernel.publicKeyBase64,
    proof: await encryptRelayPayloadWithKeypair(h.binding.publicKeyBase64, h.kernel,
      JSON.stringify({ grant: "grant-1", challenge: "challenge-1" })),
  })
  assert.ok(await opening)
  assert.equal(pending, 1)
})

async function failDataChannelProbes(count: number): Promise<{ h: Harness; waits: number[] }> {
  const peers: FakePeer[] = []
  const h = await Harness.create({
    createDataChannelOffer: async () => {
      const peer = new FakePeer(); peers.push(peer)
      return { peer: peer as unknown as RTCPeerConnection, channel: new FakeChannel() as unknown as RTCDataChannel, sdp: "v=0 offer" }
    },
  })
  const waits: number[] = []
  for (let attempt = 0; attempt < count; attempt++) {
    const opening = h.open({ localDaemonProtocolVersion: 926 })
    await h.answerGrant({ offer: "v=0 offer", answer: "v=0 answer" })
    await waitFor(() => peers[attempt]?.remote != null)
    peers[attempt]!.fail()
    assert.equal(await opening, null)
    waits.push(h.direct.retryDelayMs("daemon-1"))
    h.now += h.direct.retryDelayMs("daemon-1")
  }
  return { h, waits }
}

test("a data channel that keeps failing is probed again after a doubling wait, up to ten minutes", async () => {
  const { waits } = await failDataChannelProbes(7)
  assert.deepEqual(waits, [30_000, 60_000, 120_000, 240_000, 480_000, 600_000, 600_000])
})

test("a direct link that worked and dropped is retried after 2 s, doubling while the kernel stays away", async () => {
  const h = await Harness.create()
  const opened = h.open()
  await h.answerGrant()
  const socket = await h.answerHandshake()
  assert.notEqual(await opened, null)
  socket.receive({ kind: "close", reason: "local browser lease expired" })
  const waits = [h.direct.retryDelayMs("daemon-1")]
  for (let attempt = 1; attempt <= 2; attempt++) {
    h.now += h.direct.retryDelayMs("daemon-1")
    const retry = h.open()
    await h.answerGrant()
    await waitFor(() => h.peers[attempt]?.remote != null)
    h.peers[attempt]!.fail()
    assert.equal(await retry, null)
    waits.push(h.direct.retryDelayMs("daemon-1"))
  }
  assert.deepEqual(waits, [2_000, 4_000, 8_000])
})

test("a returning kernel or a network change retries a failing data channel at once, then doubles from 30 s again", async () => {
  const peers: FakePeer[] = []
  const failing = await Harness.create({
    createDataChannelOffer: async () => {
      const peer = new FakePeer(); peers.push(peer)
      return { peer: peer as unknown as RTCPeerConnection, channel: new FakeChannel() as unknown as RTCDataChannel, sdp: "v=0 offer" }
    },
  })
  const opening = failing.open({ localDaemonProtocolVersion: 926 })
  await failing.answerGrant({ offer: "v=0 offer", answer: "v=0 answer" })
  await waitFor(() => peers[0]?.remote != null)
  peers[0]!.fail()
  assert.equal(await opening, null)
  assert.equal(failing.direct.retryDelayMs("daemon-1"), 30_000)
  failing.direct.resetCooldowns("another-kernel")
  assert.equal(failing.direct.retryDelayMs("daemon-1"), 30_000, "another kernel's return changes nothing")
  failing.direct.resetCooldowns("daemon-1")
  assert.equal(failing.direct.retryDelayMs("daemon-1"), 0)
  const again = failing.open({ localDaemonProtocolVersion: 926 })
  await failing.answerGrant({ offer: "v=0 offer", answer: "v=0 answer" })
  await waitFor(() => peers[1]?.remote != null)
  peers[1]!.fail()
  assert.equal(await again, null)
  assert.equal(failing.direct.retryDelayMs("daemon-1"), 30_000, "a reset restarts the doubling")
  failing.direct.resetCooldowns()
  assert.equal(failing.direct.retryDelayMs("daemon-1"), 0, "a network change resets every kernel")
})

test("a data channel that cannot connect falls back to the relay and cools down", async () => {
  const { h, peer, channel } = await dataChannelHarness()
  const opening = h.open({ localDaemonProtocolVersion: 926 })
  await h.answerGrant({ offer: "v=0 offer", answer: "v=0 answer" })
  await waitFor(() => peer.remote !== null)
  peer.fail()
  assert.equal(await opening, null)
  assert.equal(peer.closed, true)
  assert.equal(h.direct.status("daemon-1"), "relay")
  assert.ok(h.direct.retryDelayMs("daemon-1") > 0, "the next attempt waits for the cooldown")
  assert.equal(channel.frames().length, 0)
})

test("a silent open data channel arms its handshake timeout via injected timers and aborts cleanly", async () => {
  const peer = new FakePeer()
  const channel = new FakeChannel()
  const h = await Harness.create({
    createDataChannelOffer: async () => ({
      peer: peer as unknown as RTCPeerConnection,
      channel: channel as unknown as RTCDataChannel,
      sdp: "v=0 offer",
    }),
  })
  const opening = h.open({ localDaemonProtocolVersion: 926 })
  await h.answerGrant({ offer: "v=0 offer", answer: "v=0 answer" })
  await waitFor(() => peer.remote !== null)
  channel.open()
  await waitFor(() => h.timers.some((timer) => timer.delayMs === 5_000))
  h.runTimer(5_000)
  assert.equal(await opening, null)
  assert.equal(peer.closed, true)
  assert.equal(h.timers.length, 0)
  assert.ok(h.direct.retryDelayMs("daemon-1") > 0)
})

test("hiding the page or revoking consent mid-handshake drops the direct socket without firing onConnected or cooling down", async () => {
  let visible = true
  let connected = 0
  let closed = 0
  const h = await Harness.create({ pageVisible: () => visible })
  const opening = h.open({
    onConnected: () => { connected++ },
    onClosed: () => { closed++ },
  })
  await h.answerGrant()
  await waitFor(() => h.peers[0]?.remote != null)
  const channel = h.channels[0]!
  channel.open()
  channel.receive({ kind: "local_challenge", kernel_id: "daemon-1", endpoint_epoch: "epoch-1", challenge: "challenge-1" })
  await waitFor(() => channel.frames().length === 1)
  visible = false
  channel.receive({
    kind: "local_connected",
    daemon_public_key: h.kernel.publicKeyBase64,
    proof: await encryptRelayPayloadWithKeypair(
      h.binding.publicKeyBase64,
      h.kernel,
      JSON.stringify({ grant: "grant-1", challenge: "challenge-1" }),
    ),
  })
  assert.equal(await opening, null)
  assert.equal(connected, 0)
  assert.equal(closed, 0)
  assert.equal(h.direct.retryDelayMs("daemon-1"), 0)
  assert.equal(h.peers[0]?.closed, true)
})

test("hiding the page before grant minting creates no peer or relay request", async () => {
  let visible = true
  const h = await Harness.create({ pageVisible: () => visible })
  const opening = h.open()
  visible = false
  assert.equal(await opening, null)
  assert.equal(h.direct.retryDelayMs("daemon-1"), 0)
  assert.equal(h.peers.length, 0)
  assert.equal(h.relaySockets.length, 0)
})

test("hiding the page during grant minting drops the direct offer without cooling down", async () => {
  let visible = true
  const h = await Harness.create({ pageVisible: () => visible })
  const opening = h.open()
  await waitFor(() => h.relaySockets[0]?.sent.length === 1)
  visible = false
  await h.answerGrant()
  assert.equal(await opening, null)
  assert.equal(h.direct.retryDelayMs("daemon-1"), 0)
  assert.equal(h.peers[0]?.closed, true)
})

test("signed browser renewal travels on the open channel and a new lane keeps its shorter deadline", async () => {
  const h = await Harness.create({ requestLease: async () => ({ relayToken: "lease-token", directLease: "signed-proof" }) })
  const received: unknown[] = []
  const open = h.open({ localDaemonProtocolVersion: 1044, onMessage: frame => received.push(frame) })
  await h.answerGrant()
  const channel = await h.answerHandshake()
  const first = await open
  assert.ok(first)
  h.runTimer(leaseRenewalDelayMs)
  await waitFor(() => channel.frames().length === 2 || h.relaySockets.length > 1)
  assert.equal(h.relaySockets.length, 1, "renewal must leave the relay disconnected")
  assert.deepEqual(channel.frames()[1], { kind: "direct_renew", proof: "signed-proof", sequence: 1 })
  channel.receive({ kind: "direct_renewed", next_sequence: 2, expires_at_ms: h.now + 300_000, expires_in_ms: 300_000 })
  await waitFor(() => h.timers.some(timer => timer.delayMs === 290_000))
  assert.deepEqual(received, [])
  const other = h.open({ localDaemonProtocolVersion: 1044 })
  await h.answerGrant()
  await h.answerHandshake({ channelIndex: 1 })
  const second = await other
  assert.ok(second)
  assert.deepEqual(h.timers.map(timer => timer.delayMs), [leaseRenewalDelayMs])
  first.close()
  second.close()
})

test("a signed renewal with the wrong acknowledgement retires only its channel", async () => {
  const h = await Harness.create({ requestLease: async () => ({ relayToken: "lease-token", directLease: "signed-proof" }) })
  const open = h.open({ localDaemonProtocolVersion: 1044 })
  await h.answerGrant()
  const channel = await h.answerHandshake()
  const socket = await open
  assert.ok(socket)
  h.runTimer(leaseRenewalDelayMs)
  await waitFor(() => channel.frames().length === 2)
  channel.receive({ kind: "direct_renewed", next_sequence: 3, expires_at_ms: h.now + 300_000, expires_in_ms: 300_000 })
  await waitFor(() => socket.readyState !== WebSocket.OPEN)
  assert.equal(h.relaySockets.length, 1)
})

test("losing signed renewal authority closes the screen without sending a relay request", async () => {
  let signed = true
  const h = await Harness.create({
    requestLease: async () => ({ relayToken: "lease-token", ...(signed ? { directLease: "signed-proof" } : {}) }),
  })
  const open = h.open({ localDaemonProtocolVersion: 1044 })
  await h.answerGrant()
  await h.answerHandshake()
  const socket = await open
  assert.ok(socket)
  signed = false
  h.runTimer(leaseRenewalDelayMs)
  await waitFor(() => socket.readyState !== WebSocket.OPEN || h.relaySockets.length > 1)
  assert.equal(h.relaySockets.length, 1)
  assert.notEqual(socket.readyState, WebSocket.OPEN)
})

async function screenHarness(t: import("node:test").TestContext) {
  const h: Harness = await Harness.create({
    requestLease: async () => ({
      relayToken: "lease-token", directLease: "renewal",
      directSignal: { url: "https://desk.example/direct/v1/signal", publicKey: h.kernel.publicKeyBase64, admission: "screen-admission", network: "lan" as const },
    }),
  })
  const phases: string[] = []
  t.mock.method(globalThis, "fetch", async (url: string, init: RequestInit) => {
    assert.equal(url, "https://desk.example/direct/v1/signal")
    assert.equal(init.credentials, "omit")
    assert.equal(init.redirect, "error")
    const envelope = JSON.parse(String(init.body))
    assert.equal(envelope.sender_public_key, h.binding.publicKeyBase64)
    const request = JSON.parse(await decryptRelayPayload(h.kernel.privateKey, envelope))
    phases.push(request.ice)
    assert.deepEqual(request, { ice: request.ice, kind: "screen_offer_v1", target: "daemon-1", admission: "screen-admission", offer: "v=0 offer" })
    return Response.json(await encryptRelayPayloadWithKeypair(h.binding.publicKeyBase64, h.kernel, JSON.stringify({
      kind: "screen_answer_v1", offer_nonce: envelope.nonce, LocalBrowserConnectIssued: {
        answer: "v=0 answer", grant: "grant-1", kernel_id: "daemon-1", endpoint_epoch: "epoch-1",
        expires_at_ms: Date.now() + 30_000, expires_in_ms: 30_000,
      },
    })))
  })
  return { h, phases }
}

test("an authorized screen starts on the LAN without any relay traffic", async (t) => {
  const { h, phases } = await screenHarness(t)
  let yielded = false
  const opening = h.open({ localDaemonProtocolVersion: 1045, onDiscoveryPending: () => { yielded = true } })
  await waitFor(() => h.peers[0]?.remote != null || h.relaySockets.length > 0)
  assert.equal(h.relaySockets.length, 0)
  assert.deepEqual(phases, ["host"])
  assert.deepEqual(h.iceAttempts, [[]])
  await h.answerHandshake()
  const socket = await opening
  assert.ok(socket)
  assert.equal(h.connectedKey, h.kernel.publicKeyBase64)
  assert.equal(yielded, false)
  assert.equal(h.relaySockets.length, 0)
  socket.close()
})

test("an insecure signalling URL cannot receive a sealed offer", async (t) => {
  const h: Harness = await Harness.create({
    requestLease: async () => ({
      relayToken: "lease-token", directLease: "renewal",
      directSignal: { url: "http://192.0.2.1/direct/v1/signal", publicKey: h.kernel.publicKeyBase64, admission: "screen-admission", network: "lan" as const },
    }),
  })
  const fetch = t.mock.method(globalThis, "fetch", async () => { throw new Error("unexpected request") })
  assert.equal(await h.open({ localDaemonProtocolVersion: 1045 }), null)
  assert.equal(fetch.mock.callCount(), 0)
  assert.equal(h.direct.status("daemon-1"), "blocked")
  assert.equal(h.relaySockets.length, 0)
  assert.equal(h.peers[0]?.closed, true)
})

test("failed host and STUN paths advance to TURN before relay, retiring each peer", async (t) => {
  const { h, phases } = await screenHarness(t)
  const opening = h.open({
    localDaemonProtocolVersion: 1045,
    iceServers: [{ urls: ["stun:relay.example:3478", "turn:relay.example:3478"], username: "test", credential: "test" }],
  })
  for (const index of [0, 1]) {
    await waitFor(() => h.peers[index]?.remote != null)
    h.peers[index]!.fail()
  }
  await h.answerHandshake({ channelIndex: 2 })
  const socket = await opening
  assert.ok(socket)
  assert.deepEqual(phases, ["host", "stun", "turn"])
  assert.deepEqual(h.iceAttempts, [
    [], [{ urls: "stun:relay.example:3478" }],
    [{ urls: "turn:relay.example:3478", username: "test", credential: "test" }],
  ])
  assert.deepEqual(h.peers.map(peer => peer.closed), [true, true, false])
  assert.equal(h.relaySockets.length, 0)
  socket.close()
})

test("failed admission never advances to another ICE attempt", async (t) => {
  const { h, phases } = await screenHarness(t)
  const opening = h.open({ localDaemonProtocolVersion: 1045 })
  await h.answerHandshake({ kernelId: "different" })
  assert.equal(await opening, null)
  assert.deepEqual(phases, ["host"])
  assert.equal(h.direct.status("daemon-1"), "blocked")
  assert.equal(h.peers[0]?.closed, true)
})

test("retiring a lane during direct signalling prevents any late connection", async (t) => {
  const { h, phases } = await screenHarness(t)
  const controller = new AbortController()
  const opening = h.open({ localDaemonProtocolVersion: 1045, signal: controller.signal })
  await waitFor(() => h.peers[0]?.remote != null)
  controller.abort()
  assert.equal(await opening, null)
  assert.deepEqual(phases, ["host"])
  assert.equal(h.connectedKey, null)
  assert.equal(h.peers[0]?.closed, true)
})

test("row 1523 (#405): repeated speed demotions back off exponentially and reset on network change", () => {
  let now = 1_000
  const direct = new BrowserKernelLocalDirect({
    bindingKeypair: async () => createRelayKeypair(),
    nowMs: () => now,
  })
  direct.demoteForSpeed("daemon-1")
  assert.equal(direct.retryDelayMs("daemon-1"), 15_000)
  now += 15_000
  direct.demoteForSpeed("daemon-1")
  assert.equal(direct.retryDelayMs("daemon-1"), 30_000)
  now += 30_000
  direct.demoteForSpeed("daemon-1")
  assert.equal(direct.retryDelayMs("daemon-1"), 60_000)
  now += 60_000
  direct.demoteForSpeed("daemon-1")
  assert.equal(direct.retryDelayMs("daemon-1"), 120_000)
  // Network change resets backoff back to 15s on next slow demotion.
  direct.resetCooldowns("daemon-1")
  assert.equal(direct.retryDelayMs("daemon-1"), 0)
  direct.demoteForSpeed("daemon-1")
  assert.equal(direct.retryDelayMs("daemon-1"), 15_000)
})
