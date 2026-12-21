// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { measureEncryptedHealthRpc, type HealthProbeChannel } from "./browser-kernel-path-speed.js"
import { createRelayKeypair, encryptRelayPayloadWithKeypair } from "./relay-crypto.js"

test("measureEncryptedHealthRpc skips JSON.parse on unrelated text frames while probing", async () => {
  const kernelKeypair = await createRelayKeypair()
  const clientKeypair = await createRelayKeypair()

  const listeners = new Set<(data: unknown) => void>()
  const unrelatedFrames = Array.from({ length: 50 }, (_, i) => JSON.stringify({
    kind: "client_event",
    subscription_id: "sub-stream-1",
    event_id: i + 1,
    encrypted_event: { sender_public_key: "k", nonce_base64: "n", ciphertext_base64: "c" },
  }))

  const channel: HealthProbeChannel = {
    isOpen: () => true,
    subscribe: (onFrame) => {
      listeners.add(onFrame)
      return () => listeners.delete(onFrame)
    },
    send: (raw) => {
      const req = JSON.parse(raw) as { request_id: string }
      queueMicrotask(async () => {
        for (const frame of unrelatedFrames) {
          for (const listener of listeners) listener(frame)
        }
        const encrypted = await encryptRelayPayloadWithKeypair(
          clientKeypair.publicKeyBase64,
          kernelKeypair,
          JSON.stringify({ DaemonHealth: { ok: true } }),
        )
        const response = JSON.stringify({
          kind: "client_response",
          request_id: req.request_id,
          encrypted_response: encrypted,
          error: null,
        })
        for (const listener of listeners) listener(response)
      })
    },
  }

  const origParse = JSON.parse
  let parseCalls = 0
  JSON.parse = ((...args: Parameters<typeof JSON.parse>) => {
    parseCalls += 1
    return origParse(...args)
  }) as typeof JSON.parse

  try {
    const rtt = await measureEncryptedHealthRpc({
      channel,
      daemonPublicKey: kernelKeypair.publicKeyBase64,
      keypair: clientKeypair,
      target: { daemon_id: "kernel-1" },
      samples: 3,
      timeoutMs: 2_000,
    })
    assert.ok(rtt !== null && rtt >= 0)
    // 3 probes * (1 test harness send parse + 1 matching response parse + 1 decrypted payload parse) = 9
    assert.ok(
      parseCalls <= 12,
      `measureEncryptedHealthRpc parsed unrelated frames (saw ${parseCalls} JSON.parse calls across 150 unrelated frames)`,
    )
  } finally {
    JSON.parse = origParse
  }
})
