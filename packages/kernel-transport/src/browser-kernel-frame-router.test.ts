// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelSocketLane } from "./browser-kernel-request-correlation.js"
import type {
  RelayEventFrame,
  RelayResponseFrame,
  SocketCloseDiagnostic,
} from "./browser-kernel-transport.js"
import { BrowserKernelFrameRouter } from "./browser-kernel-frame-router.js"

test("frame router rejects invalid websocket frames", async () => {
  const harness = frameRouterHarness()

  await harness.router.handle("not-json", "control")

  assert.deepEqual(harness.rejections, [{ message: "invalid kernel websocket frame", lane: "control" }])
  assert.equal(harness.logs[0]?.event, "relay_websocket_invalid_frame")
})

test("frame router rejects parsed frames with invalid relay shapes", async () => {
  const harness = frameRouterHarness()

  await harness.router.handle(JSON.stringify({ kind: "client_response" }), "control")
  await harness.router.handle(JSON.stringify({
    kind: "client_response",
    request_id: "request-2",
    encrypted_response: null,
    error: { code: "forbidden" },
  }), "control")
  await harness.router.handle(JSON.stringify({
    kind: "client_response",
    request_id: "request-3",
  }), "control")
  await harness.router.handle(JSON.stringify({
    kind: "client_response",
    request_id: "request-4",
    encrypted_response: encryptedPayload(),
    error: { message: "failed" },
  }), "control")
  await harness.router.handle(JSON.stringify({
    kind: "client_response",
    request_id: "",
    encrypted_response: null,
    error: { message: "failed" },
  }), "control")
  await harness.router.handle(JSON.stringify({
    kind: "client_response",
    request_id: "request-5",
    encrypted_response: {
      sender_public_key: "public-key",
      nonce: "",
      ciphertext: "ciphertext",
    },
    error: null,
  }), "control")
  await harness.router.handle(JSON.stringify({
    kind: "client_event",
    subscription_id: "subscription-1",
    event_id: "1",
    encrypted_event: null,
  }), "event")
  await harness.router.handle(JSON.stringify({
    kind: "client_event",
    subscription_id: "subscription-1",
    event_id: -1,
    encrypted_event: encryptedPayload(),
  }), "event")
  await harness.router.handle(JSON.stringify({
    kind: "client_event",
    subscription_id: "subscription-1",
    event_id: 1.5,
    encrypted_event: encryptedPayload(),
  }), "event")
  await harness.router.handle(JSON.stringify({
    kind: "client_event",
    subscription_id: "",
    event_id: 2,
    encrypted_event: encryptedPayload(),
  }), "event")
  await harness.router.handle(JSON.stringify({
    kind: "client_event",
    subscription_id: "subscription-2",
    event_id: 3,
    encrypted_event: {
      sender_public_key: "public-key",
      nonce: "nonce",
      ciphertext: "",
    },
  }), "event")
  await harness.router.handle(JSON.stringify({ kind: "close" }), "event")

  assert.deepEqual(harness.rejections, [
    { message: "invalid kernel websocket frame", lane: "control" },
    { message: "invalid kernel websocket frame", lane: "control" },
    { message: "invalid kernel websocket frame", lane: "control" },
    { message: "invalid kernel websocket frame", lane: "control" },
    { message: "invalid kernel websocket frame", lane: "control" },
    { message: "invalid kernel websocket frame", lane: "control" },
    { message: "invalid kernel websocket frame", lane: "event" },
    { message: "invalid kernel websocket frame", lane: "event" },
    { message: "invalid kernel websocket frame", lane: "event" },
    { message: "invalid kernel websocket frame", lane: "event" },
    { message: "invalid kernel websocket frame", lane: "event" },
    { message: "invalid kernel websocket frame", lane: "event" },
  ])
  assert.deepEqual(harness.logs.map((log) => ({
    event: log.event,
    lane: log.fields.lane,
    frameKind: log.fields.frameKind,
  })), [
    { event: "relay_websocket_invalid_frame", lane: "control", frameKind: "client_response" },
    { event: "relay_websocket_invalid_frame", lane: "control", frameKind: "client_response" },
    { event: "relay_websocket_invalid_frame", lane: "control", frameKind: "client_response" },
    { event: "relay_websocket_invalid_frame", lane: "control", frameKind: "client_response" },
    { event: "relay_websocket_invalid_frame", lane: "control", frameKind: "client_response" },
    { event: "relay_websocket_invalid_frame", lane: "control", frameKind: "client_response" },
    { event: "relay_websocket_invalid_frame", lane: "event", frameKind: "client_event" },
    { event: "relay_websocket_invalid_frame", lane: "event", frameKind: "client_event" },
    { event: "relay_websocket_invalid_frame", lane: "event", frameKind: "client_event" },
    { event: "relay_websocket_invalid_frame", lane: "event", frameKind: "client_event" },
    { event: "relay_websocket_invalid_frame", lane: "event", frameKind: "client_event" },
    { event: "relay_websocket_invalid_frame", lane: "event", frameKind: "close" },
  ])
  assert.equal(harness.responses.length, 0)
  assert.equal(harness.events.length, 0)
  assert.equal(harness.closes.length, 0)
})

