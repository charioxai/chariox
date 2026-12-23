import assert from "node:assert/strict"
import test from "node:test"
import {
  homeExtensionAuditAgentRef,
  homeExtensionAuditRecoveryAction,
  remoteExtensionAggregateNextAction,
} from "./home-extension-audit-policy.js"

test("home-extension-audit-policy guards NaN counts, non-object payloads, and prototype fields", () => {
  assert.match(
    remoteExtensionAggregateNextAction({
      pending_revoke_agents: Number.NaN,
      remote_extension_pending_revoke_count: 2,
    }),
    /keep the home revoke in place/,
  )
  assert.match(
    remoteExtensionAggregateNextAction(null),
    /home keeps stale home-proxy calls blocked/,
  )

  const inherited = Object.create({
    status: "denied",
    error: "worker lease mismatch",
    agent_ref: "proto-agent",
    worker_machine_id: "proto-machine",
  }) as Record<string, unknown>
  assert.equal(homeExtensionAuditAgentRef(inherited), "affected agent")
  assert.equal(homeExtensionAuditRecoveryAction("ext.unknown", inherited), null)
  assert.equal(homeExtensionAuditAgentRef([] as unknown as Record<string, unknown>), "affected agent")
  assert.equal(homeExtensionAuditRecoveryAction("ext.unknown", null as unknown as Record<string, unknown>), null)
})
