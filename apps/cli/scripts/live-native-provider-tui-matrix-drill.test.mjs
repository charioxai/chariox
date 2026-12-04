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
const scriptPath = fileURLToPath(new URL("./live-native-provider-tui-matrix-drill.mjs", import.meta.url))

test("native provider TUI matrix dry-run covers authority placement and provider metadata", async () => {
  const rootDir = await mkdtemp(path.join(os.tmpdir(), "chariox-native-provider-tui-matrix-"))
  const reportPath = path.join(rootDir, "matrix.json")
  const artifactIndexPath = path.join(rootDir, "chariox-drill-artifacts.json")
  try {
    const { stdout } = await execFile(process.execPath, [
      scriptPath,
      "--dry-run",
      "--include-remote-kernel",
      "--provider-account",
      "codex=work_codex",
      "--report",
      reportPath,
      "--artifact-index",
      artifactIndexPath,
    ])
    const report = JSON.parse(await readFile(reportPath, "utf8"))
    const artifactIndex = await verifyDrillArtifactIndex(artifactIndexPath)

    assert.equal(report.schema, "chariox.drill.matrix.v1")
    assert.equal(report.matrix, "native-provider-tui-matrix")
    assert.equal(report.status, "dry-run")
    assert.deepEqual(report.scenarios.map((scenario) => scenario.id), [
      "local-native-tui",
      "permission-visibility",
      "provider-auth-health",
      "remote-native-tui",
      "slice-native-tui",
      "transcript-parity",
      "remote-kernel-native-tui",
    ])
    assert.deepEqual(report.scenarios.find((scenario) => scenario.id === "remote-kernel-native-tui").requires, ["remote-kernel"])
    assert.equal(report.metadata.deploymentPresets, "local,remote-kernel,same-host-remote,self-hosted-relay")
    assert.equal(report.metadata.providerCount, 3)
    assert.equal(report.metadata.providers, "claude,codex,opencode")
    assert.equal(report.metadata.skippedProviders, "antigravity")
    assert.equal(report.metadata.defaultModel, "provider-default")
    assert.equal(report.metadata.providerModelOverrides, "")
    assert.equal(report.metadata.providerAccountAliases, "codex=work_codex")
    assert.equal(report.metadata.includeRemoteKernel, true)
    assert.equal(report.metadata.generatedMatrixNames, "native-provider-tui-matrix")
    assert.equal(report.metadata.generatedMatrixRepos, "oss")
    assert.match(stdout, /skip provider antigravity: antigravity: no native TUI drill implemented/)
    assert.match(stdout, /dry-run local-native-tui classification=provider-error/)
    assert.match(stdout, /dry-run permission-visibility classification=kernel-authority/)
    assert.match(stdout, /dry-run provider-auth-health classification=provider-auth/)
    assert.match(stdout, /dry-run transcript-parity classification=ui-client-projection/)
    assert.equal(artifactIndex.metadata.matrix, "native-provider-tui-matrix")
    assert.equal(artifactIndex.metadata.dryRun, true)
    assert.equal(artifactIndex.metadata.generatedMatrixNames, "native-provider-tui-matrix")
    assert.equal(artifactIndex.metadata.generatedMatrixRepos, "oss")
  } finally {
    await rm(rootDir, { recursive: true, force: true })
  }
})

test("native provider TUI matrix rejects remote kernel scenario without opt-in", async () => {
  await assert.rejects(
    execFile(process.execPath, [scriptPath, "--dry-run", "--only", "remote-kernel-native-tui"]),
    (error) => {
      assert.equal(error.code, 1)
      assert.match(error.stderr, /remote-kernel-native-tui requires --include-remote-kernel/)
      return true
    },
  )
})

test("native provider TUI matrix narrows scenario commands and metadata to selected providers", async () => {
  const rootDir = await mkdtemp(path.join(os.tmpdir(), "chariox-native-provider-selection-"))
  const reportPath = path.join(rootDir, "matrix.json")
  try {
    await execFile(process.execPath, [
      scriptPath,
      "--dry-run",
      "--only",
      "permission-visibility,remote-native-tui",
      "--providers",
      "codex",
      "--report",
      reportPath,
    ])
    const report = JSON.parse(await readFile(reportPath, "utf8"))
    assert.equal(report.metadata.providers, "codex")
    for (const scenario of report.scenarios) {
      const providerIndex = scenario.args.indexOf("--providers")
      assert.equal(scenario.args[providerIndex + 1], "codex")
    }
  } finally {
    await rm(rootDir, { recursive: true, force: true })
  }
})

test("native provider TUI matrix treats a registered provider without a drill as a named skip, not an error", async () => {
  const rootDir = await mkdtemp(path.join(os.tmpdir(), "chariox-native-provider-skip-"))
  const reportPath = path.join(rootDir, "matrix.json")
  try {
    const { stdout } = await execFile(process.execPath, [
      scriptPath,
      "--dry-run",
      "--only",
      "permission-visibility",
      "--providers",
      "codex,antigravity",
      "--report",
      reportPath,
    ])
    const report = JSON.parse(await readFile(reportPath, "utf8"))
    assert.equal(report.metadata.providers, "codex")
    assert.equal(report.metadata.skippedProviders, "antigravity")
    assert.match(stdout, /skip provider antigravity/)

    const onlySkipped = await execFile(process.execPath, [
      scriptPath,
      "--dry-run",
      "--providers",
      "antigravity",
    ])
    assert.match(onlySkipped.stdout, /skip provider antigravity/)

    await assert.rejects(
      execFile(process.execPath, [scriptPath, "--dry-run", "--providers", "unknown-typo"]),
      (error) => {
        assert.equal(error.code, 1)
        assert.match(error.stderr, /unknown provider "unknown-typo"/)
        return true
      },
    )
  } finally {
    await rm(rootDir, { recursive: true, force: true })
  }
})