test("frame router handles relay close frames", async () => {
  const harness = frameRouterHarness()

  await harness.router.handle(JSON.stringify({ kind: "close", reason: "stale target" }), "event")

  assert.deepEqual(harness.closes, [{ lane: "event", message: "stale target", diagnostic: undefined }])
  assert.equal(harness.logs[0]?.fields.pendingRequestCount, 7)
})

test("frame router passes on that the kernel left for a hot reload", async () => {
  const harness = frameRouterHarness()

  await harness.router.handle(JSON.stringify({
    kind: "close",
    reason: "target daemon disconnected from relay",
    kernel_reload: true,
  }), "event")

  assert.deepEqual(harness.closes, [{
    lane: "event",
    message: "target daemon disconnected from relay",
    diagnostic: { kernelReload: true },
  }])
  assert.equal(harness.logs[0]?.fields.kernelReload, true)
})

test("frame router delegates event and response frames", async () => {
  const harness = frameRouterHarness()
  const eventFrame: RelayEventFrame = {
    kind: "client_event",
    subscription_id: "subscription-1",
    event_id: 1,
    encrypted_event: {
      sender_public_key: "public-key",
      nonce: "nonce",
      ciphertext: "ciphertext",
    },
  }
  const responseFrame: RelayResponseFrame = {
    kind: "client_response",
    request_id: "request-1",
    encrypted_response: null,
    error: { message: "failed" },
  }

  await harness.router.handle(JSON.stringify(eventFrame), "event")
  await harness.router.handle(JSON.stringify(responseFrame), "control")
  await harness.router.handle(JSON.stringify({
    kind: "client_response",
    request_id: "request-2",
    encrypted_response: null,
    error: { message: "failed", code: "unavailable", retryable: true },
  } satisfies RelayResponseFrame), "control")

  assert.deepEqual(harness.events, [{ lane: "event", requestId: "subscription-1" }])
  assert.deepEqual(harness.responses, ["request-1", "request-2"])
})

