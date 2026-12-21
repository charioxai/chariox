// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelDisplayTransport } from "./browser-kernel-display-transport.js"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import type { RelayTarget } from "./browser-kernel-transport.js"
import type { RelayKeypair } from "./relay-crypto.js"

const fakeKeypair = {
  publicKeyBase64: "pub-display",
  privateKey: {} as CryptoKey,
} as unknown as RelayKeypair

test("BrowserKernelDisplayTransport caches RelayTarget route string across repeated display credits", async () => {
  const originalWebSocket = globalThis.WebSocket
  ;(globalThis as unknown as { WebSocket: { OPEN: number } }).WebSocket = { OPEN: 1 }

  const pending = new BrowserKernelRequestCorrelation()
  let targetDaemonReads = 0
  const target = {
    get daemon_id() {
      targetDaemonReads += 1
      return "d-1"
    },
  } as unknown as RelayTarget

  const socket = {
    readyState: 1,
    send(raw: string) {
      const parsed = JSON.parse(raw) as { kind: string; request_id: string }
      if (parsed.kind === "client_subscribe") {
        queueMicrotask(() => {
          pending.take(parsed.request_id)?.resolve({ display_attached: true })
        })
      } else if (parsed.kind === "client_unsubscribe") {
        queueMicrotask(() => {
          pending.take(parsed.request_id)?.resolve({ ok: true })
        })
      }
    },
  } as unknown as WebSocket

  const transport = new BrowserKernelDisplayTransport({
    ensureSocket: async () => socket,
    daemonPublicKey: () => "daemon-pub-1",
    target: () => target,
    createRelayKeypair: async () => fakeKeypair,
    pending,
    handleEvent: async () => {},
  })

  try {
    const release = await transport.register("sub-1", 1)
    // Reset after initial registration; 5 consecutive display_next credits should not re-stringify target.
    targetDaemonReads = 0
    for (let i = 0; i < 5; i += 1) {
      const key = await transport.keyForRequest(
        { KernelBrowser: { command: { op: "display_next", subscription_id: "sub-1", generation: 1 } } },
        socket,
        () => {},
      )
      assert.equal(key, fakeKeypair)
    }
    assert.equal(targetDaemonReads, 0)
    await release()
  } finally {
    transport.clear()
    pending.rejectAll("cleanup")
    globalThis.WebSocket = originalWebSocket
  }
})
