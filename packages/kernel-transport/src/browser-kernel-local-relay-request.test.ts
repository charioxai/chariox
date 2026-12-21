// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { requestLocalBrowserAuthorization } from "./browser-kernel-local-relay-request.js"
import type { OpenBrowserKernelWebSocketInput } from "./browser-kernel-socket-connector.js"
import { RelayFrameReceiver } from "./browser-relay-frame-transport.js"
import { createRelayKeypair, decryptRelayPayload, encryptRelayPayloadWithKeypair, type EncryptedRelayPayload } from "./relay-crypto.js"

/** A relay v98 reply: CXR2, header length, JSON header, then the raw ciphertext. */
function opaqueResponse(requestId: string, payload: EncryptedRelayPayload): ArrayBuffer {
  const header = new TextEncoder().encode(JSON.stringify({
    kind: "client_response", request_id: requestId, sender_public_key: payload.sender_public_key, nonce: payload.nonce,
  }))
  const ciphertext = Uint8Array.from(atob(payload.ciphertext), (char) => char.charCodeAt(0))
  const bytes = new Uint8Array(8 + header.length + ciphertext.length)
  bytes.set([67, 88, 82, 50])
  new DataView(bytes.buffer).setUint32(4, header.length)
  bytes.set(header, 8)
  bytes.set(ciphertext, 8 + header.length)
  return bytes.buffer
}

test("a local grant answered as a relay v98 binary reply is received, not timed out", async () => {
  const browser = await createRelayKeypair()
  const kernel = await createRelayKeypair()
  const sent: string[] = []
  const reply = await requestLocalBrowserAuthorization({
    lane: "control", relayUrls: ["wss://relay.example"], relayToken: "lease-token",
    target: { daemon_id: "daemon-1" }, attempt: 1, targetForLogs: { daemon_id: "daemon-1" },
    logTransport: () => {}, onSettled: () => {}, onConnected: () => {}, onMessage: () => {}, onClosed: () => {},
  }, browser, () => [{ local_browser_connect: {} }], async (input: OpenBrowserKernelWebSocketInput) => {
    input.onConnected({} as WebSocket, kernel.publicKeyBase64)
    const receiver = new RelayFrameReceiver()
    return {
      send: (frame: string) => {
        sent.push(frame)
        const request = JSON.parse(frame) as { request_id: string; encrypted_request: EncryptedRelayPayload }
        void (async () => {
          assert.deepEqual(JSON.parse(await decryptRelayPayload(kernel.privateKey, request.encrypted_request)), { local_browser_connect: {} })
          const encrypted = await encryptRelayPayloadWithKeypair(browser.publicKeyBase64, kernel,
            JSON.stringify({ LocalBrowserConnectIssued: { grant: "grant-1" } }))
          // The connector hands the lane the decoded opaque frame object, exactly as the frame router receives it.
          input.onMessage(receiver.receive(opaqueResponse(request.request_id, encrypted), () => {}) as never)
        })()
      },
      close: () => {},
    } as unknown as WebSocket
  })
  assert.equal(sent.length, 1)
  assert.match((JSON.parse(sent[0]!) as { request_id: string }).request_id, /^local-auth:/)
  assert.deepEqual(reply.bodies, [{ LocalBrowserConnectIssued: { grant: "grant-1" } }])
})

test("empty authorization batch resolves immediately and duplicate response frames cannot overwrite the first", async () => {
  const browser = await createRelayKeypair()
  const kernel = await createRelayKeypair()
  const baseInput = {
    lane: "control" as const, relayUrls: ["wss://relay.example"], relayToken: "lease-token",
    target: { daemon_id: "daemon-1" }, attempt: 1, targetForLogs: { daemon_id: "daemon-1" },
    logTransport: () => {}, onSettled: () => {}, onConnected: () => {}, onMessage: () => {}, onClosed: () => {},
  }

  const started = performance.now()
  const emptyReply = await requestLocalBrowserAuthorization(baseInput, browser, () => [], async (input) => {
    input.onConnected({} as WebSocket, kernel.publicKeyBase64)
    return { send: () => assert.fail("empty batch sends nothing"), close: () => {} } as unknown as WebSocket
  })
  assert.deepEqual(emptyReply.bodies, [])
  assert.ok(performance.now() - started < 500, "empty request batch does not wait for the 5s timeout")

  const reply = await requestLocalBrowserAuthorization(baseInput, browser, () => [{ a: 1 }, { b: 2 }], async (input) => {
    input.onConnected({} as WebSocket, kernel.publicKeyBase64)
    const ids: string[] = []
    return {
      send: (frame: string) => {
        const req = JSON.parse(frame) as { request_id: string }
        ids.push(req.request_id)
        if (ids.length === 2) {
          void (async () => {
            const first = await encryptRelayPayloadWithKeypair(browser.publicKeyBase64, kernel, JSON.stringify({ ok: 1 }))
            const spoofed = await encryptRelayPayloadWithKeypair(browser.publicKeyBase64, kernel, JSON.stringify({ ok: 999 }))
            const second = await encryptRelayPayloadWithKeypair(browser.publicKeyBase64, kernel, JSON.stringify({ ok: 2 }))
            input.onMessage(JSON.stringify({ kind: "client_response", request_id: ids[0], encrypted_response: first, error: null }))
            input.onMessage(JSON.stringify({ kind: "client_response", request_id: ids[0], encrypted_response: spoofed, error: null }))
            input.onMessage(JSON.stringify({ kind: "client_response", request_id: ids[1], encrypted_response: second, error: null }))
          })()
        }
      },
      close: () => {},
    } as unknown as WebSocket
  })
  assert.deepEqual(reply.bodies, [{ ok: 1 }, { ok: 2 }], "duplicate response frame does not overwrite the first response")
})
