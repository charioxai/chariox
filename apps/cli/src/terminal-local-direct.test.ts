// MP-08/MP-11: real Node sockets, supplementary to the built TUI live drill.
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"
import { once } from "node:events"
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { WebSocket, WebSocketServer } from "ws"
import { RelayClientIdentity } from "@chariox/kernel-client/ipc"
import { createECDH } from "node:crypto"
import { LocalIpcClient } from "./ipc.js"

// The production relay crypto class is exported by ipc; generate runtime-only
// identities for this fixture, never read a linked provider profile.
const identity = () => { const ec = createECDH("prime256v1"); ec.generateKeys(); return new RelayClientIdentity(ec.getPrivateKey()) }

type Fixture = { client: LocalIpcClient; origins: string[]; grants: number; admitted: number; directCloses: number
  directForeignFrames: number; renewals: number; leaseRenewals: number; expiredRelayConnects: number }

// Mirrors the kernel and relay seams: the direct session closes on any frame
// that is not a client request, and the relay refuses an expired bearer.
async function fixture(t: TestContext, token: (thumbprint: string) => string, protocolVersion = 520): Promise<Fixture> {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-direct-"))
  const previous = process.env.CHARIOX_HOME
  process.env.CHARIOX_HOME = root
  const daemon = identity(); const terminal = identity()
  const local = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  const relay = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await Promise.all([once(local, "listening"), once(relay, "listening")])
  const address = local.address(); const relayAddress = relay.address()
  assert(address && typeof address !== "string" && relayAddress && typeof relayAddress !== "string")
  const relayUrl = `ws://127.0.0.1:${relayAddress.port}`
  const registry = join(root, "kernels", "active"); mkdirSync(registry, { recursive: true })
  writeFileSync(join(registry, "kernel.json"), JSON.stringify({ schema_version: 1, kernel_id: "home-1",
    machine_id: "machine-1", host: "127.0.0.1", port: address.port, heartbeat_at_ms: Date.now(), local_daemon_protocol_version: protocolVersion }))
  const state = { origins: [] as string[], grants: 0, admitted: 0, directCloses: 0, directForeignFrames: 0,
    renewals: 0, leaseRenewals: 0, expiredRelayConnects: 0 }
  const answer = (socket: WebSocket, frame: { request_id: string; encrypted_request: never }) => {
    const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
    const body = parsed.request ?? parsed
    let response: unknown = { Sessions: [] }
    if (body.RelayStatus !== undefined) response = { RelayStatus: { status: { capabilities: ["terminal_relay_authorization_renewal_v1"] } } }
    else if (body.IssueCloudRelayClientToken) { state.renewals++; response = { CloudRelayClientTokenIssued: { profile: {}, token: { relay_url: relayUrl, relay_token: token(terminal.publicKeyThumbprint) } } } }
    else if (body.local_terminal_connect) { state.grants++; response = { LocalTerminalConnectIssued: {
      endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant", kernel_id: "home-1",
      endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } } }
    else if (body.local_terminal_renew) { state.leaseRenewals++; response = { LocalTerminalLeaseRenewed: {
      expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } } }
    socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket, request) => {
    state.origins.push(String(request.headers.origin))
    socket.on("close", () => { state.directCloses++ })
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "challenge" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        const proof = JSON.parse(daemon.decrypt(frame.proof, terminal.publicKeyBase64))
        assert.equal(proof.origin, "https://cloud.example.test"); assert.equal(proof.grant, "grant")
        state.admitted++
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant", challenge: "challenge" })) }))
      } else if (frame.kind === "client_request") answer(socket, frame)
      else { state.directForeignFrames++; socket.close() }
    })
  })
  relay.on("connection", socket => socket.on("message", data => {
    const frame = JSON.parse(String(data))
    if (frame.kind === "client_connect") {
      const exp = JSON.parse(Buffer.from(String(frame.token).split(".")[1] ?? "", "base64url").toString("utf8") || "{}").exp
      if (Number.isFinite(exp) && exp * 1000 <= Date.now()) {
        state.expiredRelayConnects++
        socket.send(JSON.stringify({ kind: "close", reason: "relay token has expired" })); socket.close(); return
      }
      socket.send(JSON.stringify({ kind: "client_connected", target: frame.target, daemon_public_key: daemon.publicKeyBase64 }))
    } else if (frame.kind === "client_request") answer(socket, frame)
  }))
  const client = new LocalIpcClient(relayUrl, { relayAuthToken: token(terminal.publicKeyThumbprint), targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 0 })
  t.after(async () => {
    await client.close()
    for (const server of [local, relay]) { for (const socket of server.clients) socket.terminate(); await new Promise<void>(resolve => server.close(() => resolve())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })
  return Object.assign(state, { client })
}

test("MP-08 detached and native clients send the paired Origin in Node and compiled Bun transport", async (t) => {
  const state = await fixture(t, () => "fixture")
  assert.deepEqual(await state.client.send({ ListSessions: {} }), { Sessions: [] })
  assert.equal(state.grants, 1, "must request the explicit short terminal lease")
  assert.equal(state.admitted, 1, "must use authenticated direct transport automatically")
  assert.deepEqual(state.origins, ["https://cloud.example.test"])
})

test("MP-08/MP-10/MP-11 main 491 without terminal direct support stays on relay", async (t) => {
  const state = await fixture(t, () => "fixture", 491)
  assert.deepEqual(await state.client.send({ ListSessions: {} }), { Sessions: [] })
  assert.equal(state.grants, 0, "older main must not receive branch-only direct requests")
  assert.equal(state.admitted, 0)
  assert.equal(state.client.isLocalDirectTransport(), false)
})

test("MP-08/MP-11 relay authorization renewal keeps the direct carrier and its relay-renewed lease", async (t) => {
  const token = (thumbprint: string) => "synthetic." + Buffer.from(JSON.stringify({ sub: "terminal", client_id: "terminal", subject_kind: "client",
    realm_id: "realm", account_id: "account", user_id: "owner", public_key_thumbprint: thumbprint,
    allowed_actions: ["client.connect", "packet.route"], allowed_targets: ["home-1"], exp: (Date.now() + 1_500) / 1000 })).toString("base64url") + ".signature"
  const state = await fixture(t, token)
  assert.deepEqual(await state.client.send({ ListSessions: {} }), { Sessions: [] })
  assert.equal(state.client.isLocalDirectTransport(), true)
  // Several short grant expiries, then the first 10-second direct lease renewal.
  await sleep(11_500)
  assert.ok(state.renewals >= 2, "the bound terminal identity must renew before expiry")
  assert.equal(state.directForeignFrames, 0, "relay re-authentication must never be written to a direct socket")
  assert.equal(state.directCloses, 0, "renewal must not retire the healthy direct carrier")
  assert.ok(state.leaseRenewals >= 1, "the direct lease must renew over the relay")
  assert.equal(state.expiredRelayConnects, 0, "direct lease renewal must use the renewed relay identity")
  assert.equal(state.client.isLocalDirectTransport(), true)
  assert.deepEqual(await state.client.send({ ListSessions: {} }), { Sessions: [] })
})

test("voluntary speed demotion admits relay first, drains in-flight requests, and keeps direct on relay refusal", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-demote-"))
  const previous = process.env.CHARIOX_HOME
  process.env.CHARIOX_HOME = root
  const daemon = identity(); const terminal = identity()
  const local = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  const relay = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await Promise.all([once(local, "listening"), once(relay, "listening")])
  const address = local.address(); const relayAddress = relay.address()
  assert(address && typeof address !== "string" && relayAddress && typeof relayAddress !== "string")
  const relayUrl = `ws://127.0.0.1:${relayAddress.port}`
  const registry = join(root, "kernels", "active"); mkdirSync(registry, { recursive: true })
  writeFileSync(join(registry, "kernel.json"), JSON.stringify({ schema_version: 1, kernel_id: "home-1",
    machine_id: "machine-1", host: "127.0.0.1", port: address.port, heartbeat_at_ms: Date.now(), local_daemon_protocol_version: 1080 }))

  let refuseRelay = false
  let releaseDelayed: (() => void) | null = null
  let directCloses = 0
  let relayAdmissions = 0
  const reply = (socket: WebSocket, frame: { request_id: string; encrypted_request: never }, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    socket.on("close", () => { directCloses++ })
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "c" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant", challenge: "c" })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.GetDaemonHealth !== undefined) {
          releaseDelayed = () => reply(socket, frame, { DaemonHealth: { ok: true } })
        } else {
          reply(socket, frame, { Sessions: [] })
        }
      }
    })
  })
  relay.on("connection", (socket) => socket.on("message", (data) => {
    const frame = JSON.parse(String(data))
    if (frame.kind === "client_connect") {
      if (refuseRelay) {
        socket.send(JSON.stringify({ kind: "close", reason: "relay busy" })); socket.close(); return
      }
      relayAdmissions++
      socket.send(JSON.stringify({ kind: "client_connected", target: frame.target, daemon_public_key: daemon.publicKeyBase64 }))
    } else if (frame.kind === "client_request") {
      const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
      const body = parsed.request ?? parsed
      if (body.local_terminal_connect) {
        reply(socket, frame, { LocalTerminalConnectIssued: {
          endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant", kernel_id: "home-1",
          endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
      } else {
        reply(socket, frame, { Sessions: ["via-relay"] })
      }
    }
  }))

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 0 })
  t.after(async () => {
    await client.close()
    for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: [] })
  assert.equal(client.isLocalDirectTransport(), true)

  const directSocket = (client as unknown as { controlWebsocket: WebSocket }).controlWebsocket
  const demote = (client as unknown as { voluntaryDemoteToRelay(s: WebSocket): Promise<void> }).voluntaryDemoteToRelay.bind(client)

  // 1. If relay admission fails during demotion, direct MUST remain open and serving.
  refuseRelay = true
  await demote(directSocket)
  assert.equal(client.isLocalDirectTransport(), true)
  assert.equal(directCloses, 0)

  // 2. With an in-flight command on direct, demotion opens relay FIRST, waits for
  // the in-flight command to finish on direct, then swaps to relay and closes direct.
  refuseRelay = false
  const admissionsBefore = relayAdmissions
  const inflight = client.send({ GetDaemonHealth: null })
  while (!releaseDelayed) await sleep(10)
  const demotePromise = demote(directSocket)
  await sleep(120)
  assert.ok(relayAdmissions > admissionsBefore, "replacement relay must be admitted before closing direct")
  assert.equal(directCloses, 0, "direct must stay open while in-flight command is pending")
  releaseDelayed!()
  assert.deepEqual(await inflight, { DaemonHealth: { ok: true } })
  await demotePromise
  assert.equal(client.isLocalDirectTransport(), false)
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["via-relay"] })
})

