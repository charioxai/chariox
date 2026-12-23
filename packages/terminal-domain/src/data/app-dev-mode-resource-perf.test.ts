// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { appDevModeResource, appInstallationsResource } from "./app-dev-mode-resource.js"

test("app-dev-mode-resource avoids filter, map, flatMap, and Object.keys allocations during sanitization", () => {
  const originalFilter = Array.prototype.filter
  const originalMap = Array.prototype.map
  const originalFlatMap = Array.prototype.flatMap
  const originalKeys = Object.keys

  let filterCalls = 0
  let mapCalls = 0
  let flatMapCalls = 0
  let keysCalls = 0

  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter
  Array.prototype.map = function (this: unknown[], ...args: Parameters<typeof originalMap>) {
    mapCalls += 1
    return originalMap.apply(this, args)
  } as typeof Array.prototype.map
  Array.prototype.flatMap = function (this: unknown[], ...args: Parameters<typeof originalFlatMap>) {
    flatMapCalls += 1
    return originalFlatMap.apply(this, args)
  } as typeof Array.prototype.flatMap
  Object.keys = function (obj: object) {
    keysCalls += 1
    return originalKeys.call(Object, obj)
  } as typeof Object.keys

  try {
    const fromArray = appInstallationsResource.sanitize([
      { installationId: "inst-1", appId: "app-1", channel: "dev", devRoomId: "room-1", generation: "g1", hasActiveRelease: true, dataKept: false },
      { installationId: "", appId: "bad" },
    ])
    assert.equal(fromArray?.length, 1)
    assert.equal(fromArray?.[0]?.installationId, "inst-1")

    const fromEnvelope = appInstallationsResource.sanitize({
      installations: [
        { installation_id: "inst-2", app_id: "app-2", channel: "release", generation: "g2", active_release: { id: "r1" }, data_kept: true },
        { installation_id: "broken" },
      ],
    })
    assert.equal(fromEnvelope?.length, 1)
    assert.equal(fromEnvelope?.[0]?.hasActiveRelease, true)
    assert.equal(fromEnvelope?.[0]?.dataKept, true)

    const manyErrors: unknown[] = []
    for (let i = 0; i < 40; i += 1) manyErrors.push(`err-${i}`)
    manyErrors.push(123)

    const devMode = appDevModeResource.sanitize({
      enabled: true,
      mode: "local",
      directory: "/tmp/app",
      activeInstallationId: "inst-1",
      activeGeneration: "g1",
      bySource: { dev_push: { installationId: "inst-1", generation: "g1", appId: "app-1" } },
      pendingOperation: { requestId: "req-1", kind: "dev_push", source: "dev_push", directory: "/tmp/app", prevGeneration: null, appId: "app-1" },
      pushStatus: "ready",
      lastRequestId: "req-1",
      buildErrors: manyErrors,
      inspector: {
        installationId: "inst-1",
        generation: "g1",
        development: true,
        tools: [{ name: "ping", description: "Ping", idempotent: true }],
        uiActions: [{ name: "open", effect: "read" }],
        idempotentTools: ["ping", "", 7],
        snapshot: null,
        changeCursor: "c1",
        recentEvents: [{ id: "e1", kind: "push", summary: "Built", atMs: 100 }],
      },
    })
    assert.ok(devMode)
    assert.equal(devMode.buildErrors.length, 32)
    assert.deepEqual(devMode.inspector?.idempotentTools, ["ping"])
    assert.equal(devMode.bySource?.dev_push?.installationId, "inst-1")

    assert.equal(filterCalls, 0)
    assert.equal(mapCalls, 0)
    assert.equal(flatMapCalls, 0)
    assert.equal(keysCalls, 0)
  } finally {
    Array.prototype.filter = originalFilter
    Array.prototype.map = originalMap
    Array.prototype.flatMap = originalFlatMap
    Object.keys = originalKeys
  }
})
