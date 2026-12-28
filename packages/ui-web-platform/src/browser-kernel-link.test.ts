// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { RelayAccessEndedError, KernelNeedsUpdate, webMinimumKernelProtocol, type KernelEventRecord, type KernelEventSource, type KernelId, type KernelLinkStatus, type RelayAccess, type RelayGrant } from "@chariox/terminal-domain"
import { shareKernelLinks } from "@chariox/terminal-domain/dist/platform/shared-kernel-links.js"

import type { BrowserKernelBootstrap } from "@chariox/kernel-transport/browser-kernel-client"
import type { KernelEventContext } from "@chariox/kernel-transport/browser-kernel-subscriptions"
import { openBrowserKernelLink, type DeviceNetwork, type KernelLinkClient } from "./browser-kernel-link.js"

const kernelId = "kernel-a" as KernelId

class FakeClient implements KernelLinkClient {
  localDaemonProtocolVersion: number | undefined = webMinimumKernelProtocol
  connects = 0
  closes = 0
  failConnects = 0
  private readonly lossListeners = new Set<() => void>()
  async connect() {
    this.connects++
    if (this.failConnects > 0) { this.failConnects--; throw new Error("relay refused the connection") }
  }
  async readProtocol() { await this.send({ RelayStatus: null }) }
  async send<TResponse>(_request?: object): Promise<TResponse> { return {} as TResponse }
  roomSubscriptions: [string, string][] = []
  async subscribeToKernelEvents(roomId: string, attachmentId: string) { this.roomSubscriptions.push([roomId, attachmentId]) }
  retiredSubscriptions: [string, string][] = []
  async unsubscribeFromKernelEvents(roomId: string, attachmentId: string) { this.retiredSubscriptions.push([roomId, attachmentId]) }
  subscriptions = 0
  async subscribeToRoomList() { this.subscriptions++ }
  async watchKernelResources() { return [] }
  private readonly eventHandlers = new Set<(event: KernelEventRecord, context?: KernelEventContext) => void>()
  onKernelEvent(handler: (event: KernelEventRecord, context?: KernelEventContext) => void) { this.eventHandlers.add(handler); return () => { this.eventHandlers.delete(handler) } }
  emit(event: KernelEventRecord, context?: KernelEventContext) { for (const handler of this.eventHandlers) handler(event, context) }
  onControlTransportLost(listener: () => void) { this.lossListeners.add(listener); return () => { this.lossListeners.delete(listener) } }
  async close() { this.closes++ }
  lose() { for (const listener of this.lossListeners) listener() }
}

function open(options: { readonly clients?: FakeClient[]; readonly reconnectDelayMs?: number; readonly pairing?: boolean; readonly network?: DeviceNetwork } = {}) {
  const clients = options.clients ?? [new FakeClient()]
  const created: FakeClient[] = []
  const relayAccess = { issuer: "pasted", grant: async () => ({}) as RelayGrant } as unknown as RelayAccess<RelayGrant>
  const link = openBrowserKernelLink(kernelId, {
    relayAccess,
    publicKeyThumbprint: async () => "thumbprint",
    createClient: (_bootstrap: BrowserKernelBootstrap) => {
      const next = clients[created.length] ?? new FakeClient()
      created.push(next)
      return next
    },
    reconnectDelayMs: options.reconnectDelayMs ?? 5,
    ...(options.pairing ? { pairing: true } : {}),
    ...(options.network ? { network: options.network } : {}),
  })
  const states: KernelLinkStatus["state"][] = []
  link.onStatus(status => states.push(status.state))
  return { link, created, states }
}

/** A self-hosted kernel that has not paired this browser's key: it answers nothing but the join. */
class UnpairedKernelClient extends FakeClient {
  readonly requests: string[] = []
  async send<TResponse>(request: object): Promise<TResponse> {
    const name = Object.keys(request)[0]!
    this.requests.push(name)
    if (name !== "JoinTerminalPairingLink") throw new Error("authorization_denied: terminal key is unpaired or revoked")
    return { TerminalPairingLinkJoined: {} } as TResponse
  }
}

const settle = (ms = 40) => new Promise(resolve => setTimeout(resolve, ms))