test("cooldown expiry probes in background without tearing down working relay lanes", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-cooldown-"))
  const previous = process.env.CHARIOX_HOME
  process.env.CHARIOX_HOME = root
  const daemon = identity(); const terminal = identity()
  const relay = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await once(relay, "listening")
  const relayAddress = relay.address()
  assert(relayAddress && typeof relayAddress !== "string")
  const relayUrl = `ws://127.0.0.1:${relayAddress.port}`
  // Point registry at a closed port so direct always fails
  const registry = join(root, "kernels", "active"); mkdirSync(registry, { recursive: true })
  writeFileSync(join(registry, "kernel.json"), JSON.stringify({ schema_version: 1, kernel_id: "home-1",
    machine_id: "machine-1", host: "127.0.0.1", port: 1, heartbeat_at_ms: Date.now(), local_daemon_protocol_version: 1080 }))

  let relayControlCloses = 0
  relay.on("connection", (socket) => {
    socket.on("close", () => { relayControlCloses++ })
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "client_connect") {
        socket.send(JSON.stringify({ kind: "client_connected", target: frame.target, daemon_public_key: daemon.publicKeyBase64 }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.local_terminal_connect) {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id,
            error: { code: "unavailable", message: "blocked", retryable: true }, encrypted_response: null }))
        } else {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, error: null,
            encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ Sessions: [] })) }))
        }
      }
    })
  })

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 0 })
  t.after(async () => {
    await client.close()
    for (const c of relay.clients) c.terminate()
    await new Promise<void>(r => relay.close(() => r()))
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: [] })
  assert.equal(client.isLocalDirectTransport(), false)
  const controlBefore = (client as unknown as { controlWebsocket: WebSocket }).controlWebsocket
  const closesAfterConnect = relayControlCloses

  // Simulate cooldown expiry & retryCarrier with nothing staged
  const tld = (client as unknown as { terminalLocalDirect: { input: { retryCarrier(): void; onCooldownExpired(): void } } }).terminalLocalDirect
  tld.input.retryCarrier()
  tld.input.onCooldownExpired()
  await sleep(100)

  assert.equal((client as unknown as { controlWebsocket: WebSocket }).controlWebsocket, controlBefore,
    "working relay control socket must never be replaced when no direct replacement is staged")
  assert.equal(relayControlCloses, closesAfterConnect)
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: [] })
})

