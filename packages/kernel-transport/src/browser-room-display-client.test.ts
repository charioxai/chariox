// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import test from "node:test"

import { BrowserRoomDisplayClient } from "./browser-room-display-client.js"
import {
  createRelayKeypair,
  decryptRelayPayload,
  encryptRelayPayloadWithKeypair,
  type EncryptedRelayPayload,
} from "./relay-crypto.js"

test("browser Room display client keeps one key-bound identity for bootstrap and viewer admission", async () => {
  const client = new BrowserRoomDisplayClient()

  const first = await client.binding()
  const second = await client.binding()

  assert.equal(first.viewerPublicKey, second.viewerPublicKey)
  assert.equal(first.publicKeyThumbprint, second.publicKeyThumbprint)
  assert.equal(
    first.publicKeyThumbprint,
    createHash("sha256").update(first.viewerPublicKey, "utf8").digest("hex"),
  )
  assert.match(first.viewerPublicKey, /^[A-Za-z0-9+/]+={0,2}$/)
})

test("browser Room display session starts the admitted stream with its bound key", async () => {
  const kernelKeypair = await createRelayKeypair()
  const sockets: FakeDisplayWebSocket[] = []
  const states: string[] = []
  const client = new BrowserRoomDisplayClient({
    supportsVideoDecoder: () => true,
    createWebSocket: (url) => {
      const socket = new FakeDisplayWebSocket(url)
      sockets.push(socket)
      return socket
    },
  })

  const session = client.connect({
    endpoint: {
      url: "wss://relay.example.test/display/stream-1",
      streamProtocol: "chariox-display-v1",
      streamId: "stream-1",
      peerPublicKey: kernelKeypair.publicKeyBase64,
    },
    canvas: {} as HTMLCanvasElement,
    onState: (state) => states.push(state.status),
  })

  await waitFor(() => sockets.length === 1)
  sockets[0]?.open()
  await waitFor(() => sockets[0]?.sent.length === 1)

  assert.deepEqual(sockets[0]?.sentKinds, ["binary"], "kernel display transport requires binary packets")

  const binding = await client.binding()
  const packet = JSON.parse(sockets[0]?.sent[0] ?? "") as EncryptedRelayPayload
  assert.equal(packet.sender_public_key, binding.viewerPublicKey)
  assert.deepEqual(
    JSON.parse(await decryptRelayPayload(kernelKeypair.privateKey, packet)),
    {
      protocol: "chariox-display-v1",
      stream_id: "stream-1",
      sender: "viewer",
      sequence: 0,
      kind: "text",
      final_fragment: true,
      data_base64: "U1RBUlRfVklERU8=",
    },
  )
  assert.deepEqual(states, ["connecting"])

  await session.close()
  assert.equal(sockets[0]?.closed, true)
})

test("browser Room display session keeps its startup deadline after VIDEO_STARTED until a frame is painted", async () => {
  const kernelKeypair = await createRelayKeypair()
  const sockets: FakeDisplayWebSocket[] = []
  const timers: Array<{ readonly callback: () => void; readonly delayMs: number }> = []
  const clearedTimers: unknown[] = []
  const decoderOutputs: VideoDecoderInit["output"][] = []
  const states: string[] = []
  const frameSizes: Array<{ readonly width: number; readonly height: number }> = []
  const client = new BrowserRoomDisplayClient({
    supportsVideoDecoder: () => true,
    createWebSocket: (url) => {
      const socket = new FakeDisplayWebSocket(url)
      sockets.push(socket)
      return socket
    },
    setTimeout: (callback, delayMs) => {
      timers.push({ callback, delayMs })
      return timers.length
    },
    clearTimeout: (timer) => { clearedTimers.push(timer) },
    createVideoDecoder: (init) => {
      decoderOutputs.push(init.output)
      return {
        state: "unconfigured",
        addEventListener: () => {},
        removeEventListener: () => {},
        decodeQueueSize: 0,
        configure: () => {},
        decode: () => {},
        close: () => {},
      }
    },
    createEncodedVideoChunk: (init) => init as unknown as EncodedVideoChunk,
  })
  const canvas = {
    width: 0,
    height: 0,
    getContext: () => ({ drawImage: () => {} }),
  } as unknown as HTMLCanvasElement
  const session = client.connect({
    endpoint: displayEndpoint(kernelKeypair.publicKeyBase64),
    canvas,
    onState: (state) => states.push(state.status),
    onFrame: (size) => {
      assert.equal(canvas.width, size.width)
      assert.equal(canvas.height, size.height)
      frameSizes.push(size)
    },
  })
  await waitFor(() => sockets.length === 1)
  sockets[0]?.open()
  await waitFor(() => sockets[0]?.sent.length === 1)

  const binding = await client.binding()
  const packet = await encryptRelayPayloadWithKeypair(
    binding.viewerPublicKey,
    kernelKeypair,
    JSON.stringify({
      protocol: "chariox-display-v1",
      stream_id: "stream-1",
      sender: "kernel",
      sequence: 0,
      kind: "text",
      final_fragment: true,
      data_base64: "VklERU9fU1RBUlRFRA==",
    }),
  )
  const h264 = new Uint8Array([
    0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1e,
    0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
  ])
  const frame = new Uint8Array(10 + h264.byteLength)
  frame.set([0x04, 0x01, 0x00, 0x07, 0x00, 0x00, 0x02, 0x80, 0x01, 0xe0])
  frame.set(h264, 10)
  const framePacket = await kernelPacket({
    keypair: kernelKeypair,
    viewerPublicKey: binding.viewerPublicKey,
    sequence: 1,
    kind: "binary",
    data: frame,
  })
  sockets[0]?.message(JSON.stringify(packet))
  sockets[0]?.message(framePacket)

  await waitFor(() => sockets[0]?.sent.length === 2)
  const ackPacket = JSON.parse(sockets[0]?.sent.at(-1) ?? "") as EncryptedRelayPayload
  const ackFragment = JSON.parse(await decryptRelayPayload(kernelKeypair.privateKey, ackPacket))
  assert.equal(atob(ackFragment.data_base64), "CLIENT_FRAME_ACK 7")
  assert.deepEqual(states, ["connecting"])
  assert.equal(timers[0]?.delayMs, 15_000)
  assert.deepEqual(clearedTimers, [])
  assert.equal(decoderOutputs.length, 1)
  decoderOutputs[0]!({
    displayWidth: 640,
    displayHeight: 480,
    close: () => {},
  } as unknown as VideoFrame)
  assert.deepEqual(states, ["connecting", "connected"])
  assert.deepEqual(clearedTimers, [1])
  assert.deepEqual(frameSizes, [{ width: 640, height: 480 }])
  await session.close()
  decoderOutputs[0]!({ displayWidth: 800, displayHeight: 600, close: () => {} } as unknown as VideoFrame)
  assert.deepEqual(frameSizes, [{ width: 640, height: 480 }], "closed sessions cannot publish late frame geometry")
})

