// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelLink } from "../platform/kernel-link.js"
import { recordedKernelReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import type { KernelLaunch } from "./launch-store.js"
import { startLaunchReader } from "./launch-reader.js"

test("startLaunchReader caches parsed accountCatalogs scope keys across warm() and compares catalog revisions without JSON.stringify", async () => {
  const revisions = {
    provider_accounts: "a1",
    provider_catalog: "c1",
    provider_commands: "p1",
    terminal_commands: "t1",
  }
  let launch: KernelLaunch = {
    target: null,
    defaults: null,
    catalog: {
      catalog: { providers: [] },
      accounts: [],
      revisions,
      providers: [{ id: "codex", label: "Codex", command: "codex" }],
    },
    accountCatalogs: {
      '["codex","acct-1"]': {
        catalog: { providers: [] },
        accounts: [],
        revisions,
      },
      '["claude","acct-2"]': {
        catalog: { providers: [] },
        accounts: [],
        revisions,
      },
    },
    accountCatalogProblems: {},
    worktrees: null,
    workspaceWorktrees: {},
    workspaceWorktreeProblems: {},
  } as unknown as KernelLaunch

  const link = {
    status: () => ({ state: "ready", protocol: 1024 }),
    send: async (request: Record<string, unknown>) => {
      if ("GetUserConfig" in request) return { UserConfig: {} }
      if ("GetClientCatalogSnapshot" in request) {
        const reply = recordedKernelReply("client-catalog-snapshot")
        Object.assign(reply.ClientCatalogSnapshot, {
          revisions,
          provider_catalog: { providers: [] },
          provider_accounts: [],
          provider_commands: [],
        })
        return reply
      }
      return {}
    },
  } as unknown as KernelLink

  const reader = startLaunchReader({
    link,
    now: () => 1_000,
    random: () => 0,
    schedule: () => () => {},
    freshMs: 60_000,
    current: () => launch,
    update: patch => { launch = { ...launch, ...patch } },
    live: () => true,
  })

  // First warm populates scopes and runs initial catalog read.
  reader.warm()
  await new Promise(resolve => setTimeout(resolve, 10))

  const originalParse = JSON.parse
  const originalStringify = JSON.stringify
  let parseCalls = 0
  let stringifyCalls = 0

  JSON.parse = ((...args: Parameters<typeof JSON.parse>) => {
    parseCalls += 1
    return originalParse(...args)
  }) as typeof JSON.parse
  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCalls += 1
    return originalStringify(...args)
  }) as typeof JSON.stringify

  try {
    // Subsequent warm() calls must not re-parse already known accountCatalogs keys.
    for (let i = 0; i < 5; i += 1) {
      reader.warm()
    }
    assert.equal(parseCalls, 0)

    // Re-reading catalog after client_catalog_changed must compare revisions without JSON.stringify.
    reader.hear({ event: "client_catalog_changed" })
    await new Promise(resolve => setTimeout(resolve, 10))
    assert.equal(stringifyCalls, 0)
  } finally {
    JSON.parse = originalParse
    JSON.stringify = originalStringify
  }
})
