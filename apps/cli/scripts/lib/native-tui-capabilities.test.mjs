// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { access, mkdtemp, rm } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import test from "node:test"

import {
  cleanupNativeDrillCapabilities,
  installNativeDrillCapabilities,
} from "./native-tui-capabilities.mjs"

function fakeClient(requests, overrides = {}) {
  return {
    async send(request) {
      requests.push(request)
      if (request.SkillsV2?.action === "catalog") {
        // Mirror apps/kernel/src/skill/catalog.rs validate_id: filesystem paths are never valid project IDs.
        if (request.SkillsV2.project_id !== null) {
          assert.match(request.SkillsV2.project_id, /^[A-Za-z0-9_-]+$/)
        }
        return { SkillsV2: { result: { kind: "catalog", revision: 3, skills: [], packages: [], native: [], metadata_budget_percent: 0 } } }
      }
      if (request.SkillsV2?.action === "preview") {
        const { scope, actions } = request.SkillsV2.mutation
        assert.ok(scope.kind === "chariox" || (scope.kind === "project" && /^[A-Za-z0-9_-]+$/.test(scope.project_id)))
        if (overrides.previewResult) return { SkillsV2: { result: overrides.previewResult } }
        const action = actions[0]
        const name = action.action === "install" ? path.basename(action.source.path) : action.skill_id
        return {
          SkillsV2: {
            result: {
              kind: "preview",
              expected_revision: request.SkillsV2.mutation.expected_revision,
              affected: [{ id: "skill-1", name }],
              collisions: [],
              review_receipt: { id: "receipt-1", expires_at_ms: Date.now() + 60_000, mutation_sha256: "sha", sources: [] },
            },
          },
        }
      }
      if (request.SkillsV2?.action === "mutate") {
        assert.equal(request.SkillsV2.review_receipt_id, "receipt-1")
        if (overrides.mutateResult) return { SkillsV2: { result: overrides.mutateResult } }
        const isRemove = request.SkillsV2.mutation.actions[0]?.action === "remove"
        return {
          SkillsV2: {
            result: {
              kind: "published",
              revision: 4,
              changed_skill_ids: isRemove ? [] : ["skill-1"],
              removed_skill_ids: isRemove ? ["skill-1"] : [],
            },
          },
        }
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
  const homeClient = fakeClient(homeRequests)
  const workerClient = fakeClient(workerRequests)

  const installed = await installNativeDrillCapabilities({
    homeClient,
    workerKernelUrl: null,
    workerClient,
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
  assert.equal(workerRequests[1].SkillsV2.project_id, null)
  assert.equal(workerRequests[2].SkillsV2.action, "preview")
  assert.deepEqual(workerRequests[2].SkillsV2.mutation.scope, { kind: "chariox" })
  assert.equal(workerRequests[2].SkillsV2.mutation.actions[0].source.path, synced[0].skillSource)
  assert.equal(workerRequests[3].SkillsV2.action, "mutate")
  assert.equal(workerRequests[3].SkillsV2.review_receipt_id, "receipt-1")
  assert.equal(installed.skillId, "skill-1")

  await cleanupNativeDrillCapabilities(workspace, installed, { homeClient, workerClient })
  assert.equal(homeRequests.at(-1).SkillsV2.action, "mutate")
  assert.deepEqual(homeRequests.at(-1).SkillsV2.mutation.actions, [{ action: "remove", skill_id: "skill-1" }])
})

test("rejects missing review receipt or unexpected mutate response when installing a drill skill", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-native-capabilities-err-"))
  t.after(() => rm(root, { recursive: true, force: true }))
  const workspace = path.join(root, "workspace")
  const scenarioRoot = path.join(root, "scenario")

  await assert.rejects(
    installNativeDrillCapabilities({
      homeClient: fakeClient([], { previewResult: { kind: "preview", affected: [], collisions: [], review_receipt: null } }),
      workerKernelUrl: null,
      provider: "codex",
      scenarioRoot,
      workspace,
      options: { includeMcpSkills: true },
      markers: { nativeSkill: "A", charioxSkill: "B" },
    }),
    /review_receipt\.id/,
  )

  await assert.rejects(
    installNativeDrillCapabilities({
      homeClient: fakeClient([], { mutateResult: { kind: "catalog", revision: 3 } }),
      workerKernelUrl: null,
      provider: "codex",
      scenarioRoot,
      workspace,
      options: { includeMcpSkills: true },
      markers: { nativeSkill: "A", charioxSkill: "B" },
    }),
    /expected SkillsV2 published response/,
  )
})
