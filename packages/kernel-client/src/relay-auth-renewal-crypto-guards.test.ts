import assert from "node:assert/strict"
import test from "node:test"
import { RelayAuthRenewal, relayRenewalRetryDelayMs } from "./relay-auth-renewal.js"
import {
  createRelayKeypair,
  decryptRelayPayload,
  encryptRelayPayload,
  padRelayPrivateKeyScalar,
  RelayClientIdentity,
  relayPublicKeyFromPrivateKey,
} from "./relay-crypto.js"
import type { EncryptedRelayPayload } from "./kernel-transport-frames.js"

test("relayRenewalRetryDelayMs guards NaN/negative failures and out-of-range random()", () => {
  assert.equal(relayRenewalRetryDelayMs(Number.NaN, new Error("transient"), () => 0), 1_000)
  assert.equal(relayRenewalRetryDelayMs(-3, new Error("transient"), () => Number.NaN), 1_000)
  assert.equal(relayRenewalRetryDelayMs(0, new Error("transient"), () => 5), 1_999)
  assert.equal(relayRenewalRetryDelayMs(0, new Error("retry in 20 seconds"), () => 0), 20_000)
})

test("RelayAuthRenewal does not schedule zombie retry timers after stop() and ignores inherited error codes", async () => {
  let revoked = false
  let rejectIssue!: (err: unknown) => void
  let issueCalls = 0
  const renewal = new RelayAuthRenewal(
    Date.now() + 30 * 86_400_000,
    () => {
      issueCalls += 1
      return new Promise((_, reject) => { rejectIssue = reject })
    },
    () => {},
    () => { revoked = true },
  )
  const pending = renewal.refresh()
  await Promise.resolve()
  renewal.stop()
  const inheritedCodeErr = Object.assign(Object.create({ code: "client_revoked" }), { message: "transient" })
  rejectIssue(inheritedCodeErr)
  await assert.rejects(pending)
  assert.equal(revoked, false)
  assert.equal(issueCalls, 1)
})

test("relay-crypto validates private key length and payload structure", () => {
  assert.throws(() => relayPublicKeyFromPrivateKey(Buffer.alloc(16)), /invalid relay private key/)
  assert.throws(() => new RelayClientIdentity(Buffer.alloc(10)), /invalid relay private key/)
  const kp = createRelayKeypair()
  assert.throws(() => decryptRelayPayload(kp.privateKey, null as unknown as EncryptedRelayPayload), /invalid relay payload/)
  const id = new RelayClientIdentity(kp.privateKey)
  assert.throws(() => id.decrypt({ sender_public_key: "", nonce: "", ciphertext: "" }), /invalid relay payload/)

  // Valid OpenSSL P-256 scalar with omitted leading zero byte (<32 bytes) zero-pads to 32 bytes and round-trips.
  const shortScalar = Buffer.alloc(31, 0x11)
  const paddedKey = padRelayPrivateKeyScalar(shortScalar)
  assert.equal(paddedKey.byteLength, 32)
  assert.equal(paddedKey[0], 0)
  const shortIdentity = new RelayClientIdentity(paddedKey)
  const encrypted = encryptRelayPayload(shortIdentity.publicKeyBase64, Buffer.from("short-scalar-ok", "utf8"))
  assert.equal(encrypted.privateKey.byteLength, 32)
  assert.equal(shortIdentity.decrypt(encrypted.payload), "short-scalar-ok")
  assert.equal(relayPublicKeyFromPrivateKey(encrypted.privateKey), encrypted.payload.sender_public_key)
})
