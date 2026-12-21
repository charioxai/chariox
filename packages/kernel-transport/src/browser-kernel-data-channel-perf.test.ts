// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { DataChannelSocket } from "./browser-kernel-data-channel.js"

test("DataChannelSocket decodes single-fragment frames without copying and reuses static control buffers", () => {
  const peer = new EventTarget() as unknown as RTCPeerConnection & { connectionState: string; close(): void }
  peer.connectionState = "connected"
  peer.close = () => {}

  const sent: Uint8Array[] = []
  const channel = Object.assign(new EventTarget(), {
    binaryType: "arraybuffer" as BinaryType,
    bufferedAmount: 0,
    send: (data: unknown) => { sent.push(data as Uint8Array) },
    close: () => {},
  }) as unknown as RTCDataChannel

  const socket = new DataChannelSocket(peer, channel)
  const received: string[] = []
  socket.addEventListener("message", event => {
    received.push((event as MessageEvent).data as string)
  })
  channel.dispatchEvent(new Event("open"))

  const payloadBytes = new TextEncoder().encode('{"kind":"hello"}')
  const incomingBuffer = new ArrayBuffer(payloadBytes.length + 1)
  const incomingView = new Uint8Array(incomingBuffer)
  incomingView[0] = 0 // frameLast
  incomingView.set(payloadBytes, 1)

  const originalDecode = TextDecoder.prototype.decode
  let decodedViewBuffer: ArrayBufferLike | null = null
  TextDecoder.prototype.decode = function (input?: AllowSharedBufferSource, options?: TextDecodeOptions) {
    if (input && ArrayBuffer.isView(input)) {
      decodedViewBuffer = input.buffer
    }
    return originalDecode.call(this, input, options)
  }

  try {
    channel.dispatchEvent(new MessageEvent("message", { data: incomingBuffer }))
    assert.deepEqual(received, ['{"kind":"hello"}'])
    // Single-fragment frameLast must decode the subarray directly without allocating/copying into a new ArrayBuffer.
    assert.equal(decodedViewBuffer, incomingBuffer)

    // Responding to two pings should reuse the same static 1-byte pong Uint8Array.
    const pingBuf = new Uint8Array([2]).buffer
    channel.dispatchEvent(new MessageEvent("message", { data: pingBuf }))
    channel.dispatchEvent(new MessageEvent("message", { data: pingBuf }))
    assert.equal(sent.length, 2)
    assert.equal(sent[0], sent[1])
  } finally {
    TextDecoder.prototype.decode = originalDecode
    socket.close()
  }
})
