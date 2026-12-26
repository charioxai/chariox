// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-11: real Node sockets, supplementary to the built TUI live drill.
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"
import { once } from "node:events"
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { spawn } from "node:child_process"
import { WebSocket, WebSocketServer } from "ws"
import { LocalIpcError, TerminalRtcSocket } from "@chariox/kernel-client/ipc"
import { LocalIpcClient } from "./ipc.js"
import { createTestRelayIdentity as identity } from "./relay-identity.test-support.js"

// The production relay crypto class is exported by ipc; generate runtime-only
// identities for this fixture, never read a linked provider profile.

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
  const release = releaseDelayed as (() => void) | undefined
  assert(release)
  release()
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
  let standbyErrorInjected = false
  internals.openAuthenticatedRelayReplacement = async (expectedKey: string) => {
    const res = await origOpenReplacement(expectedKey)
    // Emit an error on the admitted standby replacement socket right before
    // adoption to confirm standby error handling avoids uncaughtException and
    // refuses to adopt a failed replacement.
    res.socket.emit("error", new Error("replacement connection reset before adoption"))
    standbyErrorInjected = true
    return res
  }

  // Start an in-flight request on direct and trigger voluntary demotion.
  const inflight = client.send({ GetDaemonHealth: null })
  while (!releaseDelayed) await sleep(10)

  const directSocket = internals.controlWebsocket
  await internals.voluntaryDemoteToRelay(directSocket)
  assert.equal(standbyErrorInjected, true)

  // Direct must remain healthy and complete the pending request with zero uncaught exceptions.
  assert.deepEqual(uncaught, [], "replacement error before adoption must not emit uncaught error")
  assert.equal(directCloses, 0, "healthy direct carrier must stay open when replacement errors before adoption")
  assert.equal(client.isLocalDirectTransport(), true)
  const release = releaseDelayed as (() => void) | undefined
  assert(release)
  release()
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
      leases: Set<{ rtcSocket: TerminalRtcSocket | null; socket: WebSocket }>
      latestIceServers: Array<{ urls: string[]; username?: string; credential?: string; expires_at_ms?: number }>
      renew(retrying: boolean): Promise<void>
    }
  }).terminalLocalDirect
  const firstLease = [...tld.leases][0]!
  const firstSocket = firstLease.socket

  // Spawn a minimal fake dialer child wrapped in a real TerminalRtcSocket so we
  // exercise actual activeTurnExpiresAtMs() & path-change semantics.
  const fakeDialer = spawn(process.execPath, ["-e", "process.stdin.resume(); process.stdin.on('data', () => {});"], {
    stdio: ["pipe", "pipe", "ignore"],
  })
  t.after(() => { try { fakeDialer.kill("SIGKILL") } catch { /* ignore */ } })
  const rtcSock = new TerminalRtcSocket(fakeDialer, { usesTurn: false, turnExpiresAtMs: null })
  rtcSock.measureRttMs = async () => 5
  firstLease.rtcSocket = rtcSock

  // 1. Non-TURN host/srflx RTC carrier MUST NOT rotate even when advertised ICE
  //    servers contain a TURN entry nearing expiry!
  freshIceExpiry = Date.now() + 20_000
  tld.latestIceServers = [{
    urls: ["turn:127.0.0.1:3478?transport=udp"],
    username: "u-short",
    credential: "c-short",
    expires_at_ms: freshIceExpiry,
  }]
  assert.equal(rtcSock.activeTurnExpiresAtMs(), null, "host/srflx RTC must report no active TURN expiry")
  await tld.renew(false)
  await sleep(50)
  assert.equal((client as unknown as { controlWebsocket: WebSocket }).controlWebsocket, firstSocket,
    "non-TURN RTC carrier must not rotate or demote just because advertised TURN creds are short-lived")
  assert.equal(directCloses, 0)

  // 2. Once the dialer reports that the selected ICE path actually uses TURN
  //    with a credential nearing expiry (30s < 60s rotation lead), renewal
  //    rotates make-before-break onto a brand-new direct connection!
  const expiringTurnMs = Date.now() + 30_000
  rtcSock.handleBridgeEvent({ event: "path", uses_turn: true, turn_expires_at_ms: expiringTurnMs })
  assert.equal(rtcSock.activeTurnExpiresAtMs(), expiringTurnMs)
  freshIceExpiry = Date.now() + 600_000

  await tld.renew(false)
  for (let i = 0; i < 40 && (client as unknown as { controlWebsocket: WebSocket }).controlWebsocket === firstSocket; i++) {
    await sleep(25)
  }

  assert.notEqual((client as unknown as { controlWebsocket: WebSocket }).controlWebsocket, firstSocket,
    "CLI must rotate onto a newly proven direct carrier when its active TURN allocation nears expiry")
  assert.equal(client.isLocalDirectTransport(), true)
  assert.equal(directCloses, 1, "old direct socket must be closed after replacement is live")
  assert.equal(tld.latestIceServers[0]?.expires_at_ms, freshIceExpiry, "renewal must refresh ICE servers")
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-conn-2"] })
  rtcSock.close(1000, "test done")
})

