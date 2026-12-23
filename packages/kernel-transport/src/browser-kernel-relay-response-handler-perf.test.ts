// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { BrowserKernelRelayResponseHandler } from "./browser-kernel-relay-response-handler.js"

test("BrowserKernelRelayResponseHandler skips empty refusal iteration on success and avoids JSON.stringify on refusals", async () => {
  const pending = new BrowserKernelRequestCorrelation()
  const handler = new BrowserKernelRelayResponseHandler({
    pendingRequests: pending,
    logTransport: () => {},
    decryptPayload: async () => ({ ok: true }),
    nowMs: () => 100,
  })

  const fakeKey = {} as CryptoKey
  const originalMapIterator = Map.prototype[Symbol.iterator]
  const originalStringify = JSON.stringify
  let mapIteratorCalls = 0
  let stringifyCalls = 0

  Map.prototype[Symbol.iterator] = function () {
    mapIteratorCalls += 1
    return originalMapIterator.call(this)
  }
  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCalls += 1
    return originalStringify(...args)
  }) as typeof JSON.stringify

  try {
    for (let i = 0; i < 10; i += 1) {
      let resolved: unknown
      pending.register({
        lane: "control",
        requestId: `ok-${i}`,
        requestKind: "Ping",
        timeoutMs: 0,
        timeoutMessage: "timeout",
        resolve: value => { resolved = value },
        reject: err => { throw err },
        relayPrivateKey: fakeKey,
        relayDaemonPublicKey: "daemon-1",
      })
      await handler.handle({
        kind: "client_response",
        request_id: `ok-${i}`,
        encrypted_response: { sender_public_key: "daemon-1", nonce: "n", ciphertext: "c" },
        error: null,
      })
      assert.deepEqual(resolved, { ok: true })
    }
    assert.equal(mapIteratorCalls, 0)

    let rejected: Error | null = null
    pending.register({
      lane: "control",
      requestId: "err-1",
      requestKind: "Ping",
      timeoutMs: 0,
      timeoutMessage: "timeout",
      resolve: () => {},
      reject: err => { rejected = err },
      relayPrivateKey: fakeKey,
      relayDaemonPublicKey: "daemon-1",
    })
    await handler.handle({
      kind: "client_response",
      request_id: "err-1",
      encrypted_response: null,
      error: { message: "busy", code: "BUSY", retryable: true },
    })
    assert.ok(rejected)
    assert.equal(stringifyCalls, 0)
  } finally {
    Map.prototype[Symbol.iterator] = originalMapIterator
    JSON.stringify = originalStringify
    pending.rejectAll("cleanup")
  }
})
