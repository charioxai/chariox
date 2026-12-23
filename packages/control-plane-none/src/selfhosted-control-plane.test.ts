// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { startNavigator } from "@chariox/terminal-domain"
import type { ClientStorage, ClientStorageKey, KernelId, KernelLink, KernelLinkStatus } from "@chariox/terminal-domain"
import { createSelfHostedControlPlane, pairKernel, parseTerminalPairingLink, storedKernelsKey } from "./index.js"

function memoryStorage(initial: Record<string, string> = {}): ClientStorage & { readonly values: Record<string, string> } {
  const values = { ...initial }
  return {
    values,
    read: <T>(key: ClientStorageKey<T>) => values[key.name] === undefined ? undefined : key.parse(values[key.name]!),
    write: <T>(key: ClientStorageKey<T>, value: T) => { values[key.name] = key.serialize(value); return { saved: true } as const },
  }
}

function pairingLink(fields: Record<string, string>): string {
  return `chariox-terminal-pair-v1.${Buffer.from(JSON.stringify(fields)).toString("base64url")}`
}

const link = pairingLink({ relay_url: "wss://relay.example", relay_token: "relay-secret", target_daemon_id: "daemon-1", target_daemon_alias: "studio", terminal_id: "terminal-1" })

test("a pasted terminal pairing link adds its machine, kept in client storage", async () => {
  const storage = memoryStorage()
  const plane = createSelfHostedControlPlane(storage)
  let changes = 0
  plane.kernelDirectory.onChanged(() => { changes += 1 })
  const added = plane.addKernel(`  ${link}\n`)
  assert.equal(added.saved, true)
  assert.deepEqual(await plane.kernelDirectory.list(), [], "a machine that has not admitted this browser yet is not in the directory")
  assert.equal(changes, 1)
  assert.deepEqual(createSelfHostedControlPlane(storage).kernel("daemon-1")?.admission, { state: "pairing", link })
  assert.equal(plane.markPaired("daemon-1").saved, true)
  assert.deepEqual(await plane.kernelDirectory.list(), [{ kernelId: "daemon-1", displayName: "studio", issuer: "pasted", presence: "unknown" }])
  assert.equal(changes, 2)
})

test("the self-hosted relay grant is the pasted relay and token, for the machine that was added", async () => {
  const plane = createSelfHostedControlPlane(memoryStorage(), () => Date.parse("2026-10-22T12:00:00Z"))
  assert.equal(plane.kind, "none")
  assert.equal(plane.relayAccess.issuer, "pasted")
  plane.addKernel(link)
  assert.deepEqual(await plane.relayAccess.grant({ targetDaemonId: "daemon-1", publicKeyThumbprint: "ab" }), {
    relayUrl: "wss://relay.example",
    relayToken: "relay-secret",
    relayTokenExpiresAt: "2026-10-23T12:00:00.000Z",
    target: { kernelRef: "daemon-1", daemonId: "daemon-1", status: "online" },
  })
  await assert.rejects(plane.relayAccess.grant({ targetDaemonId: "daemon-2" }), /No machine daemon-2 is added in this browser/)
  await assert.rejects(plane.relayAccess.localLease({ daemonId: "daemon-1" }, "ab"), /offered by Chariox Cloud/)
})

test("without Cloud there is nothing to sign in to and nothing hosted", async () => {
  const plane = createSelfHostedControlPlane(memoryStorage())
  await plane.identity.ensureSession()
  assert.equal(await plane.identity.principal(), "self-hosted")
  assert.deepEqual(plane.entitlements, { hosted: false })
  assert.deepEqual(plane.hostedPrograms, { programs: [] })
  assert.deepEqual(await plane.kernelDirectory.list(), [])
})

test("pairing marks the machine paired, and removing it forgets it", async () => {
  const storage = memoryStorage()
  const plane = createSelfHostedControlPlane(storage)
  plane.addKernel(link)
  assert.equal(plane.markPaired("daemon-1").saved, true)
  assert.deepEqual(plane.kernel("daemon-1")?.admission, { state: "paired" })
  assert.deepEqual(plane.markPaired("daemon-9"), { saved: false, reason: "Machine daemon-9 is no longer added in this browser." })
  assert.deepEqual(plane.removeKernel("daemon-1"), { saved: true })
  assert.deepEqual(await plane.kernelDirectory.list(), [])
})