// a reconnect can deliver a burst while the other viewer keeps painting.
test("browser Room display waits for decoder capacity without losing the delta chain or requiring a new keyframe", async () => {
  const kernelKeypair = await createRelayKeypair()
  const sockets: FakeDisplayWebSocket[] = []
  const states: string[] = []
  const chunks: EncodedVideoChunkInit[] = []
  let output: VideoDecoderInit["output"] = () => {}
  let queueSize = 0
  const dequeue = new EventTarget()
  const client = new BrowserRoomDisplayClient({
    setTimeout: () => 1,
    clearTimeout: () => {},
    supportsVideoDecoder: () => true,
    createWebSocket: (url) => { const socket = new FakeDisplayWebSocket(url); sockets.push(socket); return socket },
    createVideoDecoder: (init) => {
      output = init.output
      return {
        state: "configured",
        addEventListener: dequeue.addEventListener.bind(dequeue),
        removeEventListener: dequeue.removeEventListener.bind(dequeue),
        get decodeQueueSize() { return queueSize },
        configure: () => {},
        decode: (chunk) => { chunks.push(chunk as unknown as EncodedVideoChunkInit) },
        close: () => {},
      }
    },
    createEncodedVideoChunk: (init) => init as unknown as EncodedVideoChunk,
  })
  const session = client.connect({
    endpoint: displayEndpoint(kernelKeypair.publicKeyBase64),
    canvas: { width: 640, height: 480, getContext: () => ({ drawImage: () => {} }) } as unknown as HTMLCanvasElement,
    onState: (state) => { states.push(state.status) },
  })
  await waitFor(() => sockets.length === 1)
  const socket = sockets[0]!
  socket.open()
  await waitFor(() => socket.sent.length === 1)
  const binding = await client.binding()
  const h264 = new Uint8Array([0, 0, 0, 1, 0x67, 0x42, 0, 0x1e, 0, 0, 0, 1, 0x65, 0x88, 0x84])
  let sequence = 0
  const sendFrame = async (key: boolean) => {
    const frame = new Uint8Array(10 + h264.byteLength)
    frame.set([0x04, key ? 1 : 0, 0, sequence + 1, 0, 0, 2, 0x80, 1, 0xe0])
    frame.set(h264, 10)
    socket.message(await kernelPacket({ keypair: kernelKeypair, viewerPublicKey: binding.viewerPublicKey, sequence: sequence++, kind: "binary", data: frame }))
  }
  const paint = () => output({ displayWidth: 640, displayHeight: 480, close: () => {} } as unknown as VideoFrame)
  await sendFrame(true)
  await waitFor(() => chunks.length === 1 && socket.sent.length === 2)
  paint()
  assert.equal(states.at(-1), "connected")
  queueSize = 9
  await sendFrame(false)
  await waitFor(() => socket.sent.length >= 3)
  assert.equal(chunks.length, 1, "pressure holds the next delta until a decoder slot is available")
  assert.equal(states.at(-1), "connected", "backlog recovery must preserve an already painted display")
  // Pending outputs and subsequent deltas must not alternate readiness or flood IDR requests.
  paint()
  queueSize = 0
  dequeue.dispatchEvent(new Event("dequeue"))
  await waitFor(() => chunks.length === 2)
  await sendFrame(false)
  await sendFrame(false)
  await waitFor(() => chunks.length === 4 && socket.sent.length >= 5)
  paint()
  const controls = await Promise.all(socket.sent.map(async (packet) => {
    const fragment = JSON.parse(await decryptRelayPayload(kernelKeypair.privateKey, JSON.parse(packet) as EncryptedRelayPayload))
    return atob(fragment.data_base64) as string
  }))
  assert.equal(controls.filter((control) => control === "REQUEST_KEYFRAME").length, 0)
  assert.deepEqual(controls.filter((control) => control.startsWith("CLIENT_FRAME_ACK ")), [
    "CLIENT_FRAME_ACK 1", "CLIENT_FRAME_ACK 2", "CLIENT_FRAME_ACK 3", "CLIENT_FRAME_ACK 4",
  ], "received deltas retain their decode dependencies and release receipt credit")
  assert.deepEqual(states, ["connecting", "connected"])
  assert.deepEqual(chunks.map((chunk) => chunk.type), ["key", "delta", "delta", "delta"])
  await session.close()
})

