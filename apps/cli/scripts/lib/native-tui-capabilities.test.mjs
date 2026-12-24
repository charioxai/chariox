import assert from "node:assert/strict"
import { access, mkdtemp, readFile, rm } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import test from "node:test"

import {
  cleanupNativeDrillCapabilities,
  installNativeDrillCapabilities,
  nativeCapabilityLaunchArgs,
} from "./native-tui-capabilities.mjs"
import { parseNativeClaudeArgs } from "../../dist/native-tui/claude.js"
import { parseNativeOpenCodeArgs } from "../../dist/native-tui/opencode.js"

function fakeClient(requests) {
  const skills = []
  const answers = {
    catalog: () => ({ revision: skills.length, skills: skills.map((skill) => ({ skill })) }),
    preview: () => ({ review_receipt: { id: "review-1" } }),
    mutate: ({ mutation }) => {
      const folder = mutation.actions[0].source.path
      skills.push({ id: "skill-1", name: path.basename(folder) })
      return { revision: skills.length }
    },
  }
  return {
    async send(request) {
      if (!request.SkillsV2 || request.SkillsV2.action === "mutate") requests.push(request)
      if (request.SkillsV2) {
        return { SkillsV2: { result: answers[request.SkillsV2.action](request.SkillsV2) } }
      }
      return { McpServerInstalled: {} }
    },
  }
}

test("installs matching MCP and skill capabilities on a relay-addressed remote kernel worker", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-native-capabilities-test-"))
  t.after(() => rm(root, { recursive: true, force: true }))
  const workspace = path.join(root, "workspace")
  const scenarioRoot = path.join(root, "scenario")
  const homeRequests = []
  const workerRequests = []
  const synced = []

  const installed = await installNativeDrillCapabilities({
    homeClient: fakeClient(homeRequests),
    workerKernelUrl: null,
    workerClient: fakeClient(workerRequests),
    syncWorkerCapabilityFiles: async (files) => {
      await access(files.mcpServerPath)
      await access(files.skillSource)
      synced.push(files)
    },
    provider: "codex",
    scenarioRoot,
    workspace,
    options: {
      includeMcpSkills: true,
      standardHomeWorker: true,
      remoteKernelWorker: true,
    },
    markers: {
      nativeSkill: "NATIVE_SKILL_MARKER",
      charioxSkill: "CHARIOX_SKILL_MARKER",
    },
  })

  assert.equal(synced.length, 1)
  assert.equal(homeRequests.length, 2)
  assert.equal(workerRequests.length, 2)
  assert.deepEqual(workerRequests, homeRequests)
  assert.equal(
    workerRequests[0].InstallMcpServer.config.transport.command,
    synced[0].mcpServerPath,
  )
  // MP-11: the scoped executable fixture is the command; no generic Node argv.
  assert.deepEqual(workerRequests[0].InstallMcpServer.config.transport.args, [])
  assert.equal(workerRequests[1].SkillsV2.mutation.actions[0].source.path, synced[0].skillSource)
  assert.equal(installed.skillName, path.basename(synced[0].skillSource))

  await cleanupNativeDrillCapabilities(workspace, installed)
})

test("the native terminals accept what the drill starts them with for its capabilities", async () => {
  const args = nativeCapabilityLaunchArgs({ mcpName: "drill-mcp", skillName: "drill-skill" })
  assert.deepEqual(nativeCapabilityLaunchArgs(null), [])
  for (const parse of [parseNativeClaudeArgs, parseNativeOpenCodeArgs]) {
    assert.deepEqual(parse(args).grantMcps, ["drill-mcp"])
    assert.throws(() => parse(["--grant-skill", "drill-skill"]), /--grant-skill is retired/)
  }
  // The scenario passes no capability flag of its own next to these.
  const scenario = await readFile(new URL("./live-remote-native-tui-drill-scenario.mjs", import.meta.url), "utf8")
  assert.equal(scenario.match(/nativeCapabilityLaunchArgs\(nativeCapabilities\)/g)?.length, 2)
  assert.doesNotMatch(scenario, /"--grant-/)
})
