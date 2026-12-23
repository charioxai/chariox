import assert from "node:assert/strict"
import test from "node:test"
import { resolveShellAgent } from "./shell-agent-resolver.js"
import {
  applyShellCommandResult,
  createDefaultShellContext,
  parseShellCommand,
  renderShellCommandResult,
} from "./shell-core.js"
import { commandLaneHealthSummary } from "./shell-kernel-command-lanes.js"
import type { DaemonHealthProjection } from "./kernel-types.js"

test("shell-core rejects prototype variable lookups, reserved assignment names, and circular JSON results", () => {
  const protoLookup = parseShellCommand("echo $toString", { variables: {} })
  assert.equal(protoLookup.kind, "invalid")
  assert.match(protoLookup.reason ?? "", /unknown variable \$toString/)

  const reservedAssign = parseShellCommand("session list as __proto__")
  assert.equal(reservedAssign.kind, "invalid")
  const ctorAssign = parseShellCommand("session list as constructor")
  assert.equal(ctorAssign.kind, "invalid")

  const ctx = applyShellCommandResult(createDefaultShellContext({ workspace: "/w" }), {
    ok: true,
    bindings: { __proto__: "evil", safe: "ok" } as Record<string, string>,
  })
  assert.equal(ctx.variables.safe, "ok")
  assert.equal(Object.hasOwn(ctx.variables, "__proto__"), false)

  const circular: Record<string, unknown> = {}
  circular.self = circular
  assert.equal(typeof renderShellCommandResult({ ok: true, data: circular }), "string")
})

test("commandLaneHealthSummary guards non-array lane lists and NaN/Infinity queue counts", () => {
  const summary = commandLaneHealthSummary({
    session_command_lanes: [
      { lane_id: "s1", queue_limit: Number.POSITIVE_INFINITY, queued_commands: Number.POSITIVE_INFINITY },
      { lane_id: "s2", queue_limit: 4, queued_commands: Number.NaN },
      { lane_id: "s3", queue_limit: 2, queued_commands: 3 },
    ],
    agent_command_lanes: null as unknown as [],
    workflow_command_lanes: [],
    provider_runtime_lanes: [],
  } as unknown as DaemonHealthProjection)
  assert.equal(summary.session.queued, 3)
  assert.equal(summary.saturated, 1)
  assert.equal(summary.saturatedLanes[0]?.laneId, "s3")
})

test("resolveShellAgent rejects whitespace refs and prototype-inherited AgentsListed variants", async () => {
  const ctx = createDefaultShellContext({ workspace: "/w", sessionId: "sess-1" })
  const blank = await resolveShellAgent(ctx, { client: { send: async () => ({}) } }, "   ")
  assert.equal(blank.ok, false)

  await assert.rejects(
    resolveShellAgent(
      ctx,
      { client: { send: async () => Object.create({ AgentsListed: { agents: [] } }) } },
      "a1",
    ),
    /unexpected response variant: expected AgentsListed/,
  )
})
