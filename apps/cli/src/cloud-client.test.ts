// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { createServer } from "node:http"
import { mkdtemp, readFile, rm, stat } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import WebSocket, { WebSocketServer } from "ws"
import { createHash } from "node:crypto"
import { createTestRelayIdentity } from "./relay-identity.test-support.js"
import { createCliRelayIdentityStore } from "./cli-relay-identity-store.js"
import { CloudClient, cloudDirectoryProjection, issueCloudPairingBootstrapToken } from "./cloud-client.js"
import { CloudClientCredentialStore } from "./cloud-client-credential-store.js"
import { CloudClientAuthError } from "./cloud-client-http.js"
import { LocalIpcClient } from "./ipc.js"

// Keep stand-in relay renewal tests on the relay carrier even when a chariox-kernel binary is available on the host.
class RelayOnlyIpcClient extends LocalIpcClient {
  protected override remoteDirectEligible(): boolean {
    return false
  }
}

type Family = { clientId: string; key: string; access: string; refresh: string; revoked: boolean }
type FixtureContractError = {
  source: "cloud" | "relay"
  operation: string
  atIso: string
  elapsedMs: number
  detail?: string | undefined
  message: string
}
const ACCESS_LIFETIME_MS = 2_800
const GRANT_LIFETIME_MS = 2_000
async function fixture(options: { accessLifetimeMs?: number; grantLifetimeMs?: number } = {}) {
  const startedAt = Date.now()
  const accessLifetimeMs = options.accessLifetimeMs ?? ACCESS_LIFETIME_MS
  const grantLifetimeMs = options.grantLifetimeMs ?? GRANT_LIFETIME_MS
  const daemon = createTestRelayIdentity()
  const relay = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await new Promise<void>(resolve => relay.once("listening", resolve))
  const address = relay.address()
  assert.ok(address && typeof address === "object")
  const relayUrl = `ws://127.0.0.1:${address.port}`
  const families = new Map<string, Family>(), devices = new Map<string, Family>()
  const grants = new Map<string, { family: Family; target: string; jti: string; issuedAt: number; expiry: number }>()
  const socketFamilies = new Map<WebSocket, Family>(), expiries = new Map<WebSocket, ReturnType<typeof setTimeout>>()
  const closingSockets = new Set<WebSocket>()
  const streams = new Set<ReturnType<typeof setInterval>>()
  const metrics = { starts: 0, refreshes: 0, grants: 0, connections: 0, subscriptions: 0, logouts: 0, requests: 0 }
  const paths: string[] = [], errors: FixtureContractError[] = []
  const recordError = (source: "cloud" | "relay", operation: string, error: unknown, detail?: string) => {
    const now = Date.now()
    const message = error instanceof Error ? error.message : String(error)
    errors.push({ source, operation, atIso: new Date(now).toISOString(), elapsedMs: now - startedAt, detail, message })
  }
  const formatErrors = () => errors.map((entry, index) =>
    `[${index + 1}/${errors.length}] ${entry.source} ${entry.operation} at ${entry.atIso} (+${entry.elapsedMs}ms): ${entry.message}${entry.detail ? ` (${entry.detail})` : ""}`,
  ).join("\n")
  let sequence = 0, socketSequence = 0, wrongKey = false, failLogout = false, invalidEnrollment = false, signedOut = false, holdSignedOut: Promise<void> | undefined
  const targets = [
    { daemonId: "remote-a", daemonAlias: "Work", machineId: "host-a", machineAlias: "Laptop", status: "ONLINE" as const },
    { daemonId: "remote-b", daemonAlias: "Build", machineId: "host-b", machineAlias: "Builder", status: "ONLINE" as const },
    { daemonId: "remote-stale", machineId: "host-b", status: "STALE" as const },
  ]
  const rotate = (family: Family) => { family.access = `synthetic-access-${++sequence}`; family.refresh = `synthetic-refresh-${sequence}` }
  const active = (access: unknown) => [...families.values()].find(f => f.access === access && !f.revoked)
  // Match apps/relay/src/server/connection.rs: once the relay sends close for revocation or
  // expiry and begins closing a socket, it breaks out of its read loop and handles no later frames.
  const closeRelaySocket = (socket: WebSocket, reason?: string) => {
    if (closingSockets.has(socket)) return
    closingSockets.add(socket)
    clearTimeout(expiries.get(socket))
    if (reason && socket.readyState === WebSocket.OPEN) {
      socket.send(JSON.stringify({ kind: "close", reason }))
    }
    socket.close()
  }
  const revoke = (family: Family) => {
    family.revoked = true
    for (const [socket, owner] of socketFamilies) if (owner === family && socket.readyState === WebSocket.OPEN) {
      closeRelaySocket(socket, "relay token revoked")
    }
  }
  const api = createServer((request, response) => {
    const path = new URL(request.url!, "http://localhost").pathname
    let detail = ""
    void (async () => {
      paths.push(path)
      const chunks: Buffer[] = []
      for await (const chunk of request) chunks.push(Buffer.from(chunk))
      const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : {}
      const send = (value: unknown, status = 200) => { response.writeHead(status, { "content-type": "application/json" }); response.end(JSON.stringify(value)) }
      const deny = (code: string) => send({ error: { code } }, 401)
      if (path === "/auth/device/start") {
        detail = `enrollmentKind=${String(body.enrollmentKind)} clientId=${String(body.clientId)}`
        assert.equal(body.enrollmentKind, "CLIENT")
        assert.equal(body.machineId, undefined); assert.equal(body.kernelId, undefined)
        assert.ok(/^[0-9a-f]{64}$/.test(body.publicKeyThumbprint))
        const family: Family = { clientId: body.clientId, key: body.publicKeyThumbprint, access: "", refresh: "", revoked: false }
        const device = `synthetic-device-${++metrics.starts}`
        devices.set(device, family); families.set(family.clientId, family)
        send({ deviceCode: device, userCode: "PUBLIC-CODE", verificationUrl: "https://cloud.example.test/activate?user_code=PUBLIC-CODE", intervalSeconds: 1, expiresAt: new Date(Date.now()+60_000).toISOString() })
      } else if (path === "/auth/device/poll") {
        const family = devices.get(body.deviceCode)!
        rotate(family)
        send({ status: "approved", profile: { enrollmentKind: invalidEnrollment ? "KERNEL" : "CLIENT", publicKeyThumbprint: family.key, accountId: "account-a", userId: "owner-a", email: "fixture@example.test", accountSlug: "fixture", realmId: "realm-a", relayUrl, issuerId: "fixture", clientId: family.clientId }, refreshCredential: family.refresh, cloudSessionToken: family.access, cloudSessionExpiresAt: new Date(Date.now()+accessLifetimeMs).toISOString() })
      } else if (path === "/auth/client/refresh") {
        const family = families.get(body.clientId)
        if (!family || family.revoked) return deny("client_revoked")
        detail = `clientId=${family.clientId} expectedRefresh=${family.refresh} gotRefresh=${String(body.refreshCredential)} rotationId=${String(body.rotationId)}`
        assert.ok(family.refresh === body.refreshCredential, "one profile serializes current-family rotation")
        assert.equal(body.publicKeyThumbprint, family.key)
        assert.ok(/^[0-9a-f]{64}$/.test(body.rotationId))
        metrics.refreshes++; rotate(family)
        send({ refreshCredential: family.refresh, cloudSessionToken: family.access, cloudSessionExpiresAt: new Date(Date.now()+accessLifetimeMs).toISOString() })
      } else if (path === "/relay/targets") {
        if (signedOut) { await holdSignedOut; return send({ error: { code: "identity_revoked", message: "Session access has been deactivated", details: { reason: "signed_out" } } }, 401) }
        if (!active(request.headers.authorization?.slice("Bearer ".length))) return deny("session_invalid")
        send({ targets })
      } else if (path === "/relay/token") {
        const family = active(body.sessionToken)
        if (!family) return deny("session_invalid")
        detail = `subject=${String(body.subject)} allowedTargets=${JSON.stringify(body.allowedTargets)}`
        assert.equal(body.subjectKind, "client"); assert.equal(body.subject, family.clientId)
        assert.equal(body.machineId, undefined); assert.equal(body.publicKeyThumbprint, family.key)
        assert.ok(body.allowedTargets.length === 1 && targets.some(t => t.daemonId === body.allowedTargets[0] && t.status === "ONLINE"))
        const issuedAt = Date.now()
        const expiry = issuedAt + grantLifetimeMs
        const jti = `grant-${++metrics.grants}`
        const payload = { public_key_thumbprint: wrongKey ? "b".repeat(64) : family.key, allowed_targets: body.allowedTargets, jti }
        const token = `fixture.${Buffer.from(JSON.stringify(payload)).toString("base64url")}.fixture`
        grants.set(token, { family, target: body.allowedTargets[0], jti, issuedAt, expiry })
        send({ token, expiresAt: new Date(expiry).toISOString() })
      } else if (path === "/auth/logout") {
        if (failLogout) return send({ error: { code: "fixture_outage" } }, 503)
        const family = active(body.sessionToken)
        if (!family) return deny("session_invalid")
        detail = `clientId=${String(body.clientId)} revokeClient=${String(body.revokeClient)}`
        assert.equal(body.clientId, family.clientId); assert.equal(body.revokeClient, true); assert.equal(body.revokeMachine, undefined)
        metrics.logouts++; revoke(family); send(null)
      } else throw new Error("unexpected Cloud runtime/proxy path")
    })().catch(error => { recordError("cloud", `${request.method ?? "?"} ${path}`, error, detail); response.writeHead(500); response.end() })
  })
  await new Promise<void>(resolve => api.listen(0, "127.0.0.1", resolve))
  const apiAddress = api.address(); assert.ok(apiAddress && typeof apiAddress === "object")
  relay.on("connection", socket => {
    const socketId = ++socketSequence
    metrics.connections++
    socket.on("message", raw => {
      if (closingSockets.has(socket) || socket.readyState !== WebSocket.OPEN) return
      let frameKind = "unknown"
      let detail = `socket=#${socketId}`
      try {
        const frame = JSON.parse(String(raw))
        frameKind = typeof frame?.kind === "string" ? frame.kind : "unknown"
        if (frame.kind === "client_connect") {
          const now = Date.now()
          const grant = grants.get(frame.auth_token)
          detail = grant
            ? `socket=#${socketId} jti=${grant.jti} issued=+${grant.issuedAt - startedAt}ms expiry=+${grant.expiry - startedAt}ms now=+${now - startedAt}ms remainingMs=${grant.expiry - now} revoked=${grant.family.revoked} target=${String(frame.target?.daemon_id)} expectedTarget=${grant.target}`
            : `socket=#${socketId} grant=missing target=${String(frame.target?.daemon_id)}`
          assert.ok(grant && !grant.family.revoked && grant.expiry > now, "client_connect must present an active unexpired grant")
          assert.equal(frame.target.daemon_id, grant.target)
          clearTimeout(expiries.get(socket))
          expiries.set(socket, setTimeout(() => closeRelaySocket(socket), Math.max(0, grant.expiry - Date.now())))
          socketFamilies.set(socket, grant.family)
          socket.send(JSON.stringify({ kind: "client_connected", target: frame.target, daemon_public_key: daemon.publicKeyBase64 }))
        } else if (frame.kind === "client_request") {
          detail = `socket=#${socketId} requestId=${String(frame.request_id)} hasFamily=${Boolean(socketFamilies.get(socket))}`
          assert.equal(createHash("sha256").update(frame.encrypted_request.sender_public_key).digest("hex"), socketFamilies.get(socket)!.key)
          daemon.decrypt(frame.encrypted_request)
          metrics.requests++
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, encrypted_response: daemon.encrypt(frame.encrypted_request.sender_public_key, JSON.stringify({ accepted: true })), error: null }))
        } else if (frame.kind === "client_subscribe") {
          detail = `socket=#${socketId} requestId=${String(frame.request_id)} hasFamily=${Boolean(socketFamilies.get(socket))}`
          assert.equal(createHash("sha256").update(frame.client_public_key).digest("hex"), socketFamilies.get(socket)!.key)
          metrics.subscriptions++
          socket.send(JSON.stringify({ kind: "client_response", request_id: frame.request_id, encrypted_response: daemon.encrypt(frame.client_public_key, "null"), error: null }))
          let eventId = 0
          const stream = setInterval(() => { if (socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ kind: "client_event", subscription_id: frame.subscription_id, event_id: ++eventId, encrypted_event: daemon.encrypt(frame.client_public_key, JSON.stringify({ event: "runtime_notices", notices: [{ message: "continuing" }] })) })) }, 30)
          streams.add(stream); socket.once("close", () => clearInterval(stream))
        }
      } catch (error) { closingSockets.add(socket); recordError("relay", frameKind, error, detail); socket.terminate() }
    })
  })
  return { apiUrl: `http://127.0.0.1:${apiAddress.port}`, relayUrl, metrics, paths, families, errors,
    setInvalidEnrollment: () => { invalidEnrollment = true }, setWrongKey: () => { wrongKey = true }, setFailLogout: (value: boolean) => { failLogout = value }, setSignedOut: () => { signedOut = true }, holdSignedOutAnswers: () => { let release!: () => void; holdSignedOut = new Promise<void>(resolve => { release = resolve }); return release }, revoke,
    async close(primaryError?: unknown) {
      for (const timer of expiries.values()) clearTimeout(timer)
      for (const timer of streams) clearInterval(timer)
      for (const socket of relay.clients) socket.terminate()
      await new Promise<void>(resolve => relay.close(() => resolve()))
      await new Promise<void>(resolve => api.close(() => resolve()))
      if (primaryError !== undefined) {
        if (errors.length === 0) return
        const primaryText = primaryError instanceof Error ? primaryError.stack ?? primaryError.message : String(primaryError)
        throw new Error(`test failed before close:\n${primaryText}\n\nfixture collected ${errors.length} Cloud/relay contract error(s):\n${formatErrors()}`, { cause: primaryError })
      }
      assert.equal(errors.length, 0, `fixture must preserve the Cloud/relay contract:\n${formatErrors()}`)
    },
  }
}

