import { testProviderCommandCatalogs } from "./kernel-provider-registry.fixture.js"
import assert from "node:assert/strict"
import test from "node:test"

import { buildScopedCommandCenterItems } from "./command-center-scoped-items.js"
import { loadCommandCenterTestCatalog } from "./command-center-test-catalog.js"


const commandTree = loadCommandCenterTestCatalog()

const context = {
  commandTree,
  focusedProvider: "opencode" as const,
  providerCommandCatalogs: testProviderCommandCatalogs(),
}

test("command center scoped items keep the scoped parent visible while filtering children", () => {
  const items = buildScopedCommandCenterItems("/agent sp", context) ?? []

  assert.equal(items.some((item) => item.kind === "group" && item.value === "/agent "), true)
  assert.equal(items[0]?.value, "/agent spawn")
})

test("command center scoped items close exact trailing-space leaf commands", () => {
  assert.deepEqual(buildScopedCommandCenterItems("/agent delete ", context), [])
})

test("command center scoped items open misc children", () => {
  const items = buildScopedCommandCenterItems("/misc ", context) ?? []

  assert.equal(items[0]?.kind, "group")
  assert.equal(items[0]?.value, "/misc ")
  assert.deepEqual(items.slice(1).map((item) => item.value), [
    "/attach ",
    "/stop",
    "/waiting",
    "/exit",
  ])
})

test("command center scoped items open misc children without trailing space", () => {
  const items = buildScopedCommandCenterItems("/misc", context) ?? []

  assert.equal(items[0]?.kind, "group")
  assert.equal(items[0]?.value, "/misc ")
  assert.deepEqual(items.slice(1).map((item) => item.value), [
    "/attach ",
    "/stop",
    "/waiting",
    "/exit",
  ])
})

test("command center scoped items ignore inputs outside known scopes", () => {
  assert.equal(buildScopedCommandCenterItems("/unknown", context), null)
})
