// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { BrowserKernelDisplayEvents } from "./browser-kernel-display-events.js"
import type { RelayEventFrame } from "./browser-kernel-transport.js"

test("BrowserKernelDisplayEvents.handle avoids Array.some and Array.find spreads on every display frame", async () => {
  const seen: unknown[] = []
  const key = {} as CryptoKey
  const handler = new BrowserKernelDisplayEvents(
    event => seen.push(event),
    async (_privateKey, payload) => JSON.stringify({
      event: "kernel_browser_frame",
      subscription_id: "display",
      frame: { subscription_id: "display", sequence: Number(payload.ciphertext) },
    }),
  )

  const originalSome = Array.prototype.some
  const originalFind = Array.prototype.find
  let someCalls = 0
  let findCalls = 0

  Array.prototype.some = function (this: unknown[], ...args: Parameters<typeof originalSome>) {
    someCalls += 1
    return originalSome.apply(this, args)
  } as typeof Array.prototype.some
  Array.prototype.find = function (this: unknown[], ...args: Parameters<typeof originalFind>) {
    findCalls += 1
    return originalFind.apply(this, args)
  } as typeof Array.prototype.find

  try {
    for (let seq = 1; seq <= 10; seq += 1) {
      const request = { KernelBrowser: { command: { op: "display_next", subscription_id: "display", generation: 1, after_sequence: seq - 1 } } }
      handler.prepared(request, key)
      const frame: RelayEventFrame = {
        kind: "client_event",
        subscription_id: "display",
        event_id: seq,
        encrypted_event: { sender_public_key: "kernel", nonce: "", ciphertext: String(seq) },
      }
      await handler.handle(frame, "kernel")
    }
    assert.equal(seen.length, 10)
    assert.equal(someCalls, 0)
    assert.equal(findCalls, 0)
  } finally {
    Array.prototype.some = originalSome
    Array.prototype.find = originalFind
    handler.clear()
  }
})
