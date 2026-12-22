import assert from "node:assert/strict"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { CommandFailure } from "./agent-command-table.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"
import { eventsMcpRoutes, kernelTargetOf, runKernelsCommand } from "./kernels-command.js"
import {
  loadPreferences,
  mergeSessionPromptHistory,
  mergeSessionPromptState,
  publicRelayCloudProfile,
  sessionPromptDraftEntry,
  sessionPromptHistoryEntries,
} from "./preferences.js"
import { createSkillsCommand } from "./skills-command.js"

test("preferences ignore prototype-polluting keys and non-object config files", async () => {
  const base = { sessions: { s1: { promptHistory: ["ok"], promptDraft: "d" } } }
  assert.deepEqual(mergeSessionPromptHistory(base, "__proto__", ["bad"]), base)
  assert.deepEqual(mergeSessionPromptState(base, "constructor", { promptDraft: "bad" }), base)
  assert.deepEqual(sessionPromptHistoryEntries(base, "constructor"), [])
  assert.equal(sessionPromptDraftEntry(base, "toString"), "")

  const inherited = Object.create({ apiUrl: "https://evil.test" })
  assert.deepEqual(publicRelayCloudProfile(inherited), {})
  assert.equal(publicRelayCloudProfile([] as never), null)

  const prevHome = process.env.CHARIOX_HOME
  const dir = await mkdtemp(join(tmpdir(), "chx-prefs-guard-"))
  try {
    process.env.CHARIOX_HOME = dir
    await writeFile(join(dir, "config.json"), "null", "utf8")
    assert.deepEqual(await loadPreferences(), {})
  } finally {
    if (prevHome === undefined) delete process.env.CHARIOX_HOME
    else process.env.CHARIOX_HOME = prevHome
    await rm(dir, { recursive: true, force: true })
  }
})

test("kernels command guards blank targets, non-decimal --timeout/--from, and malformed responses", async () => {
  assert.throws(() => kernelTargetOf(["   "]), (e: unknown) => e instanceof CommandFailure && e.code === "usage")

  const inheritedRelay = Object.create({ RelayStatus: { status: { daemon_id: "d1" } } })
  const routes = eventsMcpRoutes(async () => inheritedRelay, undefined, 5)
  await assert.rejects(routes.isLocal("d1"), (e: unknown) => e instanceof CommandFailure && e.code === "kernel_not_available")

  const kernel = await startFakeKernel((socket, frame) => {
    replyWith(socket, frame, { response: { Unexpected: {} } })
  })
  const prevExit = process.exitCode
  const prevWrite = process.stderr.write.bind(process.stderr)
  const stderrLines: string[] = []
  process.stderr.write = ((chunk: string | Uint8Array) => {
    stderrLines.push(typeof chunk === "string" ? chunk : Buffer.from(chunk).toString("utf8"))
    return true
  }) as typeof process.stderr.write
  try {
    process.exitCode = undefined
    await runKernelsCommand(["kernels", "list", "--timeout", "0x10", "--socket", kernel.path])
    assert.equal(process.exitCode, 2)
    assert.match(stderrLines.at(-1) ?? "", /--timeout needs a positive number of seconds/)

    process.exitCode = undefined
    await runKernelsCommand(["watch", "--kernel", "k1", "--session", "s1", "--attachment", "a1", "--from", "0x10", "--socket", kernel.path])
    assert.equal(process.exitCode, 2)
    assert.match(stderrLines.at(-1) ?? "", /--from needs an event id/)

    process.exitCode = undefined
    await runKernelsCommand(["kernels", "unlink", "   ", "--socket", kernel.path])
    assert.equal(process.exitCode, 2)

    process.exitCode = undefined
    await runKernelsCommand(["kernels", "list", "--socket", kernel.path])
    assert.equal(process.exitCode, 1)
    assert.match(stderrLines.at(-1) ?? "", /unexpected GatewayKernelsListed response/)
  } finally {
    process.exitCode = prevExit
    process.stderr.write = prevWrite
    await kernel.close()
  }
})

test("skills command rejects unknown/duplicate/blank flags, credentialed URLs, and malformed responses", async () => {
  const notices: string[] = []
  const footers: string[] = []
  let sent = 0
  const run = createSkillsCommand({
    send: async () => {
      sent += 1
      return Object.create({ kind: "catalog", revision: 1, skills: [], packages: [], native: [], metadata_budget_percent: 1 })
    },
    context: () => ({ sessionId: "s1", projectId: "p1", agentId: "a1", provider: "claude" }),
    appendNotice: msg => notices.push(msg),
    flashFooter: msg => footers.push(msg),
  })

  await run(["list", "--bogus"])
  assert.match(footers.at(-1) ?? "", /unknown option --bogus/)
  await run(["install", "/tmp/skill", "--rename", "a", "--rename", "b"])
  assert.match(footers.at(-1) ?? "", /--rename is given twice/)
  await run(["install", "/tmp/skill", "--rename", "   "])
  assert.match(footers.at(-1) ?? "", /--rename needs a value/)
  assert.equal(sent, 0)

  await run(["list"])
  assert.match(footers.at(-1) ?? "", /unexpected response instead of catalog/)

  const runWithCatalog = createSkillsCommand({
    send: async () => ({ kind: "catalog", revision: 1, skills: [], packages: [], native: [], metadata_budget_percent: 1 }),
    context: () => ({ sessionId: "s1", projectId: "p1", agentId: "a1", provider: "claude" }),
    appendNotice: msg => notices.push(msg),
    flashFooter: msg => footers.push(msg),
  })
  await runWithCatalog(["install", "https://user:pass@example.test/skill"])
  assert.match(footers.at(-1) ?? "", /credential-free http:\/\/ or https:\/\//)
})
