// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { createHash, createPublicKey, verify } from "node:crypto"
import test from "node:test"
import { relayTestIssuer } from "./relay-test-issuer.mjs"

test("isolated relay drills sign account grants and expose only public settings", () => {
  const issuer = relayTestIssuer({ audience: "ws://127.0.0.1:8123", realms: "one" })
  const { CHARIOX_RELAY_ISSUER_PUBLIC_KEYS: x, ...settings } = issuer.env
  assert.deepEqual(settings, {
    CHARIOX_RELAY_PUBLIC_URL: "ws://127.0.0.1:8123/",
    CHARIOX_RELAY_ALLOWED_REALMS: "one",
  })
  const key = createPublicKey({ format: "jwk", key: { kty: "OKP", crv: "Ed25519", x } })
  const token = issuer.issue({
    issuer: "fixture", subject: "viewer", subject_kind: "client", realm_id: "one",
    allowed_actions: ["client_metadata_read", "packet_route"], allowed_targets: ["home"],
    issued_at_ms: 10_400, expires_at_ms: 110_400, token_id: "grant",
  })
  const [header, payload, signature] = token.split(".")
  assert.ok(verify(null, Buffer.from(`${header}.${payload}`), key, Buffer.from(signature, "base64url")))
  assert.deepEqual(JSON.parse(Buffer.from(header, "base64url")), {
    alg: "EdDSA", typ: "JWT",
    kid: createHash("sha256").update(Buffer.from(x, "base64url")).digest("hex").slice(0, 16),
  })
  assert.deepEqual(JSON.parse(Buffer.from(payload, "base64url")), {
    iss: "fixture", sub: "viewer", subject_kind: "client", realm_id: "one",
    allowed_actions: ["client.metadata.read", "packet.route"], allowed_targets: ["home"],
    iat: 10, exp: 111, jti: "grant", aud: "ws://127.0.0.1:8123/",
  })
  assert.notEqual(relayTestIssuer({ audience: "ws://127.0.0.1:8123" }).env.CHARIOX_RELAY_ISSUER_PUBLIC_KEYS, x)
})

test("a check that has not named its relay stops at once, and a named one is used everywhere", () => {
  const issuer = relayTestIssuer()
  assert.throws(() => issuer.env, /has not named its relay/)
  assert.throws(() => issuer.sign({ sub: "home" }), /has not named its relay/)
  issuer.useRelay("ws://127.0.0.1:8124")
  assert.equal(issuer.env.CHARIOX_RELAY_PUBLIC_URL, "ws://127.0.0.1:8124/")
  const [, payload] = issuer.sign({ sub: "home" }).split(".")
  assert.equal(JSON.parse(Buffer.from(payload, "base64url")).aud, "ws://127.0.0.1:8124/")
})
