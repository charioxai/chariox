// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestCorrelation } from "./browser-kernel-request-correlation.js"
import { BrowserKernelRequestSender } from "./browser-kernel-request-sender.js"
import type { RelayTarget } from "./browser-kernel-transport.js"
import type { EncryptedRelayPayload, RelayKeypair } from "./relay-crypto.js"

const fakeKeypair = {
  publicKeyBase64: "pub-1",
  privateKey: {} as CryptoKey,
} as unknown as RelayKeypair

const fakeEncryptedPayload: EncryptedRelayPayload = {
  sender_public_key: "pub-1",
  nonce: "nonce",
  ciphertext: "cipher",
}

function makeFakeSocket() {
  const sent: string[] = []
  const socket = {
    readyState: 1,
    send(frame: string) {
      sent.push(frame)
    },
  } as unknown as WebSocket
  return { socket, sent }
}

test("BrowserKernelRequestSender serializes each request once, avoids TextEncoder on small payloads, and skips redundant stringify on replay", async () => {
  const originalWebSocket = globalThis.WebSocket
  ;(globalThis as unknown as { WebSocket: { OPEN: number } }).WebSocket = { OPEN: 1 }

  const pending = new BrowserKernelRequestCorrelation()
  const target: RelayTarget = { machine_id: "m-1", daemon_id: "d-1" } as unknown as RelayTarget
  let currentSocket = makeFakeSocket()
  let nextCmd = 0
  let nextReq = 0

  const sender = new BrowserKernelRequestSender({
    ensureControlSocket: async () => currentSocket.socket,
    controlDaemonPublicKey: () => "daemon-pub-1",
    requireRelayTarget: () => target,
    supportsCommandEnvelope: () => true,
    localDaemonProtocolVersion: () => 1024,
    pendingRequests: pending,
    logTransport: () => {},
    encryptRelayPayload: async () => ({ keypair: fakeKeypair, payload: fakeEncryptedPayload }),
    commandId: () => `cmd-${++nextCmd}`,
    requestId: () => `req-${++nextReq}`,
  })

  const OriginalTextEncoder = globalThis.TextEncoder
  let textEncoderConstructed = 0
  class CountingTextEncoder extends OriginalTextEncoder {
    constructor() {
      super()
      textEncoderConstructed += 1
    }
  }
  globalThis.TextEncoder = CountingTextEncoder as unknown as typeof TextEncoder

  let requestSerializeReads = 0
  const request = {
    ListSessions: {
      get marker() {
        requestSerializeReads += 1
        return "v1"
      },
    },
  }

  let targetSerializeReads = 0
  const instrumentedTarget = {
    get machine_id() {
      targetSerializeReads += 1
      return "m-1"
    },
    daemon_id: "d-1",
  } as unknown as RelayTarget

  const sender2 = new BrowserKernelRequestSender({
    ensureControlSocket: async () => currentSocket.socket,
    controlDaemonPublicKey: () => "daemon-pub-1",
    requireRelayTarget: () => instrumentedTarget,
    supportsCommandEnvelope: () => true,
    localDaemonProtocolVersion: () => 1024,
    pendingRequests: pending,
    logTransport: () => {},
    encryptRelayPayload: async () => ({ keypair: fakeKeypair, payload: fakeEncryptedPayload }),
    commandId: () => `cmd-${++nextCmd}`,
    requestId: () => `req-${++nextReq}`,
  })

  let p1: Promise<unknown> | undefined
  let p2: Promise<unknown> | undefined
  let p3: Promise<unknown> | undefined
  try {
    p1 = sender.send(request)
    await new Promise(resolve => setTimeout(resolve, 0))
    // Request payload must be serialized only once (not once inside envelope + once standalone).
    assert.equal(requestSerializeReads, 1)
    // Small request must not construct a TextEncoder.
    assert.equal(textEncoderConstructed, 0)

    // Replay on a new socket with the same daemonPublicKey must reuse prepared transport without re-stringifying request.
    currentSocket = makeFakeSocket()
    requestSerializeReads = 0
    const replayed = await sender.replayPendingControlRequests()
    assert.equal(replayed, 1)
    assert.equal(requestSerializeReads, 0)

    pending.take("req-1")?.resolve({ ok: true })
    await p1

    // Sending multiple requests to the same RelayTarget reference caches target route serialization.
    targetSerializeReads = 0
    p2 = sender2.send({ Ping: null })
    p3 = sender2.send({ Ping: null })
    await new Promise(resolve => setTimeout(resolve, 0))
    // Each send serializes the outer frame (2 reads) + route() caches target string once (1 read) = 3 reads total (vs 4 before).
    assert.equal(targetSerializeReads, 3)

    pending.take("req-2")?.resolve({ ok: true })
    pending.take("req-3")?.resolve({ ok: true })
    await Promise.all([p2, p3])
  } finally {
    p1?.catch(() => {})
    p2?.catch(() => {})
    p3?.catch(() => {})
    pending.rejectAll("cleanup")
    globalThis.TextEncoder = OriginalTextEncoder
    globalThis.WebSocket = originalWebSocket
  }
})