function profile(root: string) {
  const identity = createCliRelayIdentityStore(join(root, "relay", "identity.json"))
  const store = new CloudClientCredentialStore(join(root, "relay", "cloud-client.json"))
  return { store, client: new CloudClient(store, () => identity.getOrCreate(), (relayUrl, options) => new RelayOnlyIpcClient(relayUrl, options)) }
}
const authCode = (code: string) => (error: unknown) => error instanceof CloudClientAuthError && error.code === code

test("detached client-only login survives process resume and several access/grant expiries without reconnect or re-login", async () => {
  // MP-08 / MP-10 / MP-11: allow disk-backed fsync and profile locking during renewal.
  const root = await mkdtemp(join(tmpdir(), "kauth-detached-")), cloud = await fixture({ accessLifetimeMs: 11_200, grantLifetimeMs: 8_000 })
  const first = profile(root), notices: string[] = []
  const resumed = profile(root)
  let testError: unknown
  try {
    const publicProfile = await first.client.login(cloud.apiUrl, verification => { notices.push(verification.userCode); assert.ok(!("deviceCode" in verification)) })
    assert.equal(publicProfile.machineId, undefined); assert.equal(publicProfile.kernelId, undefined)
    assert.equal((await stat(first.store.filePath)).mode & 0o777, 0o600)
    assert.ok(!(await readFile(first.store.filePath, "utf8")).includes('"machineCredential"'))
    first.client.stop()
    let revoked = 0
    await resumed.client.resume(() => { revoked++ })
    const again = await resumed.client.login(cloud.apiUrl, () => { throw new Error("profile resume requested another sign-in") })
    assert.equal(again.clientId, publicProfile.clientId)
    assert.equal(cloud.metrics.starts, 1)
    const inventory = cloudDirectoryProjection(await resumed.client.directory())
    assert.equal(inventory.machines.length, 2); assert.equal(inventory.kernels.length, 2)
    assert.ok(!inventory.kernels.some(k => k.kernel_id === "remote-stale"))
    await assert.rejects(resumed.client.connect("remote-stale"), authCode("kernel_offline"))
    const target = await resumed.client.connect("remote-a")
    let events = 0
    target.onKernelEvent(event => { if (event.event === "runtime_notices") events++ })
    await target.subscribeToKernelEvents("session-fixture", "attachment-fixture")
    const ceiling = Date.now() + 90_000
    while (Date.now() < ceiling && (cloud.metrics.grants < 7 || cloud.metrics.refreshes < 7 || events <= 200)) {
      assert.deepEqual(await target.send({ GetDaemonHealth: null }), { accepted: true })
      await new Promise(resolve => setTimeout(resolve, 35))
    }
    assert.ok(cloud.metrics.grants >= 7); assert.ok(cloud.metrics.refreshes >= 7); assert.ok(events > 200)
    assert.equal(cloud.metrics.connections, 2); assert.equal(cloud.metrics.subscriptions, 1); assert.equal(notices.length, 1)
    assert.ok(cloud.paths.every(path => ["/auth/device/start", "/auth/device/poll", "/auth/client/refresh", "/relay/targets", "/relay/token"].includes(path)), "Cloud carries bootstrap only")
    cloud.revoke(cloud.families.get(publicProfile.clientId!)!)
    await assert.rejects(resumed.client.directory(), authCode("client_revoked"))
    assert.equal(await resumed.store.load(), null); assert.equal(revoked, 1)
    await assert.rejects(target.send({ GetDaemonHealth: null }))
    await new Promise(resolve => setTimeout(resolve, 100))
    const stopped = events
    await new Promise(resolve => setTimeout(resolve, 100))
    assert.equal(events, stopped); assert.equal(cloud.metrics.connections, 2)
  } catch (error) { testError = error; throw error } finally { first.client.stop(); resumed.client.stop(); await cloud.close(testError); await rm(root, { recursive: true, force: true }) }
})

