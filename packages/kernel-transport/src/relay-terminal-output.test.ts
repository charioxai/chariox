// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import { createCipheriv, createECDH, hkdfSync, randomBytes } from "node:crypto"
import test from "node:test"
import { createRelayKeypair, decryptRelayEvent, decryptRelayPayload } from "./relay-crypto.js"

test("raw terminal output reaches the ordinary encrypted event receiver intact", async () => {
  for (const reply of [false, true]) {
  const recipient = await createRelayKeypair()
  const data = Buffer.from("terminal: café ✓\u001b[31m\r\n".repeat(256))
  const header = {event: "terminal_output", records: [
    {record_id: 42, bytes: [0, data.length]}, {record_id: 43, bytes: [data.length, 0]},
  ]}
  const json = Buffer.from(JSON.stringify(reply ? {TerminalOutput:{records:header.records}} : header))
  const length = Buffer.alloc(4); length.writeUInt32BE(json.length)
  const plaintext = Buffer.concat([Buffer.from("CXT1"), length, json, data])
  const sender = createECDH("prime256v1"), publicKey = sender.generateKeys()
  const key = hkdfSync("sha256", sender.computeSecret(Buffer.from(recipient.publicKeyBase64, "base64")), Buffer.alloc(0), Buffer.from("chariox-relay-v1"), 32)
  const nonce = randomBytes(12), cipher = createCipheriv("aes-256-gcm", Buffer.from(key), nonce)
  const ciphertext = Buffer.concat([cipher.update(plaintext), cipher.final(), cipher.getAuthTag()])
  const envelope = {sender_public_key: publicKey.toString("base64"), nonce: nonce.toString("base64"), ciphertext: ciphertext.toString("base64")}
  const value = {event: "terminal_output", records: [
    {record_id: 42, bytes: Array.from(data)}, {record_id: 43, bytes: []},
  ]}
  const expected = reply ? {TerminalOutput:{records:value.records}} : value
  assert.deepEqual(await decryptRelayEvent(recipient.privateKey, envelope), expected)
  assert.deepEqual(JSON.parse(await decryptRelayPayload(recipient.privateKey, envelope)), expected)
  assert(plaintext.length < data.length + 256)
  }
})

async function relayEnvelope(plaintext: Buffer) {
  const recipient = await createRelayKeypair()
  const sender = createECDH("prime256v1"), publicKey = sender.generateKeys()
  const key = hkdfSync("sha256", sender.computeSecret(Buffer.from(recipient.publicKeyBase64, "base64")), Buffer.alloc(0), Buffer.from("chariox-relay-v1"), 32)
  const nonce = randomBytes(12), cipher = createCipheriv("aes-256-gcm", Buffer.from(key), nonce)
  const ciphertext = Buffer.concat([cipher.update(plaintext), cipher.final(), cipher.getAuthTag()])
  return { recipient, envelope: { sender_public_key: publicKey.toString("base64"), nonce: nonce.toString("base64"), ciphertext: ciphertext.toString("base64") } }
}

function cxt1(header: unknown, payload: Buffer) {
  const json = Buffer.from(JSON.stringify(header)), length = Buffer.alloc(4)
  length.writeUInt32BE(json.length)
  return Buffer.concat([Buffer.from("CXT1"), length, json, payload])
}

test("a mirror reply's deflated body reaches an event reader as bytes and a text reader as base64", async () => {
  const body = Buffer.from([1, 2, 3, 250, 251]), font = Buffer.from([9, 8, 7])
  const { recipient, envelope } = await relayEnvelope(cxt1(
    { KernelBrowser: { result: { wire: 2, sequence: 3, packet_base64: [0, 5], resources: [{ key: "f", data_base64: [5, 3] }] } } },
    Buffer.concat([body, font]),
  ))
  const event = await decryptRelayEvent(recipient.privateKey, envelope) as { KernelBrowser: { result: Record<string, unknown> } }
  assert.deepEqual(event.KernelBrowser.result, {
    wire: 2, sequence: 3, packet: new Uint8Array(body), resources: [{ key: "f", data_base64: font.toString("base64") }],
  })
  assert.deepEqual(JSON.parse(await decryptRelayPayload(recipient.privateKey, envelope)).KernelBrowser.result, {
    wire: 2, sequence: 3, packet_base64: body.toString("base64"), resources: [{ key: "f", data_base64: font.toString("base64") }],
  })
})

test("a screenshot reply's picture gets its base64 text back", async () => {
  const pixels = Buffer.from([0x89, 0x50, 0x4e, 0x47, 1, 2])
  const { recipient, envelope } = await relayEnvelope(cxt1(
    { KernelBrowser: { result: { tab_id: "t", mime_type: "image/png", data_base64: [0, 6] } } }, pixels,
  ))
  assert.deepEqual(await decryptRelayEvent(recipient.privateKey, envelope), {
    KernelBrowser: { result: { tab_id: "t", mime_type: "image/png", data_base64: pixels.toString("base64") } },
  })
})

test("a mirror_subscribe reply's inline initial_packet unpacks its deflated body and resources", async () => {
  const body = Buffer.from([4, 5, 6, 250, 251]), font = Buffer.from([1, 2, 3])
  const { recipient, envelope } = await relayEnvelope(cxt1(
    {
      KernelBrowser: {
        result: {
          subscription_id: "s1",
          wire: 2,
          initial_packet: { wire: 2, sequence: 1, reset: true, packet_base64: [0, 5], resources: [{ key: "f", data_base64: [5, 3] }] },
        },
      },
    },
    Buffer.concat([body, font]),
  ))
  const event = await decryptRelayEvent(recipient.privateKey, envelope) as { KernelBrowser: { result: Record<string, unknown> } }
  assert.deepEqual(event.KernelBrowser.result, {
    subscription_id: "s1",
    wire: 2,
    initial_packet: { wire: 2, sequence: 1, reset: true, packet: new Uint8Array(body), resources: [{ key: "f", data_base64: font.toString("base64") }] },
  })
  assert.deepEqual(JSON.parse(await decryptRelayPayload(recipient.privateKey, envelope)).KernelBrowser.result, {
    subscription_id: "s1",
    wire: 2,
    initial_packet: { wire: 2, sequence: 1, reset: true, packet_base64: body.toString("base64"), resources: [{ key: "f", data_base64: font.toString("base64") }] },
  })
})