test("pairing links that cannot reach a machine are refused with what to do next", () => {
  const refused = (text: string) => { const parsed = parseTerminalPairingLink(text); assert.equal(parsed.ok, false); return parsed.ok ? "" : parsed.reason }
  assert.match(refused("wss://relay.example"), /not a terminal pairing link/)
  assert.match(refused("chariox-terminal-pair-v1.%%%"), /damaged/)
  assert.match(refused(pairingLink({ relay_url: "wss://relay.example", relay_token: "t", target_daemon_id: "d" })), /missing its relay, machine or terminal/)
  assert.match(refused(pairingLink({ relay_url: "https://relay.example", relay_token: "t", target_daemon_id: "d", terminal_id: "x" })), /not a WebSocket address/)
})

test("stored machines that do not match the schema read as none", () => {
  const storage = memoryStorage({ [storedKernelsKey.name]: JSON.stringify([{ kernelId: "d", admission: { state: "paired" } }]) })
  assert.equal(storage.read(storedKernelsKey), undefined)
  assert.equal(memoryStorage({ [storedKernelsKey.name]: "not json" }).read(storedKernelsKey), undefined)
})

function fakeLink(answer: (request: unknown) => unknown, state: "ready" | "unreachable" = "ready"): KernelLink & { readonly requests: unknown[] } {
  const requests: unknown[] = []
  return {
    requests,
    kernelId: "daemon-1" as KernelId,
    async send<T>(request: unknown) { requests.push(request); return answer(request) as T },
    watchResources: async () => [],
    onEvent: () => () => {},
    watchRoomList: async () => {},
    watchSession: async () => {}, unwatchSession: async () => {},
    status: () => state === "ready" ? { state, protocol: null } : { state, reason: "target daemon is not connected to relay" },
    onStatus: () => () => {},
    close: async () => {},
  }
}

test("pairing joins the machine's link with this client's relay key, as a web terminal", async () => {
  const plane = createSelfHostedControlPlane(memoryStorage())
  plane.addKernel(link)
  const kernel = plane.kernel("daemon-1")!
  const link1 = fakeLink(() => ({ TerminalPairingLinkJoined: { pairing: { public_key_thumbprint: "ab", target_daemon_id: "daemon-1", relay_url: "wss://relay.example" } } }))
  assert.deepEqual(await pairKernel(link1, kernel, "ab"), { paired: true })
  assert.deepEqual(link1.requests, [{ JoinTerminalPairingLink: { pairing_link: link, terminal_id: "terminal-1", terminal_type: "web", alias: null, public_key_thumbprint: "ab" } }])
  const otherKey = fakeLink(() => ({ TerminalPairingLinkJoined: { pairing: { public_key_thumbprint: "cd", target_daemon_id: "daemon-1", relay_url: "wss://relay.example" } } }))
  assert.match((await pairKernel(otherKey, kernel, "ab") as { reason: string }).reason, /different key/)
  const refused = fakeLink(() => { throw new Error("pairing link expired") })
  assert.match((await pairKernel(refused, kernel, "ab") as { reason: string }).reason, /refused the pairing link \(pairing link expired\)/)
  const paired = fakeLink(() => { throw new Error("must not be called") })
  assert.deepEqual(await pairKernel(paired, { ...kernel, admission: { state: "paired" } }, "ab"), { paired: true })
  assert.deepEqual(paired.requests, [])
})

test("a machine the relay cannot reach yet has not refused the link; the caller keeps it and retries", async () => {
  const plane = createSelfHostedControlPlane(memoryStorage())
  plane.addKernel(link)
  const offline = fakeLink(() => { throw new Error("target daemon is not connected to relay") }, "unreachable")
  await assert.rejects(pairKernel(offline, plane.kernel("daemon-1")!, "ab"), /not connected to relay/)
  assert.deepEqual(plane.kernel("daemon-1")?.admission, { state: "pairing", link })
})