for (const initialControl of ["VIDEO_STARTED", "PIPELINE_RESETTING primary"]) {
test(`browser Room display session paints and stays connected after ${initialControl}`, async () => {
  const kernelKeypair = await createRelayKeypair()
  const sockets: FakeDisplayWebSocket[] = []
  const decoderConfigs: VideoDecoderConfig[] = []
  const decodedChunks: EncodedVideoChunkInit[] = []
  const paintedFrames: unknown[] = []
  const decoderOutputs: VideoDecoderInit["output"][] = []
  let frameClosed = false
  const states: string[] = []
  const clearedTimers: unknown[] = []
  const client = new BrowserRoomDisplayClient({
    setTimeout: () => 1,
    clearTimeout: (timer) => { clearedTimers.push(timer) },
    supportsVideoDecoder: () => true,
    createWebSocket: (url) => {
      const socket = new FakeDisplayWebSocket(url)
      sockets.push(socket)
      return socket
    },
    createVideoDecoder: (init) => {
      decoderOutputs.push(init.output)
      return {
        state: "unconfigured",
        addEventListener: () => {},
        removeEventListener: () => {},
        decodeQueueSize: 0,
        configure: (config) => decoderConfigs.push(config),
        decode: (chunk) => decodedChunks.push(chunk as unknown as EncodedVideoChunkInit),
        close: () => {},
      }
    },
    createEncodedVideoChunk: (init) => init as unknown as EncodedVideoChunk,
  })
  const canvas = {
    width: 0,
    height: 0,
    getContext: () => ({
      drawImage: (frame: unknown) => paintedFrames.push(frame),
    }),
  } as unknown as HTMLCanvasElement
  const session = client.connect({
    endpoint: displayEndpoint(kernelKeypair.publicKeyBase64),
    canvas,
    onState: (state) => { states.push(state.status) },
  })
  await waitFor(() => sockets.length === 1)
  sockets[0]?.open()
  await waitFor(() => sockets[0]?.sent.length === 1)

  const binding = await client.binding()
  sockets[0]?.message(await kernelPacket({
    keypair: kernelKeypair,
    viewerPublicKey: binding.viewerPublicKey,
    sequence: 0,
    kind: "text",
    data: new TextEncoder().encode(initialControl),
  }))
  const h264 = new Uint8Array([
    0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1e,
    0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
  ])
  const frame = new Uint8Array(10 + h264.byteLength)
  frame.set([0x04, 0x01, 0x00, 0x07, 0x00, 0x00, 0x02, 0x80, 0x01, 0xe0])
  frame.set(h264, 10)
  sockets[0]?.message(await kernelPacket({
    keypair: kernelKeypair,
    viewerPublicKey: binding.viewerPublicKey,
    sequence: 1,
    kind: "binary",
    data: frame,
  }))

  const expectedControls = initialControl === "VIDEO_STARTED" ? 2 : 3
  await waitFor(() => decodedChunks.length === 1 && sockets[0]!.sent.length === expectedControls)
  assert.deepEqual(decoderConfigs, [{
    codec: "avc1.42001E",
    codedWidth: 640,
    codedHeight: 480,
    optimizeForLatency: true,
  }])
  assert.equal(decodedChunks[0]?.type, "key")
  assert.deepEqual([...bytesFromBufferSource(decodedChunks[0]!.data)], [...h264])

  const displayedFrame = {
    displayWidth: 640,
    displayHeight: 480,
    close: () => {
      frameClosed = true
    },
  } as unknown as VideoFrame
  decoderOutputs[0]!(displayedFrame)
  assert.deepEqual(paintedFrames, [displayedFrame])
  assert.equal(canvas.width, 640)
  assert.equal(canvas.height, 480)
  assert.equal(frameClosed, true)
  assert.equal(states.at(-1), "connected")
  assert.ok(clearedTimers.includes(1), "a rendered frame must cancel the startup deadline")

  const ackPacket = JSON.parse(sockets[0]?.sent.at(-1) ?? "") as EncryptedRelayPayload
  const ackFragment = JSON.parse(await decryptRelayPayload(kernelKeypair.privateKey, ackPacket))
  assert.equal(ackFragment.sequence, initialControl === "VIDEO_STARTED" ? 1 : 2)
  assert.equal(atob(ackFragment.data_base64), "CLIENT_FRAME_ACK 7")
  await session.close()
})
}

