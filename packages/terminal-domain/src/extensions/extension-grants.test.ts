// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { activeHomeProxyGrantNeedsConfirmation } from "./extension-grant-confirmation.js"
import { extensionGrantKey, grantsForKind, hasExtensionGrant, readAgentExtensionGrants } from "./extension-grants.js"

test("an agent's extension grants are read from the kernel record and malformed entries are dropped", () => {
  const grants = readAgentExtensionGrants({
    extension_grants: [
      { kind: "mcp", name: "github", environment: "dev", credential: " ", max_safety: "read" },
      { kind: "skill", name: "review" },
      { kind: "plugin", name: "x" },
      "mcp",
      { kind: "script", name: "deploy" },
    ],
  })
  assert.deepEqual(grants, [
    { kind: "mcp", name: "github", environment: "dev", credential: null, max_safety: "read" },
    { kind: "script", name: "deploy", environment: null, credential: null, max_safety: null },
  ])
  assert.deepEqual(readAgentExtensionGrants(null), [])
  assert.deepEqual(readAgentExtensionGrants({ extension_grants: "mcp" }), [])
  assert.deepEqual(grantsForKind(grants, "mcp"), ["github"])
  assert.equal(extensionGrantKey(grants[1]!), "script:deploy")
  assert.equal(hasExtensionGrant(grants, "script", "deploy"), true)
  assert.equal(hasExtensionGrant(grants, "script", "github"), false)
})

test("granting an extension to a remote agent asks for confirmation", () => {
  const remote = { kind: "home_proxy" }
  assert.equal(activeHomeProxyGrantNeedsConfirmation("mcp", "grant", remote), true)
  assert.equal(activeHomeProxyGrantNeedsConfirmation("mcp", "revoke", remote), false)
  assert.equal(activeHomeProxyGrantNeedsConfirmation("mcp", "grant", { kind: "local" }), false)
  assert.equal(activeHomeProxyGrantNeedsConfirmation("mcp", "grant", null), false)
})
