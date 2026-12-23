import assert from "node:assert/strict"
import { createHmac } from "node:crypto"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { pairTriggerIngress } from "./agent-trigger-pairing.js"
import {
  configurePublicationCallerClaimsRuntimeForTests,
  PublicationCallerClaimsError,
  verifyPublicationCallerClaims,
} from "./publication-caller-claims.js"

const SECRET = "s".repeat(48)

function signClaims(payload: Record<string, unknown>): string {
  const header = Buffer.from(JSON.stringify({ alg: "HS256", typ: "JWT" })).toString("base64url")
  const body = Buffer.from(JSON.stringify(payload)).toString("base64url")
  const unsigned = `${header}.${body}`
  const sig = createHmac("sha256", Buffer.from(SECRET, "utf8")).update(unsigned).digest("base64url")
  return `${unsigned}.${sig}`
}

test("verifyPublicationCallerClaims rejects duplicate case-variant headers and invalid NaN clock", () => {
  const nowSec = 1_700_000_000
  const basePayload = {
    iss: "chariox-cloud",
    aud: "dep-1",
    deployment_id: "dep-1",
    environment_id: "env-1",
    invocation_id: "inv-1",
    nonce: "nonce-1",
    roles: ["public"],
    sub: "user-1",
    org: null,
    iat: nowSec - 5,
    exp: nowSec + 30,
  }
  const token = signClaims(basePayload)

  try {
    configurePublicationCallerClaimsRuntimeForTests({
      deploymentId: "dep-1",
      environmentId: "env-1",
      secret: SECRET,
      now: () => new Date(nowSec * 1_000),
    })

    assert.throws(
      () => verifyPublicationCallerClaims({
        "x-chariox-caller-claims": token,
        "X-Chariox-Caller-Claims": "forged",
        "x-chariox-invocation-id": "inv-1",
      }),
      PublicationCallerClaimsError,
    )
    assert.throws(
      () => verifyPublicationCallerClaims({
        "x-chariox-caller-claims": token,
        "x-chariox-invocation-id": "inv-1",
        "X-Chariox-Invocation-Id": "inv-2",
      }),
      PublicationCallerClaimsError,
    )

    configurePublicationCallerClaimsRuntimeForTests({
      deploymentId: "dep-1",
      environmentId: "env-1",
      secret: SECRET,
      now: () => new Date(Number.NaN),
    })
    const expiredToken = signClaims({ ...basePayload, iat: 100, exp: 130, invocation_id: "inv-expired", nonce: "nonce-expired" })
    assert.throws(
      () => verifyPublicationCallerClaims({
        "x-chariox-caller-claims": expiredToken,
        "x-chariox-invocation-id": "inv-expired",
      }),
      /clock is invalid/,
    )
  } finally {
    configurePublicationCallerClaimsRuntimeForTests(undefined)
  }
})

test("pairTriggerIngress rejects malformed pairing link prefixes and non-object or mistyped payloads", async () => {
  const dir = mkdtempSync(join(tmpdir(), "brfid-pair-guards-"))
  const deploymentsFile = join(dir, "deployments.json")
  writeFileSync(deploymentsFile, JSON.stringify({
    relay: { url: "wss://relay.example.test", token: "tok" },
    deployments: [{ id: "dep-1", kernelId: "kernel-1", sessionId: "room-1", triggerId: "trig-1", accessToken: "t".repeat(32) }],
  }), { mode: 0o600 })
  const encode = (value: unknown) => `chariox-terminal-pair-v1.${Buffer.from(JSON.stringify(value)).toString("base64url")}`
  try {
    for (const badLink of [
      "wrong-prefix.e30",
      "chariox-terminal-pair-v1.e30.extra",
      encode(null),
      encode(["kernel-1"]),
      encode({ target_daemon_id: 123 }),
      encode({ target_daemon_id: "   " }),
      encode({ target_daemon_id: "kernel-1", terminal_id: 42 }),
      encode({ target_daemon_id: "kernel-1", terminal_id: { nested: true } }),
    ]) {
      await assert.rejects(
        () => pairTriggerIngress(deploymentsFile, badLink),
        /not a terminal pairing link/,
      )
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
