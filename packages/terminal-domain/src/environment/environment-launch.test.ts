// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { launchEnvironment } from "./environment-launch.js"
import type { ProjectEnvironmentView } from "./project-environment.js"

const view = (patch: Partial<ProjectEnvironmentView> = {}): ProjectEnvironmentView => ({
  projectId: "p", exists: true, revision: 1, setup: { script: "make" }, variables: "# c\nA=1\n\nB = 2\nnot a line", secrets: [{ name: "STRIPE_KEY", presence: "missing" }, { name: "DB", presence: "present" }],
  files: [{ path: ".env", presence: "present", sizeBytes: 3 }, { path: "x.json", presence: "missing", sizeBytes: null }], mcps: [], skills: [], changedAtMs: 0, machineLabel: "b3", checkoutPath: "/w", setupState: { state: "notRun" }, proposals: [], ...patch,
})
const rowsOf = (environment: ReturnType<typeof launchEnvironment>) => environment.rows.map(({ key, label, summary, missing, importHere }) => ({ key, label, summary, missing, importHere: importHere !== undefined }))

test("the rows say what the launch brings, name the Secrets this machine lacks and offer to import what another machine holds", () => {
  const imported: unknown[] = []
  const environment = launchEnvironment({ project: "chariox", view: view(), importFor: entries => { imported.push(entries); return () => {} }, runAgent: () => {} })
  assert.equal(environment.name, "chariox")
  assert.deepEqual(rowsOf(environment), [
    { key: "files", label: "Files", summary: "1 to bring", missing: true, importHere: true },
    { key: "variables", label: "Variables", summary: "2 set", missing: false, importHere: false },
    { key: "secrets", label: "Secrets", summary: "STRIPE_KEY", missing: true, importHere: true },
    { key: "setup", label: "Setup", summary: "Apply saved setup", missing: false, importHere: false },
  ])
  assert.deepEqual(imported, [[{ kind: "file", name: "x.json" }], [{ kind: "secret", name: "STRIPE_KEY" }]])
})

test("nothing missing, or nobody to import from, shows no import", () => {
  const complete = launchEnvironment({ project: "p", view: view({ secrets: [{ name: "DB", presence: "present" }], files: [], setup: { script: "" } }), importFor: () => () => {}, runAgent: () => {} })
  assert.deepEqual(rowsOf(complete).map(row => [row.summary, row.missing, row.importHere]), [["0 to bring", false, false], ["2 set", false, false], ["1 in Vault", false, false], ["No setup", false, false]])
  const alone = launchEnvironment({ project: "p", view: view(), importFor: () => null, runAgent: () => {} })
  assert.ok(alone.rows.every(row => row.importHere === undefined))
})

test("a Project with no Environment, or none read yet, has no name and no rows, and the agent drafts it", () => {
  let drafted = 0
  for (const none of [null, view({ exists: false })]) {
    const environment = launchEnvironment({ project: "chariox", view: none, importFor: () => null, runAgent: () => { drafted++ } })
    assert.equal(environment.name, null); assert.deepEqual(environment.rows, [])
    environment.runAgent()
  }
  assert.equal(drafted, 2)
})
