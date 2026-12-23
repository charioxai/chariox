// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { createRelayKeypair, decryptRelayPayload, encryptRelayPayload, encryptRelayPayloadWithKeypair } from "./relay-crypto.js"

test("relay key generation keeps private keys non-exportable", async () => {
  const keypair = await createRelayKeypair()
  assert.equal(keypair.privateKey.extractable, false)
  assert.deepEqual(keypair.privateKey.usages, ["deriveBits"])
  await assert.rejects(crypto.subtle.exportKey("pkcs8", keypair.privateKey))
  await assert.rejects(crypto.subtle.exportKey("jwk", keypair.privateKey))
  const publicKey = await crypto.subtle.importKey("raw", Uint8Array.from(atob(keypair.publicKeyBase64), c => c.charCodeAt(0)), { name: "ECDH", namedCurve: "P-256" }, false, [])
  assert.equal(publicKey.type, "public")
})

test("non-exportable relay keys exchange encrypted requests and replies", async () => {
  const peer = await createRelayKeypair()
  const request = await encryptRelayPayload(peer.publicKeyBase64, "request")
  assert.equal(request.keypair.privateKey.extractable, false)
  await assert.rejects(crypto.subtle.exportKey("pkcs8", request.keypair.privateKey))
  assert.equal(await decryptRelayPayload(peer.privateKey, request.payload), "request")
  const reply = await encryptRelayPayloadWithKeypair(request.keypair.publicKeyBase64, peer, "reply")
  assert.equal(await decryptRelayPayload(request.keypair.privateKey, reply), "reply")
})
