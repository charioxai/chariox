// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import {
  createRelayKeypair,
  decryptRelayEvent,
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
} from "./relay-crypto.js"

test("relay-crypto reuses TextEncoder/TextDecoder, avoids redundant ArrayBuffer copies, and chunks base64 encoding", async () => {
  const alice = await createRelayKeypair()
  const bob = await createRelayKeypair()
  const plaintext = JSON.stringify({ event: "heartbeat", padding: "x".repeat(32_768) })

  // Warm the ECDH/HKDF AES key cache once before measuring steady-state encrypt/decrypt.
  const warmup = await encryptRelayPayloadWithKeypair(bob.publicKeyBase64, alice, '{"ok":true}')
  assert.equal(await decryptRelayPayload(bob.privateKey, warmup), '{"ok":true}')

  const OriginalTextEncoder = globalThis.TextEncoder
  const OriginalTextDecoder = globalThis.TextDecoder
  const OriginalArrayBuffer = globalThis.ArrayBuffer
  const originalFromCharCode = String.fromCharCode

  let encodersConstructed = 0
  let decodersConstructed = 0
  let arrayBuffersConstructed = 0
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
  globalThis.ArrayBuffer = new Proxy(OriginalArrayBuffer, {
    construct(target, args, newTarget) {
      arrayBuffersConstructed += 1
      return Reflect.construct(target, args, newTarget)
    },
  })
  String.fromCharCode = ((...codes: number[]) => {
    fromCharCodeCalls += 1
    return originalFromCharCode(...codes)
  }) as typeof String.fromCharCode

  try {
    const encrypted = await encryptRelayPayloadWithKeypair(bob.publicKeyBase64, alice, plaintext)
    const decryptedText = await decryptRelayPayload(bob.privateKey, encrypted)
    assert.equal(decryptedText, plaintext)
    const decryptedEvent = await decryptRelayEvent(bob.privateKey, encrypted) as { event: string; padding: string }
    assert.equal(decryptedEvent.event, "heartbeat")
    assert.equal(decryptedEvent.padding.length, 32_768)

    assert.equal(encodersConstructed, 0)
    assert.equal(decodersConstructed, 0)
    assert.equal(arrayBuffersConstructed, 0)
    // Chunked base64 should call String.fromCharCode a few times (nonce + 16 KiB chunks), not once per byte (32,768+ calls).
    assert.ok(fromCharCodeCalls <= 16, `expected chunked String.fromCharCode (<= 16 calls), got ${fromCharCodeCalls}`)
  } finally {
    globalThis.TextEncoder = OriginalTextEncoder
    globalThis.TextDecoder = OriginalTextDecoder
    globalThis.ArrayBuffer = OriginalArrayBuffer
    String.fromCharCode = originalFromCharCode
  }
})
