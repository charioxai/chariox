import assert from "node:assert/strict"
import test from "node:test"
import { parseAccessRequest, runAccessCommand } from "./access-command.js"
import { resolveAgentTarget } from "./agent-deadline-command.js"
import { runAgentSettingsCommand } from "./agent-settings-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"

test("access request rejects hex, scientific, and out-of-u32 holder-pid and minutes", () => {
  for (const argv of [
    ["--holder-pid", "0x10"],
    ["--holder-pid", "1e2"],
    ["--holder-pid", "4294967296"],
    ["--minutes", "0x10"],
    ["--minutes", "1e2"],
    ["--minutes", "4294967296"],
  ]) {
    assert.throws(() => parseAccessRequest(argv), /Holder PID|positive integer/, argv.join(" "))
  }
  assert.deepEqual(parseAccessRequest(["--holder-pid", "4294967295", "--minutes", "4294967295"]).request, {
    RequestKernelAccess: { holder_pid: 4294967295, term: { minutes: 4294967295 } },
  })
})

test("access cover and revoke reject non-decimal u32 pids, blank grant ids, and malformed responses", async () => {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, { response: { Unexpected: {} } }))
  const prevErr = process.stderr.write
  const prevExit = process.exitCode
  let err = ""
  process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
  try {
    for (const argv of [
      ["access", "cover", "--pid", "0x10"],
      ["access", "cover", "--pid", "4294967296"],
      ["access", "revoke", "   "],
    ]) {
      process.exitCode = undefined
      err = ""
      await runAccessCommand(argv)
      assert.equal(process.exitCode, 2, argv.join(" "))
    }

    process.exitCode = undefined
    err = ""
    await runAccessCommand(["access", "status", "--socket", kernel.path])
    assert.equal(process.exitCode, 1)
    assert.match(err, /KernelAccessStatus/)
  } finally {
    process.stderr.write = prevErr
    process.exitCode = prevExit
    await kernel.close()
  }
})

test("resolveAgentTarget rejects blank references and survives malformed AgentTree and missing variants", async () => {
  await assert.rejects(resolveAgentTarget("   ", undefined, async () => ({})), /cannot be empty/)
  await assert.rejects(resolveAgentTarget("@", undefined, async () => ({})), /cannot be empty/)
  await assert.rejects(resolveAgentTarget("worker", undefined, async () => ({ Unexpected: {} })), /SessionsListed/)

  const target = await resolveAgentTarget("worker", "room-1", async (body) => {
    if ("ListAgents" in body) return { AgentsListed: { agents: [{ id: "a1", alias: "worker" }] } }
    if ("ListDescendants" in body) return { AgentTree: {} }
    return {}
  })
  assert.deepEqual(target, { room: "room-1", agent: { id: "a1", alias: "worker" } })
})

test("agent settings set rejects whitespace-only field updates without calling kernel", async () => {
  const prevErr = process.stderr.write
  const prevExit = process.exitCode
  let err = ""
  process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
  try {
    process.exitCode = undefined
    assert.equal(await runAgentSettingsCommand(["agent", "settings", "set", "worker", "--model", "   "]), true)
    assert.equal(process.exitCode, 2)
    assert.match(err, /--model requires a non-empty value/)
  } finally {
    process.stderr.write = prevErr
    process.exitCode = prevExit
  }
})