test("MP-08 / MP-11: background client revocation remains explicit on later control requests", async () => {
  const root = await mkdtemp(join(tmpdir(), "kauth-background-revocation-")), cloud = await fixture()
  const terminal = profile(root)
  let deadline: ReturnType<typeof setTimeout> | undefined
  let testError: unknown
  try {
    const linked = await terminal.client.login(cloud.apiUrl, () => {})
    let revoked!: () => void
    const observed = new Promise<void>(resolve => { revoked = resolve })
    await terminal.client.resume(revoked)
    cloud.revoke(cloud.families.get(linked.clientId!)!)
    await Promise.race([
      observed,
      new Promise<never>((_, reject) => { deadline = setTimeout(() => reject(new Error("background revocation was not observed")), 5_000) }),
    ])
    assert.equal(await terminal.store.load(), null)
    await assert.rejects(terminal.client.directory(), authCode("client_revoked"))
    await assert.rejects(terminal.client.issue("remote-a"), authCode("client_revoked"))
  } catch (error) {
    testError = error
    throw error
  } finally {
    clearTimeout(deadline)
    terminal.client.stop()
    await cloud.close(testError)
    await rm(root, { recursive: true, force: true })
  }
})

test("MP-08 / MP-11 BY-03: a Cloud answer that the login ended signs this terminal out once and clears its credential", async () => {
  const root = await mkdtemp(join(tmpdir(), "kauth-signed-out-")), cloud = await fixture()
  const terminal = profile(root)
  let revoked = 0
  let testError: unknown
  try {
    await terminal.client.login(cloud.apiUrl, () => {})
    await terminal.client.resume(() => { revoked++ })
    cloud.setSignedOut()
    await assert.rejects(terminal.client.directory(), authCode("signed_out"))
    assert.equal(await terminal.store.load(), null)
    assert.equal(await terminal.client.profile(), null)
    assert.equal(revoked, 1)
    await assert.rejects(terminal.client.directory(), error => error instanceof CloudClientAuthError)
    assert.equal(revoked, 1)
  } catch (error) {
    testError = error
    throw error
  } finally {
    terminal.client.stop()
    await cloud.close(testError)
    await rm(root, { recursive: true, force: true })
  }
})

