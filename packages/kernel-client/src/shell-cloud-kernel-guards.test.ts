import assert from "node:assert/strict"
import test from "node:test"
import { executeCloudCommand, parseCollaborationLevel } from "./shell-cloud-command.js"
import { createDefaultShellContext, parseShellCommand } from "./shell-core.js"
import { executeKernelCommand } from "./shell-kernel-command.js"

test("shell-cloud-command rejects invalid --max-uses, trailing-garbage counts, missing --level values, and inherited variants", async () => {
  assert.equal(parseCollaborationLevel(["--level"]), null)
  assert.equal(parseCollaborationLevel(["--level", "full"]), "full")
  assert.equal(parseCollaborationLevel([]), "private")

  const ctx = createDefaultShellContext({ workspace: "/w", sessionId: "sess-1" })
  const deps = {
    client: { send: async () => { throw new Error("must not send on invalid args") } },
    cloudAccountClient: { send: async () => ({}) },
  }

  for (const cmd of [
    "cloud invite create --max-uses 0",
    "cloud invite create --max-uses abc",
    "cloud invite create --max-uses 3abc",
    "cloud invite create --max-uses",
    "cloud invite create 0",
    "cloud invite create --level",
  ]) {
    const res = await executeCloudCommand(parseShellCommand(cmd), ctx, deps)
    assert.equal(res.ok, false, `expected failure for ${cmd}`)
  }

  await assert.rejects(
    executeCloudCommand(parseShellCommand("cloud status"), ctx, {
      client: { send: async () => Object.create({ CloudRelayStatus: { profile: null } }) },
    }),
    /unexpected response variant: expected CloudRelayStatus/,
  )
})

test("shell-kernel-command rejects prototype-inherited variants and handles missing deleted_sessions list", async () => {
  const ctx = createDefaultShellContext({ workspace: "/w", sessionId: "sess-1" })
  await assert.rejects(
    executeKernelCommand(parseShellCommand("kernel delete"), ctx, {
      client: { send: async () => Object.create({ KernelDeleted: { kernel_id: "k1", deleted_sessions: [] } }) },
    }),
    /unexpected response variant: expected KernelDeleted/,
  )

  const res = await executeKernelCommand(parseShellCommand("kernel delete"), ctx, {
    client: { send: async () => ({ KernelDeleted: { kernel_id: "k1" } }) },
  })
  assert.equal(res.ok, true)
  assert.match(res.message ?? "", /0 sessions/)
})
