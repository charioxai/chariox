// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { webMinimumKernelProtocol, type KernelId, type RelayAccess } from "@chariox/terminal-domain"

import { BrowserKernelClient, type BrowserKernelBootstrap } from "@chariox/kernel-transport/browser-kernel-client"
import type { BrowserKernelLocalDirect } from "@chariox/kernel-transport/browser-kernel-local-direct"
import type { RelayKeypair } from "@chariox/kernel-transport/relay-crypto"
import { browserKernelLinks } from "./browser-kernel-links.js"

for (const available of [true, false]) {
  test(`kernel links offer the shared local carrier when advertised: ${available}`, async t => {
    t.mock.method(BrowserKernelClient.prototype, "send", async (request: unknown) => { assert.deepEqual(request, { RelayStatus: null }); return { RelayStatus: { status: { local_daemon_protocol_version: webMinimumKernelProtocol } } } })
    t.mock.method(BrowserKernelClient.prototype, "connect", async () => {})
    const bootstrap: BrowserKernelBootstrap = {
      relayUrl: "wss://relay.example/socket", relayToken: "test-token",
      relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
      localConnectionAvailable: available,
      target: { kernelRef: "kernel-1", daemonId: "kernel-1", name: "local", status: "online", localDaemonProtocolVersion: 926 },
    }
    const relayAccess: RelayAccess<BrowserKernelBootstrap> = {
      issuer: "cloud", grant: async () => bootstrap,
      localLease: async () => ({ relayToken: "lease-token" }),
    }
    const links = browserKernelLinks(relayAccess, null)
    const link = links.open("kernel-1" as KernelId)
    try {
      const client = await link.client
      assert.equal(client.localConnectionAvailable(), available)
      assert.equal(link.status().state, "ready")
    } finally { await link.close() }
  })
}

test("links share their carrier, display key and control plane lease issuer", async t => {
  t.mock.method(BrowserKernelClient.prototype, "send", async (request: unknown) => { assert.deepEqual(request, { RelayStatus: null }); return { RelayStatus: { status: { local_daemon_protocol_version: webMinimumKernelProtocol } } } })
  t.mock.method(BrowserKernelClient.prototype, "connect", async () => {})
  const grants: string[] = [], leases: { daemonId?: string; daemonAlias?: string; thumbprint: string }[] = []
  const relayAccess: RelayAccess<BrowserKernelBootstrap> = {
    issuer: "kernel",
    grant: async request => {
      grants.push(request.publicKeyThumbprint!)
      return {
        relayUrl: "wss://relay.example/socket", relayToken: "test-token", relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
        localConnectionAvailable: true,
        target: { kernelRef: request.targetDaemonId!, daemonId: request.targetDaemonId, name: "local", status: "online", localDaemonProtocolVersion: 926 },
      }
    },
    localLease: async (target, thumbprint) => { leases.push({ ...target, thumbprint }); return { relayToken: "lease-token" } },
  }
  const links = browserKernelLinks(relayAccess, null)
  const first = links.open("kernel-1" as KernelId), second = links.open("kernel-2" as KernelId)
  // Inspect only the construction seam; admission and fallback are exercised by the transport tests.
  const carrier = (client: BrowserKernelClient) => (client as unknown as { localDirect: BrowserKernelLocalDirect }).localDirect
  try {
    const direct = carrier(await first.client)
    assert.ok(direct, "the OS link must supply the classic carrier")
    assert.ok(direct === carrier(await second.client), "one carrier owns all of the page's leases")
    const deps = (direct as unknown as { deps: {
      bindingKeypair(target: string): Promise<RelayKeypair>
      requestLease(target: { daemon_id: string }): Promise<{ relayToken: string }>
    } }).deps
    assert.ok(await deps.bindingKeypair("kernel-1") === await links.display.runtimeRelayKeypair("kernel-1"))
    assert.equal((await deps.requestLease({ daemon_id: "kernel-1" })).relayToken, "lease-token")
    assert.deepEqual(leases, [{ daemonId: "kernel-1", thumbprint: grants[0] }])
    assert.equal(grants[0], (await links.display.binding("kernel-1")).publicKeyThumbprint)
  } finally { await Promise.all([first.close(), second.close()]) }
})

for (const issuer of ["cloud", "pasted"] as const) test(`${issuer} links learn the answering kernel protocol before ready`, async t => {
  const requests: unknown[] = []
  t.mock.method(BrowserKernelClient.prototype, "connect", async () => {})
  t.mock.method(BrowserKernelClient.prototype, "send", async (request: unknown) => {
    requests.push(request)
    return { RelayStatus: { status: { local_daemon_protocol_version: webMinimumKernelProtocol } } }
  })
  const relayAccess: RelayAccess<BrowserKernelBootstrap> = {
    issuer,
    grant: async () => ({
      relayUrl: "wss://relay.example/socket", relayToken: "test-token", relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
      target: { kernelRef: "kernel-1", daemonId: "kernel-1", status: "online", ...(issuer === "cloud" ? { localDaemonProtocolVersion: 937 } : {}) },
    }),
    localLease: async () => { throw new Error("no local lease") },
  }
  const link = browserKernelLinks(relayAccess, null).open("kernel-1" as KernelId)
  try {
    const client = await link.client
    assert.deepEqual(link.status(), { state: "ready", protocol: webMinimumKernelProtocol })
    assert.equal(client.localDaemonProtocolVersion, webMinimumKernelProtocol)
    assert.deepEqual(requests, [{ RelayStatus: null }])
  } finally { await link.close() }
})

for (const protocol of [webMinimumKernelProtocol - 2, webMinimumKernelProtocol - 1]) test(`a source kernel at protocol ${protocol} is refused before it can preflight a copy`, async t => {
  const requests: unknown[] = []
  t.mock.method(BrowserKernelClient.prototype, "connect", async () => {})
  t.mock.method(BrowserKernelClient.prototype, "send", async (request: unknown) => {
    requests.push(request)
    return { RelayStatus: { status: { local_daemon_protocol_version: protocol } } }
  })
  const relayAccess: RelayAccess<BrowserKernelBootstrap> = {
    issuer: "cloud",
    grant: async () => ({
      relayUrl: "wss://relay.example/socket", relayToken: "test-token", relayTokenExpiresAt: "2999-01-01T00:00:00.000Z",
      target: { kernelRef: "kernel-1", daemonId: "kernel-1", status: "online" },
    }),
    localLease: async () => { throw new Error("no local lease") },
  }
  const link = browserKernelLinks(relayAccess, null).open("kernel-1" as KernelId)
  try {
    await assert.rejects(link.send({ PreflightProviderAccountPortability: { providerAccounts: { kind: "none" }, kernelContext: "source_kernel", launchId: "copy" } }), /Update the machine\./)
    assert.deepEqual(link.status(), { state: "needs-update", protocol })
    assert.deepEqual(requests, [{ RelayStatus: null }])
  } finally { await link.close() }
})
