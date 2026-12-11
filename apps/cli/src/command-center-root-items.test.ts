import { registerKernelProviders, testProviderCommandCatalogs } from "./kernel-provider-registry.fixture.js"
import assert from "node:assert/strict"
import test from "node:test"

import { buildCommandCenterRootItems } from "./command-center-root-items.js"
import { loadCommandCenterTestCatalog } from "./command-center-test-catalog.js"


const commandTree = loadCommandCenterTestCatalog()

test("command center root items include static groups, misc commands, and focused provider namespace", () => {
  const catalogs = registerKernelProviders()
  catalogs.codex = {
    ...catalogs.codex!,
    commands: [{
      id: "resume",
      name: "resume",
      description: "Resume the focused provider turn",
      value: "resume ",
    }],
  }

  const items = buildCommandCenterRootItems({
    commandTree,
    focusedProvider: "codex",
    providerCommandCatalogs: catalogs,
  })

  assert.equal(items.some((item) => item.kind === "group" && item.value === "/provider "), true)
  assert.equal(items.some((item) => item.kind === "group" && item.id === "app"), true)
  assert.equal(items.some((item) => item.kind === "group" && item.value === "/codex "), true)
  assert.equal(items.some((item) => item.kind === "group" && item.value === "/loop "), true)
  assert.equal(items.some((item) => item.kind === "group" && item.value === "/goal "), true)
  assert.equal(items.some((item) => item.kind === "command" && item.value === "/exit"), true)
  assert.equal(items.find((item) => item.value === "/codex ")?.searchAliases?.includes("resume"), true)
})