test("WT-02 a lost control connection shows as reconnecting and the link recovers by itself", async () => {
  const transport = new FakeClient()
  const { link, states } = open({ clients: [transport] })
  await settle()
  assert.equal(link.status().state, "ready")
  transport.failConnects = 2
  transport.lose()
  assert.equal(link.status().state, "reconnecting")
  await settle(100)
  assert.equal(link.status().state, "ready")
  assert.equal(states[0], "ready")
  assert.ok(states.includes("reconnecting"))
  assert.equal(states.at(-1), "ready")
  await link.close()
})

test("WT-02 a lost connection that comes back at once is ready again", async () => {
  const transport = new FakeClient()
  const { link } = open({ clients: [transport] })
  await settle()
  transport.lose()
  assert.equal(link.status().state, "reconnecting")
  await settle()
  assert.equal(link.status().state, "ready")
  await link.close()
})

test("WT-02 a closed link stops trying to reconnect", async () => {
  const transport = new FakeClient()
  const { link } = open({ clients: [transport] })
  await settle()
  transport.failConnects = 100
  transport.lose()
  await settle(30)
  await link.close()
  const attempts = transport.connects
  await settle(60)
  assert.equal(transport.connects, attempts)
})

test("WT-02 a client whose first connect fails is disposed, once per attempt", async () => {
  for (let attempt = 0; attempt < 3; attempt++) {
    const failing = new FakeClient()
    failing.failConnects = 1
    const { link, created } = open({ clients: [failing] })
    await settle()
    assert.equal(link.status().state, "unreachable")
    assert.equal(created.length, 1)
    assert.ok(failing.closes >= 1, "the failed client is closed")
    await link.close()
    assert.ok(failing.closes >= 1)
  }
})

test("WT-02 closing while the first connect is pending disposes the client", async () => {
  const slow = new FakeClient()
  let release: () => void = () => {}
  slow.connect = () => new Promise<void>((resolve) => { release = resolve })
  const { link } = open({ clients: [slow] })
  await settle()
  const closing = link.close()
  release()
  await closing
  assert.ok(slow.closes >= 1)
})

test("WT-02 closing before the access grant arrives creates no client", async () => {
  const created: FakeClient[] = []
  let grantAccess: (grant: RelayGrant) => void = () => {}
  const relayAccess = { issuer: "pasted", grant: () => new Promise<RelayGrant>(resolve => { grantAccess = resolve }) } as unknown as RelayAccess<RelayGrant>
  const link = openBrowserKernelLink(kernelId, {
    relayAccess,
    publicKeyThumbprint: async () => "thumbprint",
    createClient: () => { const next = new FakeClient(); created.push(next); return next },
  })
  await settle()
  const closing = link.close()
  let finished = false
  void closing.then(() => { finished = true })
  await settle()
  try { assert.equal(finished, true, "closing does not wait for an outstanding access grant") }
  finally { grantAccess({} as RelayGrant); await closing }
  assert.equal(created.length, 0)
})

test("WT-04 watching the Room list subscribes once the connection is up", async () => {
  const transport = new FakeClient()
  const { link } = open({ clients: [transport] })
  await link.watchRoomList()
  assert.equal(transport.subscriptions, 1)
  assert.equal(transport.connects, 1)
  await link.close()
})

test("a Room watches its kernel-owned attachment over the ordinary event subscription", async () => {
  const client = new FakeClient()
  const { link } = open({ clients: [client] })
  await link.watchSession("room-1", "attachment-1")
  assert.deepEqual(client.roomSubscriptions, [["room-1", "attachment-1"]])
  await link.close()
})

test("a Room ends the event subscription of an attachment it retires", async () => {
  const client = new FakeClient()
  const { link } = open({ clients: [client] })
  await link.watchSession("room-1", "attachment-1")
  await link.unwatchSession("room-1", "attachment-1")
  assert.deepEqual(client.retiredSubscriptions, [["room-1", "attachment-1"]])
  await link.close()
})