test("control carrier rotation routes new commands to replacement while draining pending protected commands and reconciling loss", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-drain-protected-"))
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
  const directSockets = new Map<number, WebSocket>()
  const requestsByConn = new Map<number, string[]>()
  const heldReplies = new Map<number, () => void>()
  const closedConns = new Set<number>()
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    const connId = ++directSeq
    directSockets.set(connId, socket)
    requestsByConn.set(connId, [])
    socket.on("close", () => { closedConns.add(connId) })
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: `c-${connId}` }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: `grant-${connId}`, challenge: `c-${connId}` })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        const kind = Object.keys(body)[0] ?? "unknown"
        requestsByConn.get(connId)!.push(kind)
        if (body.ControlAppWorker) {
          heldReplies.set(connId, () => reply(socket, frame.request_id, { AppWorkerControlled: { conn: connId } }))
        } else {
          reply(socket, frame.request_id, { Sessions: [`direct-conn-${connId}`] })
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
        reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
          endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: `grant-${directSeq + 1}`, kernel_id: "home-1",
          endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
      } else if (body.local_terminal_renew) {
        reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
      } else {
        reply(socket, frame.request_id, { Sessions: ["via-relay"] })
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
  const tld = (client as unknown as {
    terminalLocalDirect: { stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect

  // 1. Start a protected non-replayable command on direct-conn-1 and hold its reply.
  const protectedPromise1 = client.send({ ControlAppWorker: { app_id: "app-1", action: "stop" } })
  for (let i = 0; i < 40 && !heldReplies.has(1); i++) await sleep(15)
  assert.equal(heldReplies.has(1), true, "protected command must reach direct-conn-1")

  // Trigger direct carrier rotation while the protected command is STILL in flight!
  tld.stageRemoteInBackground("control", daemon.publicKeyBase64, true)
  for (let i = 0; i < 40 && directSeq < 2; i++) await sleep(20)
  await sleep(40)

  // New command MUST route immediately to direct-conn-2, NEVER to draining direct-conn-1!
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-conn-2"] })
  assert.deepEqual(requestsByConn.get(1), ["ListSessions", "ControlAppWorker"],
    "draining direct-conn-1 must receive zero new commands after rotation")
  assert.equal(closedConns.has(1), false, "draining direct-conn-1 must stay open for its outstanding reply")

  // Release the held reply on draining direct-conn-1 -> protected command resolves cleanly & old socket closes!
  heldReplies.get(1)!()
  assert.deepEqual(await protectedPromise1, { AppWorkerControlled: { conn: 1 } })
  for (let i = 0; i < 40 && !closedConns.has(1); i++) await sleep(15)
  assert.equal(closedConns.has(1), true, "draining direct-conn-1 must close immediately after its last reply settles")

  // 2. If a draining socket expires/closes BEFORE a protected command's reply arrives,
  //    the protected command reconciles explicitly to `outcome_unknown` while the replacement stays live!
  const protectedPromise2 = client.send({ ControlAppWorker: { app_id: "app-2", action: "stop" } })
  for (let i = 0; i < 40 && !heldReplies.has(2); i++) await sleep(15)
  tld.stageRemoteInBackground("control", daemon.publicKeyBase64, true)
  for (let i = 0; i < 40 && directSeq < 3; i++) await sleep(20)
  await sleep(40)
  directSockets.get(2)!.terminate()
  await assert.rejects(protectedPromise2, (err: unknown) =>
    err instanceof LocalIpcError && err.code === "outcome_unknown" && err.retryable === false)
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-conn-3"] },
    "replacement carrier must remain completely healthy after draining socket drops")
})

test("event carrier rotation retires an in-flight subscribe ACK and binds immediately on the replacement socket", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-event-rotate-"))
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
  const subscribedOnConn: number[] = []
  let conn2Socket: WebSocket | null = null
  let conn2SubId: string | null = null
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    const connId = ++directSeq
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: `c-${connId}` }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: `grant-${connId}`, challenge: `c-${connId}` })) }))
      } else if (frame.kind === "client_subscribe") {
        subscribedOnConn.push(connId)
        if (connId === 1) {
          // Intentionally hold ACK on direct-conn-1 so subscribe is in-flight when rotation fires!
          return
        }
        conn2Socket = socket
        conn2SubId = frame.subscription_id
        reply(socket, frame.request_id, { ok: true })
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
        reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
          endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: `grant-${directSeq + 1}`, kernel_id: "home-1",
          endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
      } else if (body.local_terminal_renew) {
        reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
      }
    }
  }))

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, reconnectJitterMs: 0 })
  t.after(async () => {
    await client.close()
    for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  const received: unknown[] = []
  client.onKernelEvent((ev) => received.push(ev))
  // Start subscription on direct-conn-1 (its ACK is held in-flight!).
  const subPromise = client.subscribeToKernelEvents("sess-1", "att-1")
  for (let i = 0; i < 40 && !subscribedOnConn.includes(1); i++) await sleep(15)
  assert.deepEqual(subscribedOnConn, [1], "first subscribe must be in-flight on direct-conn-1")

  // Rotate event lane while the subscribe ACK on direct-conn-1 is still pending!
  const tld = (client as unknown as {
    terminalLocalDirect: { stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect
  tld.stageRemoteInBackground("event", daemon.publicKeyBase64, true)
  // The public subscribeToKernelEvents promise must seamlessly follow the rotation
  // and RESOLVE once the replacement socket ACKs the rebind!
  await subPromise
  assert.deepEqual(subscribedOnConn, [1, 2], "replacement event socket must immediately send a fresh subscribe")
  assert.ok(conn2SubId, "replacement subscription id must be established")

  // Push a live event on direct-conn-2 and confirm immediate delivery!
  conn2Socket!.send(JSON.stringify({
    kind: "client_event",
    subscription_id: conn2SubId,
    event_id: 42,
    encrypted_event: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ event: "runtime_notices", notices: [{ message: "after-rotate" }] })),
  }))
  for (let i = 0; i < 40 && !received.some((e) => (e as { event?: string }).event === "runtime_notices"); i++) await sleep(15)
  assert.equal(received.some((e) => (e as { event?: string }).event === "runtime_notices"), true,
    "events must arrive immediately on the rotated event carrier")
})

test("TerminalRtcSocket.close gives the dialer bounded graceful shutdown for TURN Refresh(0) and force-kills only on timeout", async (t) => {
  const waitForToken = (stream: NodeJS.ReadableStream, token: string): Promise<void> => new Promise((resolve, reject) => {
    let buffered = ""
    const onData = (chunk: Buffer | string) => {
      buffered += String(chunk)
      if (buffered.includes(token)) { cleanup(); resolve() }
    }
    const onEnd = () => { cleanup(); reject(new Error(`child stdout ended before ${token}`)) }
    const cleanup = () => { stream.off("data", onData); stream.off("end", onEnd); stream.off("error", onEnd) }
    stream.on("data", onData)
    stream.once("end", onEnd)
    stream.once("error", onEnd)
  })

  // 1. Cooperative dialer receives {"cmd":"close"} and exits cleanly with code 0 (no SIGTERM).
  // Wait for READY before close() so V8 startup under parallel test load does not consume the
  // 500ms graceful-shutdown window (real dialers are already running and emitted "open").
  let coopOut = ""
  const cooperative = spawn(process.execPath, ["-e", `
    const rl = require("node:readline").createInterface({ input: process.stdin });
    rl.on("line", (line) => {
      if (JSON.parse(line).cmd === "close") {
        process.stdout.write("GOT_CLOSE\\n");
        setTimeout(() => process.exit(0), 40);
      }
    });
    process.stdout.write("READY\\n");
  `], { stdio: ["pipe", "pipe", "ignore"] })
  cooperative.stdout.on("data", (d) => { coopOut += String(d) })
  const coopReady = waitForToken(cooperative.stdout, "READY\n")
  const coopClose = once(cooperative, "close") as Promise<[number | null, NodeJS.Signals | null]>
  t.after(() => { try { cooperative.kill("SIGKILL") } catch { /* ignore */ } })

  await coopReady
  const coopSock = new TerminalRtcSocket(cooperative, { usesTurn: true, turnExpiresAtMs: Date.now() + 60_000 })
  coopSock.close(1000, "carrier rotated", 500)
  const [coopCode, coopSignal] = await coopClose
  assert.equal(coopOut.includes("GOT_CLOSE"), true, "graceful close must deliver cmd=close so dialer can send TURN Refresh(0)")
  assert.equal(coopCode, 0, "cooperative dialer must exit cleanly with status 0")
  assert.equal(coopSignal, null, "cooperative dialer must NOT be immediately killed with SIGTERM")

  // 2. Hung dialer that ignores stdin is force-terminated once the bounded grace window expires.
  const hung = spawn(process.execPath, ["-e", "process.stdin.resume(); process.stdout.write('READY\\n'); setInterval(() => {}, 10000);"], {
    stdio: ["pipe", "pipe", "ignore"],
  })
  const hungReady = waitForToken(hung.stdout, "READY\n")
  const hungClose = once(hung, "close") as Promise<[number | null, NodeJS.Signals | null]>
  t.after(() => { try { hung.kill("SIGKILL") } catch { /* ignore */ } })

  await hungReady
  const startedAt = Date.now()
  const hungSock = new TerminalRtcSocket(hung, { usesTurn: true, turnExpiresAtMs: Date.now() + 60_000 })
  hungSock.close(1000, "carrier rotated", 100)
  const [, hungSignal] = await hungClose
  const elapsedMs = Date.now() - startedAt
  assert.equal(hungSignal, "SIGTERM", "hung dialer must be forcibly terminated after grace timeout")
  assert.ok(elapsedMs >= 70 && elapsedMs < 2_000, `bounded grace timeout expected (~100ms), got ${elapsedMs}ms`)
})