const scopedLink = pairingLink({ relay_url: "wss://relay.example", relay_token: "operator-client-token-required", target_daemon_id: "daemon-2", terminal_id: "terminal-2" })

test("a scoped relay's link names no usable token: the client token is asked for, never the placeholder", async () => {
  const plane = createSelfHostedControlPlane(memoryStorage())
  const refused = plane.addKernel(scopedLink)
  assert.equal(refused.saved, false)
  assert.match(refused.saved ? "" : refused.reason, /client token/)
  assert.deepEqual(plane.kernels(), [])
  const added = plane.addKernel(scopedLink, "  client-secret ")
  assert.equal(added.saved, true)
  const grant = await plane.relayAccess.grant({ targetDaemonId: "daemon-2" } as never)
  assert.equal(grant.relayToken, "client-secret")
})

test("a stored machine that still holds the placeholder is not granted", async () => {
  const stored = { kernelId: "daemon-2", displayName: "daemon-2", relayUrl: "wss://relay.example", relayToken: "operator-client-token-required", terminalId: "t", admission: { state: "paired" } }
  const plane = createSelfHostedControlPlane(memoryStorage({ [storedKernelsKey.name]: JSON.stringify([stored]) }))
  await assert.rejects(plane.relayAccess.grant({ targetDaemonId: "daemon-2" } as never), /client token/)
})

for (const recovery of ["automatic", "chosen"] as const) test(`a paired self-hosted entry recovers after settlement when ${recovery}`, async () => {
  const plane = createSelfHostedControlPlane(memoryStorage())
  assert.equal(plane.addKernel(link).saved, true)
  assert.equal(plane.markPaired("daemon-1").saved, true)
  const entries = await plane.kernelDirectory.list()
  assert.equal(entries[0]?.presence, "unknown")
  assert.equal(entries[0]?.lastSeenAt, undefined)
  let now = 1_000, opens = 0, available = false
  const timers: { at: number; run: () => void; cancelled: boolean }[] = []
  const schedule = (run: () => void, delay: number) => {
    const timer = { at: now + delay, run, cancelled: false }; timers.push(timer)
    return () => { timer.cancelled = true }
  }
  const step = async (ms: number) => {
    const end = now + ms
    while (true) {
      const next = timers.filter(timer => !timer.cancelled && timer.at <= end).sort((a, b) => a.at - b.at)[0]
      if (!next) break
      next.cancelled = true; now = next.at; next.run()
      await new Promise(resolve => setTimeout(resolve, 0))
    }
    now = end
  }
  const navigator = startNavigator({ directory: plane.kernelDirectory, now: () => now, schedule, openKernelLink: () => {
    opens++
    if (available) return fakeLink(() => ({}), "ready")
    const failed = fakeLink(() => Promise.reject(new Error("machine is offline")), "unreachable")
    let status: KernelLinkStatus = { state: "connecting" }
    const listeners = new Set<(status: KernelLinkStatus) => void>()
    failed.status = () => status
    failed.onStatus = listener => { listeners.add(listener); return () => { listeners.delete(listener) } }
    setTimeout(() => { status = { state: "unreachable", reason: "machine is offline" }; for (const listener of listeners) listener(status) }, 0)
    return failed
  } })
  try {
    await new Promise(resolve => setTimeout(resolve, 0))
    await step(60_000)
    assert.equal(navigator.kernels.get().byId["daemon-1"]?.connectivity.state, "unreachable")
    const settled = opens
    available = true
    if (recovery === "chosen") navigator.reconnectKernel("daemon-1" as KernelId)
    else await step(30_000)
    await step(0)
    assert.ok(opens > settled, "the paired entry must open a link without reloading")
    assert.ok(opens <= settled + 1, "settled recovery is bounded, without a retry burst")
    assert.equal(navigator.kernels.get().byId["daemon-1"]?.connectivity.state, "connected")
  } finally { await navigator.close() }
})