test("MP-08 / MP-11 BY-03: a late signed-out answer for an old login cannot clear or invalidate the login that replaced it", async () => {
  const root = await mkdtemp(join(tmpdir(), "kauth-signed-out-stale-")), cloud = await fixture()
  const terminal = profile(root)
  let revoked = 0
  let testError: unknown
  try {
    await terminal.client.login(cloud.apiUrl, () => {})
    await terminal.client.resume(() => { revoked++ })
    const old = (await terminal.store.load())!
    cloud.setSignedOut(); const release = cloud.holdSignedOutAnswers()
    const stale = terminal.client.directory(); const rejected = assert.rejects(stale, authCode("signed_out"))
    while (!cloud.paths.includes("/relay/targets")) await new Promise(resolve => setTimeout(resolve, 5))
    // Another terminal signs this profile out and completes a fresh login while the old request is in flight.
    await terminal.store.clear(); await terminal.store.saveLogin({...old, accessToken: "synthetic-fresh-access", refreshCredential: "synthetic-fresh-refresh", expiresAtMs: Date.now() + 600_000})
    release(); await rejected
    assert.equal((await terminal.store.load())?.accessToken, "synthetic-fresh-access")
    assert.ok(await terminal.client.profile())
    assert.equal(revoked, 0)
    await terminal.store.clear({ loginId: old.loginId })
    assert.equal((await terminal.store.load())?.accessToken, "synthetic-fresh-access", "a clear bound to the old login leaves the new one")
  } catch (error) {
    testError = error
    throw error
  } finally {
    terminal.client.stop()
    await cloud.close(testError)
    await rm(root, { recursive: true, force: true })
  }
})

