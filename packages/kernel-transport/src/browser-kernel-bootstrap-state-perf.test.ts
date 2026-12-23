// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelBootstrapState, type BrowserKernelBootstrap } from "./browser-kernel-bootstrap-state.js"

function makeBootstrap(overrides: Partial<BrowserKernelBootstrap> = {}): BrowserKernelBootstrap {
  return {
    relayUrl: "wss://relay.example/ws",
    relayToken: "tok-1",
    relayTokenExpiresAt: "2099-01-01T00:00:00.000Z",
    target: {
      kernelRef: "k-1",
      daemonId: "d-1",
      localDaemonProtocolVersion: 1000,
      status: "online",
    },
    profile: {
      accountId: "acc-1",
      realmId: "realm-1",
      userId: "user-1",
    },
    ...overrides,
  }
}

test("BrowserKernelBootstrapState reads protocol version, capabilities, and kernelOwnerKey without repeated JSON.stringify", async () => {
  let current = makeBootstrap()
  const state = new BrowserKernelBootstrapState(current, {
    refreshBootstrap: async () => current,
  })
  state.rememberConnectedProtocol(1024, ["cap-a", "cap-b"])
  // Prime ownerKey cache once
  const firstOwnerKey = state.kernelOwnerKey
  assert.ok(firstOwnerKey)

  let stringifyCalls = 0
  const origStringify = JSON.stringify
  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCalls += 1
    return origStringify(...args)
  }) as typeof JSON.stringify
  try {
    for (let i = 0; i < 50; i += 1) {
      assert.equal(state.localDaemonProtocolVersion, 1024)
      assert.deepEqual(state.localDaemonCapabilities, ["cap-a", "cap-b"])
      assert.equal(state.kernelOwnerKey, firstOwnerKey)
    }
  } finally {
    JSON.stringify = origStringify
  }
  assert.equal(stringifyCalls, 0, `expected 0 JSON.stringify calls across 150 hot getter reads, got ${stringifyCalls}`)

  // Advancing authentication generation invalidates connected protocol immediately.
  state.advanceAuthenticationGeneration(2)
  assert.equal(state.localDaemonProtocolVersion, 1000)
  assert.deepEqual(state.localDaemonCapabilities, [])

  // Refreshing with a new daemonId updates kernelOwnerKey and invalidates prior connected protocol.
  state.rememberConnectedProtocol(1030, ["cap-c"])
  assert.equal(state.localDaemonProtocolVersion, 1030)
  current = makeBootstrap({
    target: { kernelRef: "k-2", daemonId: "d-2", localDaemonProtocolVersion: 1010, status: "online" },
  })
  await state.refreshNow()
  assert.equal(state.localDaemonProtocolVersion, 1010)
  assert.deepEqual(state.localDaemonCapabilities, [])
  assert.notEqual(state.kernelOwnerKey, firstOwnerKey)
})