test("replacement control socket reset preserves draining protected command on retiring carrier", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-reset-drain-"))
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
  let releaseProtected: (() => void) | null = null
  let conn2StalledSeen = false
  let conn2Closed = false
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    const connId = ++directSeq
    socket.on("close", () => { if (connId === 2) conn2Closed = true })
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: `c-${connId}` }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: `grant-${connId}`, challenge: `c-${connId}` })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (connId === 1 && body.ControlAppWorker) {
          releaseProtected = () => reply(socket, frame.request_id, { AppWorkerControlled: { ok: true } })
        } else if (connId === 2 && body.ListSessions) {
          // Stall on replacement direct-conn-2 so controlResponseStallMs triggers destroyWebSocket("control")!
          conn2StalledSeen = true
        } else {
          reply(socket, frame.request_id, { Sessions: [`direct-conn-${connId}`] })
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
        reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
          endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: `grant-${directSeq + 1}`, kernel_id: "home-1",
          endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
      } else if (body.local_terminal_renew) {
        reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
      } else {
        reply(socket, frame.request_id, { Sessions: ["via-relay-after-reset"] })
      }
    }
  }))

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlResponseStallMs: 80, controlRequestRetryDeadlineMs: 2_000, reconnectJitterMs: 0 })
  t.after(async () => {
    await client.close()
    for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-conn-1"] })
  const protectedPromise = client.send({ ControlAppWorker: { app_id: "app-1", action: "stop" } })
  for (let i = 0; i < 40 && !releaseProtected; i++) await sleep(15)
  assert.ok(releaseProtected, "protected command must reach direct-conn-1")

  // Rotate to direct-conn-2 while protected command drains on direct-conn-1.
  const tld = (client as unknown as {
    terminalLocalDirect: { stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect
  tld.stageRemoteInBackground("control", daemon.publicKeyBase64, true)
  for (let i = 0; i < 40 && directSeq < 2; i++) await sleep(20)
  await sleep(30)

  // Send a command on direct-conn-2 that STALLS -> triggers destroyWebSocket("control") and replays on relay!
  const replayedResult = await client.send({ ListSessions: {} })
  assert.equal(conn2StalledSeen, true, "command must hit stalled replacement direct-conn-2 first")
  assert.equal(conn2Closed, true, "stalled replacement direct-conn-2 must be reset via destroyWebSocket")
  assert.deepEqual(replayedResult, { Sessions: ["via-relay-after-reset"] })

  // Now deliver the protected command's reply on draining direct-conn-1: it MUST STILL SUCCEED!
  releaseProtected!()
  assert.deepEqual(await protectedPromise, { AppWorkerControlled: { ok: true } },
    "resetting stalled replacement socket must NEVER kill a healthy draining socket's protected command")
})

test("socket-owned response lookup and progress tracking prevent cross-carrier interference during drain", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-socket-owner-"))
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
  let conn1Socket: WebSocket | null = null
  let releaseHold1: (() => void) | null = null
  let conn2ReqId: string | null = null
  let releaseConn2: (() => void) | null = null
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    const connId = ++directSeq
    if (connId === 1) conn1Socket = socket
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: `c-${connId}` }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: `grant-${connId}`, challenge: `c-${connId}` })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (connId === 1 && body.ControlAppWorker) {
          releaseHold1 = () => reply(socket, frame.request_id, { AppWorkerControlled: { ok: true } })
        } else if (connId === 2 && body.GetDaemonHealth !== undefined) {
          conn2ReqId = frame.request_id
          releaseConn2 = () => reply(socket, frame.request_id, { DaemonHealth: { ok: true, from: "conn-2" } })
        } else {
          reply(socket, frame.request_id, { Sessions: [`direct-conn-${connId}`] })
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
        reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
          endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: `grant-${directSeq + 1}`, kernel_id: "home-1",
          endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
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
  const hold1 = client.send({ ControlAppWorker: { app_id: "app-1", action: "stop" } })
  for (let i = 0; i < 40 && !releaseHold1; i++) await sleep(15)

  const tld = (client as unknown as {
    terminalLocalDirect: { stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect
  tld.stageRemoteInBackground("control", daemon.publicKeyBase64, true)
  for (let i = 0; i < 40 && directSeq < 2; i++) await sleep(20)
  await sleep(30)

  // Start a request on replacement direct-conn-2 and hold its real reply.
  const conn2Promise = client.send({ GetDaemonHealth: null })
  for (let i = 0; i < 40 && !conn2ReqId; i++) await sleep(15)
  assert.ok(conn2ReqId)

  // Inject a late ERROR frame on draining direct-conn-1 reusing conn2ReqId!
  // It MUST be ignored because conn2ReqId is owned by direct-conn-2, not direct-conn-1.
  conn1Socket!.send(JSON.stringify({
    kind: "client_response",
    request_id: conn2ReqId,
    encrypted_response: null,
    error: { code: "stale_attempt_error", message: "late error from old carrier", retryable: false },
  }))
  await sleep(30)

  // Now deliver the REAL reply on direct-conn-2 -> must succeed!
  releaseConn2!()
  assert.deepEqual(await conn2Promise, { DaemonHealth: { ok: true, from: "conn-2" } },
    "late error on draining socket must not steal or settle replacement socket's pending request")

  releaseHold1!()
  assert.deepEqual(await hold1, { AppWorkerControlled: { ok: true } })
})

test("initial relay-to-direct event promotion keeps pending public subscribeToKernelEvents alive and resolves on direct", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-initial-event-promo-"))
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

  let allowLocalGrant = false
  let relaySubscribeCount = 0
  let directSubscribeCount = 0
  let directEventSocket: WebSocket | null = null
  let directSubId: string | null = null
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "c-promo" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant-promo", challenge: "c-promo" })) }))
      } else if (frame.kind === "client_subscribe") {
        directSubscribeCount++
        directEventSocket = socket
        directSubId = frame.subscription_id
        reply(socket, frame.request_id, { ok: true })
      }
    })
  })
  relay.on("connection", (socket) => socket.on("message", (data) => {
    const frame = JSON.parse(String(data))
    if (frame.kind === "client_connect") {
      socket.send(JSON.stringify({ kind: "client_connected", target: frame.target, daemon_public_key: daemon.publicKeyBase64 }))
    } else if (frame.kind === "client_subscribe") {
      // Hold the ACK on the initial relay event socket while promotion stages direct!
      relaySubscribeCount++
    } else if (frame.kind === "client_request") {
      const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
      const body = parsed.request ?? parsed
      if (body.local_terminal_connect) {
        if (!allowLocalGrant) {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, encrypted_response: null,
            error: { code: "temporarily_unavailable", message: "wait for relay open", retryable: false } }))
        } else {
          reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
            endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant-promo", kernel_id: "home-1",
            endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
        }
      } else if (body.local_terminal_renew) {
        reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
      }
    }
  }))

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, reconnectJitterMs: 0 })
  t.after(async () => {
    await client.close()
    for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  const received: unknown[] = []
  client.onKernelEvent((ev) => received.push(ev))

  // Open event subscription on RELAY first (grant refused so it stays on relay, ACK held).
  const subPromise = client.subscribeToKernelEvents("sess-promo", "att-promo")
  for (let i = 0; i < 40 && relaySubscribeCount === 0; i++) await sleep(15)
  assert.equal(relaySubscribeCount, 1, "initial subscribe must be in-flight on the relay event socket")

  // Now stage initial relay -> direct promotion while the relay subscribe ACK is pending!
  allowLocalGrant = true
  const tld = (client as unknown as {
    terminalLocalDirect: { cooldownUntil: number; stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect
  tld.cooldownUntil = 0
  tld.stageRemoteInBackground("event", daemon.publicKeyBase64, false)

  // Public subscribeToKernelEvents promise MUST resolve (not reject!) once direct ACKs.
  await subPromise
  assert.equal(directSubscribeCount, 1, "initial promotion must rebind pending subscribe on direct socket")
  assert.ok(directSubId)

  directEventSocket!.send(JSON.stringify({
    kind: "client_event",
    subscription_id: directSubId,
    event_id: 99,
    encrypted_event: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ event: "runtime_notices", notices: [{ message: "after-initial-promo" }] })),
  }))
  for (let i = 0; i < 40 && !received.some((e) => (e as { event?: string }).event === "runtime_notices"); i++) await sleep(15)
  assert.equal(received.some((e) => (e as { event?: string }).event === "runtime_notices"), true,
    "events must arrive immediately on the promoted direct event socket")
})

