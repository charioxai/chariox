// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { grantsForKind, hasExtensionGrant, readAgentExtensionGrants } from "./extension-grants.js"

test("extension grant readers avoid flatMap/filter/map/some allocations", () => {
  const agent = {
    extension_grants: [
      { kind: "mcp", name: "github", environment: "dev", credential: " ", max_safety: "read" },
      { kind: "skill", name: "review" },
      { kind: "script", name: "deploy" },
      { kind: "mcp", name: "linear", environment: null, credential: "cred-1", max_safety: "write" },
    ],
  }

  const origFlatMap = Array.prototype.flatMap
  const origFilter = Array.prototype.filter
  const origMap = Array.prototype.map
  const origSome = Array.prototype.some
  let allocCalls = 0
  Array.prototype.flatMap = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origFlatMap as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.flatMap
  Array.prototype.filter = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origFilter as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.filter
  Array.prototype.map = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origMap as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.map
  Array.prototype.some = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origSome as (...a: unknown[]) => boolean).apply(this, args)
  } as typeof Array.prototype.some
  let grants: ReturnType<typeof readAgentExtensionGrants> = []
  let mcpNames: string[] = []
  let hasDeploy = false
  let hasMissing = true
  try {
    grants = readAgentExtensionGrants(agent)
    mcpNames = grantsForKind(grants, "mcp")
    hasDeploy = hasExtensionGrant(grants, "script", "deploy")
    hasMissing = hasExtensionGrant(grants, "app", "other")
  } finally {
    Array.prototype.flatMap = origFlatMap
    Array.prototype.filter = origFilter
    Array.prototype.map = origMap
    Array.prototype.some = origSome
  }
  assert.equal(grants.length, 3)
  assert.deepEqual(mcpNames, ["github", "linear"])
  assert.equal(hasDeploy, true)
  assert.equal(hasMissing, false)
  assert.equal(allocCalls, 0)
})
