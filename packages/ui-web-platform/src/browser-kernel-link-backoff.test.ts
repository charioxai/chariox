// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A link whose relay keeps refusing must not retry in a tight loop: the pauses between its
// reconnects grow to a ceiling, and the attempts are counted over simulated time.
import assert from "node:assert/strict"
import test from "node:test"

import { webMinimumKernelProtocol, type KernelEventRecord, type KernelId, type RelayAccess, type RelayGrant } from "@chariox/terminal-domain"

import type { BrowserKernelBootstrap } from "@chariox/kernel-transport/browser-kernel-client"
import { openBrowserKernelLink, type KernelLinkClient } from "./browser-kernel-link.js"

class RefusingClient implements KernelLinkClient {
  localDaemonProtocolVersion: number | undefined = webMinimumKernelProtocol
  connects: number[] = []
  refusing = false
  private lost: (() => void) | null = null
  async connect() { this.connects.push(Date.now()); if (this.refusing) throw new Error("relay handshake timed out after 10000ms") }
  async readProtocol() {}
  async send<TResponse>(): Promise<TResponse> { return {} as TResponse }
  async subscribeToKernelEvents() {}
  async unsubscribeFromKernelEvents() {}
  async subscribeToRoomList() {}
  async watchKernelResources() { return [] }
  onKernelEvent(_handler: (event: KernelEventRecord) => void) { return () => {} }
  onControlTransportLost(listener: () => void) { this.lost = listener; return () => { this.lost = null } }
  async close() {}
  lose() { this.lost?.() }
}

const flush = () => new Promise<void>(resolve => setImmediate(resolve))

async function simulate(t: test.TestContext, seconds: number, reconnect: { readonly reconnectDelayMs?: number } = {}) {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const client = new RefusingClient()
  const link = openBrowserKernelLink("kernel-a" as KernelId, {
    relayAccess: { issuer: "cloud", grant: async () => ({}) as RelayGrant } as unknown as RelayAccess<RelayGrant>,
    publicKeyThumbprint: async () => "thumbprint",
    createClient: (_bootstrap: BrowserKernelBootstrap) => client,
    random: () => 0,
    ...reconnect,
  })
  await flush(); await flush()
  assert.equal(link.status().state, "ready")
  client.refusing = true
  client.connects = []
  client.lose()
  for (let second = 0; second < seconds; second++) { t.mock.timers.tick(1_000); await flush() }
  await link.close()
  return client.connects
}

test("a link that cannot reconnect asks for a connection a handful of times in two minutes, each pause longer than the last", async t => {
  const attempts = await simulate(t, 120)
  // A fixed three second pause is forty attempts in two minutes.
  assert.ok(attempts.length >= 4, `the link gave up after ${attempts.length} attempts`)
  assert.ok(attempts.length <= 8, `the link asked ${attempts.length} times in two minutes`)
  const pauses = attempts.slice(1).map((at, index) => at - attempts[index]!)
  for (let index = 1; index < pauses.length; index++) assert.ok(pauses[index]! >= pauses[index - 1]!, `pause ${index} (${pauses[index]}) is shorter than the one before (${pauses[index - 1]})`)
})

test("the pauses stop growing at the ceiling, so a recovered relay is found within a minute", async t => {
  const attempts = await simulate(t, 600)
  const pauses = attempts.slice(1).map((at, index) => at - attempts[index]!)
  assert.ok(Math.max(...pauses) <= 60_000, `the longest pause was ${Math.max(...pauses)} ms`)
  assert.ok(attempts.length <= 16, `the link asked ${attempts.length} times in ten minutes`)
})