test("stalled relay replacement upgrade timeout keeps CLI and direct carrier alive", async (t) => {
  const net = await import("node:net")
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-stalled-upgrade-"))
  const previous = process.env.CHARIOX_HOME
  process.env.CHARIOX_HOME = root
  const daemon = identity(); const terminal = identity()
  const relay = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  const direct = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  const stalledSockets = new Set<import("node:net").Socket>()
  const stalledServer = net.createServer((sock) => {
    stalledSockets.add(sock)
    sock.on("close", () => stalledSockets.delete(sock))
    // Intentionally accept TCP and never answer the HTTP WebSocket upgrade.
  })
  await Promise.all([
    once(relay, "listening"),
    once(direct, "listening"),
    new Promise<void>(r => stalledServer.listen(0, "127.0.0.1", r)),
  ])
  const relayAddress = relay.address(); const directAddress = direct.address()
  const stalledAddress = stalledServer.address()
  assert(relayAddress && typeof relayAddress !== "string")
  assert(directAddress && typeof directAddress !== "string")
  assert(stalledAddress && typeof stalledAddress !== "string")
  const relayUrl = `ws://127.0.0.1:${relayAddress.port}`
  const stalledUrl = `ws://127.0.0.1:${stalledAddress.port}`
  const directUrl = `ws://127.0.0.1:${directAddress.port}/v1/browser`
  const registry = join(root, "kernels", "active"); mkdirSync(registry, { recursive: true })
  writeFileSync(join(registry, "kernel.json"), JSON.stringify({ schema_version: 1, kernel_id: "home-1",
    machine_id: "machine-1", host: "127.0.0.1", port: directAddress.port, heartbeat_at_ms: Date.now(), local_daemon_protocol_version: 1080 }))

  let grantSeq = 0
  relay.on("connection", (socket) => {
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "client_connect") {
        socket.send(JSON.stringify({ kind: "client_connected", target: frame.target, daemon_public_key: daemon.publicKeyBase64 }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.local_terminal_connect) {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, error: null,
            encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ LocalTerminalConnectIssued: {
              endpoint: directUrl, grant: "grant-stalled", kernel_id: "home-1", endpoint_epoch: "ep-1",
              paired_origin: "http://127.0.0.1:43118", expires_at_ms: Date.now() + 30_000 } })) }))
        } else {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, error: null,
            encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ Sessions: ["via-relay"] })) }))
        }
      }
    })
  })
  let directCloses = 0
  direct.on("connection", (socket) => {
    socket.on("close", () => { directCloses++ })
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "ep-1", challenge: "c" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant-stalled", challenge: "c" })) }))
      } else if (frame.kind === "client_request") {
        socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, error: null,
          encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ Sessions: ["direct-still-alive"] })) }))
      }
    })
  })

  const uncaught: unknown[] = []
  const onUncaught = (err: unknown) => { uncaught.push(err) }
  process.on("uncaughtException", onUncaught)

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 0 })
  t.after(async () => {
    process.off("uncaughtException", onUncaught)
    await client.close()
    for (const s of stalledSockets) s.destroy()
    for (const c of relay.clients) c.terminate()
    for (const c of direct.clients) c.terminate()
    await Promise.all([
      new Promise<void>(r => relay.close(() => r())),
      new Promise<void>(r => direct.close(() => r())),
      new Promise<void>(r => stalledServer.close(() => r())),
    ])
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-still-alive"] })
  assert.equal(client.isLocalDirectTransport(), true)

  // Point the relay URL at the stalled TCP server and shorten the handshake timeout so
  // terminate() fires while ws is still mid-upgrade.
  const internals = client as unknown as {
    socketPath: string
    relayReplacementHandshakeTimeoutMs: number
    controlWebsocket: WebSocket
    voluntaryDemoteToRelay(s: WebSocket): Promise<void>
  }
  internals.socketPath = stalledUrl
  internals.relayReplacementHandshakeTimeoutMs = 120
  const directSocket = internals.controlWebsocket

  await internals.voluntaryDemoteToRelay(directSocket)
  await sleep(100)

  assert.deepEqual(uncaught, [], "stalled replacement upgrade timeout must not emit uncaught error")
  assert.equal(directCloses, 0, "healthy direct carrier must stay open after replacement timeout")
  assert.equal(client.isLocalDirectTransport(), true)
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-still-alive"] })
})