test("MP-08 / MP-11 BY-03: a profile another terminal signed out is noticed on the next profile read, once", async () => {
  const root = await mkdtemp(join(tmpdir(), "kauth-signed-out-elsewhere-")), cloud = await fixture()
  const terminal = profile(root)
  let revoked = 0
  let testError: unknown
  try {
    await terminal.client.login(cloud.apiUrl, () => {})
    await terminal.client.resume(() => { revoked++ })
    assert.ok(await terminal.client.profile())
    await terminal.store.clear()
    assert.equal(await terminal.client.profile(), null)
    assert.equal(await terminal.client.profile(), null)
    assert.equal(revoked, 1)
  } catch (error) {
    testError = error
    throw error
  } finally {
    terminal.client.stop()
    await cloud.close(testError)
    await rm(root, { recursive: true, force: true })
  }
})

test("MP-08 / MP-11: missing active client authority settles revocation before the background callback", async () => {
  const root = await mkdtemp(join(tmpdir(), "kauth-revocation-race-")), cloud = await fixture()
  const terminal = profile(root)
  let revoked = 0
  let testError: unknown
  try {
    await terminal.client.login(cloud.apiUrl, () => {})
    await terminal.client.resume(() => { revoked++ })
    // Another profile process can remove the credential while this process
    // still owns admitted work and its background refresh is settling.
    await terminal.store.clear()
    await assert.rejects(terminal.client.directory(), authCode("client_revoked"))
    await assert.rejects(terminal.client.issue("remote-a"), authCode("client_revoked"))
    assert.equal(revoked, 1)
  } catch (error) {
    testError = error
    throw error
  } finally {
    terminal.client.stop()
    await cloud.close(testError)
    await rm(root, { recursive: true, force: true })
  }
})