test("UX-RELAY-PER-VIEW a Room event names the attachment whose subscription carried it", async () => {
  const client = new FakeClient()
  const { link } = open({ clients: [client] })
  const heard: [string, KernelEventSource | undefined][] = []
  link.onEvent((event, source) => heard.push([event.event, source]))
  await link.client
  client.emit({ event: "terminal_output" }, { scope: "session", sessionId: "room-1", attachmentId: "attachment-1" })
  client.emit({ event: "room_list_changed" }, { scope: "room_list", sessionId: "", attachmentId: "" })
  client.emit({ event: "display_transport_lost" })
  assert.deepEqual(heard, [["terminal_output", { attachmentId: "attachment-1" }], ["room_list_changed", undefined], ["display_transport_lost", undefined]])
  await link.close()
})

test("the browser link exposes its connected protocol to registered-surface capture", async () => {
  const transport = new FakeClient(); transport.localDaemonProtocolVersion = webMinimumKernelProtocol
  const { link } = open({ clients: [transport] })
  try {
    assert.equal(link.localDaemonProtocolVersion, undefined)
    await link.client
    assert.equal(link.localDaemonProtocolVersion, webMinimumKernelProtocol)
  } finally { await link.close() }
})

test("a relay connection is not ready until the kernel itself answers, including reconnects", async () => {
  const transport = new FakeClient()
  let available = false
  transport.send = async <TResponse>() => { if (!available) throw new Error("The machine did not answer."); return {} as TResponse }
  const first = open({ clients: [transport] })
  try {
    await settle()
    assert.equal(first.link.status().state, "unreachable", "a relay socket alone cannot establish kernel readiness")
  } finally { await first.link.close() }
  available = true
  const recovered = open({ clients: [transport] })
  try {
    await settle(); assert.equal(recovered.link.status().state, "ready")
    available = false; transport.lose(); await settle(30)
    const status = recovered.link.status()
    assert.equal(status.state, "reconnecting")
    assert.equal(status.state === "reconnecting" && status.attemptFailed, true)
    available = true; await settle(30)
    assert.equal(recovered.link.status().state, "ready")
  } finally { await recovered.link.close() }
})

test("a stalled connection attempt ends with failure so sustained outages can be confirmed", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const transport = new FakeClient()
  transport.connect = () => new Promise<void>(() => {})
  const { link } = open({ clients: [transport] })
  const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve() }
  try {
    await flush(); assert.equal(link.status().state, "connecting")
    t.mock.timers.tick(10_000); await flush()
    assert.equal(link.status().state, "unreachable")
  } finally { await link.close() }
})

test("a retired browser link refuses late grant renewals from its transport", async () => {
  let renew!: () => Promise<BrowserKernelBootstrap>
  let grants = 0
  const transport = new FakeClient()
  const relayAccess = { issuer: "cloud", grant: async () => { grants++; return {} as RelayGrant } } as unknown as RelayAccess<RelayGrant>
  const link = openBrowserKernelLink(kernelId, { relayAccess, publicKeyThumbprint: async () => "thumbprint", createClient: (_bootstrap, refresh) => { renew = refresh; return transport } })
  await link.client
  await link.close()
  await assert.rejects(renew(), /closed/)
  assert.equal(grants, 1, "retired transports cannot request relay grants")
})

test("closing during a renewal's key lookup prevents its relay grant", async () => {
  let renew!: () => Promise<BrowserKernelBootstrap>
  let release!: (thumbprint: string) => void
  let lookups = 0, grants = 0
  const relayAccess = { issuer: "cloud", grant: async () => { grants++; return {} as RelayGrant } } as unknown as RelayAccess<RelayGrant>
  const link = openBrowserKernelLink(kernelId, {
    relayAccess,
    publicKeyThumbprint: () => ++lookups === 1 ? Promise.resolve("thumbprint") : new Promise(resolve => { release = resolve }),
    createClient: (_bootstrap, refresh) => { renew = refresh; return new FakeClient() },
  })
  await link.client
  const pending = renew()
  await link.close()
  release("thumbprint")
  await assert.rejects(pending, /closed/)
  assert.equal(grants, 1)
})

test("WT-02 TR-17 the link that joins a pairing link is ready on the relay alone, so the join is the kernel's first request", async () => {
  const unpaired = new UnpairedKernelClient()
  const { link } = open({ clients: [unpaired], pairing: true })
  await settle()
  assert.equal(link.status().state, "ready")
  assert.deepEqual(unpaired.requests, [])
  await link.send({ JoinTerminalPairingLink: { pairing_link: "link", terminal_id: "terminal-1", terminal_type: "web", alias: null, public_key_thumbprint: "thumbprint" } })
  assert.deepEqual(unpaired.requests, ["JoinTerminalPairingLink"])
  await link.close()
})

