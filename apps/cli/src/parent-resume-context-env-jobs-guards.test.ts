import assert from "node:assert/strict"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { CommandFailure } from "./agent-command-table.js"
import { runAgentParent } from "./agent-parent-command.js"
import { parseAgentResumeArgv, runAgentResume } from "./agent-resume-command.js"
import { runContextCommand } from "./context-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"
import { runJobsVerb } from "./jobs-command.js"
import { projectEnvironmentCommand, type ProjectEnvironmentCommandDeps } from "./project-environment-command.js"

test("agent parent and resume reject blank targets and blank session/connection flags before sending", async () => {
  const neverSend = async () => { throw new Error("should not send") }
  await assert.rejects(runAgentParent("   ", "none", undefined, neverSend), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runAgentParent("lane", "   ", undefined, neverSend), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runAgentParent("lane", "none", "   ", neverSend), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runAgentResume("   ", false, undefined, neverSend), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runAgentResume("lane", false, "   ", neverSend), (error: CommandFailure) => error.code === "usage")

  assert.throws(() => parseAgentResumeArgv(["   "]), CommandFailure)
  assert.throws(() => parseAgentResumeArgv(["lane", "--session", "   "]), CommandFailure)
  assert.throws(() => parseAgentResumeArgv(["lane", "--kernel", "   "]), CommandFailure)
  assert.throws(() => parseAgentResumeArgv(["lane", "--socket", ""]), CommandFailure)
})

test("context command rejects blank arguments, non-object selection JSON, and malformed responses", async () => {
  const root = await mkdtemp(join(tmpdir(), "chariox-context-guards-"))
  const arrayJson = join(root, "array.json")
  await writeFile(arrayJson, "[]", "utf8")
  const kernel = await startFakeKernel((socket, frame) => {
    replyWith(socket, frame, { response: "not-an-object" as unknown as Record<string, unknown> })
  })
  try {
    await assert.rejects(runContextCommand(["context", "status", "   "]), /usage:/)
    await assert.rejects(runContextCommand(["context", "launch-target", "ctx-1", "   "]), /usage:/)
    await assert.rejects(runContextCommand(["context", "status", "ctx-1", "--socket", "   "]), /usage:/)
    await assert.rejects(runContextCommand(["context", "copy", arrayJson, "--socket", kernel.path]), /Invalid context selection JSON/)
    await assert.rejects(runContextCommand(["context", "status", "ctx-1", "--socket", kernel.path]), /Unexpected kernel response/)
  } finally {
    await kernel.close()
    await rm(root, { recursive: true, force: true })
  }
})

test("project environment update refuses bare 'from' and ambiguous duplicate machine labels", async () => {
  const sent: unknown[] = []
  const makeDeps = (kernels: readonly { id: string; label: string }[]): ProjectEnvironmentCommandDeps => ({
    send: async request => { sent.push(request); return {} },
    room: () => ({ projectId: "p1", checkoutPath: "/w" }),
    otherKernels: async () => kernels,
    newOperationId: () => "op-1",
    now: () => 1000,
  })

  const bareFrom = await projectEnvironmentCommand(makeDeps([{ id: "k-1", label: "Builder" }]), ["update", "from"])
  assert.match(bareFrom, /Name the machine to update from: Builder/)
  assert.equal(sent.length, 0)

  const dupLabels = await projectEnvironmentCommand(
    makeDeps([{ id: "k-1", label: "Builder" }, { id: "k-2", label: "builder" }]),
    ["update", "from", "Builder"],
  )
  assert.match(dupLabels, /Multiple machines match "Builder"/)
  assert.match(dupLabels, /k-1/)
  assert.match(dupLabels, /k-2/)
  assert.equal(sent.length, 0)
})

test("jobs verb rejects invalid inputs and prototype-inherited or malformed RunCommand responses", async () => {
  const neverSend = async () => { throw new Error("should not send") }
  await assert.rejects(runJobsVerb({ verb: "run", command: [] }, neverSend), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runJobsVerb({ verb: "run", command: ["   "] }, neverSend), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runJobsVerb({ verb: "run", command: ["ls"], directory: "   " }, neverSend), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runJobsVerb({ verb: "run", command: ["ls"], timeoutSeconds: 0 }, neverSend), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runJobsVerb({ verb: "run", command: ["ls"], timeoutSeconds: 1.5 }, neverSend), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runJobsVerb({ verb: "show", jobId: "   " }, neverSend), (error: CommandFailure) => error.code === "usage")

  const inherited = Object.create({ RunCommand: { result: { result: "jobs_listed", jobs: [] } } })
  await assert.rejects(runJobsVerb({ verb: "list" }, async () => inherited), (error: CommandFailure) => error.code === "jobs_unreadable")
  await assert.rejects(runJobsVerb({ verb: "list" }, async () => ({ RunCommand: { result: null } })), (error: CommandFailure) => error.code === "jobs_unreadable")
})