test("exact prompt cancellation survives initial control promotion while capability query is in flight and reaches kernel once", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-cancel-promo-"))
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

  let allowLocalGrant = false
  let releaseRelayStatus: (() => void) | null = null
  let directRelayStatusCount = 0
  let cancelCountOnRelay = 0
  let cancelCountOnDirect = 0
  const statusPayload = {
    RelayStatus: {
      status: {
        daemon_id: "home-1",
        machine_id: "machine-1",
        capabilities: ["exact_prompt_cancellation_v499"],
      },
    },
  }
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "c-cap" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant-cap", challenge: "c-cap" })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.RelayStatus !== undefined) {
          directRelayStatusCount++
          reply(socket, frame.request_id, statusPayload)
        } else if (body.CancelActivePrompt) {
          cancelCountOnDirect++
          reply(socket, frame.request_id, { PromptCancelled: { prompt_id: body.CancelActivePrompt.expected_prompt_id } })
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
        if (!allowLocalGrant) {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, encrypted_response: null,
            error: { code: "temporarily_unavailable", message: "wait for relay open", retryable: false } }))
        } else {
          reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
            endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant-cap", kernel_id: "home-1",
            endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
        }
      } else if (body.RelayStatus !== undefined) {
        // Hold the capability reply on the initial relay control socket!
        releaseRelayStatus = () => reply(socket, frame.request_id, statusPayload)
      } else if (body.CancelActivePrompt) {
        cancelCountOnRelay++
        reply(socket, frame.request_id, { PromptCancelled: { prompt_id: body.CancelActivePrompt.expected_prompt_id } })
      } else if (body.local_terminal_renew) {
        reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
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

  // Start exact prompt cancellation on relay -> holds on RelayStatus capability query!
  const cancelPromise = client.send({
    CancelActivePrompt: { session_id: "s-1", attachment_id: "a-1", expected_prompt_id: "prompt-42" },
  })
  for (let i = 0; i < 40 && !releaseRelayStatus; i++) await sleep(15)
  assert.ok(releaseRelayStatus, "RelayStatus capability query must reach the initial relay socket")

  // Promote control to direct while RelayStatus is still pending on relay!
  allowLocalGrant = true
  const tld = (client as unknown as {
    terminalLocalDirect: { cooldownUntil: number; stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect
  tld.cooldownUntil = 0
  tld.stageRemoteInBackground("control", daemon.publicKeyBase64, false)
  for (let i = 0; i < 40 && !client.isLocalDirectTransport(); i++) await sleep(20)
  assert.equal(client.isLocalDirectTransport(), true, "control must promote to direct while RelayStatus drains")

  // Release RelayStatus on the draining relay socket -> send() rechecks capability
  // on direct and sends CancelActivePrompt ONCE on direct!
  releaseRelayStatus!()
  assert.deepEqual(await cancelPromise, { PromptCancelled: { prompt_id: "prompt-42" } })
  assert.equal(directRelayStatusCount, 1, "capability must be rechecked on the promoted direct socket")
  assert.equal(cancelCountOnRelay, 0, "cancellation must never be written to the retired relay socket")
  assert.equal(cancelCountOnDirect, 1, "exact prompt cancellation must reach the kernel exactly once")
})

test("expired draining relay socket after renewal does not end replacement direct session", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-draining-expire-"))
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

  let allowLocalGrant = false
  let initialRelayControlSocket: WebSocket | null = null
  let relayHeldReqSeen = false
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "c-exp" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant-exp", challenge: "c-exp" })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.GetDaemonHealth !== undefined) {
          reply(socket, frame.request_id, { DaemonHealth: { ok: true, carrier: "direct" } })
        } else {
          reply(socket, frame.request_id, { Sessions: ["direct-still-alive"] })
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
        if (!allowLocalGrant) {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, encrypted_response: null,
            error: { code: "temporarily_unavailable", message: "wait for relay open", retryable: false } }))
        } else {
          reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
            endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant-exp", kernel_id: "home-1",
            endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
        }
      } else if (body.GetDaemonHealth !== undefined) {
        // Hold this reply on the initial relay socket so it enters drainingControlSockets!
        initialRelayControlSocket = socket
        relayHeldReqSeen = true
      } else if (body.local_terminal_renew) {
        reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
      }
    }
  }))

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok-old", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 2_000, reconnectJitterMs: 0 })
  t.after(async () => {
    await client.close()
    for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  const transportClosedEvents: unknown[] = []
  client.onKernelEvent((ev) => {
    if ((ev as { event?: string }).event === "transport_closed") transportClosedEvents.push(ev)
  })

  // 1. Start a request on the initial relay socket and hold its reply.
  const drainingReq = client.send({ GetDaemonHealth: null })
  for (let i = 0; i < 40 && !relayHeldReqSeen; i++) await sleep(15)
  assert.ok(initialRelayControlSocket, "request must be in-flight on initial relay socket")

  // 2. Promote control to direct while the old relay socket stays draining!
  allowLocalGrant = true
  const tld = (client as unknown as {
    terminalLocalDirect: { cooldownUntil: number; stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect
  tld.cooldownUntil = 0
  tld.stageRemoteInBackground("control", daemon.publicKeyBase64, false)
  for (let i = 0; i < 40 && !client.isLocalDirectTransport(); i++) await sleep(20)
  assert.equal(client.isLocalDirectTransport(), true)

  // 3. Simulate a successful token renewal updating the client's active relay token,
  //    followed by the old draining relay socket expiring under its old grant!
  await (client as unknown as { applyRenewedRelayAuthorization(tok: string): Promise<void> }).applyRenewedRelayAuthorization("tok-fresh")
  initialRelayControlSocket!.send(JSON.stringify({ kind: "close", reason: "relay token expired" }))
  initialRelayControlSocket!.close()

  // The pending request from the expired draining relay socket replays cleanly on direct,
  // zero transport_closed/authorization_denied teardown occurs, and direct stays completely live!
  assert.deepEqual(await drainingReq, { DaemonHealth: { ok: true, carrier: "direct" } })
  assert.equal(client.isLocalDirectTransport(), true, "healthy direct carrier must stay live after superseded relay expires")
  assert.deepEqual(transportClosedEvents, [], "superseded draining relay expiry must not emit transport_closed")
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-still-alive"] })
})

test("exact prompt cancellation retries capability probe on replacement when retiring relay closes before reply", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-cancel-probe-close-"))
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

  let allowLocalGrant = false
  let initialRelayControlSocket: WebSocket | null = null
  let relayStatusProbeSeen = false
  let directRelayStatusCount = 0
  let cancelCountOnRelay = 0
  let cancelCountOnDirect = 0
  const statusPayload = {
    RelayStatus: {
      status: {
        daemon_id: "home-1",
        machine_id: "machine-1",
        capabilities: ["exact_prompt_cancellation_v499"],
      },
    },
  }
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "c-probe" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant-probe", challenge: "c-probe" })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.RelayStatus !== undefined) {
          directRelayStatusCount++
          reply(socket, frame.request_id, statusPayload)
        } else if (body.CancelActivePrompt) {
          cancelCountOnDirect++
          reply(socket, frame.request_id, { PromptCancelled: { prompt_id: body.CancelActivePrompt.expected_prompt_id } })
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
        if (!allowLocalGrant) {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, encrypted_response: null,
            error: { code: "temporarily_unavailable", message: "wait for relay open", retryable: false } }))
        } else {
          reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
            endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant-probe", kernel_id: "home-1",
            endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
        }
      } else if (body.RelayStatus !== undefined) {
        // Hold the capability probe without replying so we can expire/close the retiring relay first!
        initialRelayControlSocket = socket
        relayStatusProbeSeen = true
      } else if (body.CancelActivePrompt) {
        cancelCountOnRelay++
        reply(socket, frame.request_id, { PromptCancelled: { prompt_id: body.CancelActivePrompt.expected_prompt_id } })
      } else if (body.local_terminal_renew) {
        reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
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

  // Start exact prompt cancellation on relay -> RelayStatus probe is in flight on relay.
  const cancelPromise = client.send({
    CancelActivePrompt: { session_id: "s-1", attachment_id: "a-1", expected_prompt_id: "prompt-99" },
  })
  for (let i = 0; i < 40 && !relayStatusProbeSeen; i++) await sleep(15)
  assert.ok(initialRelayControlSocket, "RelayStatus probe must reach initial relay socket")

  // Promote control to direct while RelayStatus probe is still draining on relay.
  allowLocalGrant = true
  const tld = (client as unknown as {
    terminalLocalDirect: { cooldownUntil: number; stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect
  tld.cooldownUntil = 0
  tld.stageRemoteInBackground("control", daemon.publicKeyBase64, false)
  for (let i = 0; i < 40 && !client.isLocalDirectTransport(); i++) await sleep(20)
  assert.equal(client.isLocalDirectTransport(), true)

  // Now expire and close the retiring relay BEFORE it ever replies to RelayStatus!
  initialRelayControlSocket!.send(JSON.stringify({ kind: "close", reason: "relay token expired" }))
  initialRelayControlSocket!.close()

  // send() must retry the read-only capability probe on direct and deliver CancelActivePrompt ONCE on direct!
  assert.deepEqual(await cancelPromise, { PromptCancelled: { prompt_id: "prompt-99" } })
  assert.ok(directRelayStatusCount >= 1, "capability probe must be retried on live direct replacement")
  assert.equal(cancelCountOnRelay, 0, "cancellation must never be written to the retired relay socket")
  assert.equal(cancelCountOnDirect, 1, "exact prompt cancellation must reach the kernel exactly once")

  // Also prove base KernelClient.send() (without CLI feature pre-probe) retries requireKernelControlCapability
  // directly on the live replacement when the retiring socket closes before replying!
  const { LocalIpcClient: BaseKernelClient } = await import("@chariox/kernel-client/ipc")
  class DirectBaseKernelClient extends BaseKernelClient {
    protected override localDirectEligible(): boolean { return true }
  }
  allowLocalGrant = false
  initialRelayControlSocket = null
  relayStatusProbeSeen = false
  directRelayStatusCount = 0
  cancelCountOnRelay = 0
  cancelCountOnDirect = 0
  const baseClient = new DirectBaseKernelClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 0 })
  try {
    const baseCancelPromise = baseClient.send({
      CancelActivePrompt: { session_id: "s-2", attachment_id: "a-2", expected_prompt_id: "prompt-100" },
    })
    for (let i = 0; i < 40 && !relayStatusProbeSeen; i++) await sleep(15)
    assert.ok(initialRelayControlSocket, "base client RelayStatus probe must reach initial relay socket")

    allowLocalGrant = true
    const baseTld = (baseClient as unknown as {
      terminalLocalDirect: { cooldownUntil: number; stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
    }).terminalLocalDirect
    baseTld.cooldownUntil = 0
    baseTld.stageRemoteInBackground("control", daemon.publicKeyBase64, false)
    for (let i = 0; i < 40 && !baseClient.isLocalDirectTransport(); i++) await sleep(20)
    assert.equal(baseClient.isLocalDirectTransport(), true)

    initialRelayControlSocket!.send(JSON.stringify({ kind: "close", reason: "relay token expired" }))
    initialRelayControlSocket!.close()

    assert.deepEqual(await baseCancelPromise, { PromptCancelled: { prompt_id: "prompt-100" } })
    assert.equal(directRelayStatusCount, 1, "base KernelClient must retry requireKernelControlCapability on live direct replacement")
    assert.equal(cancelCountOnRelay, 0, "base KernelClient must never write cancellation to retired relay socket")
    assert.equal(cancelCountOnDirect, 1, "base KernelClient must deliver exact cancellation exactly once")
  } finally {
    await baseClient.close()
  }
})

test("in-flight relay auth renewal survives promotion when superseded relay expires before ACK, while explicit revocation stays terminal", async (t) => {
  const runCase = async (closeReason: "relay token expired" | "relay token has been revoked") => {
    const root = mkdtempSync(join(tmpdir(), "chariox-terminal-inflight-renew-"))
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

    let allowLocalGrant = false
    let initialRelayControlSocket: WebSocket | null = null
    let heldReqSeen = false
    let reauthConnectSeen = false
    const reply = (socket: WebSocket, requestId: string, response: unknown) => {
      socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
        encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
    }
    local.on("connection", (socket) => {
      socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "c-ren" }))
      socket.on("message", (data) => {
        const frame = JSON.parse(String(data))
        if (frame.kind === "local_connect") {
          socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
            proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant-ren", challenge: "c-ren" })) }))
        } else if (frame.kind === "client_request") {
          const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
          const body = parsed.request ?? parsed
          if (body.GetDaemonHealth !== undefined) {
            reply(socket, frame.request_id, { DaemonHealth: { ok: true, carrier: "direct" } })
          } else {
            reply(socket, frame.request_id, { Sessions: ["direct-alive-after-inflight-renew"] })
          }
        }
      })
    })
    relay.on("connection", (socket) => socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "client_connect") {
        if (frame.auth_token === "tok-fresh" && socket === initialRelayControlSocket) {
          // Hold the reauthentication ACK so control promotes to direct first!
          reauthConnectSeen = true
          return
        }
        socket.send(JSON.stringify({ kind: "client_connected", target: frame.target, daemon_public_key: daemon.publicKeyBase64 }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.local_terminal_connect) {
          if (!allowLocalGrant) {
            socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, encrypted_response: null,
              error: { code: "temporarily_unavailable", message: "wait for relay open", retryable: false } }))
          } else {
            reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
              endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant-ren", kernel_id: "home-1",
              endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
          }
        } else if (body.GetDaemonHealth !== undefined) {
          initialRelayControlSocket = socket
          heldReqSeen = true
        } else if (body.local_terminal_renew) {
          reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
            expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
        }
      }
    }))

    const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok-old", targetDaemonId: "home-1", relayIdentity: terminal,
      kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 2_000, reconnectJitterMs: 0 })
    const transportClosedEvents: unknown[] = []
    client.onKernelEvent((ev) => {
      if ((ev as { event?: string }).event === "transport_closed") transportClosedEvents.push(ev)
    })

    try {
      // 1. Put a pending command on the initial relay socket so it stays draining across promotion.
      const drainingReq = client.send({ GetDaemonHealth: null })
      for (let i = 0; i < 40 && !heldReqSeen; i++) await sleep(15)
      assert.ok(initialRelayControlSocket)

      // 2. Start real RelayAuthRenewal and kick off an in-flight refresh BEFORE promotion!
      client.startRelayAuthRenewal(Date.now() + 300_000, async () => ({
        token: "tok-fresh",
        expiresAtMs: Date.now() + 600_000,
      }))
      const renewal = (client as unknown as { relayAuthRenewal: { refresh(): Promise<void> } }).relayAuthRenewal
      const refreshPromise = renewal.refresh()
      for (let i = 0; i < 40 && !reauthConnectSeen; i++) await sleep(15)
      assert.equal(reauthConnectSeen, true, "reauthentication client_connect must be in flight on old relay")

      // 3. Promote control to direct while reauthenticateRelaySocket is still awaiting ACK on old relay!
      allowLocalGrant = true
      const tld = (client as unknown as {
        terminalLocalDirect: { cooldownUntil: number; stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
      }).terminalLocalDirect
      tld.cooldownUntil = 0
      tld.stageRemoteInBackground("control", daemon.publicKeyBase64, false)
      for (let i = 0; i < 40 && !client.isLocalDirectTransport(); i++) await sleep(20)
      assert.equal(client.isLocalDirectTransport(), true)

      // 4. Old draining relay closes before ACKing reauthentication!
      initialRelayControlSocket!.send(JSON.stringify({ kind: "close", reason: closeReason }))
      initialRelayControlSocket!.close()

      if (closeReason === "relay token expired") {
        await refreshPromise
        assert.deepEqual(await drainingReq, { DaemonHealth: { ok: true, carrier: "direct" } })
        assert.equal(client.isLocalDirectTransport(), true, "direct carrier must stay live after superseded relay expires mid-renewal")
        assert.deepEqual(transportClosedEvents, [], "superseded relay expiry mid-renewal must not emit transport_closed")
        assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-alive-after-inflight-renew"] })
      } else {
        drainingReq.catch(() => {})
        await assert.rejects(refreshPromise, /revoked|cancelled/i, "explicit revocation during renewal must remain terminal")
        await assert.rejects(drainingReq, /.+/)
        assert.equal(client.isLocalDirectTransport(), false, "explicit revocation must tear down the direct replacement")
        assert.ok(transportClosedEvents.length >= 1, "explicit revocation must emit transport_closed")
        await assert.rejects(client.send({ ListSessions: {} }), /revoked|retired|denied|authorization/i,
          "explicit revocation must retire the session including the direct replacement")
      }
    } finally {
      await client.close()
      for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
      if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
      rmSync(root, { recursive: true, force: true })
    }
  }

  await runCase("relay token expired")
  await runCase("relay token has been revoked")
  void t
})

