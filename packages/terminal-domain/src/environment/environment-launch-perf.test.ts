// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { launchEnvironment } from "./environment-launch.js"
import type { ProjectEnvironmentView } from "./project-environment.js"

const sampleView = (): ProjectEnvironmentView => ({
  projectId: "p",
  exists: true,
  revision: 2,
  setup: { script: "pnpm install" },
  variables: "# header\nFOO=bar\n\nBAZ = 42\ninvalid line\n_UNDER=ok\n",
  secrets: [
    { name: "STRIPE_KEY", presence: "missing" },
    { name: "DB_URL", presence: "present" },
    { name: "OPENAI_KEY", presence: "missing" },
  ],
  files: [
    { path: ".env", presence: "present", sizeBytes: 12 },
    { path: "certs.pem", presence: "missing", sizeBytes: null },
  ],
  mcps: [],
  skills: [],
  changedAtMs: 0,
  machineLabel: "b3",
  checkoutPath: "/w",
  setupState: { state: "notRun" },
  proposals: [],
})

test("launchEnvironment computes launch rows without split/filter/map allocations", () => {
  const view = sampleView()
  const imported: unknown[] = []

  const origFilter = Array.prototype.filter
  const origMap = Array.prototype.map
  const origSplit = String.prototype.split
  let allocCalls = 0
  Array.prototype.filter = function (...args: unknown[]) {
    allocCalls++
    return (origFilter as (...a: unknown[]) => unknown[]).apply(this, args)
  }
  Array.prototype.map = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origMap as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.map
  String.prototype.split = function (...args: unknown[]) {
    allocCalls++
    return (origSplit as (...a: unknown[]) => string[]).apply(this, args)
  }
  try {
    const result = launchEnvironment({
      project: "chariox",
      view,
      importFor: entries => {
        imported.push(entries)
        return () => {}
      },
      runAgent: () => {},
    })
    assert.equal(result.rows[0]?.summary, "1 to bring")
    assert.equal(result.rows[0]?.missing, true)
    assert.equal(result.rows[1]?.summary, "3 set")
    assert.equal(result.rows[2]?.summary, "STRIPE_KEY, OPENAI_KEY")
    assert.equal(result.rows[2]?.missing, true)
    assert.equal(result.rows[3]?.summary, "Apply saved setup")
    assert.equal(imported.length, 2)
  } finally {
    Array.prototype.filter = origFilter
    Array.prototype.map = origMap
    String.prototype.split = origSplit
  }
  assert.equal(allocCalls, 0)
})
