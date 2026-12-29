import assert from "node:assert/strict"
import test from "node:test"
import { waitsForKernelAuthorization } from "./kernel-authorization-request-policy.js"
import { KernelSocketResponsiveness } from "./kernel-socket-responsiveness.js"
import { defaultKernelUnixSocketPath, kernelSocketConfigRoot } from "./kernel-unix-socket-path.js"
import { machineApprovalLinesForAgent, machineApprovalReceipts } from "./machine-approval-receipts.js"

test("machineApprovalReceipts and machineApprovalLinesForAgent guard out-of-Date-range timestamps and malformed shapes", () => {
  const valid = machineApprovalReceipts([
    { id: "r1", shown_in_agent_id: "a1", message: "ok", state: "expired", expires_at_ms: 1_700_000_000_000 },
    { id: "r2", shown_in_agent_id: "a1", message: "overflow", state: "expired", expires_at_ms: 1e16 },
    { id: "r3", shown_in_agent_id: 123, message: "bad-agent", state: "approving", expires_at_ms: null },
    Object.assign([], { id: "r4", shown_in_agent_id: "a1", message: "arr", state: "approving", expires_at_ms: null }),
  ])
  assert.deepEqual(valid.map((r) => r.id), ["r1"])

  // Direct call with out-of-range expires_at_ms must not throw RangeError in Date#toISOString().
  const lines = machineApprovalLinesForAgent([
    { id: "r-bad", shown_in_agent_id: "a1", message: "bad", state: "expired", expires_at_ms: 1e16 },
    { id: "r-ok", shown_in_agent_id: "a1", message: "ok", state: "expired", expires_at_ms: 1_700_000_000_000 },
  ], "a1", 1_700_000_010_000)
  assert.equal(lines.length, 1)
  assert.match(lines[0]!, /^ok — Expired at \d{2}:\d{2}:\d{2}$/)
})

test("waitsForKernelAuthorization rejects arrays and prototype-inherited request fields", () => {
  assert.equal(waitsForKernelAuthorization(Object.create({ RequestKernelSudo: {} })), false)
  assert.equal(waitsForKernelAuthorization(Object.assign([], { RequestKernelSudo: {} })), false)
  assert.equal(waitsForKernelAuthorization({ SubmitPrompt: Object.create({ prompt: "/sudo hi" }) }), false)
  assert.equal(waitsForKernelAuthorization({ SubmitPrompt: { prompt: "  /sudo status" } }), true)
})

test("KernelSocketResponsiveness rejects non-finite or negative horizons and kernelSocketConfigRoot preserves literal kernel paths", () => {
  const resp = new KernelSocketResponsiveness()
  const sock = {}
  resp.recordPong(sock)
  assert.equal(resp.isResponsive(sock, Number.POSITIVE_INFINITY), false)
  assert.equal(resp.isResponsive(sock, Number.NaN), false)
  assert.equal(resp.isResponsive(sock, -1), false)
  assert.equal(resp.isResponsive(sock, 5_000), true)

  // Match Rust config/paths.rs: nonempty env paths (including trailing spaces) are preserved verbatim.
  assert.equal(kernelSocketConfigRoot({ CHARIOX_HOME: "/srv/chariox ", XDG_CONFIG_HOME: "/tmp/cfg" }), "/srv/chariox ")
  assert.equal(kernelSocketConfigRoot({ CHARIOX_HOME: "", XDG_CONFIG_HOME: "/tmp/cfg " }), "/tmp/cfg /chariox")
  assert.notEqual(
    defaultKernelUnixSocketPath("k1", kernelSocketConfigRoot({ CHARIOX_HOME: "/srv/chariox " }), 1000),
    defaultKernelUnixSocketPath("k1", kernelSocketConfigRoot({ CHARIOX_HOME: "/srv/chariox" }), 1000),
  )
  assert.throws(() => defaultKernelUnixSocketPath("  ", "/tmp/cfg", 1000), /valid kernel id/)
  assert.throws(() => defaultKernelUnixSocketPath("k1", "/tmp/cfg", -1), /Unix OS user/)
})
