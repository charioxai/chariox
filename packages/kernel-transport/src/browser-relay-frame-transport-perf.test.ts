// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { RelayFrameReceiver } from "./browser-relay-frame-transport.js"

function makeOpaqueFrame(magic: string, header: Record<string, unknown>, ciphertextLength = 24): ArrayBuffer {
  const headerBytes = new TextEncoder().encode(JSON.stringify(header))
  const buffer = new ArrayBuffer(8 + headerBytes.length + ciphertextLength)
  const view = new Uint8Array(buffer)
  for (let i = 0; i < 4; i += 1) view[i] = magic.charCodeAt(i)
  new DataView(buffer).setUint32(4, headerBytes.length)
  view.set(headerBytes, 8)
  view.fill(7, 8 + headerBytes.length)
  return buffer
}

test("RelayFrameReceiver reuses TextDecoder/TextEncoder and avoids Object.keys().sort() on opaque frames and chunks", () => {
  const receiver = new RelayFrameReceiver()
  const eventBuf = makeOpaqueFrame("CXR1", {
    kind: "client_event",
    subscription_id: "sub-1",
    event_id: 1,
    sender_public_key: "pub-1",
    nonce: "AAAAAAAAAAAAAAAA",
  })
  const responseBuf = makeOpaqueFrame("CXR2", {
    kind: "client_response",
    request_id: "req-1",
    sender_public_key: "pub-1",
    nonce: "AAAAAAAAAAAAAAAA",
  })
  const chunkPayload = JSON.stringify({ kind: "pong" })
  const chunkText = JSON.stringify({
    kind: "transport_chunk",
    transfer_id: 1,
    offset: 0,
    total_bytes: chunkPayload.length,
    payload: chunkPayload,
  })

  const OriginalTextDecoder = globalThis.TextDecoder
  const OriginalTextEncoder = globalThis.TextEncoder
  const originalObjectKeys = Object.keys
  const originalStringify = JSON.stringify
  let decodersConstructed = 0
  let encodersConstructed = 0
  let objectKeysCalls = 0
  let stringifyCalls = 0

  class CountingTextDecoder extends OriginalTextDecoder {
    constructor(...args: ConstructorParameters<typeof TextDecoder>) {
      super(...args)
      decodersConstructed += 1
    }
  }
  class CountingTextEncoder extends OriginalTextEncoder {
    constructor() {
      super()
      encodersConstructed += 1
    }
  }
  globalThis.TextDecoder = CountingTextDecoder as unknown as typeof TextDecoder
  globalThis.TextEncoder = CountingTextEncoder as unknown as typeof TextEncoder
  Object.keys = ((obj: object) => {
    objectKeysCalls += 1
    return originalObjectKeys(obj)
  }) as typeof Object.keys
  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCalls += 1
    return originalStringify(...args)
  }) as typeof JSON.stringify

  const receipts: string[] = []
  try {
    const ev = receiver.receive(eventBuf, frame => receipts.push(frame))
    assert.ok(ev && typeof ev === "object" && ev.kind === "client_event")
    const res = receiver.receive(responseBuf, frame => receipts.push(frame))
    assert.ok(res && typeof res === "object" && res.kind === "client_response")
    const assembled = receiver.receive(chunkText, frame => receipts.push(frame))
    assert.equal(assembled, chunkPayload)
    assert.deepEqual(receipts, [`{"kind":"transport_ack","transfer_id":1,"offset":${chunkPayload.length}}`])

    assert.equal(decodersConstructed, 0)
    assert.equal(encodersConstructed, 0)
    assert.equal(objectKeysCalls, 0)
    assert.equal(stringifyCalls, 0)
  } finally {
    globalThis.TextDecoder = OriginalTextDecoder
    globalThis.TextEncoder = OriginalTextEncoder
    Object.keys = originalObjectKeys
    JSON.stringify = originalStringify
  }
})