test("browser Room display keeps two admitted viewers isolated while sharing one kernel stream", async () => {
  const kernelKeypair = await createRelayKeypair()
  const endpoint = displayEndpoint(kernelKeypair.publicKeyBase64)
  const createViewer = () => {
    const sockets: FakeDisplayWebSocket[] = []
    const decoderConfigs: VideoDecoderConfig[] = []
    const decoderOutputs: VideoDecoderInit["output"][] = []
    const decodedChunks: EncodedVideoChunkInit[] = []
    const paintedFrames: Array<{ readonly width: number; readonly height: number }> = []
    const states: string[] = []
    const canvas = {
      width: 0,
      height: 0,
      getContext: () => ({
        drawImage: (frame: unknown) => {
          const videoFrame = frame as { readonly displayWidth: number; readonly displayHeight: number }
          paintedFrames.push({ width: videoFrame.displayWidth, height: videoFrame.displayHeight })
        },
      }),
    } as unknown as HTMLCanvasElement
    const client = new BrowserRoomDisplayClient({
      supportsVideoDecoder: () => true,
      createWebSocket: (url) => {
        const socket = new FakeDisplayWebSocket(url)
        sockets.push(socket)
        return socket
      },
      createVideoDecoder: (init) => {
        decoderOutputs.push(init.output)
        return {
          state: "unconfigured",
        addEventListener: () => {},
        removeEventListener: () => {},
          decodeQueueSize: 0,
          configure: (config) => decoderConfigs.push(config),
          decode: (chunk) => decodedChunks.push(chunk as unknown as EncodedVideoChunkInit),
          close: () => {},
        }
      },
      createEncodedVideoChunk: (init) => init as unknown as EncodedVideoChunk,
    })
    return { canvas, client, decoderConfigs, decoderOutputs, decodedChunks, paintedFrames, sockets, states }
  }

  const firstViewer = createViewer()
  const secondViewer = createViewer()
  const firstSession = firstViewer.client.connect({
    endpoint,
    canvas: firstViewer.canvas,
    onState: (state) => firstViewer.states.push(state.status),
  })
  const secondSession = secondViewer.client.connect({
    endpoint,
    canvas: secondViewer.canvas,
    onState: (state) => secondViewer.states.push(state.status),
  })

  try {
    await waitFor(() => firstViewer.sockets.length === 1 && secondViewer.sockets.length === 1)
    const firstSocket = firstViewer.sockets[0]!
    const secondSocket = secondViewer.sockets[0]!
    firstSocket.open()
    secondSocket.open()
    await waitFor(() => firstSocket.sent.length === 1 && secondSocket.sent.length === 1)

    const firstBinding = await firstViewer.client.binding()
    const secondBinding = await secondViewer.client.binding()
    assert.notEqual(firstBinding.viewerPublicKey, secondBinding.viewerPublicKey)
    assert.equal(endpoint.streamId, "stream-1")
    assert.equal(endpoint.peerPublicKey, kernelKeypair.publicKeyBase64)

    const firstStartPacket = JSON.parse(firstSocket.sent[0]!) as EncryptedRelayPayload
    const secondStartPacket = JSON.parse(secondSocket.sent[0]!) as EncryptedRelayPayload
    assert.equal(firstStartPacket.sender_public_key, firstBinding.viewerPublicKey)
    assert.equal(secondStartPacket.sender_public_key, secondBinding.viewerPublicKey)
    assert.notEqual(firstStartPacket.sender_public_key, secondStartPacket.sender_public_key)
    assert.deepEqual(
      JSON.parse(await decryptRelayPayload(kernelKeypair.privateKey, firstStartPacket)),
      {
        protocol: "chariox-display-v1",
        stream_id: endpoint.streamId,
        sender: "viewer",
        sequence: 0,
        kind: "text",
        final_fragment: true,
        data_base64: "U1RBUlRfVklERU8=",
      },
    )
    assert.deepEqual(
      JSON.parse(await decryptRelayPayload(kernelKeypair.privateKey, secondStartPacket)),
      {
        protocol: "chariox-display-v1",
        stream_id: endpoint.streamId,
        sender: "viewer",
        sequence: 0,
        kind: "text",
        final_fragment: true,
        data_base64: "U1RBUlRfVklERU8=",
      },
    )

    const h264 = new Uint8Array([
      0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1e,
      0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
    ])
    const firstKernelFrame = new Uint8Array(10 + h264.byteLength)
    firstKernelFrame.set([0x04, 0x01, 0x00, 0x07, 0x00, 0x00, 0x02, 0x80, 0x01, 0xe0])
    firstKernelFrame.set(h264, 10)
    firstSocket.message(await kernelPacket({
      keypair: kernelKeypair,
      viewerPublicKey: firstBinding.viewerPublicKey,
      sequence: 0,
      kind: "binary",
      data: firstKernelFrame,
    }))
    secondSocket.message(await kernelPacket({
      keypair: kernelKeypair,
      viewerPublicKey: secondBinding.viewerPublicKey,
      sequence: 0,
      kind: "binary",
      data: firstKernelFrame,
    }))

    await waitFor(() => (
      firstViewer.decodedChunks.length === 1
      && secondViewer.decodedChunks.length === 1
      && firstSocket.sent.length === 2
      && secondSocket.sent.length === 2
    ))
    assert.deepEqual(firstViewer.decoderConfigs, secondViewer.decoderConfigs)
    assert.deepEqual(
      [...bytesFromBufferSource(firstViewer.decodedChunks[0]!.data)],
      [...bytesFromBufferSource(secondViewer.decodedChunks[0]!.data)],
    )
    assert.deepEqual([...bytesFromBufferSource(firstViewer.decodedChunks[0]!.data)], [...h264])

    const firstPaint = { displayWidth: 640, displayHeight: 480, close: () => {} }
    const secondPaint = { displayWidth: 640, displayHeight: 480, close: () => {} }
    firstViewer.decoderOutputs[0]!(firstPaint as unknown as VideoFrame)
    secondViewer.decoderOutputs[0]!(secondPaint as unknown as VideoFrame)
    assert.deepEqual(firstViewer.paintedFrames, [{ width: 640, height: 480 }])
    assert.deepEqual(secondViewer.paintedFrames, [{ width: 640, height: 480 }])
    assert.equal(firstViewer.canvas.width, secondViewer.canvas.width)
    assert.equal(firstViewer.canvas.height, secondViewer.canvas.height)

    await firstSession.close()
    assert.equal(firstSocket.closed, true)
    assert.equal(secondSocket.closed, false)

    const laterKernelFrame = new Uint8Array(firstKernelFrame)
    laterKernelFrame[1] = 0x00
    laterKernelFrame[3] = 0x08
    secondSocket.message(await kernelPacket({
      keypair: kernelKeypair,
      viewerPublicKey: secondBinding.viewerPublicKey,
      sequence: 1,
      kind: "binary",
      data: laterKernelFrame,
    }))
    await waitFor(() => secondViewer.decodedChunks.length === 2 && secondSocket.sent.length === 3)
    assert.equal(secondSocket.closed, false)
    secondViewer.decoderOutputs[0]!(
      { displayWidth: 640, displayHeight: 480, close: () => {} } as unknown as VideoFrame,
    )
    assert.deepEqual(secondViewer.paintedFrames, [
      { width: 640, height: 480 },
      { width: 640, height: 480 },
    ])
    assert.equal(secondViewer.states.at(-1), "connected")
  } finally {
    await firstSession.close().catch(() => undefined)
    await secondSession.close().catch(() => undefined)
  }
})

