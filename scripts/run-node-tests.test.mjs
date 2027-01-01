// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import test from "node:test"
import { nodeTestGroups, runNodeTests } from "./run-node-tests.mjs"

test("nodeTestGroups defines all five Node test groups and toggles --no-bail for CI", () => {
  const local = nodeTestGroups()
  const ci = nodeTestGroups({ noBail: true })
  assert.deepEqual(
    local.map(group => group.name),
    ["root-scripts", "review-regressions", "slice-provisioner", "browser-session-import", "workspace-packages"],
  )
  assert.deepEqual(ci.map(group => group.name), local.map(group => group.name))

  const rootScripts = ci[0]
  assert.equal(rootScripts.args[0], "--test")
  assert.ok(rootScripts.args.includes("scripts/run-node-tests.test.mjs"))
  assert.ok(rootScripts.args.includes("scripts/checks/runtime-card-registry.test.mjs"))
  assert.ok(rootScripts.args.includes("scripts/codemods/fix-dom-node-assert.test.mjs"))
  assert.ok(rootScripts.args.includes("scripts/drills/live-drill-record.test.mjs"))

  assert.deepEqual(ci[1].args, ["run", "test:review-regressions"])
  assert.deepEqual(ci[2].args, ["run", "test:slice-provisioner"])
  assert.deepEqual(local[3].args, ["run", "test:browser-session-import"])
  assert.deepEqual(local[4].args, ["-r", "--workspace-concurrency=1", "run", "test"])
  assert.deepEqual(ci[3].args, ["run", "test:browser-session-import"])
  assert.deepEqual(ci[4].args, ["-r", "--no-bail", "--workspace-concurrency=1", "run", "test"])
})

test("runNodeTests fails fast by default and collects all failing groups under --no-bail", () => {
  const fakeGroups = [
    { name: "first", command: "x", args: [] },
    { name: "second", command: "x", args: [] },
    { name: "third", command: "x", args: [] },
  ]

  const bailSeen = []
  let bailErr = ""
  const bailCode = runNodeTests({
    noBail: false,
    groups: fakeGroups,
    run: group => {
      bailSeen.push(group.name)
      return { status: group.name === "first" ? 1 : 0 }
    },
    stderr: { write: s => { bailErr += s } },
  })
  assert.equal(bailCode, 1)
  assert.deepEqual(bailSeen, ["first"])
  assert.equal(bailErr, "")

  const noBailSeen = []
  let noBailErr = ""
  const noBailCode = runNodeTests({
    noBail: true,
    groups: fakeGroups,
    run: group => {
      noBailSeen.push(group.name)
      return { status: group.name === "second" ? 0 : 1 }
    },
    stderr: { write: s => { noBailErr += s } },
  })
  assert.equal(noBailCode, 1)
  assert.deepEqual(noBailSeen, ["first", "second", "third"])
  assert.equal(noBailErr, "Node test failures: first, third\n")
})

test("package.json and ci.yml both delegate to scripts/run-node-tests.mjs", async () => {
  const pkg = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"))
  const workflow = await readFile(new URL("../.github/workflows/ci.yml", import.meta.url), "utf8")
  assert.equal(pkg.scripts.test, "node scripts/run-node-tests.mjs")
  const nodeJobStart = workflow.indexOf("\n  node:\n")
  const nextJobStart = workflow.indexOf("\n  python:\n", nodeJobStart + 1)
  const nodeJob = workflow.slice(nodeJobStart, nextJobStart)
  assert.match(nodeJob, /run:\s*node scripts\/run-node-tests\.mjs --no-bail/)
})
