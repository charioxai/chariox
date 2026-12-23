// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { decodeDisplayEvent } from "./relay-display-event.js"

test("decodeDisplayEvent reuses a shared TextDecoder across display frames", () => {
  const header = new TextEncoder().encode(JSON.stringify({
    event: "kernel_browser_frame",
    subscription_id: "sub-1",
    frame: { tiles: [{ data: [0, 3] }] },
  }))
  const bytes = new Uint8Array(8 + header.length + 3)
  bytes.set([0x43, 0x58, 0x44, 0x31], 0)
  new DataView(bytes.buffer).setUint32(4, header.length)
  bytes.set(header, 8)
  bytes.set([10, 20, 30], 8 + header.length)

  const OriginalTextDecoder = globalThis.TextDecoder
  let decodersConstructed = 0
  class CountingTextDecoder extends OriginalTextDecoder {
    constructor(...args: ConstructorParameters<typeof TextDecoder>) {
      super(...args)
      decodersConstructed += 1
    }
  }
  globalThis.TextDecoder = CountingTextDecoder as unknown as typeof TextDecoder

  try {
    for (let i = 0; i < 5; i += 1) {
      const decoded = decodeDisplayEvent(bytes)
      assert.ok(decoded)
    }
    assert.equal(decodersConstructed, 0)
  } finally {
    globalThis.TextDecoder = OriginalTextDecoder
  }
})