test("WT-02 TR-17 any other link still proves the kernel answers before it is ready", async () => {
  const unpaired = new UnpairedKernelClient()
  const { link } = open({ clients: [unpaired] })
  await settle()
  assert.equal(link.status().state, "unreachable")
  assert.deepEqual(unpaired.requests, ["RelayStatus"])
  await link.close()
})

test("readiness waits for protocol discovery again after reconnect", async () => {
  const transport = new FakeClient()
  let release!: () => void
  transport.readProtocol = () => new Promise(resolve => { release = resolve })
  const { link } = open({ clients: [transport] })
  try {
    await settle()
    assert.equal(link.status().state, "connecting")
    transport.localDaemonProtocolVersion = webMinimumKernelProtocol
    release(); await link.client
    assert.deepEqual(link.status(), { state: "ready", protocol: webMinimumKernelProtocol })
    transport.lose(); await settle()
    assert.equal(link.status().state, "reconnecting")
    transport.localDaemonProtocolVersion = webMinimumKernelProtocol
    release(); await settle()
    assert.deepEqual(link.status(), { state: "ready", protocol: webMinimumKernelProtocol })
  } finally { await link.close() }
})

test("a machine updated and restarted behind a relay that stayed up is ready with its new protocol", async () => {
  const transport = new FakeClient()
  const { link, states } = open({ clients: [transport] })
  const resumed = (scope: KernelEventContext["scope"]) => transport.emit({ event: "transport_resumed" }, { scope } as KernelEventContext)
  let reads = 0
  let installed = webMinimumKernelProtocol
  transport.readProtocol = async () => { reads++; transport.localDaemonProtocolVersion = installed }
  try {
    await link.client; await settle()
    reads = 0
    resumed("room_list"); resumed("kernel_resources"); await settle()
    assert.equal(reads, 1, "subscriptions that resume together ask once")
    assert.deepEqual(states, ["ready"], "the same protocol is no news")
    installed = webMinimumKernelProtocol + 1
    resumed("session"); await settle()
    assert.equal(reads, 1, "a Room's own resume asks nothing")
    resumed("room_list"); await settle()
    assert.deepEqual(link.status(), { state: "ready", protocol: webMinimumKernelProtocol + 1 })
    assert.deepEqual(states, ["ready", "ready"])
  } finally { await link.close() }
})

test("a machine slow to say its version keeps its working link and is asked again; only a lost connection reads as reconnecting", async () => {
  const transport = new FakeClient()
  const { link, states } = open({ clients: [transport] })
  const resumed = () => transport.emit({ event: "transport_resumed" }, { scope: "room_list" } as KernelEventContext)
  try {
    await link.client; await settle()
    const read = transport.readProtocol.bind(transport)
    let answers = 0
    transport.readProtocol = async () => { if (answers++ === 0) throw new Error("RelayStatus timed out"); transport.localDaemonProtocolVersion = webMinimumKernelProtocol + 1; await read() }
    resumed(); await settle()
    assert.deepEqual(link.status(), { state: "ready", protocol: webMinimumKernelProtocol + 1 })
    assert.deepEqual(states, ["ready", "ready"], "the open views keep their attachments")
    let refuse!: (error: Error) => void
    transport.readProtocol = () => new Promise((_resolve, reject) => { refuse = reject })
    resumed(); await settle()
    transport.lose()
    assert.equal(link.status().state, "reconnecting", "a connection lost while the machine is asked is said at once")
    transport.readProtocol = read
    refuse(new Error("relay connection closed")); await settle()
    assert.deepEqual(states, ["ready", "ready", "reconnecting", "reconnecting", "ready"])
  } finally { await link.close() }
})

/** The device's network as the browser reports it (`navigator.onLine` and its online/offline events). */
function fakeNetwork() {
  let online = true
  const listeners = new Set<() => void>()
  return { network: { online: () => online, onChange(listener: () => void) { listeners.add(listener); return () => { listeners.delete(listener) } } }, set(value: boolean) { online = value; for (const listener of listeners) listener() }, listeners }
}