function frameRouterHarness(onEvent?: (frame: RelayEventFrame) => void): {
  readonly router: BrowserKernelFrameRouter
  readonly rejections: Array<{ message: string; lane?: KernelSocketLane }>
  readonly closes: Array<{ lane: KernelSocketLane; message: string; diagnostic?: SocketCloseDiagnostic }>
  readonly events: Array<{ lane: KernelSocketLane; requestId: string }>
  readonly responses: string[]
  readonly logs: Array<{ level: string; event: string; fields: Record<string, unknown> }>
} {
  const rejections: Array<{ message: string; lane?: KernelSocketLane }> = []
  const closes: Array<{ lane: KernelSocketLane; message: string; diagnostic?: SocketCloseDiagnostic }> = []
  const events: Array<{ lane: KernelSocketLane; requestId: string }> = []
  const responses: string[] = []
  const logs: Array<{ level: string; event: string; fields: Record<string, unknown> }> = []
  return {
    rejections,
    closes,
    events,
    responses,
    logs,
    router: new BrowserKernelFrameRouter({
      handleRelayEvent: async (frame, lane) => {
        events.push({ lane, requestId: frame.subscription_id })
        onEvent?.(frame)
      },
      handleRelayResponse: async (frame) => {
        responses.push(frame.request_id)
      },
      handleSocketClosed: (lane, message, diagnostic) => closes.push({ lane, message, diagnostic }),
      rejectPending: (message, lane) => rejections.push({ message, lane }),
      pendingCount: () => 7,
      logTransport: (level, event, fields) => logs.push({ level, event, fields }),
    }),
  }
}

function encryptedPayload(): RelayEventFrame["encrypted_event"] {
  return {
    sender_public_key: "public-key",
    nonce: "nonce",
    ciphertext: "ciphertext",
  }
}

// the observation stays local after JSON parsing.
test("router carries raw socket receive time without wire fields", async () => {
  const frames: RelayEventFrame[] = []
  const router = new BrowserKernelFrameRouter({
    handleRelayEvent: async frame => {frames.push(frame)}, handleRelayResponse: async () => {},
    handleSocketClosed: () => {}, rejectPending: () => {}, pendingCount: () => 0, logTransport: () => {},
  })
  const frame = {kind: "client_event", subscription_id: "display", event_id: 1, encrypted_event: encryptedPayload()}
  await router.handle(JSON.stringify(frame), "event", 1234)
  assert.equal((frames[0] as unknown as Record<symbol, unknown>)[Symbol.for("chariox.display.receivedAt")], 1234)
  assert.deepEqual(frames[0], frame)
  assert.equal(JSON.stringify(frames[0]), JSON.stringify(frame))
})

// framing-only object admission; ordinary objects remain invalid.
test('CXR1 routes raw ciphertext with its receive clock',async()=>{
 const {RelayFrameReceiver}=await import('./browser-relay-frame-transport.js')
 const {createRelayKeypair,encryptRelayPayloadWithKeypair,decryptRelayPayload}=await import('./relay-crypto.js')
 const recipient=await createRelayKeypair(),sender=await createRelayKeypair()
 const encrypted=await encryptRelayPayloadWithKeypair(recipient.publicKeyBase64,sender,'authenticated event')
 const metadata=new TextEncoder().encode(JSON.stringify({kind:'client_event',subscription_id:'display',event_id:9,sender_public_key:encrypted.sender_public_key,nonce:encrypted.nonce}))
 const body=Buffer.from(encrypted.ciphertext,'base64'),wire=new Uint8Array(8+metadata.length+body.length)
 wire.set(new TextEncoder().encode('CXR1'));new DataView(wire.buffer).setUint32(4,metadata.length);wire.set(metadata,8);wire.set(body,8+metadata.length)
 const captured: RelayEventFrame[]=[]
 const frame=new RelayFrameReceiver().receive(wire.buffer,()=>assert.fail()),harness=frameRouterHarness(value=>captured.push(value))
 await harness.router.handle(frame,'event',1234)
 assert.equal(harness.events.length,1)
 const routed=captured[0]!
 assert.equal((routed as unknown as Record<symbol,unknown>)[Symbol.for('chariox.display.receivedAt')],1234)
 assert.equal(await decryptRelayPayload(recipient.privateKey,routed.encrypted_event),'authenticated event')
 await harness.router.handle({...frame as object},'event',1235)
 assert.equal(harness.rejections.length,1,'unbranded objects cannot bypass JSON shape validation')
})
