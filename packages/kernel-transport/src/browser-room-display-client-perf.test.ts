// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import test from "node:test"

import { BrowserRoomDisplayClient } from "./browser-room-display-client.js"
import { createRelayKeypair, encryptRelayPayloadWithKeypair } from "./relay-crypto.js"

test("BrowserRoomDisplayClient reuses shared TextEncoder and TextDecoder across identity binding and frame traffic", async () => {
  const kernelKeypair = await createRelayKeypair()
  const viewerKeypair = await createRelayKeypair()

  const OriginalTextEncoder = globalThis.TextEncoder
  const OriginalTextDecoder = globalThis.TextDecoder
  let encoderConstructions = 0
  let decoderConstructions = 0
  class CountingTextEncoder extends OriginalTextEncoder {
    constructor() {
      super()
      encoderConstructions += 1
    }
  }
  class CountingTextDecoder extends OriginalTextDecoder {
    constructor(label?: string, options?: TextDecoderOptions) {
      super(label, options)
      decoderConstructions += 1
    }
  }

  const sockets: Array<{
    emit(type: string, event: Event): void
    readonly sent: Uint8Array[]
  }> = []

  globalThis.TextEncoder = CountingTextEncoder as unknown as typeof TextEncoder
  globalThis.TextDecoder = CountingTextDecoder as unknown as typeof TextDecoder
  try {
    const client = new BrowserRoomDisplayClient({
      relayIdentity: async () => ({ keypair: viewerKeypair, persistence: "ephemeral" }),
      supportsVideoDecoder: () => true,
      createWebSocket: (url) => {
        const listeners = new Map<string, Set<(event: Event) => void>>()
        const sent: Uint8Array[] = []
        const ws = {
          binaryType: "blob",
          url,
          sent,
          addEventListener(type: string, listener: (event: Event) => void) {
            let set = listeners.get(type)
            if (!set) {
              set = new Set()
              listeners.set(type, set)
            }
            set.add(listener)
          },
          removeEventListener(type: string, listener: (event: Event) => void) {
            listeners.get(type)?.delete(listener)
          },
          send(data: Uint8Array<ArrayBuffer>) {
            sent.push(data)
          },
          close() {},
          emit(type: string, event: Event) {
            for (const listener of listeners.get(type) ?? []) listener(event)
          },
        }
        sockets.push(ws)
        return ws
      },
    })

    const binding = await client.binding()
    assert.equal(
      binding.publicKeyThumbprint,
      createHash("sha256").update(viewerKeypair.publicKeyBase64, "utf8").digest("hex"),
    )
    assert.equal(encoderConstructions, 0, "bindRelayIdentity must reuse a shared TextEncoder")

    const states: string[] = []
    const session = client.connect({
      endpoint: {
        url: "wss://relay.example.test/display/stream-perf",
        streamProtocol: "chariox-display-v1",
        streamId: "stream-perf",
        peerPublicKey: kernelKeypair.publicKeyBase64,
      },
      canvas: {} as HTMLCanvasElement,
      onState: (state) => states.push(state.status),
    })

    for (let i = 0; i < 50 && sockets.length === 0; i += 1) await new Promise((r) => setTimeout(r, 5))
    const socket = sockets[0]
    assert.ok(socket)
    socket.emit("open", new Event("open"))
    for (let i = 0; i < 50 && socket.sent.length < 1; i += 1) await new Promise((r) => setTimeout(r, 5))
    assert.equal(socket.sent.length, 1)

    // Pre-encrypt 3 VIDEO_STARTED packets and a final VIDEO_STOPPED (the observable end of the run) before
    // resetting the decoder counter.
    const encryptedPackets: ArrayBuffer[] = []
    const enc = new OriginalTextEncoder()
    for (let seq = 0; seq < 4; seq += 1) {
      const payload = await encryptRelayPayloadWithKeypair(
        viewerKeypair.publicKeyBase64,
        kernelKeypair,
        JSON.stringify({
          protocol: "chariox-display-v1",
          stream_id: "stream-perf",
          sender: "kernel",
          sequence: seq,
          kind: "text",
          final_fragment: true,
          data_base64: Buffer.from(seq < 3 ? "VIDEO_STARTED" : "VIDEO_STOPPED", "utf8").toString("base64"),
        }),
      )
      const bytes = enc.encode(JSON.stringify(payload))
      encryptedPackets.push(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength))
    }

    decoderConstructions = 0
    for (const data of encryptedPackets) {
      socket.emit("message", new MessageEvent("message", { data }))
    }
    for (let i = 0; i < 200 && !states.includes("degraded") && !states.includes("error"); i += 1) {
      await new Promise((r) => setTimeout(r, 5))
    }
    assert.ok(!states.includes("error"), `the display channel rejected a kernel fragment: ${states.join(", ")}`)
    assert.ok(states.includes("degraded"), `all 4 messages must be decoded before allocations are counted: ${states.join(", ")}`)
    await session.close()

    // On origin/main, browser-room-display-channel.ts + relay-crypto.ts construct at most 2 TextDecoders per packet
    // (0 once R81+R82 land); BrowserRoomDisplayClient itself must add 0 extra constructions (not +2 per packet = 16).
    assert.ok(
      decoderConstructions <= 8,
      `BrowserRoomDisplayClient added extra TextDecoder constructions (saw ${decoderConstructions} for 4 messages)`,
    )
  } finally {
    globalThis.TextEncoder = OriginalTextEncoder
    globalThis.TextDecoder = OriginalTextDecoder
  }
})
