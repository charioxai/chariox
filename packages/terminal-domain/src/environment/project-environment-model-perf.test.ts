// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { ProjectEnvironmentModel } from "./project-environment-model.js"
import type { ProjectEnvironmentView } from "./project-environment.js"

function makeView(): ProjectEnvironmentView {
  return {
    projectId: "proj-1",
    exists: true,
    revision: 1,
    setup: { script: "pnpm install" },
    variables: "FOO=1",
    secrets: [{ name: "API_KEY", presence: "present" }],
    files: [{ path: ".env", presence: "present", sizeBytes: 12 }],
    mcps: [
      { name: "github", source: { kind: "file", path: ".mcp.json" }, presence: "present" },
      { name: "local", source: { kind: "registration" }, presence: "present" },
    ],
    skills: [
      { name: "lint", source: { kind: "file", path: "skills/lint/SKILL.md" }, presence: "present" },
    ],
    changedAtMs: 1,
    machineLabel: "m1",
    checkoutPath: "/w",
    setupState: { state: "notRun" },
    proposals: [],
  }
}

test("ProjectEnvironmentModel avoids JSON.stringify on no-op edit and avoids redundant starting state publications on refresh", async () => {
  const view = makeView()
  const model = new ProjectEnvironmentModel(
    {
      send: async <T>() => ({ ProjectEnvironment: { environment: view } }) as unknown as T,
    },
    "proj-1",
    {
      newOperationId: () => "op-1",
      setTimer: () => 1,
      clearTimer: () => {},
      report: () => {},
    },
  )

  let stateNotifications = 0
  const unsubscribe = model.state.subscribe(() => {
    stateNotifications += 1
  })

  const originalStringify = JSON.stringify
  const originalSort = Array.prototype.sort
  let stringifyCalls = 0
  let sortCalls = 0

  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCalls += 1
    return originalStringify(...args)
  }) as typeof JSON.stringify
  Array.prototype.sort = function (...args: Parameters<typeof originalSort>) {
    sortCalls += 1
    return originalSort.apply(this, args)
  }

  try {
    // One refresh should notify once (setEnvironment), not two extra times from unchanged empty starting arrays.
    await model.refresh()
    assert.equal(stateNotifications, 1)
    assert.equal(sortCalls, 0)

    // No-op edit compares draft mcps/skills sources structurally without JSON.stringify.
    const result = await model.edit(draft => ({ ...draft }))
    assert.equal(result.ok, true)
    assert.equal(stringifyCalls, 0)
  } finally {
    JSON.stringify = originalStringify
    Array.prototype.sort = originalSort
    unsubscribe()
    model.close()
  }
})
