// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { projectEnvironmentResource } from "./remembered-environment.js"

test("projectEnvironmentResource.sanitize validates remembered environments without every/map/includes allocations", () => {
  const valid = {
    projectId: "proj-1",
    exists: true,
    revision: 3,
    variables: "FOO=bar\n",
    setup: { script: "pnpm install" },
    setupState: { state: "ok", operationId: "op-1", endedAtMs: 1234 },
    secrets: [
      { name: "STRIPE_KEY", presence: "present", extraLeak: "never-kept" },
      { name: "DB_URL", presence: "missing" },
    ],
    files: [{ path: ".env", presence: "present", sizeBytes: 12 }],
    mcps: [],
    skills: [],
    proposals: [],
    changedAtMs: 1000,
    machineLabel: "mac",
    checkoutPath: "/w",
  }
  const invalid = {
    ...valid,
    secrets: [{ name: "BAD", presence: "bogus" }],
  }

  const origEvery = Array.prototype.every
  const origMap = Array.prototype.map
  const origIncludes = Array.prototype.includes
  let allocCalls = 0
  Array.prototype.every = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origEvery as (...a: unknown[]) => boolean).apply(this, args)
  } as typeof Array.prototype.every
  Array.prototype.map = function (this: unknown[], ...args: unknown[]) {
    if (this === (valid.secrets as unknown) || this === (invalid.secrets as unknown)) allocCalls++
    return (origMap as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.map
  Array.prototype.includes = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origIncludes as (...a: unknown[]) => boolean).apply(this, args)
  } as typeof Array.prototype.includes
  let sanitized: ReturnType<typeof projectEnvironmentResource.sanitize>
  let rejected: ReturnType<typeof projectEnvironmentResource.sanitize>
  try {
    sanitized = projectEnvironmentResource.sanitize(valid)
    rejected = projectEnvironmentResource.sanitize(invalid)
  } finally {
    Array.prototype.every = origEvery
    Array.prototype.map = origMap
    Array.prototype.includes = origIncludes
  }
  assert.ok(sanitized)
  assert.deepEqual(sanitized.secrets, [
    { name: "STRIPE_KEY", presence: "present" },
    { name: "DB_URL", presence: "missing" },
  ])
  assert.equal(rejected, undefined)
  assert.equal(allocCalls, 0)
})