test("UX-OFFLINE-SEND a device going offline says so at once, never as a lost kernel, and is back as soon as its network is", async () => {
  const transport = new FakeClient()
  const device = fakeNetwork()
  const { link } = open({ clients: [transport], network: device.network, reconnectDelayMs: 60_000 })
  await settle()
  assert.equal(link.status().state, "ready")
  transport.failConnects = 1
  device.set(false)
  transport.lose()
  const lost = link.status()
  assert.equal(lost.state, "reconnecting")
  assert.equal(lost.state === "reconnecting" && lost.networkOffline, true, "the link says the device is offline")
  await settle()
  const retried = link.status()
  assert.equal(retried.state === "reconnecting" && retried.networkOffline, true, "a failed attempt while offline still says the device is offline")
  device.set(true)
  await settle()
  assert.equal(link.status().state, "ready", "back online, the link reconnects without waiting out its retry pause")
  await link.close()
  assert.equal(device.listeners.size, 0)
})

// Landing 8 item 5: a kernel the web cannot open ends in one final state.
test("a kernel older than the web's minimum is Needs update at once, and the link does not try again", async () => {
  const transport = new FakeClient(); transport.localDaemonProtocolVersion = 700
  const { link, states } = open({ clients: [transport], reconnectDelayMs: 5 })
  await settle(80)
  assert.deepEqual(link.status(), { state: "needs-update", protocol: 700 })
  assert.deepEqual(states, ["needs-update"], "no spinner on the way: not reconnecting, not unreachable")
  assert.equal(transport.connects, 1, "no retry changes the kernel's age")
  await link.close()
})

test("a kernel that reports no protocol at all is Needs update too, not a reconnect that never ends", async () => {
  const transport = new FakeClient()
  transport.readProtocol = async () => { throw new KernelNeedsUpdate(null) }
  const { link, states } = open({ clients: [transport], reconnectDelayMs: 5 })
  await settle(80)
  assert.deepEqual(link.status(), { state: "needs-update", protocol: null })
  assert.deepEqual(states, ["needs-update"])
  assert.equal(transport.connects, 1)
  await link.close()
})

test("a kernel that falls behind on a reconnect (updated back, say) is Needs update and stops retrying", async () => {
  const transport = new FakeClient()
  const { link, states } = open({ clients: [transport], reconnectDelayMs: 5 })
  await settle()
  transport.localDaemonProtocolVersion = 600
  transport.lose()
  await settle(80)
  assert.equal(link.status().state, "needs-update")
  assert.deepEqual(states, ["ready", "reconnecting", "needs-update"])
  await link.close()
})

for (const protocol of [webMinimumKernelProtocol - 1, webMinimumKernelProtocol]) test(`admission requires protocol ${webMinimumKernelProtocol}: kernel ${protocol}`, async () => {
  const transport = new FakeClient(); transport.localDaemonProtocolVersion = protocol
  const { link, states } = open({ clients: [transport] })
  try {
    await settle(80)
    const expected = protocol < webMinimumKernelProtocol ? "needs-update" : "ready"
    assert.deepEqual(link.status(), { state: expected, protocol })
    assert.deepEqual(states, [expected])
    assert.equal(transport.connects, 1)
  } finally { await link.close() }
})

for (const issuer of ["cloud", "pasted"] as const) {
  test(`756 ${issuer} relay expiry remains reconnecting without claiming sign-out`, async () => {
    class ExpiredClient extends FakeClient {
      expired = false
      override async send<TResponse>(request?: object): Promise<TResponse> {
        if (this.expired) throw new Error("relay authorization expired or renewal denied")
        return super.send<TResponse>(request)
      }
    }
    const transport = new ExpiredClient()
    const link = openBrowserKernelLink(kernelId, {
      relayAccess: { issuer, grant: async () => ({}) as RelayGrant, localLease: async () => ({ relayToken: "unused" }) } as RelayAccess<RelayGrant>,
      publicKeyThumbprint: async () => "thumbprint", createClient: () => transport,
      reconnectDelayMs: 5,
    })
    try {
      await link.client
      transport.expired = true
      await assert.rejects(link.send({ RelayStatus: null }), /relay authorization expired/)
      assert.equal(link.status().state, issuer === "cloud" ? "reconnecting" : "access-expired")
    } finally { await link.close() }
  })
}