test("browser Room display session reassembles in order and fails closed on replay", async () => {
  const kernelKeypair = await createRelayKeypair()
  const sockets: FakeDisplayWebSocket[] = []
  const states: string[] = []
  const client = new BrowserRoomDisplayClient({
    supportsVideoDecoder: () => true,
    createWebSocket: (url) => {
      const socket = new FakeDisplayWebSocket(url)
      sockets.push(socket)
      return socket
    },
  })
  const session = client.connect({
    endpoint: displayEndpoint(kernelKeypair.publicKeyBase64),
    canvas: {} as HTMLCanvasElement,
    onState: (state) => states.push(state.status),
  })
  await waitFor(() => sockets.length === 1)
  sockets[0]?.open()
  await waitFor(() => sockets[0]?.sent.length === 1)
  const binding = await client.binding()
  const first = await kernelPacket({
    keypair: kernelKeypair,
    viewerPublicKey: binding.viewerPublicKey,
    sequence: 0,
    kind: "text",
    finalFragment: false,
    data: new TextEncoder().encode("VIDEO_"),
  })
  const final = await kernelPacket({
    keypair: kernelKeypair,
    viewerPublicKey: binding.viewerPublicKey,
    sequence: 1,
    kind: "text",
    data: new TextEncoder().encode("STARTED"),
  })
  const reset = await kernelPacket({
    keypair: kernelKeypair,
    viewerPublicKey: binding.viewerPublicKey,
    sequence: 2,
    kind: "text",
    data: new TextEncoder().encode("PIPELINE_RESETTING primary"),
  })

  sockets[0]?.message(first)
  sockets[0]?.message(final)
  sockets[0]?.message(reset)
  await waitFor(() => sockets[0]?.sent.length === 2)
  const requestKeyframePacket = JSON.parse(sockets[0]?.sent.at(-1) ?? "") as EncryptedRelayPayload
  const requestKeyframeFragment = JSON.parse(
    await decryptRelayPayload(kernelKeypair.privateKey, requestKeyframePacket),
  )
  assert.equal(atob(requestKeyframeFragment.data_base64), "REQUEST_KEYFRAME")
  assert.deepEqual(states, ["connecting", "degraded"])
  sockets[0]?.message(final)
  await waitFor(() => states.includes("error"))

  assert.deepEqual(states, ["connecting", "degraded", "error"])
  assert.equal(sockets[0]?.closed, true)
  await session.close()
})