test("pending RequestKernelSudo is never replayed on replacement when retiring relay closes", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-sudo-no-replay-"))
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

  let allowLocalGrant = false
  let initialRelayControlSocket: WebSocket | null = null
  let sudoCountOnRelay = 0
  let sudoCountOnDirect = 0
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "c-sudo" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant-sudo", challenge: "c-sudo" })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.RequestKernelSudo) {
          sudoCountOnDirect++
          reply(socket, frame.request_id, { KernelSudoGranted: { ok: true } })
        } else {
          reply(socket, frame.request_id, { Sessions: ["direct-healthy"] })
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
        if (!allowLocalGrant) {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, encrypted_response: null,
            error: { code: "temporarily_unavailable", message: "wait for relay open", retryable: false } }))
        } else {
          reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
            endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant-sudo", kernel_id: "home-1",
            endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
        }
      } else if (body.RequestKernelSudo) {
        initialRelayControlSocket = socket
        sudoCountOnRelay++
      } else if (body.local_terminal_renew) {
        reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
      }
    }
  }))

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 2_000, reconnectJitterMs: 0 })
  t.after(async () => {
    await client.close()
    for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  const sudoPromise = client.send({ RequestKernelSudo: { session_id: "s-1", reason: "drill" } })
  for (let i = 0; i < 40 && sudoCountOnRelay === 0; i++) await sleep(15)
  assert.equal(sudoCountOnRelay, 1)

  // Promote control to direct while RequestKernelSudo is waiting on relay.
  allowLocalGrant = true
  const tld = (client as unknown as {
    terminalLocalDirect: { cooldownUntil: number; stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect
  tld.cooldownUntil = 0
  tld.stageRemoteInBackground("control", daemon.publicKeyBase64, false)
  for (let i = 0; i < 40 && !client.isLocalDirectTransport(); i++) await sleep(20)
  assert.equal(client.isLocalDirectTransport(), true)

  // Retiring relay expires/closes before sudo reply arrives -> MUST reject, never replay!
  initialRelayControlSocket!.send(JSON.stringify({ kind: "close", reason: "relay token expired" }))
  initialRelayControlSocket!.close()

  await assert.rejects(sudoPromise, /expired|closed/i, "pending sudo request must reject rather than replay on replacement")
  assert.equal(sudoCountOnRelay, 1)
  assert.equal(sudoCountOnDirect, 0, "RequestKernelSudo must NEVER be replayed on the replacement carrier")
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["direct-healthy"] })
})

test("pending browser observation crossing carrier rotation gets a fresh request ID on the replacement", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-browser-obs-id-"))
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

  let allowLocalGrant = false
  let initialRelayControlSocket: WebSocket | null = null
  let relayObsRequestId: string | null = null
  let directObsRequestId: string | null = null
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "c-obs" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant-obs", challenge: "c-obs" })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.KernelBrowser?.command?.op === "snapshot") {
          directObsRequestId = frame.request_id
          reply(socket, frame.request_id, { KernelBrowser: { ok: true, receipt_id: frame.request_id } })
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
        if (!allowLocalGrant) {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, encrypted_response: null,
            error: { code: "temporarily_unavailable", message: "wait for relay open", retryable: false } }))
        } else {
          reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
            endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant-obs", kernel_id: "home-1",
            endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
        }
      } else if (body.KernelBrowser?.command?.op === "snapshot") {
        initialRelayControlSocket = socket
        relayObsRequestId = frame.request_id
      } else if (body.local_terminal_renew) {
        reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
      }
    }
  }))

  const client = new LocalIpcClient(relayUrl, { relayAuthToken: "tok", targetDaemonId: "home-1", relayIdentity: terminal,
    kernelPingIntervalMs: 60_000, controlRequestRetryDeadlineMs: 0, reconnectJitterMs: 0 })
  t.after(async () => {
    await client.close()
    for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  const obsPromise = client.send({ KernelBrowser: { session_id: "s-1", command: { op: "snapshot" } } })
  for (let i = 0; i < 40 && !relayObsRequestId; i++) await sleep(15)
  assert.ok(relayObsRequestId, "initial browser observation must hit relay")

  // Promote control to direct while browser observation is draining on relay.
  allowLocalGrant = true
  const tld = (client as unknown as {
    terminalLocalDirect: { cooldownUntil: number; stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect
  tld.cooldownUntil = 0
  tld.stageRemoteInBackground("control", daemon.publicKeyBase64, false)
  for (let i = 0; i < 40 && !client.isLocalDirectTransport(); i++) await sleep(20)
  assert.equal(client.isLocalDirectTransport(), true)

  // Expire/close retiring relay before observation reply arrives -> must retry on direct with a FRESH requestId!
  initialRelayControlSocket!.send(JSON.stringify({ kind: "close", reason: "relay token expired" }))
  initialRelayControlSocket!.close()

  const result = await obsPromise as { KernelBrowser?: { ok?: boolean; receipt_id?: string } }
  assert.equal(result.KernelBrowser?.ok, true)
  assert.ok(directObsRequestId, "browser observation must retry on live direct replacement")
  assert.notEqual(directObsRequestId, relayObsRequestId, "browser observation crossing carrier rotation MUST receive a fresh request ID")
  assert.equal(result.KernelBrowser?.receipt_id, directObsRequestId)
})

test("pending browser observation promoted during responsive-timeout retry backoff gets a fresh request ID on replacement", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "chariox-terminal-browser-obs-backoff-"))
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

  let allowLocalGrant = false
  let relayObsCount = 0
  let directObsCount = 0
  let relayObsRequestId: string | null = null
  let directObsRequestId: string | null = null
  let responsiveRetryCount = 0
  const reply = (socket: WebSocket, requestId: string, response: unknown) => {
    socket.send(JSON.stringify({ kind: "client_response", request_id: requestId, error: null,
      encrypted_response: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify(response)) }))
  }
  local.on("connection", (socket) => {
    socket.send(JSON.stringify({ kind: "local_challenge", kernel_id: "home-1", endpoint_epoch: "epoch", challenge: "c-obs-backoff" }))
    socket.on("message", (data) => {
      const frame = JSON.parse(String(data))
      if (frame.kind === "local_connect") {
        socket.send(JSON.stringify({ kind: "local_connected", daemon_public_key: daemon.publicKeyBase64,
          proof: daemon.encrypt(terminal.publicKeyBase64, JSON.stringify({ grant: "grant-obs-backoff", challenge: "c-obs-backoff" })) }))
      } else if (frame.kind === "client_request") {
        const parsed = JSON.parse(daemon.decrypt(frame.encrypted_request, terminal.publicKeyBase64))
        const body = parsed.request ?? parsed
        if (body.KernelBrowser?.command?.op === "snapshot") {
          directObsCount++
          directObsRequestId = frame.request_id
          reply(socket, frame.request_id, { KernelBrowser: { ok: true, receipt_id: frame.request_id } })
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
        if (!allowLocalGrant) {
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, encrypted_response: null,
            error: { code: "temporarily_unavailable", message: "wait for relay open", retryable: false } }))
        } else {
          reply(socket, frame.request_id, { LocalTerminalConnectIssued: {
            endpoint: `ws://127.0.0.1:${address.port}/v1/browser`, grant: "grant-obs-backoff", kernel_id: "home-1",
            endpoint_epoch: "epoch", paired_origin: "https://cloud.example.test", expires_at_ms: Date.now() + 30_000 } })
        }
      } else if (body.ListSessions !== undefined) {
        reply(socket, frame.request_id, { Sessions: ["warmed-on-relay"] })
      } else if (body.KernelBrowser?.command?.op === "snapshot") {
        // Stall on responsive relay socket (server keeps answering WebSocket pings!)
        relayObsCount++
        relayObsRequestId = frame.request_id
      } else if (body.local_terminal_renew) {
        reply(socket, frame.request_id, { LocalTerminalLeaseRenewed: {
          expires_at_ms: Date.now() + 30_000, next_sequence: body.local_terminal_renew.sequence + 1 } })
      }
    }
  }))

  let backoffEnteredResolve!: () => void
  const backoffEntered = new Promise<void>((resolve) => { backoffEnteredResolve = resolve })
  let releaseBackoff!: () => void
  const backoffGate = new Promise<void>((resolve) => { releaseBackoff = resolve })

  const client = new LocalIpcClient(relayUrl, {
    relayAuthToken: "tok",
    targetDaemonId: "home-1",
    relayIdentity: terminal,
    kernelPingIntervalMs: 250,
    controlResponseStallMs: 120,
    controlRequestRetryDeadlineMs: 3_000,
    reconnectJitterMs: 0,
    onTransportDiagnostic: (diag) => {
      if (diag.cause === "request_replay" && diag.operation === "retry responsive socket") {
        responsiveRetryCount++
      }
    },
  })
  // Hold the first retry's backoff deterministically until control has adopted the direct replacement.
  const clientAny = client as unknown as {
    waitBeforeWebSocketRequestReplay(delayMs: number, retryUntilMs: number, lifetime: AbortSignal): Promise<number>
  }
  const origWaitBeforeReplay = clientAny.waitBeforeWebSocketRequestReplay.bind(client)
  let heldFirstBackoff = false
  clientAny.waitBeforeWebSocketRequestReplay = async (delayMs, retryUntilMs, lifetime) => {
    if (!heldFirstBackoff) {
      heldFirstBackoff = true
      backoffEnteredResolve()
      await backoffGate
      return delayMs
    }
    return origWaitBeforeReplay(delayMs, retryUntilMs, lifetime)
  }
  t.after(async () => {
    releaseBackoff()
    await client.close()
    for (const s of [local, relay]) { for (const c of s.clients) c.terminate(); await new Promise<void>(r => s.close(() => r())) }
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    rmSync(root, { recursive: true, force: true })
  })

  // Warm the relay control socket and wait past the 250ms ping interval so pong records responsiveness.
  assert.deepEqual(await client.send({ ListSessions: {} }), { Sessions: ["warmed-on-relay"] })
  await sleep(350)

  // Send browser observation -> stalls on responsive relay -> enters backoff with old ID held at backoffGate.
  const obsPromise = client.send({ KernelBrowser: { session_id: "s-1", command: { op: "snapshot" } } }) as Promise<{
    KernelBrowser?: { ok?: boolean; receipt_id?: string }
  }>
  let backoffDeadlineTimer: ReturnType<typeof setTimeout> | undefined
  const gateOutcome = await Promise.race([
    backoffEntered.then(() => ({ kind: "entered" as const })),
    obsPromise.then(
      () => ({ kind: "resolved_early" as const }),
      (error: unknown) => ({ kind: "rejected_early" as const, error }),
    ),
    new Promise<{ kind: "timed_out" }>((resolve) => {
      backoffDeadlineTimer = setTimeout(() => resolve({ kind: "timed_out" }), 2_000)
      backoffDeadlineTimer.unref?.()
    }),
  ])
  if (backoffDeadlineTimer) clearTimeout(backoffDeadlineTimer)
  if (gateOutcome.kind !== "entered") {
    obsPromise.catch(() => {})
    if (gateOutcome.kind === "rejected_early") {
      const message = gateOutcome.error instanceof Error ? gateOutcome.error.message : String(gateOutcome.error)
      assert.fail(`browser observation rejected before entering retry backoff: ${message}`)
    }
    assert.fail(
      gateOutcome.kind === "resolved_early"
        ? "browser observation resolved before entering retry backoff"
        : "timed out waiting for browser observation to enter responsive-timeout retry backoff",
    )
  }
  assert.equal(responsiveRetryCount, 1, "first attempt must take the responsive-timeout retry backoff path")
  assert.equal(relayObsCount, 1, "exactly one observation attempt must have been sent on relay")
  assert.equal(directObsCount, 0, "no direct retry may start before the backoff gate is released")

  // Promote control to direct while the first retry is still paused in backoff!
  allowLocalGrant = true
  const tld = (client as unknown as {
    terminalLocalDirect: { cooldownUntil: number; stageRemoteInBackground(lane: "control" | "event", key: string, forceRotation?: boolean): void }
  }).terminalLocalDirect
  tld.cooldownUntil = 0
  tld.stageRemoteInBackground("control", daemon.publicKeyBase64, false)
  for (let i = 0; i < 40 && !client.isLocalDirectTransport(); i++) await sleep(20)
  assert.equal(client.isLocalDirectTransport(), true, "control must adopt the direct replacement before the first retry runs")

  // Release the backoff gate -> the very first retry runs directly on the replacement socket
  // and MUST allocate a fresh request ID at socket selection time!
  releaseBackoff()
  const result = await obsPromise
  assert.equal(responsiveRetryCount, 1, "only the first responsive timeout retry must occur")
  assert.equal(relayObsCount, 1, "exactly one observation must have been sent on relay (never retried on relay)")
  assert.equal(directObsCount, 1, "the first retry must run directly on the adopted replacement socket")
  assert.ok(relayObsRequestId, "initial browser observation must hit relay")
  assert.ok(directObsRequestId, "retried browser observation must hit direct replacement")
  assert.notEqual(directObsRequestId, relayObsRequestId,
    "browser observation promoted during responsive-timeout retry backoff MUST receive a fresh request ID")
  assert.equal(result.KernelBrowser?.ok, true)
  assert.equal(result.KernelBrowser?.receipt_id, directObsRequestId)
})