test("756 a confirmed ended Cloud session still requires sign-in", async () => {
  const link = openBrowserKernelLink(kernelId, {
    relayAccess: { issuer: "cloud", grant: async () => { throw new RelayAccessEndedError("The authorization session ended.") }, localLease: async () => ({ relayToken: "unused" }) },
    publicKeyThumbprint: async () => "thumbprint", createClient: () => new FakeClient(),
  })
  try { await assert.rejects(link.client, RelayAccessEndedError); await settle(1); assert.deepEqual(link.status(), { state: "access-expired", issuer: "cloud" }) }
  finally { await link.close() }
})

test("a second transport loss while a reconnect attempt is already in flight does not start a concurrent reconnect", async () => {
  let releaseSecond!: () => void
  const transport = new FakeClient()
  const baseConnect = transport.connect.bind(transport)
  transport.connect = async () => {
    if (transport.connects >= 1) {
      transport.connects += 1
      await new Promise<void>(resolve => { releaseSecond = resolve })
      return
    }
    await baseConnect()
  }
  const { link } = open({ clients: [transport], reconnectDelayMs: 5 })
  try {
    await link.client
    assert.equal(transport.connects, 1)
    transport.lose()
    await settle(10)
    assert.equal(transport.connects, 2)
    transport.lose()
    await settle(10)
    assert.equal(transport.connects, 2, "second loss during in-flight reconnect must not overlap connect()")
    releaseSecond()
    await settle(10)
    assert.equal(link.status().state, "ready")
  } finally { await link.close() }
})

test("closing a link synchronously from onStatus during a failed reconnect schedules no further retry", async () => {
  const transport = new FakeClient()
  const { link } = open({ clients: [transport], reconnectDelayMs: 5 })
  await link.client
  transport.failConnects = 10
  link.onStatus(status => {
    if (status.state === "reconnecting" && status.attemptFailed) void link.close()
  })
  transport.lose()
  await settle(40)
  assert.equal(transport.connects, 2, "no retry fires after synchronous close inside onStatus")
})

test("row 2335: ui_surface and device_unlocked transport_resumed do not trigger protocol re-reads", async () => {
  const transport = new FakeClient()
  const { link } = open({ clients: [transport] })
  let reads = 0
  transport.readProtocol = async () => { reads++ }
  try {
    await link.client; await settle()
    reads = 0
    transport.emit({ event: "transport_resumed" }, { scope: "ui_surface" } as KernelEventContext)
    transport.emit({ event: "transport_resumed", source: "device_unlocked" } as KernelEventRecord, { scope: "room_list" } as KernelEventContext)
    await settle()
    assert.equal(reads, 0, "ui_surface and device_unlocked resumes must not probe RelayStatus")
  } finally { await link.close() }
})

test("row 2296: transport_resumed wakes a sleeping control reconnect immediately", async () => {
  const transport = new FakeClient()
  const { link } = open({ clients: [transport], reconnectDelayMs: 60_000 })
  try {
    await link.client
    transport.failConnects = 1
    transport.lose()
    await settle(20)
    assert.equal(link.status().state, "reconnecting")
    assert.equal(transport.connects, 2, "first reconnect failed and is now sleeping on the 60s backoff timer")
    transport.emit({ event: "transport_resumed" }, { scope: "session", sessionId: "room-1", attachmentId: "att-1" })
    await settle(20)
    assert.equal(transport.connects, 3, "transport_resumed wakes the sleeping reconnect immediately")
    assert.equal(link.status().state, "ready", "link returns to ready as soon as the kernel answers again")
  } finally { await link.close() }
})

