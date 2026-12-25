// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { relayTestIssuer } from "../../../../scripts/lib/relay-test-issuer.mjs"
import test from "node:test"
import { createPublicKey, verify } from "node:crypto"
import { roomDrillRelayToken } from "./room-drill-relay-token.mjs"

const testIssuer = relayTestIssuer({ audience: "ws://127.0.0.1:8123" })
const publicKey = createPublicKey({
  format: "jwk",
  key: { kty: "OKP", crv: "Ed25519", x: testIssuer.env.CHARIOX_RELAY_ISSUER_PUBLIC_KEYS },
})

function verifiedClaims(token) {
  const parts = token.split(".")
  assert.equal(parts.length, 3)
  const [header, payload, signature] = parts
  assert.equal(JSON.parse(Buffer.from(header, "base64url")).alg, "EdDSA")
  assert.ok(verify(null, Buffer.from(header + "." + payload), publicKey, Buffer.from(signature, "base64url")))
  const claims = JSON.parse(Buffer.from(payload, "base64url"))
  assert.equal(claims.aud, testIssuer.env.CHARIOX_RELAY_PUBLIC_URL)
  return claims
}

const setupAllowanceMs = 15 * 60_000
function issue(subjectKind, env = {}) {
  const token = roomDrillRelayToken({ issuer: "fixture", testIssuer,
    machineId: "machine", subject: subjectKind, subjectKind,
    actions: ["packet_route"], userId: subjectKind === "client" ? "local" : null,
    nowMs: 1_000, env })
  return verifiedClaims(token)
}

test("ordinary Room drill credentials keep their fifteen-minute lifetime", () => {
  assert.equal(issue("kernel").exp * 1000, 1_000 + setupAllowanceMs)
})

test("MP-08/MP-10 display observers preserve the product-generated viewer key binding", () => {
  const token = roomDrillRelayToken({ issuer: "fixture", testIssuer,
    machineId: "machine", subject: "viewer", subjectKind: "client",
    actions: ["client_connect", "packet_route"], userId: "local",
    publicKeyThumbprint: "fixture-public-thumbprint", nowMs: 1_000 })
  const claims = verifiedClaims(token)
  assert.equal(claims.public_key_thumbprint, "fixture-public-thumbprint")
  assert.equal(issue("client").public_key_thumbprint, null)
})

test("kernel and remote TUI remain authenticated through the complete companion budget", () => {
  for (const hours of [8, 24]) {
    const timeoutMs = hours * 3_600_000 + 600_000
    for (const kind of ["kernel", "client"]) {
      const claims = issue(kind, { CHARIOX_ROOM_DRILL_COORDINATION_DIR: "/tmp/test-only",
        CHARIOX_ROOM_DRILL_COMPANION_TIMEOUT_MS: String(timeoutMs) })
      assert.equal(claims.exp * 1000, 1_000 + setupAllowanceMs + timeoutMs)
      assert.equal(claims.machine_id, kind === "kernel" ? "machine" : null)
      assert.equal(claims.user_id, kind === "client" ? "local" : null)
    }
  }
})

test("long-lived fixture credentials require a companion and a bounded budget", () => {
  assert.equal(issue("kernel", { CHARIOX_ROOM_DRILL_COMPANION_TIMEOUT_MS: "29400000" }).exp * 1000,
    1_000 + setupAllowanceMs)
  for (const value of ["Infinity", "87000001", "-1"]) {
    assert.throws(() => issue("kernel", { CHARIOX_ROOM_DRILL_COORDINATION_DIR: "/tmp/test-only",
      CHARIOX_ROOM_DRILL_COMPANION_TIMEOUT_MS: value }), /must be an integer/)
  }
})

test("a bounded local observer lifetime does not change ordinary token defaults", () => {
  const common = { issuer: "fixture", testIssuer, machineId: "machine",
    subject: "kernel", subjectKind: "kernel", actions: ["daemon_register"], nowMs: 1_000 }
  const issueWithLifetime = (minimumLifetimeMs) => {
    const token = roomDrillRelayToken({ ...common, minimumLifetimeMs })
    return verifiedClaims(token)
  }
  assert.equal(issueWithLifetime(2 * 60 * 60_000).exp * 1000, 1_000 + 2 * 60 * 60_000)
  assert.equal(issueWithLifetime(0).exp * 1000, 1_000 + setupAllowanceMs)
  for (const value of [-1, Infinity, 25 * 60 * 60_000]) {
    assert.throws(() => issueWithLifetime(value), /minimumLifetimeMs must be an integer/)
  }
})