test("detached profiles are independent; logout waits for acknowledgement and cannot revoke kernels", async () => {
  const root = await mkdtemp(join(tmpdir(), "kauth-detached-profiles-")), cloud = await fixture()
  const a = profile(join(root, "a")), b = profile(join(root, "b"))
  let testError: unknown
  try {
    const first = await a.client.login(cloud.apiUrl, () => {})
    const second = await b.client.login(cloud.apiUrl, () => {})
    assert.notEqual(first.clientId, second.clientId)
    assert.equal(cloud.families.size, 2)
    cloud.setFailLogout(true)
    await assert.rejects(a.client.logout(), authCode("fixture_outage"))
    assert.ok(await a.store.load())
    cloud.setFailLogout(false)
    await a.client.logout()
    assert.equal(await a.store.load(), null); assert.ok(await b.store.load())
    assert.equal(cloud.metrics.logouts, 1)
    assert.ok(cloud.families.get(first.clientId!)!.revoked && !cloud.families.get(second.clientId!)!.revoked)
    await b.client.directory()
  } catch (error) { testError = error; throw error } finally { a.client.stop(); b.client.stop(); await cloud.close(testError); await rm(root, { recursive: true, force: true }) }
})

test("detached bootstrap denies profile account conflicts and grants bound to another key", async () => {
  const root = await mkdtemp(join(tmpdir(), "kauth-detached-negative-")), cloud = await fixture()
  const a = profile(join(root, "a")), conflicting = profile(join(root, "conflict")), invalid = profile(join(root, "invalid"))
  let testError: unknown
  try {
    await assert.rejects(conflicting.client.login(cloud.apiUrl, () => {}, "other-account"), authCode("profile_conflict"))
    assert.equal(await conflicting.store.load(), null); assert.equal(cloud.metrics.logouts, 1)
    await a.client.login(cloud.apiUrl, () => {})
    await assert.rejects(a.client.login("https://other-cloud.example.test", () => {}), authCode("profile_conflict"))
    cloud.setWrongKey()
    await assert.rejects(a.client.connect("remote-a"), /did not bind the token/)
    assert.equal(cloud.metrics.connections, 0)
    cloud.setInvalidEnrollment()
    await assert.rejects(invalid.client.login(cloud.apiUrl, () => {}), authCode("invalid_client_enrollment"))
    assert.equal(await invalid.store.load(), null)
  } catch (error) { testError = error; throw error } finally { a.client.stop(); conflicting.client.stop(); invalid.client.stop(); await cloud.close(testError); await rm(root, { recursive: true, force: true }) }
})