test("row 2296 review: target_not_connected during initial connect stays unreachable and reconnects via a new link once back", async () => {
  let machineUp = false
  const created: FakeClient[] = []
  const relayAccess = { issuer: "pasted", grant: async () => ({}) as RelayGrant } as unknown as RelayAccess<RelayGrant>
  const openShared = shareKernelLinks(id => openBrowserKernelLink(id, {
    relayAccess,
    publicKeyThumbprint: async () => "thumbprint",
    reconnectDelayMs: 5,
    createClient: () => {
      const client = new FakeClient()
      let disposed = false
      const baseConnect = client.connect.bind(client)
      const baseClose = client.close.bind(client)
      client.connect = async () => {
        if (disposed) throw new Error("kernel client closed")
        await baseConnect()
      }
      client.readProtocol = async () => {
        if (!machineUp) {
          // Mirror BrowserKernelClient.recoverRelayRequest on target_not_connected during initial RelayStatus:
          // control-loss fires before readProtocol rejects, and client.close() disposes the transport afterward.
          client.lose()
          throw new Error("target daemon is not connected to relay (code=target_not_connected)")
        }
      }
      client.close = async () => {
        disposed = true
        await baseClose()
      }
      created.push(client)
      return client
    },
  }))

  const first = openShared(kernelId)
  await assert.rejects(() => first.send({ RelayStatus: null }), /target_not_connected/)
  await settle(60)

  const awayStatus = first.status()
  assert.equal(awayStatus.state, "unreachable", `initial failure must stay unreachable, got ${JSON.stringify(awayStatus)}`)
  assert.match(awayStatus.reason, /target_not_connected/, "unreachable status keeps the relay refusal reason")
  assert.equal(created.length, 1)
  assert.equal(created[0]!.connects, 1, "no reconnect loop runs on the disposed initial transport")
  assert.equal(created[0]!.closes, 1, "failed initial transport was closed once")
  await first.close()

  // Machine comes back: shareKernelLinks must replace the finished unreachable link with a fresh one.
  machineUp = true
  const second = openShared(kernelId)
  try {
    await settle(30)
    assert.equal(created.length, 2, "must connect through a new link once the machine is back")
    assert.equal(second.status().state, "ready", "new link reaches ready")
  } finally {
    await second.close()
  }
})

test("row 2296 review: late reconnect failure never overwrites access-expired or needs-update", async () => {
  for (const terminalError of [
    new RelayAccessEndedError("session expired"),
    new KernelNeedsUpdate(900),
  ]) {
    const transport = new FakeClient()
    let releaseStuckReconnect!: () => void
    const baseConnect = transport.connect.bind(transport)
    transport.connect = async () => {
      if (transport.connects >= 1) {
        transport.connects += 1
        await new Promise<void>(resolve => { releaseStuckReconnect = resolve })
        throw new Error("late transport error")
      }
      await baseConnect()
    }
    const { link } = open({ clients: [transport], reconnectDelayMs: 5 })
    try {
      await link.client
      // Trigger a reconnect that fails with a terminal error (access-expired / needs-update),
      // while also verifying a subsequent onControlTransportLost cannot overwrite that terminal state.
      transport.readProtocol = async () => { throw terminalError }
      // First fail directly to enter terminal state:
      transport.connect = async () => { transport.connects += 1 }
      transport.lose()
      await settle(25)
      const expectedState = terminalError instanceof RelayAccessEndedError ? "access-expired" : "needs-update"
      assert.equal(link.status().state, expectedState)
      const connectsAtTerminal = transport.connects

      // Late control-loss after terminal state must be ignored and never schedule retries.
      transport.connect = async () => {
        transport.connects += 1
        await new Promise<void>(resolve => { releaseStuckReconnect = resolve })
        throw new Error("late transport error")
      }
      transport.lose()
      await settle(40)
      assert.equal(link.status().state, expectedState, `late loss must not overwrite ${expectedState}`)
      assert.equal(transport.connects, connectsAtTerminal, "no reconnect runs after terminal state")
    } finally {
      releaseStuckReconnect?.()
      await link.close()
    }
  }

  // Also prove an already in-flight reconnect rejecting AFTER send() moved status to access-expired
  // never overwrites access-expired or schedules another retry.
  const transport = new FakeClient()
  let failInFlight!: (error: Error) => void
  const baseConnect = transport.connect.bind(transport)
  transport.connect = async () => {
    if (transport.connects >= 1) {
      transport.connects += 1
      await new Promise<void>((_resolve, reject) => { failInFlight = reject })
      return
    }
    await baseConnect()
  }
  const { link } = open({ clients: [transport], reconnectDelayMs: 5 })
  try {
    await link.client
    transport.send = async () => { throw new Error("relay authorization expired") }
    transport.lose()
    await settle(15)
    assert.equal(link.status().state, "reconnecting")
    assert.equal(transport.connects, 2)
    await assert.rejects(() => link.send({ GetDaemonHealth: null }), /relay authorization expired/)
    assert.equal(link.status().state, "access-expired")
    failInFlight(new Error("late reconnect failure"))
    await settle(40)
    assert.equal(link.status().state, "access-expired", "late in-flight reconnect failure must not overwrite access-expired")
    assert.equal(transport.connects, 2, "no further retry after terminal access-expired")
  } finally {
    await link.close()
  }
})

