#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { spawnSync } from "node:child_process"
import { existsSync, readdirSync, readFileSync } from "node:fs"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..")

function listTests(relativeDir) {
  return readdirSync(join(root, relativeDir))
    .filter(name => name.endsWith(".test.mjs"))
    .sort()
    .map(name => `${relativeDir}/${name}`)
}

export const NODE_CI_SHARD_NAMES = Object.freeze(["core", "ui", "cli"])

const EXPLICIT_SHARD_PACKAGES = Object.freeze({
  cli: Object.freeze(["@chariox/cli"]),
  ui: Object.freeze([
    "@chariox/desktop",
    "@chariox/ui",
    "@chariox/ui-shell",
    "@chariox/ui-web-platform",
  ]),
})

const ROOT_GROUP_SHARDS = Object.freeze({
  core: Object.freeze([
    "root-scripts",
    "review-regressions",
    "slice-provisioner",
    "browser-session-import",
  ]),
  ui: Object.freeze([]),
  cli: Object.freeze([]),
})

/** Discovers every workspace package under apps/* and packages/* that defines a test script. */
export function listWorkspaceTestPackages(workspaceRoot = root) {
  const packages = []
  for (const dir of ["apps", "packages"]) {
    const base = join(workspaceRoot, dir)
    if (!existsSync(base)) continue
    for (const entry of readdirSync(base, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (!entry.isDirectory()) continue
      const pkgPath = join(base, entry.name, "package.json")
      if (!existsSync(pkgPath)) continue
      const pkg = JSON.parse(readFileSync(pkgPath, "utf8"))
      if (pkg.scripts && typeof pkg.scripts.test === "string" && pkg.scripts.test.trim().length > 0) {
        packages.push(pkg.name)
      }
    }
  }
  return packages.sort()
}

/** Partition of all root groups and workspace test packages across the parallel CI shards. */
export function nodeCiShardPlan({
  workspaceRoot = root,
  explicitShardPackages = EXPLICIT_SHARD_PACKAGES,
  rootGroupShards = ROOT_GROUP_SHARDS,
} = {}) {
  const discovered = listWorkspaceTestPackages(workspaceRoot)
  const discoveredSet = new Set(discovered)
  const assignedExplicit = new Set()
  const plan = {}

  for (const shard of NODE_CI_SHARD_NAMES) {
    if (shard === "core") continue
    const list = explicitShardPackages[shard] ?? []
    for (const pkg of list) {
      if (!discoveredSet.has(pkg)) {
        throw new Error(`Node CI shard "${shard}" names unknown or untestable workspace package "${pkg}"`)
      }
      if (assignedExplicit.has(pkg)) {
        throw new Error(`Workspace package "${pkg}" is assigned to multiple Node CI shards`)
      }
      assignedExplicit.add(pkg)
    }
    plan[shard] = {
      rootGroups: [...(rootGroupShards[shard] ?? [])],
      workspacePackages: [...list].sort(),
    }
  }

  plan.core = {
    rootGroups: [...(rootGroupShards.core ?? [])],
    workspacePackages: discovered.filter(pkg => !assignedExplicit.has(pkg)).sort(),
  }

  return plan
}

function parseNodeJobMatrixShards(nodeJob) {
  const flowMatch = nodeJob.match(/^\s*shard:\s*\[([^\]]+)\]\s*$/m)
  if (flowMatch) {
    return flowMatch[1]
      .split(",")
      .map(item => item.trim().replace(/^['"]|['"]$/g, ""))
      .filter(Boolean)
  }
  const blockMatch = nodeJob.match(/^\s*shard:\s*\n((?:\s+-\s+\S+\s*\n?)+)/m)
  if (blockMatch) {
    return blockMatch[1]
      .trim()
      .split("\n")
      .map(line => line.replace(/^\s*-\s+/, "").trim().replace(/^['"]|['"]$/g, ""))
      .filter(Boolean)
  }
  return []
}

/** Verifies ci.yml runs every root test group and every workspace test package exact once across the Node shards and keeps the closing `node` required check. */
export function verifyNodeCiShardCoverage({
  workflowSource = readFileSync(join(root, ".github/workflows/ci.yml"), "utf8"),
  workspaceRoot = root,
  plan = nodeCiShardPlan({ workspaceRoot }),
} = {}) {
  const shardJobStart = workflowSource.indexOf("\n  node-shard:\n")
  const gateJobStart = workflowSource.indexOf("\n  node:\n", shardJobStart + 1)
  const nextJobStart = workflowSource.indexOf("\n  python:\n", gateJobStart + 1)
  if (shardJobStart < 0 || gateJobStart <= shardJobStart) {
    throw new Error("Could not locate the `node-shard` job block in .github/workflows/ci.yml")
  }
  if (nextJobStart <= gateJobStart) {
    throw new Error("Could not locate the closing `node` gate job block in .github/workflows/ci.yml")
  }
  const nodeJob = workflowSource.slice(shardJobStart, gateJobStart)
  const gateJob = workflowSource.slice(gateJobStart, nextJobStart)

  const gateNameMatch = gateJob.match(/^\s*name:\s*(\S.+?)\s*$/m)
  if (gateNameMatch && gateNameMatch[1].trim() !== "node") {
    throw new Error(`Closing Node gate job must keep exact check name "node" (found "${gateNameMatch[1].trim()}")`)
  }
  if (!/^\s*needs:\s*\[node-shard\]\s*$/m.test(gateJob)) {
    throw new Error("Closing `node` gate job must declare `needs: [node-shard]`")
  }
  if (!/^\s*if:\s*always\(\)\s*&&/m.test(gateJob)) {
    throw new Error("Closing `node` gate job must use `if: always() && ...` so cancelled/skipped shards fail red")
  }
  if (!/needs\.node-shard\.result/.test(gateJob) || !/=\s*"success"/.test(gateJob)) {
    throw new Error("Closing `node` gate job must require `needs.node-shard.result == success`")
  }

  const timeoutMatch = nodeJob.match(/^\s*timeout-minutes:\s*(\d+)\s*$/m)
  if (!timeoutMatch || Number(timeoutMatch[1]) > 45) {
    throw new Error(`Node CI job timeout must stay <= 45 minutes (found ${timeoutMatch?.[1] ?? "none"})`)
  }
  if (!/^\s*fail-fast:\s*false\s*$/m.test(nodeJob)) {
    throw new Error("Node CI job matrix must set fail-fast: false")
  }
  if (!/run:\s*node scripts\/run-node-tests\.mjs --no-bail --shard (?:"\$\{\{\s*matrix\.shard\s*\}\}"|\$\{\{\s*matrix\.shard\s*\}\})/.test(nodeJob)) {
    throw new Error("Node CI job must run `node scripts/run-node-tests.mjs --no-bail --shard \"${{ matrix.shard }}\"`")
  }

  const workflowShards = parseNodeJobMatrixShards(nodeJob)
  const seenShards = new Set()
  for (const shard of workflowShards) {
    if (seenShards.has(shard)) {
      throw new Error(`Duplicate Node CI matrix shard "${shard}" in .github/workflows/ci.yml`)
    }
    if (!NODE_CI_SHARD_NAMES.includes(shard)) {
      throw new Error(`Unknown Node CI matrix shard "${shard}" in .github/workflows/ci.yml`)
    }
    seenShards.add(shard)
  }
  for (const expected of NODE_CI_SHARD_NAMES) {
    if (!seenShards.has(expected)) {
      throw new Error(`Missing Node CI matrix shard "${expected}" in .github/workflows/ci.yml`)
    }
  }

  for (const stepName of [
    "Card type admission ratchet fixtures",
    "Check Node CI shard coverage",
    "Lint",
    "Test the boot release packager and installer as root",
  ]) {
    const idx = nodeJob.indexOf(`- name: ${stepName}\n`)
    if (idx < 0) {
      throw new Error(`Node CI job is missing required step "${stepName}"`)
    }
    const nextIdx = nodeJob.indexOf("\n      - name: ", idx + 1)
    const stepBlock = nodeJob.slice(idx, nextIdx < 0 ? undefined : nextIdx)
    if (!/^\s*if:\s*matrix\.shard == 'core'\s*$/m.test(stepBlock)) {
      throw new Error(`Node CI step "${stepName}" must be guarded by \`if: matrix.shard == 'core'\``)
    }
  }

  const expectedRootGroups = nodeTestGroups()
    .map(group => group.name)
    .filter(name => name !== "workspace-packages")
  const rootCounts = new Map(expectedRootGroups.map(name => [name, 0]))
  const discoveredPackages = listWorkspaceTestPackages(workspaceRoot)
  const pkgCounts = new Map(discoveredPackages.map(name => [name, 0]))

  for (const shard of workflowShards) {
    const entry = plan[shard]
    if (!entry) {
      throw new Error(`Node CI shard plan has no definition for shard "${shard}"`)
    }
    for (const groupName of entry.rootGroups) {
      if (!rootCounts.has(groupName)) {
        throw new Error(`Node CI shard "${shard}" references unknown root test group "${groupName}"`)
      }
      rootCounts.set(groupName, rootCounts.get(groupName) + 1)
    }
    for (const pkgName of entry.workspacePackages) {
      if (!pkgCounts.has(pkgName)) {
        throw new Error(`Node CI shard "${shard}" references unknown workspace test package "${pkgName}"`)
      }
      pkgCounts.set(pkgName, pkgCounts.get(pkgName) + 1)
    }
  }

  for (const [groupName, count] of rootCounts) {
    if (count !== 1) {
      throw new Error(`Root test group "${groupName}" scheduled ${count} times across Node CI shards (expected 1)`)
    }
  }
  for (const [pkgName, count] of pkgCounts) {
    if (count !== 1) {
      throw new Error(`Workspace test package "${pkgName}" scheduled ${count} times across Node CI shards (expected 1)`)
    }
  }

  return {
    shards: workflowShards,
    plan,
    totalRootGroups: expectedRootGroups.length,
    totalWorkspacePackages: discoveredPackages.length,
  }
}

/** Single definition of the five Node test groups run by both `pnpm test` and CI's `node` job. */
export function nodeTestGroups({ noBail = false, shard = null, workspaceRoot = root } = {}) {
  const allRootGroups = [
    {
      name: "root-scripts",
      command: process.execPath,
      args: [
        "--test",
        ...listTests("scripts"),
        ...listTests("scripts/checks"),
        "scripts/drills/live-drill-record.test.mjs",
        "apps/setup/machine/host.test.mjs",
      ],
    },
    {
      name: "review-regressions",
      command: "pnpm",
      args: ["run", "test:review-regressions"],
    },
    {
      name: "slice-provisioner",
      command: "pnpm",
      args: ["run", "test:slice-provisioner"],
    },
    {
      name: "browser-session-import",
      command: "pnpm",
      args: ["run", "test:browser-session-import"],
    },
  ]

  if (!shard) {
    return [
      ...allRootGroups,
      {
        name: "workspace-packages",
        command: "pnpm",
        args: ["-r", ...(noBail ? ["--no-bail"] : []), "--workspace-concurrency=1", "run", "test"],
      },
    ]
  }

  if (!NODE_CI_SHARD_NAMES.includes(shard)) {
    throw new Error(`Unknown Node CI shard "${shard}" (expected one of: ${NODE_CI_SHARD_NAMES.join(", ")})`)
  }
  const plan = nodeCiShardPlan({ workspaceRoot })[shard]
  const rootSet = new Set(plan.rootGroups)
  const selected = allRootGroups.filter(group => rootSet.has(group.name))
  if (plan.workspacePackages.length > 0) {
    selected.push({
      name: "workspace-packages",
      command: "pnpm",
      args: [
        "-r",
        ...(noBail ? ["--no-bail"] : []),
        "--workspace-concurrency=1",
        ...plan.workspacePackages.flatMap(pkg => ["--filter", pkg]),
        "run",
        "test",
      ],
    })
  }
  return selected
}

export function runNodeTests({
  noBail = false,
  shard = null,
  groups = nodeTestGroups({ noBail, shard }),
  run = group => spawnSync(group.command, group.args, { cwd: root, stdio: "inherit" }),
  stderr = process.stderr,
} = {}) {
  const failed = []
  for (const group of groups) {
    const result = run(group)
    const ok = !result.error && !result.signal && result.status === 0
    if (!ok) {
      failed.push(group.name)
      if (!noBail) return result.status && result.status !== 0 ? result.status : 1
    }
  }
  if (failed.length > 0) {
    stderr.write(`Node test failures: ${failed.join(", ")}\n`)
    return 1
  }
  return 0
}

function parseCliArgs(argv) {
  let noBail = false
  let checkShards = false
  let shard = null
  const unknown = []
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    if (arg === "--no-bail") {
      noBail = true
    } else if (arg === "--check-shards") {
      checkShards = true
    } else if (arg === "--shard") {
      if (i + 1 >= argv.length) {
        throw new Error("--shard requires a shard name")
      }
      shard = argv[++i]
    } else if (arg.startsWith("--shard=")) {
      shard = arg.slice("--shard=".length)
    } else {
      unknown.push(arg)
    }
  }
  if (unknown.length > 0) {
    throw new Error(`Unknown argument(s): ${unknown.join(", ")}`)
  }
  return { noBail, checkShards, shard }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const { noBail, checkShards, shard } = parseCliArgs(process.argv.slice(2))
    if (checkShards) {
      const report = verifyNodeCiShardCoverage()
      process.stdout.write(
        `Node CI shard coverage OK: ${report.shards.join(", ")} (${report.totalRootGroups} root groups, ${report.totalWorkspacePackages} workspace packages, each exact once)\n`,
      )
      process.exitCode = 0
    } else {
      process.exitCode = runNodeTests({ noBail, shard })
    }
  } catch (error) {
    process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`)
    process.exit(2)
  }
}