test("Cloud pairing bootstrap uses the receiving client profile and refuses a foreign relay before issuance", async () => {
  const root = await mkdtemp(join(tmpdir(), "kauth-pairing-bootstrap-")), cloud = await fixture()
  const previous = process.env.CHARIOX_HOME
  process.env.CHARIOX_HOME = root
  const identity = createCliRelayIdentityStore().getOrCreate()
  const client = new CloudClient()
  let testError: unknown
  try {
    await assert.rejects(issueCloudPairingBootstrapToken("ws://fixture", "remote-a", identity), authCode("login_required"))
    const publicProfile = await client.login(cloud.apiUrl, () => {})
    await assert.rejects(issueCloudPairingBootstrapToken("wss://foreign.invalid", "remote-a", identity), authCode("profile_conflict"))
    assert.equal(cloud.metrics.grants, 0)
    const token = await issueCloudPairingBootstrapToken(publicProfile.relayUrl!, "remote-a", identity)
    const encoded = token.split(".")[1]
    assert.ok(encoded)
    const payload = JSON.parse(Buffer.from(encoded, "base64url").toString())
    assert.equal(payload.public_key_thumbprint, identity.publicKeyThumbprint)
    assert.equal(cloud.metrics.grants, 1)
    assert.equal(cloud.metrics.starts, 1)
  } catch (error) {
    testError = error
    throw error
  } finally {
    client.stop()
    if (previous === undefined) delete process.env.CHARIOX_HOME; else process.env.CHARIOX_HOME = previous
    await cloud.close(testError); await rm(root, { recursive: true, force: true })
  }
})

