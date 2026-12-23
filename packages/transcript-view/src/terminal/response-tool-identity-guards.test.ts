import assert from "node:assert/strict"
import test from "node:test"
import {
  providerRunPayload,
  readRecordField,
  readStringField,
  sessionStatePayload,
  variantPayload,
} from "./kernel-response-parsing.js"
import { terminalToolCallKeyPart, terminalToolSnapshotIdentities } from "./tool-call-identity.js"

test("kernel-response-parsing rejects array payloads, non-object envelopes, and inherited prototype fields", () => {
  assert.equal(variantPayload({ SessionState: [] } as unknown as Record<string, unknown>, "SessionState"), null)
  assert.equal(variantPayload(Object.create({ SessionState: { ok: true } }), "SessionState"), null)
  assert.equal(sessionStatePayload({ SessionState: { session: ["bad"], agent_activity: {} } }), null)
  assert.equal(providerRunPayload({ ProviderRunLaunched: { provider_run: ["bad"] } }), null)

  assert.equal(readStringField(["a"], "0"), null)
  assert.equal(readStringField(Object.create({ id: "proto" }), "id"), null)
  assert.equal(readRecordField(Object.create({ nested: { a: 1 } }), "nested"), null)
})

test("tool-call-identity safely encodes lone UTF-16 surrogates and rejects array inputs", () => {
  const key = terminalToolCallKeyPart(JSON.stringify({ id: "call-\uD800-x", tool: "shell" }))
  assert.ok(key && key.includes("call-") && key.includes("-x"))

  const identities = terminalToolSnapshotIdentities(JSON.stringify({
    id: "c1",
    tool: "shell",
    input: ["ls"],
  }))
  assert.equal(identities.some((item) => item.startsWith("command:")), false)
})
