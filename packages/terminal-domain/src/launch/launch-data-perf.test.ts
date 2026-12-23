// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { recordedKernelReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { launchCatalogScopeKey, readCatalogReply, readWorktreesReply } from "./launch-data.js"

test("launch-data avoids Array.every allocations in readCatalogReply and preserves scope keys and worktree parsing", () => {
  const validReply = recordedKernelReply("client-catalog-snapshot")
  Object.assign(validReply.ClientCatalogSnapshot.snapshot, {
    revisions: {
      provider_accounts: "r1",
      provider_catalog: "r2",
      provider_commands: "r3",
      terminal_commands: "r4",
    },
    provider_catalog: { all: [], connected: [], default: {} },
    provider_accounts: [],
    provider_commands: undefined,
  })
  const invalidReply = recordedKernelReply("client-catalog-snapshot")
  Object.assign(invalidReply.ClientCatalogSnapshot.snapshot, {
    revisions: {
      provider_accounts: "r1",
      provider_catalog: "",
      provider_commands: "r3",
      terminal_commands: "r4",
    },
    provider_catalog: { all: [], connected: [], default: {} },
    provider_commands: undefined,
  })

  const originalEvery = Array.prototype.every
  let everyCalls = 0
  Array.prototype.every = function (this: unknown[], ...args: Parameters<typeof originalEvery>) {
    everyCalls += 1
    return originalEvery.apply(this, args)
  } as typeof Array.prototype.every

  try {
    assert.equal(launchCatalogScopeKey({ provider: "codex", account: "default" }), '["codex","default"]')
    assert.equal(launchCatalogScopeKey({ provider: "codex", account: "default", workerKernelId: "w1" }), '["codex","default","w1"]')

    const catalog = readCatalogReply(validReply, null)
    assert.ok(catalog)
    assert.equal(catalog.revisions?.provider_catalog, "r2")

    assert.equal(readCatalogReply(invalidReply, null), null)

    const worktrees = readWorktreesReply({
      WorkspaceWorktreesListed: {
        workspace_id: "ws-1",
        workspace_empty: false,
        worktrees: [{ path: "/repo", branch: "main", label: "Main", current: true }],
      },
    }, "fallback")
    assert.deepEqual(worktrees, {
      workspaceId: "ws-1",
      empty: false,
      list: [{ path: "/repo", branch: "main", label: "Main", current: true }],
    })

    assert.equal(everyCalls, 0)
  } finally {
    Array.prototype.every = originalEvery
  }
})