test("browser Room display session rejects malformed authenticated stream fragments", async (context) => {
  const cases: ReadonlyArray<{
    readonly name: string
    readonly fragment: Readonly<Record<string, unknown>>
  }> = [
    { name: "wrong protocol", fragment: { protocol: "chariox-display-v2" } },
    { name: "wrong stream", fragment: { stream_id: "stream-elsewhere" } },
    { name: "reflected viewer packet", fragment: { sender: "viewer" } },
    { name: "out-of-order sequence", fragment: { sequence: 1 } },
    { name: "unknown field", fragment: { unexpected: true } },
    { name: "invalid base64", fragment: { data_base64: "***" } },
    { name: "empty non-final fragment", fragment: { final_fragment: false, data_base64: "" } },
  ]

  for (const malformed of cases) {
    await context.test(malformed.name, async () => {
      const harness = await openDisplayHarness()
      harness.socket.message(await kernelPacket({
        keypair: harness.kernelKeypair,
        viewerPublicKey: harness.viewerPublicKey,
        sequence: 0,
        kind: "text",
        data: new TextEncoder().encode("VIDEO_STARTED"),
        fragment: malformed.fragment,
      }))

      await waitFor(() => harness.states.includes("error"))
      assert.equal(harness.socket.closed, true)

      const errorCount = harness.states.filter((state) => state === "error").length
      harness.socket.message(await kernelPacket({
        keypair: harness.kernelKeypair,
        viewerPublicKey: harness.viewerPublicKey,
        sequence: 0,
        kind: "text",
        data: new TextEncoder().encode("VIDEO_STARTED"),
      }))
      await new Promise((resolve) => setTimeout(resolve, 0))
      assert.equal(harness.states.filter((state) => state === "error").length, errorCount)
      await harness.session.close()
    })
  }
})

test("browser Room display session rejects fragments over 64 KiB", async () => {
  const harness = await openDisplayHarness()
  harness.socket.message(await kernelPacket({
    keypair: harness.kernelKeypair,
    viewerPublicKey: harness.viewerPublicKey,
    sequence: 0,
    kind: "binary",
    data: new Uint8Array((64 * 1024) + 1),
  }))

  await waitFor(() => harness.states.includes("error"))
  assert.equal(harness.socket.closed, true)
  await harness.session.close()
})

test("browser Room display session rejects the wrong encrypted peer", async () => {
  const harness = await openDisplayHarness()
  const otherKernel = await createRelayKeypair()
  harness.socket.message(await kernelPacket({
    keypair: otherKernel,
    viewerPublicKey: harness.viewerPublicKey,
    sequence: 0,
    kind: "text",
    data: new TextEncoder().encode("VIDEO_STARTED"),
  }))

  await waitFor(() => harness.states.includes("error"))
  assert.equal(harness.socket.closed, true)
  await harness.session.close()
})

test("browser Room display session rejects encrypted packets over 128 KiB", async () => {
  const harness = await openDisplayHarness()
  harness.socket.message("x".repeat((128 * 1024) + 1))

  await waitFor(() => harness.states.includes("error"))
  assert.equal(harness.socket.closed, true)
  await harness.session.close()
})

test("browser Room display session rejects messages over 4 MiB", async () => {
  const harness = await openDisplayHarness()
  const fullFragment = new Uint8Array(64 * 1024)
  for (let sequence = 0; sequence < 64; sequence += 1) {
    harness.socket.message(await kernelPacket({
      keypair: harness.kernelKeypair,
      viewerPublicKey: harness.viewerPublicKey,
      sequence,
      kind: "binary",
      finalFragment: false,
      data: fullFragment,
    }))
  }
  harness.socket.message(await kernelPacket({
    keypair: harness.kernelKeypair,
    viewerPublicKey: harness.viewerPublicKey,
    sequence: 64,
    kind: "binary",
    data: new Uint8Array([1]),
  }))

  await waitFor(() => harness.states.includes("error"))
  assert.equal(harness.socket.closed, true)
  await harness.session.close()
})

