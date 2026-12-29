// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07/MP-08/MP-10: regressions must run through the CI pnpm test path.
import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import test from "node:test"

import { nodeTestGroups } from "./run-node-tests.mjs"

test("MP-07/MP-08 review regression files are selected by CI", async () => {
  const root = JSON.parse(await readFile(new URL("../package.json", import.meta.url)))
  const cli = JSON.parse(await readFile(new URL("../apps/cli/package.json", import.meta.url)))
  assert.equal(root.scripts.test, "node scripts/run-node-tests.mjs")
  assert.ok(
    nodeTestGroups({ noBail: true }).some(group => group.command === "pnpm" && group.args.join(" ") === "run test:review-regressions"),
    "shared node test runner must run test:review-regressions",
  )
  const command = root.scripts["test:review-regressions"]
  for (const file of [
    "apps/cli/scripts/lib/drill-turn-admission.test.mjs",
    "apps/cli/scripts/lib/native-permission-workspace.test.mjs",
  ]) assert.ok(command?.includes(file), `${file} must execute in CI`)
  assert.match(command, /--test-concurrency=1/)
  assert.ok(cli.scripts.test, "workspace CLI tests remain selected")
})

test("MP-08 setup-token run documents protocol 411 and the shared login", async () => {
  const docs = await readFile(new URL("../docs/PROVIDER_ACCOUNTS.md", import.meta.url), "utf8")
  const paragraph = docs.split("\n").find(line => line.includes("Create setup token"))
  assert.match(paragraph, /protocol 411 or newer/)
  assert.match(paragraph, /setup_token/)
})