test("admitted replacement relay socket error during pending direct drain keeps CLI and direct carrier alive", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-drain-err-"))
  const previous = process.env.CHARIOX_HOME
  process.env.CHARIOX_HOME = root
  const daemon = identity(); const terminal = identity()
  const local = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  const relay = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await Promise.all([once(local, "listening"), once(relay, "listening")])
  const address = local.address(); const relayAddress = relay.address()
  assert(address && typeof address !== "string" && relayAddress && typeof relayAddress !== "string")
  const relayUrl = `ws://127.0.0.1:${relayAddress.port}`
  const registry = join(root, "kernels", "active"); mkdirSync(registry, { recursive: true })
  writeFileSync(join(registry, "kernel.json"), JSON.stringify({ schema_version: 1, kernel_id: "home-1",
    machine_id: "machine-1", host: "127.0.0.1", port: address.port, heartbeat_at_ms: Date.now(), local_daemon_protocol_version: 1080 }))

  let releaseDelayed: (() => void) | null = null
  let directCloses = 0
  const reply = (socket: WebSocket, frame: { request_id: string }, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    socket.on("close", () => { directCloses++ })
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "c" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant", challenge: "c" })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.GetDaemonHealth !== undefined) {
          releaseDelayed = () => reply(socket, frame, { DaemonHealth: { ok: true } })
        } else {
          reply(socket, frame, { Sessions: ["direct-healthy"] })
        }
      }
    })
  })
  relay.on("connection", (socket) => socket.on("message", (data) => {
    const frame = JSON.parse(String(data))
    if (frame.kind === "client_connect") {
      socket.send(JSON.stringify({ kind: "client_connected", target: frame.target, daemon_public_key: daemon.publicKeyBase64 }))
    } else if (frame.kind === "client_request") {
      const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
      const body = parsed.request ?? parsed
      if (body.local_terminal_connect) {
        reply(socket, frame, { LocalTerminalConnectIssued: {
          endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant", kernel_id: "home-1",
          endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
      } else {
        reply(socket, frame, { Sessions: ["via-relay"] })
      }
    }
  }))

  const uncaught: unknown[] = []
  const onUncaught = (err: unknown) => { uncaught.push(err) }
  process.on("uncaughtException", onUncaught)

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 0 })
  t.after(async () => {
    process.off("uncaughtException", onUncaught)
    await client.close()
    for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-healthy"] })
  assert.equal(client.isLocalDirectTransport(), true)

  const internals = client as unknown as {
    controlWebsocket: WebSocket
    openAuthenticatedRelayReplacement(expectedKey: string): Promise<{ socket: WebSocket; relayFrames: unknown; failed(): boolean; detachStandbyError(): void }>
    voluntaryDemoteToRelay(s: WebSocket): Promise<void>
  }
  const origOpenReplacement = internals.openAuthenticatedRelayReplacement.bind(client)
  let admittedReplacement: WebSocket | null = null
  internals.openAuthenticatedRelayReplacement = async (expectedKey: string) => {
    const res = await origOpenReplacement(expectedKey)
    admittedReplacement = res.socket
    return res
  }

  // Start an in-flight request on direct so voluntaryDemoteToRelay enters the drain loop.
  const inflight = client.send({ GetDaemonHealth: null })
  while (!releaseDelayed) await sleep(10)

  const directSocket = internals.controlWebsocket
  const demotePromise = internals.voluntaryDemoteToRelay(directSocket)
  while (!admittedReplacement) await sleep(10)

  // Emit an error on the admitted replacement relay socket DURING the drain window!
  admittedReplacement.emit("error", new Error("replacement connection reset during drain"))
  await demotePromise

  // Direct must remain healthy and complete the pending request with zero uncaught exceptions.
  assert.deepEqual(uncaught, [], "replacement error during drain must not emit uncaught error")
  assert.equal(directCloses, 0, "healthy direct carrier must stay open when replacement errors during drain")
  assert.equal(client.isLocalDirectTransport(), true)
  releaseDelayed!()
  assert.deepEqual(await inflight, { DaemonHealth: { ok: true } })
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-healthy"] })
})

test("CLI rotates a TURN-backed direct carrier make-before-break when lease renewal receives fresh ICE credentials", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-turn-rotate-"))
  const previous = process.env.CHARIOX_HOME
  process.env.CHARIOX_HOME = root
  const daemon = identity(); const terminal = identity()
  const local = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  const relay = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await Promise.all([once(local, "listening"), once(relay, "listening")])
  const address = local.address(); const relayAddress = relay.address()
  assert(address && typeof address !== "string" && relayAddress && typeof relayAddress !== "string")
  const relayUrl = `ws://127.0.0.1:${relayAddress.port}`
  const registry = join(root, "kernels", "active"); mkdirSync(registry, { recursive: true })
  writeFileSync(join(registry, "kernel.json"), JSON.stringify({ schema_version: 1, kernel_id: "home-1",
    machine_id: "machine-1", host: "127.0.0.1", port: address.port, heartbeat_at_ms: Date.now(), local_daemon_protocol_version: 1080 }))

  let directSeq = 0
  let directCloses = 0
  const reply = (socket: WebSocket, frame: { request_id: string }, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    const connId = ++directSeq
    socket.on("close", () => { directCloses++ })
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: `c-${connId}` }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: `grant-${connId}`, challenge: `c-${connId}` })) }))
      } else if (frame.kind === "client_request") {
        reply(socket, frame, { Sessions: [`direct-conn-${connId}`] })
      }
    })
  })
  let connectSeq = 0
  let freshIceExpiry = Date.now() + 600_000
  relay.on("connection", (socket) => socket.on("message", (data) => {
    const frame = JSON.parse(String(data))
    if (frame.kind === "client_connect") {
      connectSeq++
      socket.send(JSON.stringify({
        kind: "client_connected",
        target: frame.target,
        daemon_public_key: daemon.publicKeyBase64,
        ice_servers: [{
          urls: ["turn:127.0.0.1:3478?transport=udp"],
          username: `u-${connectSeq}`,
          credential: `c-${connectSeq}`,
          expires_at_ms: freshIceExpiry,
        }],
      }))
    } else if (frame.kind === "client_request") {
      const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
      const body = parsed.request ?? parsed
      if (body.local_terminal_connect) {
        reply(socket, frame, { LocalTerminalConnectIssued: {
          endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: `grant-${directSeq + 1}`, kernel_id: "home-1",
          endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
      } else if (body.local_terminal_renew) {
        reply(socket, frame, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
      } else {
        reply(socket, frame, { Sessions: ["via-relay"] })
      }
    }
  }))

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 0 })
  t.after(async () => {
    await client.close()
    for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-conn-1"] })
  assert.equal(client.isLocalDirectTransport(), true)

  const tld = (client as unknown as {
    terminalLocalDirect: {
      leases: Set<{ rtcSocket: unknown; turnExpiresAtMs: number | null; socket: WebSocket }>
      latestIceServers: Array<{ username?: string; expires_at_ms?: number }>
      renew(retrying: boolean): Promise<void>
    }
  }).terminalLocalDirect
  const firstLease = [...tld.leases][0]!
  const firstSocket = firstLease.socket
  // Mark active lease as TURN-backed with credential nearing expiry (30s left < 60s rotation lead).
  firstLease.rtcSocket = { measureRttMs: async () => 5 }
  firstLease.turnExpiresAtMs = Date.now() + 30_000
  freshIceExpiry = Date.now() + 600_000

  // Trigger real renewal over a separate short-lived relay connection -> receives fresh ice_servers
  // and rotates make-before-break onto a brand-new direct connection!
  await tld.renew(false)
  for (let i = 0; i < 40 && (client as unknown as { controlWebsocket: WebSocket }).controlWebsocket === firstSocket; i++) {
    await sleep(25)
  }

  assert.notEqual((client as unknown as { controlWebsocket: WebSocket }).controlWebsocket, firstSocket,
    "CLI must rotate onto a newly proven direct carrier before the detached TURN credential expires")
  assert.equal(client.isLocalDirectTransport(), true)
  assert.equal(directCloses, 1, "old direct socket must be closed after replacement is live")
  assert.equal(tld.latestIceServers[0]?.expires_at_ms, freshIceExpiry, "renewal must refresh ICE servers")
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-conn-2"] })
})
