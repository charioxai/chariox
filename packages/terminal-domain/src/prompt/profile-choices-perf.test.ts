// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import type { KernelLaunch } from "../navigator/launch-store.js"
import { profileChoices, serviceTierChoices } from "./profile-choices.js"
import type { PromptAgentConfiguration } from "./prompt-service.js"

registerRecordedKernelProviders()

const configuration: PromptAgentConfiguration = {
  accountProfile: "default",
  worktree: "",
  provider: "codex",
  model: "gpt-0-demo",
  effort: "low",
  mode: "build",
  permission: "yolo",
  workspaceId: "ws-1",
}

const launch: KernelLaunch = {
  target: null,
  defaults: null,
  projects: null,
  worktrees: null,
  workspaceWorktrees: {
    "ws-1": {
      workspaceId: "ws-1",
      list: [{ path: "/repo", label: "main", branch: "main", current: true }],
      empty: false,
    },
    "ws-empty": {
      workspaceId: "ws-empty",
      list: [],
      empty: false,
    },
  },
  catalog: {
    catalog: {
      all: [{ id: "codex", name: "Codex", models: { "gpt-0-demo": { id: "gpt-0-demo", name: "GPT-0 Demo", status: "active", variants: { low: {}, high: {} } } } }],
      connected: ["codex"],
      default: {},
    },
    accounts: null,
    revisions: null,
  },
}

test("profile-choices reuses static mode/permission/empty choices and avoids map/find allocations", () => {
  const originalMap = Array.prototype.map
  const originalFind = Array.prototype.find

  let mapCalls = 0
  let findCalls = 0

  Array.prototype.map = function (this: unknown[], ...args: Parameters<typeof originalMap>) {
    mapCalls += 1
    return originalMap.apply(this, args)
  } as typeof Array.prototype.map
  Array.prototype.find = function (this: unknown[], ...args: Parameters<typeof originalFind>) {
    // Count only scans over catalogModelOptions() results (objects with `variants`), isolating profile-choices.ts.
    if (this.length > 0 && typeof this[0] === "object" && this[0] !== null && "variants" in this[0]) {
      findCalls += 1
    }
    return originalFind.apply(this, args)
  } as typeof Array.prototype.find

  try {
    const mode1 = profileChoices(launch, configuration, "mode")
    const mode2 = profileChoices(launch, configuration, "mode")
    assert.equal(mode1, mode2)
    assert.deepEqual(mode1, [{ value: "build", label: "build" }, { value: "plan", label: "plan" }])

    const perm1 = profileChoices(launch, configuration, "permissions")
    const perm2 = profileChoices(launch, configuration, "permissions")
    assert.equal(perm1, perm2)
    assert.deepEqual(perm1, [{ value: "required", label: "Ask first" }, { value: "yolo", label: "Full access" }])

    const worktrees = profileChoices(launch, configuration, "worktree")
    assert.deepEqual(worktrees, [{ value: "/repo", label: "main" }, { value: "create-new-worktree", label: "Create new worktree" }])

    const empty1 = profileChoices(launch, { ...configuration, workspaceId: "ws-empty" }, "worktree")
    const empty2 = profileChoices(launch, { ...configuration, workspaceId: "ws-empty" }, "worktree")
    assert.equal(empty1, empty2)
    assert.deepEqual(empty1, [])

    assert.equal(mapCalls, 0)

    const effort = profileChoices(launch, configuration, "effort")
    assert.deepEqual(effort, [{ value: "low", label: "low" }, { value: "high", label: "high" }])
    serviceTierChoices(launch, { provider: "codex", model: "gpt-0-demo" })

    assert.equal(findCalls, 0)
  } finally {
    Array.prototype.map = originalMap
    Array.prototype.find = originalFind
  }
})