test("stand-in relay ignores frames after revoke begins closing a socket while still rejecting revoked or expired grants on open sockets", async () => {
  const root = await mkdtemp(join(tmpdir(), "kauth-standin-close-race-")), cloud = await fixture({ grantLifetimeMs: 600 })
  const terminal = profile(root)
  const openSocket = async (token: string) => {
    const socket = new WebSocket(cloud.relayUrl)
    await new Promise<void>((resolve, reject) => { socket.once("open", resolve); socket.once("error", reject) })
    const connected = new Promise<void>((resolve, reject) => {
      socket.once("message", raw => {
        const frame = JSON.parse(String(raw))
        if (frame.kind === "client_connected") resolve()
        else reject(new Error(`unexpected relay frame: ${String(raw)}`))
      })
      socket.once("close", () => reject(new Error("relay closed before client_connected")))
    })
    socket.send(JSON.stringify({ kind: "client_connect", auth_token: token, target: { daemon_id: "remote-a" } }))
    await connected
    return socket
  }
  let testError: unknown
  try {
    const linked = await terminal.client.login(cloud.apiUrl, () => {})
    const firstGrant = await terminal.client.issue("remote-a")
    const renewedGrant = await terminal.client.issue("remote-a")
    const existing = await openSocket(firstGrant.token)
    const existingClosed = new Promise<void>(resolve => existing.once("close", () => resolve()))
    // Mirror the real race: revoke begins closing the existing socket while an in-flight
    // client_connect for a grant issued before revoke is already on the wire.
    cloud.revoke(cloud.families.get(linked.clientId!)!)
    existing.send(JSON.stringify({ kind: "client_connect", auth_token: renewedGrant.token, target: { daemon_id: "remote-a" } }))
    await existingClosed
    assert.equal(cloud.errors.length, 0, "closing socket must ignore post-revoke in-flight frames like apps/relay")

    // A new open socket presenting that revoked grant must still fail the contract with diagnostics.
    const lateSocket = new WebSocket(cloud.relayUrl)
    await new Promise<void>((resolve, reject) => { lateSocket.once("open", resolve); lateSocket.once("error", reject) })
    const lateClosed = new Promise<void>(resolve => lateSocket.once("close", () => resolve()))
    lateSocket.send(JSON.stringify({ kind: "client_connect", auth_token: renewedGrant.token, target: { daemon_id: "remote-a" } }))
    await lateClosed
    assert.equal(cloud.errors.length, 1)
    assert.equal(cloud.errors[0]!.source, "relay")
    assert.equal(cloud.errors[0]!.operation, "client_connect")
    assert.match(cloud.errors[0]!.detail ?? "", /jti=grant-2 .*revoked=true/)

    // An open socket presenting an expired grant for an active family must also still fail the contract.
    const second = profile(join(root, "second"))
    try {
      await second.client.login(cloud.apiUrl, () => {})
      const expiringGrant = await second.client.issue("remote-a")
      await new Promise(resolve => setTimeout(resolve, 650))
      const expiredSocket = new WebSocket(cloud.relayUrl)
      await new Promise<void>((resolve, reject) => { expiredSocket.once("open", resolve); expiredSocket.once("error", reject) })
      const expiredClosed = new Promise<void>(resolve => expiredSocket.once("close", () => resolve()))
      expiredSocket.send(JSON.stringify({ kind: "client_connect", auth_token: expiringGrant.token, target: { daemon_id: "remote-a" } }))
      await expiredClosed
      assert.equal(cloud.errors.length, 2)
      assert.equal(cloud.errors[1]!.source, "relay")
      assert.equal(cloud.errors[1]!.operation, "client_connect")
      assert.match(cloud.errors[1]!.detail ?? "", /jti=grant-3 .*remainingMs=-(?:\d+)|jti=grant-3 .*remainingMs=0\b/)
      assert.match(cloud.errors[1]!.detail ?? "", /revoked=false/)
    } finally {
      second.client.stop()
    }
  } catch (error) {
    testError = error
    throw error
  } finally {
    terminal.client.stop()
    if (testError === undefined) {
      const primary = new Error("primary test assertion")
      await assert.rejects(
        () => cloud.close(primary),
        error => error instanceof Error
          && error.cause === primary
          && error.message.includes("primary test assertion")
          && error.message.includes("relay client_connect")
          && error.message.includes("revoked=true"),
      )
    } else {
      await cloud.close(testError)
    }
    await rm(root, { recursive: true, force: true })
  }
})