test("browser Room display session rejects mixed fragment kinds and invalid UTF-8", async (context) => {
  await context.test("mixed fragment kinds", async () => {
    const harness = await openDisplayHarness()
    harness.socket.message(await kernelPacket({
      keypair: harness.kernelKeypair,
      viewerPublicKey: harness.viewerPublicKey,
      sequence: 0,
      kind: "text",
      finalFragment: false,
      data: new Uint8Array([65]),
    }))
    harness.socket.message(await kernelPacket({
      keypair: harness.kernelKeypair,
      viewerPublicKey: harness.viewerPublicKey,
      sequence: 1,
      kind: "binary",
      data: new Uint8Array([66]),
    }))

    await waitFor(() => harness.states.includes("error"))
    assert.equal(harness.socket.closed, true)
    await harness.session.close()
  })

  await context.test("invalid UTF-8", async () => {
    const harness = await openDisplayHarness()
    harness.socket.message(await kernelPacket({
      keypair: harness.kernelKeypair,
      viewerPublicKey: harness.viewerPublicKey,
      sequence: 0,
      kind: "text",
      data: new Uint8Array([0xc3, 0x28]),
    }))

    await waitFor(() => harness.states.includes("error"))
    assert.equal(harness.socket.closed, true)
    await harness.session.close()
  })
})

test("browser Room display session bounds startup and requests a fresh endpoint", async () => {
  const kernelKeypair = await createRelayKeypair()
  const sockets: FakeDisplayWebSocket[] = []
  const timers: Array<{ readonly callback: () => void; readonly delayMs: number }> = []
  const states: Array<{ readonly status: string; readonly retry: string }> = []
  const client = new BrowserRoomDisplayClient({
    supportsVideoDecoder: () => true,
    createWebSocket: (url) => {
      const socket = new FakeDisplayWebSocket(url)
      sockets.push(socket)
      return socket
    },
    setTimeout: (callback, delayMs) => {
      timers.push({ callback, delayMs })
      return timers.length
    },
    clearTimeout: () => {},
  })
  client.connect({
    endpoint: displayEndpoint(kernelKeypair.publicKeyBase64),
    canvas: {} as HTMLCanvasElement,
    onState: (state) => states.push({ status: state.status, retry: state.retry }),
  })

  await waitFor(() => sockets.length === 1)
  assert.equal(timers[0]?.delayMs, 15_000)
  timers[0]?.callback()
  await waitFor(() => states.some((state) => state.status === "disconnected"))

  assert.deepEqual(states.at(-1), { status: "disconnected", retry: "fresh_endpoint" })
  assert.equal(sockets[0]?.closed, true)
})

test("browser Room display session requests a fresh endpoint after an unexpected socket close", async () => {
  const kernelKeypair = await createRelayKeypair()
  const sockets: FakeDisplayWebSocket[] = []
  const states: Array<{ readonly status: string; readonly retry: string }> = []
  const client = new BrowserRoomDisplayClient({
    supportsVideoDecoder: () => true,
    createWebSocket: (url) => {
      const socket = new FakeDisplayWebSocket(url)
      sockets.push(socket)
      return socket
    },
  })
  client.connect({
    endpoint: displayEndpoint(kernelKeypair.publicKeyBase64),
    canvas: {} as HTMLCanvasElement,
    onState: (state) => states.push({ status: state.status, retry: state.retry }),
  })
  await waitFor(() => sockets.length === 1)
  sockets[0]?.open()
  await waitFor(() => sockets[0]?.sent.length === 1)
  sockets[0]?.serverClose()
  await waitFor(() => states.some((state) => state.status === "disconnected"))

  assert.deepEqual(states.at(-1), { status: "disconnected", retry: "fresh_endpoint" })
})

test("browser Room display session requests a fresh endpoint after a socket error", async () => {
  const kernelKeypair = await createRelayKeypair()
  const sockets: FakeDisplayWebSocket[] = []
  const states: Array<{ readonly status: string; readonly retry: string }> = []
  const client = new BrowserRoomDisplayClient({
    supportsVideoDecoder: () => true,
    createWebSocket: (url) => {
      const socket = new FakeDisplayWebSocket(url)
      sockets.push(socket)
      return socket
    },
  })
  client.connect({
    endpoint: displayEndpoint(kernelKeypair.publicKeyBase64),
    canvas: {} as HTMLCanvasElement,
    onState: (state) => states.push({ status: state.status, retry: state.retry }),
  })
  await waitFor(() => sockets.length === 1)
  sockets[0]?.serverError()
  await waitFor(() => states.some((state) => state.status === "disconnected"))

  assert.deepEqual(states.at(-1), { status: "disconnected", retry: "fresh_endpoint" })
  assert.equal(sockets[0]?.closed, true)
})

test("browser Room display session fails explicitly when WebCodecs is unavailable", async () => {
  const kernelKeypair = await createRelayKeypair()
  let socketCreates = 0
  const states: Array<{ readonly status: string; readonly message: string }> = []
  const client = new BrowserRoomDisplayClient({
    supportsVideoDecoder: () => false,
    createWebSocket: (url) => {
      socketCreates += 1
      return new FakeDisplayWebSocket(url)
    },
  })

  client.connect({
    endpoint: displayEndpoint(kernelKeypair.publicKeyBase64),
    canvas: {} as HTMLCanvasElement,
    onState: (state) => states.push({ status: state.status, message: state.message }),
  })
  await waitFor(() => states.some((state) => state.status === "error"))

  assert.equal(socketCreates, 0)
  assert.match(states.at(-1)?.message ?? "", /WebCodecs H264/)
})

