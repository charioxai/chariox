import assert from "node:assert/strict"
import { execFile as execFileWithCallback } from "node:child_process"
import { mkdtemp, readFile, rm } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { promisify } from "node:util"

import { verifyDrillArtifactIndex } from "./lib/drill-artifacts.mjs"

const execFile = promisify(execFileWithCallback)
const scriptPath = fileURLToPath(new URL("./live-remote-agent-runtime-matrix-drill.mjs", import.meta.url))

test("remote agent runtime matrix dry-run covers required scenarios and deployment metadata", async () => {
  const rootDir = await mkdtemp(path.join(os.tmpdir(), "chariox-remote-agent-runtime-matrix-"))
  const reportPath = path.join(rootDir, "matrix.json")
  const artifactIndexPath = path.join(rootDir, "chariox-drill-artifacts.json")
  try {
    const { stdout } = await execFile(process.execPath, [
      scriptPath,
      "--dry-run",
      "--include-remote-kernel",
      "--include-hosted-cloud",
      "--provider-model",
      "claude=sonnet-test",
      "--provider-account",
      "claude=work_claude",
      "--provider-account",
      "codex=work_codex",
      "--report",
      reportPath,
      "--artifact-index",
      artifactIndexPath,
    ])
    const report = JSON.parse(await readFile(reportPath, "utf8"))
    const artifactIndex = await verifyDrillArtifactIndex(artifactIndexPath)
    const scenarioIds = report.scenarios.map((scenario) => scenario.id)

    assert.equal(report.schema, "chariox.drill.matrix.v1")
    assert.equal(report.matrix, "remote-agent-runtime-matrix")
    assert.equal(report.status, "dry-run")
    assert.deepEqual(scenarioIds, [
      "single-user-remote-agent",
      "remote-prompt-dispatch",
      "provider-run-binding",
      "provider-auth-health",
      "ui-client-projection",
      "lease-reconnect",
      "collab-remote-agent",
      "remote-kernel-single-user-remote-agent",
      "remote-kernel-collab-remote-agent",
      "hosted-single-user-remote-agent",
      "hosted-collab-remote-agent",
    ])
    assert.deepEqual(report.scenarios.find((scenario) => scenario.id === "provider-run-binding").args.slice(1, 5), [
      "--provider",
      "claude-headless",
      "--provider-model",
      "claude-headless=sonnet-test",
    ])
    assert.deepEqual(report.scenarios.find((scenario) => scenario.id === "provider-run-binding").runtimeSignals, [
      "lease-health",
      "provider-run-lifecycle",
    ])
    assert.deepEqual(report.scenarios.find((scenario) => scenario.id === "ui-client-projection").runtimeSignals, [
      "client-projection-health",
      "lease-health",
      "runtime-projection-health",
    ])
    assert.deepEqual(report.scenarios.find((scenario) => scenario.id === "hosted-single-user-remote-agent").requires, ["hosted-cloud"])
    assert.deepEqual(report.scenarios.find((scenario) => scenario.id === "hosted-single-user-remote-agent").runtimeSignals, [
      "agent-lifecycle",
      "home-extension-manifest-sync",
      "lease-health",
      "provider-run-lifecycle",
      "relay-target-freshness",
    ])
    assert.deepEqual(report.scenarios.find((scenario) => scenario.id === "hosted-collab-remote-agent").runtimeSignals, [
      "home-extension-manifest-sync",
      "lease-health",
      "session-authority",
    ])
    assert.deepEqual(report.scenarios.find((scenario) => scenario.id === "remote-kernel-single-user-remote-agent").requires, ["remote-kernel"])
    assert.equal(report.metadata.deploymentPresets, "hosted-cloud,remote-kernel,same-host-remote,self-hosted-relay")
    assert.equal(report.metadata.providers, "claude,codex,opencode")
    assert.equal(report.metadata.skippedProviders, "antigravity")
    assert.equal(report.metadata.providerAccountAliases, "claude=work_claude,codex=work_codex")
    assert.equal(report.metadata.includesRemoteKernel, true)
    assert.equal(report.metadata.includesHostedCloud, true)
    assert.equal(report.metadata.includesSelfHostedRelay, true)
    assert.equal(report.metadata.generatedMatrixNames, "remote-agent-runtime-matrix")
    assert.equal(report.metadata.generatedMatrixRepos, "oss")
    assert.match(stdout, /dry-run provider-run-binding classification=provider-error/)
    assert.match(stdout, /dry-run hosted-collab-remote-agent classification=kernel-authority/)
    assert.equal(artifactIndex.metadata.matrix, "remote-agent-runtime-matrix")
    assert.equal(artifactIndex.metadata.dryRun, true)
    assert.equal(artifactIndex.metadata.generatedMatrixNames, "remote-agent-runtime-matrix")
    assert.equal(artifactIndex.metadata.generatedMatrixRepos, "oss")
    assert.deepEqual(artifactIndex.artifacts.map((artifact) => ({
      path: artifact.path,
      schema: artifact.schema,
    })), [{
      path: "matrix.json",
      schema: "chariox.drill.matrix.v1",
    }])
  } finally {
    await rm(rootDir, { recursive: true, force: true })
  }
})

