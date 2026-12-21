// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { BrowserKernelRoomTerminalStreams } from "./browser-kernel-room-terminal-streams.js"
import type { RelayEventFrame, RelayTarget } from "./browser-kernel-transport.js"
import type { RelayKeypair } from "./relay-crypto.js"

const fakeKeypair = {
  publicKeyBase64: "pub-term",
  privateKey: {} as CryptoKey,
} as unknown as RelayKeypair

test("BrowserKernelRoomTerminalStreams does not churn setTimeout/clearTimeout on every terminal output chunk", async () => {
  const originalWebSocket = globalThis.WebSocket
  ;(globalThis as unknown as { WebSocket: { OPEN: number } }).WebSocket = { OPEN: 1 }

  const pending = new BrowserKernelRequestCorrelation()
  let subscribedRelayId = ""
  const socket = {
    readyState: 1,
    send(raw: string) {
      const parsed = JSON.parse(raw) as { kind: string; request_id: string; subscription_id?: string }
      if (parsed.kind === "client_subscribe") {
        subscribedRelayId = parsed.subscription_id ?? ""
        queueMicrotask(() => pending.take(parsed.request_id)?.resolve({ ok: true }))
      } else if (parsed.kind === "client_unsubscribe") {
        queueMicrotask(() => pending.take(parsed.request_id)?.resolve({ ok: true }))
      }
    },
  } as unknown as WebSocket

  let offset = 0
  const streams = new BrowserKernelRoomTerminalStreams({
    ensureSocket: async () => socket,
    daemonPublicKey: () => "peer-1",
    target: () => ({ daemon_id: "d-1" }) as RelayTarget,
    pending,
    createRelayKeypair: async () => fakeKeypair,
    decryptEvent: async () => {
      offset += 5
      return {
        event: "room_terminal_output",
        bytes: new Uint8Array([104, 101, 108, 108, 111]),
        next_offset: offset,
      }
    },
    quietLimitMs: 1_000,
  })

  const chunks: number[] = []
  const follow = streams.follow(
    { sessionId: "s-1" },
    "term-1",
    0,
    {
      output: async push => { chunks.push(push.nextOffset) },
      terminals: () => {},
    },
  )

  // Wait for subscribe to register the stream.
  for (let i = 0; i < 20 && !subscribedRelayId; i += 1) {
    await new Promise(resolve => setTimeout(resolve, 0))
  }
  assert.ok(subscribedRelayId)

  const originalSetTimeout = globalThis.setTimeout
  const originalClearTimeout = globalThis.clearTimeout
  let setTimeoutCalls = 0
  let clearTimeoutCalls = 0
  globalThis.setTimeout = ((...args: Parameters<typeof setTimeout>) => {
    setTimeoutCalls += 1
    return originalSetTimeout(...args)
  }) as typeof setTimeout
  globalThis.clearTimeout = ((id?: ReturnType<typeof setTimeout>) => {
    clearTimeoutCalls += 1
    return originalClearTimeout(id)
  }) as typeof clearTimeout

  try {
    for (let i = 1; i <= 20; i += 1) {
      const frame: RelayEventFrame = {
        kind: "client_event",
        subscription_id: subscribedRelayId,
        event_id: i,
        encrypted_event: { sender_public_key: "peer-1", nonce: "n", ciphertext: "c" },
      }
      await streams.handle(frame, "peer-1")
    }
    assert.equal(chunks.length, 20)
    assert.equal(setTimeoutCalls, 0)
    assert.equal(clearTimeoutCalls, 0)
  } finally {
    globalThis.setTimeout = originalSetTimeout
    globalThis.clearTimeout = originalClearTimeout
    follow.stop()
    await follow.ended.catch(() => {})
    pending.rejectAll("cleanup")
    globalThis.WebSocket = originalWebSocket
  }
})
