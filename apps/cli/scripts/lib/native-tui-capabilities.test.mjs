import assert from "node:assert/strict"
import { access, mkdtemp, rm } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import test from "node:test"

import {
  cleanupNativeDrillCapabilities,
  installNativeDrillCapabilities,
} from "./native-tui-capabilities.mjs"

function fakeClient(requests) {
  return {
    async send(request) {
      requests.push(request)
      if (request.SkillsV2?.action === "catalog") {
        return { SkillsV2: { result: { kind: "catalog", revision: 3, skills: [], packages: [], native: [], metadata_budget_percent: 0 } } }
      }
      if (request.SkillsV2?.action === "preview") {
        const sourcePath = request.SkillsV2.mutation.actions[0].source.path
        return {
          SkillsV2: {
            result: {
              kind: "preview",
              expected_revision: request.SkillsV2.mutation.expected_revision,
              affected: [{ name: path.basename(sourcePath) }],
              collisions: [],
              review_receipt: { id: "receipt-1", expires_at_ms: Date.now() + 60_000, mutation_sha256: "sha", sources: [] },
            },
          },
        }
      }
      if (request.SkillsV2?.action === "mutate") {
        return { SkillsV2: { result: { kind: "published", revision: 4, changed_skill_ids: ["skill-1"], removed_skill_ids: [] } } }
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
  assert.equal(homeRequests.length, 4)
  assert.equal(workerRequests.length, 4)
  assert.deepEqual(workerRequests, homeRequests)
  assert.equal(
    workerRequests[0].InstallMcpServer.config.transport.command,
    synced[0].mcpServerPath,
  )
  // MP-11: the scoped executable fixture is the command; no generic Node argv.
  assert.deepEqual(workerRequests[0].InstallMcpServer.config.transport.args, [])
  assert.equal(workerRequests[1].SkillsV2.action, "catalog")
  assert.equal(workerRequests[2].SkillsV2.action, "preview")
  assert.equal(workerRequests[2].SkillsV2.mutation.actions[0].source.path, synced[0].skillSource)
  assert.equal(workerRequests[3].SkillsV2.action, "mutate")
  assert.equal(workerRequests[3].SkillsV2.review_receipt_id, "receipt-1")

  await cleanupNativeDrillCapabilities(workspace, installed)
})