test("remote agent runtime matrix rejects gated scenarios without opt-in flags", async () => {
  await assert.rejects(
    execFile(process.execPath, [scriptPath, "--dry-run", "--only", "hosted-single-user-remote-agent"]),
    (error) => {
      assert.equal(error.code, 1)
      assert.match(error.stderr, /hosted-single-user-remote-agent requires --include-hosted-cloud/)
      return true
    },
  )
})

test("remote agent runtime matrix --only does not report unselected implemented providers as skippedProviders and accepts skipped provider accounts", async () => {
  const rootDir = await mkdtemp(path.join(os.tmpdir(), "chariox-remote-agent-runtime-only-"))
  const reportPath = path.join(rootDir, "matrix.json")
  const artifactIndexPath = path.join(rootDir, "chariox-drill-artifacts.json")
  try {
    await execFile(process.execPath, [
      scriptPath,
      "--dry-run",
      "--only",
      "single-user-remote-agent",
      "--provider-account",
      "codex=work_codex",
      "--provider-account",
      "antigravity=work_ag",
      "--report",
      reportPath,
      "--artifact-index",
      artifactIndexPath,
    ])
    const report = JSON.parse(await readFile(reportPath, "utf8"))
    assert.equal(report.metadata.providers, "codex")
    assert.equal(report.metadata.skippedProviders, "antigravity")
    assert.equal(report.metadata.providerAccountAliases, "codex=work_codex")
  } finally {
    await rm(rootDir, { recursive: true, force: true })
  }
})

test("remote agent runtime matrix rejects unmapped scenario provider without explicit --provider-model", async () => {
  await assert.rejects(
    execFile(process.execPath, [
      scriptPath,
      "--dry-run",
      "--only",
      "single-user-remote-agent",
      "--scenario-provider",
      "single-user-remote-agent=antigravity",
    ]),
    (error) => {
      assert.equal(error.code, 1)
      assert.match(error.stderr, /no default remote agent runtime model for provider antigravity/)
      return true
    },
  )
})

test("remote agent runtime matrix records provider binding overrides accurately", async () => {
  const rootDir = await mkdtemp(path.join(os.tmpdir(), "chariox-remote-agent-provider-override-"))
  const reportPath = path.join(rootDir, "matrix.json")
  try {
    await execFile(process.execPath, [
      scriptPath,
      "--dry-run",
      "--only",
      "provider-run-binding",
      "--scenario-provider",
      "provider-run-binding=codex",
      "--provider-model",
      "codex=gpt-5.4-mini",
      "--report",
      reportPath,
    ])
    const report = JSON.parse(await readFile(reportPath, "utf8"))
    assert.equal(report.metadata.providers, "codex")
    assert.deepEqual(report.scenarios[0].args.slice(1), [
      "--provider",
      "codex",
      "--provider-model",
      "codex=gpt-5.4-mini",
    ])
  } finally {
    await rm(rootDir, { recursive: true, force: true })
  }
})

test("remote agent runtime matrix accepts any registered provider in --scenario-provider", async () => {
  const rootDir = await mkdtemp(path.join(os.tmpdir(), "chariox-remote-agent-provider-registry-"))
  const reportPath = path.join(rootDir, "matrix.json")
  try {
    await execFile(process.execPath, [
      scriptPath,
      "--dry-run",
      "--only",
      "provider-run-binding",
      "--scenario-provider",
      "provider-run-binding=antigravity",
      "--provider-model",
      "antigravity=gemini-2.5-pro",
      "--report",
      reportPath,
    ])
    const report = JSON.parse(await readFile(reportPath, "utf8"))
    assert.equal(report.metadata.providers, "antigravity")
  } finally {
    await rm(rootDir, { recursive: true, force: true })
  }
})