async function kernelPacket(input: {
  readonly keypair: Awaited<ReturnType<typeof createRelayKeypair>>
  readonly viewerPublicKey: string
  readonly sequence: number
  readonly kind: "text" | "binary"
  readonly finalFragment?: boolean
  readonly data: Uint8Array
  readonly fragment?: Readonly<Record<string, unknown>>
}): Promise<string> {
  const packet = await encryptRelayPayloadWithKeypair(
    input.viewerPublicKey,
    input.keypair,
    JSON.stringify({
      protocol: "chariox-display-v1",
      stream_id: "stream-1",
      sender: "kernel",
      sequence: input.sequence,
      kind: input.kind,
      final_fragment: input.finalFragment ?? true,
      data_base64: bytesToBase64(input.data),
      ...input.fragment,
    }),
  )
  return JSON.stringify(packet)
}

async function openDisplayHarness(): Promise<{
  readonly kernelKeypair: Awaited<ReturnType<typeof createRelayKeypair>>
  readonly viewerPublicKey: string
  readonly socket: FakeDisplayWebSocket
  readonly states: string[]
  readonly session: ReturnType<BrowserRoomDisplayClient["connect"]>
}> {
  const kernelKeypair = await createRelayKeypair()
  const sockets: FakeDisplayWebSocket[] = []
  const states: string[] = []
  const client = new BrowserRoomDisplayClient({
    supportsVideoDecoder: () => true,
    createWebSocket: (url) => {
      const socket = new FakeDisplayWebSocket(url)
      sockets.push(socket)
      return socket
    },
  })
  const session = client.connect({
    endpoint: displayEndpoint(kernelKeypair.publicKeyBase64),
    canvas: {} as HTMLCanvasElement,
    onState: (state) => states.push(state.status),
  })
  await waitFor(() => sockets.length === 1)
  const socket = sockets[0]!
  socket.open()
  await waitFor(() => socket.sent.length === 1)
  const binding = await client.binding()
  return {
    kernelKeypair,
    viewerPublicKey: binding.viewerPublicKey,
    socket,
    states,
    session,
  }
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = ""
  for (const byte of bytes) binary += String.fromCharCode(byte)
  return btoa(binary)
}

function bytesFromBufferSource(source: AllowSharedBufferSource): Uint8Array {
  if (ArrayBuffer.isView(source)) {
    return new Uint8Array(source.buffer as ArrayBuffer, source.byteOffset, source.byteLength)
  }
  return new Uint8Array(source as ArrayBuffer)
}

function displayEndpoint(peerPublicKey: string) {
  return {
    url: "wss://relay.example.test/display/stream-1",
    streamProtocol: "chariox-display-v1" as const,
    streamId: "stream-1",
    peerPublicKey,
  }
}

class FakeDisplayWebSocket {
  readonly sent: string[] = []
  readonly sentKinds: string[] = []
  readonly listeners = new Map<string, Set<(event: Event) => void>>()
  readonly readyState = 0
  binaryType = "blob"
  closed = false

  constructor(readonly url: string) {}

  addEventListener(type: string, listener: (event: Event) => void): void {
    const listeners = this.listeners.get(type) ?? new Set()
    listeners.add(listener)
    this.listeners.set(type, listeners)
  }

  removeEventListener(type: string, listener: (event: Event) => void): void {
    this.listeners.get(type)?.delete(listener)
  }

  send(data: string | Uint8Array): void {
    this.sentKinds.push(typeof data === "string" ? "text" : "binary")
    this.sent.push(typeof data === "string" ? data : new TextDecoder().decode(data))
  }

  close(code?: number): void {
    if (code !== undefined && code !== 1000 && (code < 3000 || code > 4999)) {
      throw new DOMException("Browser WebSocket close code is invalid", "InvalidAccessError")
    }
    this.closed = true
  }

  open(): void {
    for (const listener of this.listeners.get("open") ?? []) {
      listener(new Event("open"))
    }
  }

  message(data: string): void {
    const event = new MessageEvent("message", { data: new TextEncoder().encode(data).buffer })
    for (const listener of this.listeners.get("message") ?? []) {
      listener(event)
    }
  }

  serverClose(): void {
    for (const listener of this.listeners.get("close") ?? []) {
      listener(new Event("close"))
    }
  }

  serverError(): void {
    for (const listener of this.listeners.get("error") ?? []) {
      listener(new Event("error"))
    }
  }
}

async function waitFor(predicate: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    if (predicate()) return
    await new Promise((resolve) => setTimeout(resolve, 0))
  }
  throw new Error("condition was not met")
}
