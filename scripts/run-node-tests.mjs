#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { spawnSync } from "node:child_process"
import { readdirSync } from "node:fs"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..")

function listTests(relativeDir) {
  return readdirSync(join(root, relativeDir))
    .filter(name => name.endsWith(".test.mjs"))
    .sort()
    .map(name => `${relativeDir}/${name}`)
}

/** Single definition of the five Node test groups run by both `pnpm test` and CI's `node` job. */
export function nodeTestGroups({ noBail = false } = {}) {
  return [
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
    {
      name: "workspace-packages",
      command: "pnpm",
      args: ["-r", ...(noBail ? ["--no-bail"] : []), "--workspace-concurrency=1", "run", "test"],
    },
  ]
}

export function runNodeTests({
  noBail = false,
  groups = nodeTestGroups({ noBail }),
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

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2)
  const unknown = args.filter(arg => arg !== "--no-bail")
  if (unknown.length > 0) {
    process.stderr.write(`Unknown argument(s): ${unknown.join(", ")}\n`)
    process.exit(2)
  }
  process.exitCode = runNodeTests({ noBail: args.includes("--no-bail") })
}
