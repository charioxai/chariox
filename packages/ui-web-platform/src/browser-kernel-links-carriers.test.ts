// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId, RelayAccess, RelayGrant } from "@chariox/terminal-domain"

import type { BrowserKernelBootstrap } from "@chariox/kernel-transport/browser-kernel-client"
import { browserKernelLinks, carrierOf } from "./browser-kernel-links.js"

// the new UI reaches a kernel directly through the carrier the classic page uses.
const kernelId = "kernel-a" as KernelId

function bootstrap(overrides: Partial<BrowserKernelBootstrap> = {}): BrowserKernelBootstrap {
  return {
    relayUrl: "wss://relay.example/socket",
    relayToken: "token",
    relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
    localConnectionAvailable: true,
    target: { kernelRef: "kernel-a", daemonId: "daemon-a", name: "alpha", status: "online", localDaemonProtocolVersion: 926 },
    ...overrides,
  }
}

class RelayWebSocket {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSING = 2
  static readonly CLOSED = 3
  static readonly urls: string[] = []
  readyState = 0
  private readonly listeners = new Map<string, Set<(event: any) => void>>()
  constructor(url: string) {
    RelayWebSocket.urls.push(url)
    queueMicrotask(() => {
      if (this.readyState !== 0) return
      this.readyState = 1
      for (const fn of this.listeners.get("open") ?? []) fn({})
    })
  }
  addEventListener(type: string, fn: (event: any) => void) {
    let set = this.listeners.get(type)
    if (!set) { set = new Set(); this.listeners.set(type, set) }
    set.add(fn)
  }
  removeEventListener(type: string, fn: (event: any) => void) { this.listeners.get(type)?.delete(fn) }
  send(raw: string) {
    try {
      const frame = JSON.parse(raw)
      if (frame?.kind === "client_connect") {
        queueMicrotask(() => {
          if (this.readyState !== 1) return
          const reply = JSON.stringify({ kind: "client_connected", target: frame.target, daemon_public_key: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=" })
          for (const fn of this.listeners.get("message") ?? []) fn({ data: reply })
        })
      }
    } catch { /* ignore */ }
  }
  close() { this.readyState = 3 }
}

async function attempt(options: { readonly bootstrap: BrowserKernelBootstrap; readonly leaseExpected: boolean }) {
  const leases: string[] = []
  const relayAccess = {
    issuer: "cloud",
    grant: async () => options.bootstrap,
    localLease: async (target: { daemonId?: string }) => { leases.push(target.daemonId ?? ""); return { relayToken: "lease" } },
  } as unknown as RelayAccess<RelayGrant>
  RelayWebSocket.urls.length = 0
  const original = globalThis.WebSocket
  globalThis.WebSocket = RelayWebSocket as unknown as typeof WebSocket
  const links = browserKernelLinks(relayAccess, null, {
    storage: null,
    createDataChannelOffer: async () => { throw new Error("no direct path") },
  })
  const link = links.open(kernelId)
  try {
    // The relay attaches in parallel with the local attempt, so a lease is awaited only where one is expected,
    // and its absence is judged once the relay socket is up and the local attempt has had time to start.
    const until = async (condition: () => boolean) => { for (let i = 0; i < 600 && !condition(); i++) await new Promise(resolve => setTimeout(resolve, 5)) }
    await until(() => (options.leaseExpected ? leases.length > 0 : RelayWebSocket.urls.length > 0))
    if (!options.leaseExpected) await new Promise(resolve => setTimeout(resolve, 150))
    return { leases, relaySockets: [...RelayWebSocket.urls] }
  } finally {
    globalThis.WebSocket = original
    await link.close()
  }
}

test("the OS links ask for a local lease when the bootstrap offers a direct connection", async () => {
  const result = await attempt({ bootstrap: bootstrap(), leaseExpected: true })
  assert.deepEqual(result.leases, ["daemon-a"])
})

test("the OS links go straight to the relay when the bootstrap offers no local connection", async () => {
  const result = await attempt({ bootstrap: bootstrap({ localConnectionAvailable: false }), leaseExpected: false })
  assert.deepEqual(result.leases, [])
  assert.ok(result.relaySockets.length > 0, "the relay socket opened")
})

test("the developer tool names the carrier: Direct only without a socket is down, never the relay", () => {
  assert.equal(carrierOf("local", "auto"), "direct")
  assert.equal(carrierOf("relay", "auto"), "relay")
  assert.equal(carrierOf("relay", "relay"), "relay")
  assert.equal(carrierOf("blocked", "auto"), "blocked")
  assert.equal(carrierOf(null, null), "none")
  assert.equal(carrierOf("relay", "direct"), "down")
  assert.equal(carrierOf("blocked", "direct"), "down")
  assert.equal(carrierOf("local", "direct"), "direct")
})

// F8: the developer tool's kernel list comes from the links registry.
function registry(saved: Record<string, string> = {}) {
  const data = new Map(Object.entries(saved))
  const relayAccess = {
    issuer: "cloud",
    grant: async () => bootstrap(),
    localLease: async () => ({ relayToken: "lease" }),
  } as unknown as RelayAccess<RelayGrant>
  return browserKernelLinks(relayAccess, null, {
    storage: { getItem: key => data.get(key) ?? null, setItem: (key, value) => { data.set(key, value) }, removeItem: key => { data.delete(key) } },
    createDataChannelOffer: async () => { throw new Error("no direct path") },
  })
}
const settled = (link: { readonly client: Promise<unknown> }) => link.client.then(() => null, error => error as Error)

test("F8 a kernel whose first connection failed keeps its carrier controls and can leave Direct only", async () => {
  const original = globalThis.WebSocket
  globalThis.WebSocket = RelayWebSocket as unknown as typeof WebSocket
  const links = registry({ "chariox.kernel.local-direct-only.daemon-a": "granted" })
  const link = links.open(kernelId)
  try {
    const failure = await settled(link)
    assert.ok(failure, "the reload with a saved Direct only choice cannot connect")
    assert.ok(!/direct|relay|auto/i.test(failure.message), "the failure never names the carrier")
    const [entry] = links.linkCarriers.snapshot()
    assert.equal(entry?.kernelId, kernelId, "the kernel is still listed")
    assert.equal(entry?.mode, "direct")
    assert.equal(entry?.carrier, "down")
    await links.linkCarriers.setMode(kernelId, "auto")
    assert.equal(links.linkCarriers.snapshot()[0]?.mode, "auto", "the stored mode changes although no client is connected")
  } finally {
    globalThis.WebSocket = original
    await link.close()
  }
})

test("F8 closing one of two links to a kernel keeps the kernel listed for the other", async () => {
  const original = globalThis.WebSocket
  globalThis.WebSocket = RelayWebSocket as unknown as typeof WebSocket
  const links = registry()
  const navigator = links.open(kernelId)
  const roomBrowser = links.open(kernelId)
  try {
    await Promise.all([settled(navigator), settled(roomBrowser)])
    assert.equal(links.linkCarriers.snapshot().length, 1)
    await roomBrowser.close()
    assert.deepEqual(links.linkCarriers.snapshot().map(link => link.kernelId), [kernelId], "the Navigator's link still carries the kernel")
    await navigator.close()
    assert.deepEqual(links.linkCarriers.snapshot(), [], "the last link closing removes it")
  } finally {
    globalThis.WebSocket = original
    await navigator.close()
    await roomBrowser.close()
  }
})