test("a reconnecting link wakes immediately instead of waiting out its retry pause when the transport proves recovery", async () => {
  for (const [label, emitRecovery] of [
    ["inventory transport_resumed", (t: FakeClient) => t.emit({ event: "transport_resumed" }, { scope: "room_list" } as KernelEventContext)],
    ["non-session transport_subscription_dropped", (t: FakeClient) => t.emit({ event: "transport_subscription_dropped", session_id: "__room_list__", message: "dropped" } as unknown as KernelEventRecord, { scope: "room_list" } as KernelEventContext)],
    ["session attachment_not_found drop", (t: FakeClient) => t.emit({ event: "transport_closed", session_id: "r1", recoverable: false, subscriptionDropped: true, message: "attachment gone" } as unknown as KernelEventRecord, { scope: "session", attachmentId: "att-old" } as KernelEventContext)],
    ["transport_reconnect_completed", (t: FakeClient) => t.emit({ event: "transport_reconnect_completed", session_id: "r1" } as unknown as KernelEventRecord, { scope: "session", attachmentId: "att-1" } as KernelEventContext)],
  ] as const) {
    const transport = new FakeClient()
    const { link } = open({ clients: [transport], reconnectDelayMs: 60_000 })
    try {
      await link.client
      assert.equal(link.status().state, "ready")
      // First reconnect fails and arms a 60s backoff timer.
      transport.failConnects = 1
      transport.lose()
      await settle(20)
      assert.equal(link.status().state, "reconnecting", `${label}: failed reconnect stays reconnecting`)
      // Carrier loss (recoverable: true) and denied renewal (recoverable: false without subscriptionDropped) must NOT cut short backoff.
      transport.emit({ event: "transport_closed", session_id: "r1", recoverable: true } as unknown as KernelEventRecord, { scope: "session", attachmentId: "att-old" } as KernelEventContext)
      transport.emit({ event: "transport_closed", session_id: "r1", recoverable: false, message: "relay authorization expired or renewal denied" } as unknown as KernelEventRecord, { scope: "session", attachmentId: "att-old" } as KernelEventContext)
      await settle(20)
      assert.equal(link.status().state, "reconnecting", `${label}: socket close or denied renewal must not cancel backoff`)
      // Transport proves relay+kernel are back: link cancels its 60s pause and becomes ready immediately.
      emitRecovery(transport)
      await settle(20)
      assert.equal(link.status().state, "ready", `${label}: link must wake immediately when transport proves recovery`)
    } finally { await link.close() }
  }
})

test("recovery arriving while a stale reconnect attempt is in flight retries immediately when that attempt fails", async () => {
  let rejectInFlight!: (error: Error) => void
  const transport = new FakeClient()
  const baseConnect = transport.connect.bind(transport)
  transport.connect = async () => {
    if (transport.connects === 1) {
      transport.connects += 1
      await new Promise<void>((_resolve, reject) => { rejectInFlight = reject })
      return
    }
    await baseConnect()
  }
  const { link } = open({ clients: [transport], reconnectDelayMs: 60_000 })
  try {
    await link.client
    transport.lose()
    await settle(15)
    assert.equal(link.status().state, "reconnecting")
    assert.equal(transport.connects, 2)
    // Recovery arrives while attempt #2 is still in flight.
    transport.emit({ event: "transport_resumed" }, { scope: "room_list" } as KernelEventContext)
    // Stale attempt #2 fails: link must retry at once rather than arming a 60s timer.
    rejectInFlight(new Error("stale handshake timed out"))
    await settle(20)
    assert.equal(transport.connects, 3, "link must retry immediately instead of sleeping 60s")
    assert.equal(link.status().state, "ready")
  } finally { await link.close() }
})
