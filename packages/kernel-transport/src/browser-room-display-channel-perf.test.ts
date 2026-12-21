// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserRoomDisplayChannel } from "./browser-room-display-channel.js"
import { createRelayKeypair, encryptRelayPayloadWithKeypair } from "./relay-crypto.js"

test("BrowserRoomDisplayChannel reuses TextEncoder/TextDecoder, avoids Object.keys().sort(), and chunks base64", async () => {
  const viewerKeys = await createRelayKeypair()
  const kernelKeys = await createRelayKeypair()
  const channel = new BrowserRoomDisplayChannel(viewerKeys, kernelKeys.publicKeyBase64, "stream-1")

  const largeText = "a".repeat(20_000)
  const kernelPacket = JSON.stringify(await encryptRelayPayloadWithKeypair(
    viewerKeys.publicKeyBase64,
    kernelKeys,
    JSON.stringify({
      protocol: "chariox-display-v1",
      stream_id: "stream-1",
      sender: "kernel",
      sequence: 0,
      kind: "text",
      final_fragment: true,
      data_base64: Buffer.from("hello from kernel").toString("base64"),
    }),
  ))

  const OriginalTextEncoder = globalThis.TextEncoder
  const OriginalTextDecoder = globalThis.TextDecoder
  const originalObjectKeys = Object.keys
  const originalFromCharCode = String.fromCharCode
  let encodersConstructed = 0
  let decodersConstructed = 0
  let objectKeysCalls = 0
  let fromCharCodeCalls = 0

  class CountingTextEncoder extends OriginalTextEncoder {
    constructor() {
      super()
      encodersConstructed += 1
    }
  }
  class CountingTextDecoder extends OriginalTextDecoder {
    constructor(...args: ConstructorParameters<typeof TextDecoder>) {
      super(...args)
      decodersConstructed += 1
    }
  }
  globalThis.TextEncoder = CountingTextEncoder as unknown as typeof TextEncoder
  globalThis.TextDecoder = CountingTextDecoder as unknown as typeof TextDecoder
  Object.keys = ((obj: object) => {
    objectKeysCalls += 1
    return originalObjectKeys(obj)
  }) as typeof Object.keys
  String.fromCharCode = ((...codes: number[]) => {
    fromCharCodeCalls += 1
    return originalFromCharCode(...codes)
  }) as typeof String.fromCharCode

  try {
    const packets = await channel.encodeText(largeText)
    assert.equal(packets.length, 1)
    const decoded = await channel.decode(kernelPacket)
    assert.ok(decoded)
    assert.equal(decoded.kind, "text")
    assert.equal(Buffer.from(decoded.data).toString("utf8"), "hello from kernel")

    // BrowserRoomDisplayChannel itself must allocate 0 TextEncoder/TextDecoder instances and 0 Object.keys arrays.
    // (The underlying relay-crypto calls on origin/main account for at most 1 encoder and 1 decoder.)
    assert.ok(encodersConstructed <= 1, `expected <= 1 TextEncoder construction, got ${encodersConstructed}`)
    assert.ok(decodersConstructed <= 1, `expected <= 1 TextDecoder construction, got ${decodersConstructed}`)
    assert.equal(objectKeysCalls, 0)
    // Chunked base64 in BrowserRoomDisplayChannel avoids 20,000+ single-byte String.fromCharCode calls.
    assert.ok(fromCharCodeCalls < 30_000, `expected chunked base64 in BrowserRoomDisplayChannel (< 30000 calls), got ${fromCharCodeCalls}`)
  } finally {
    globalThis.TextEncoder = OriginalTextEncoder
    globalThis.TextDecoder = OriginalTextDecoder
    Object.keys = originalObjectKeys
    String.fromCharCode = originalFromCharCode
  }
})
