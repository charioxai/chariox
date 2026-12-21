// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { appInstallAccounts, appInstallFromWire, appInstallSummary } from "./app-install.js"

test("appInstallSummary and appInstallAccounts avoid filter/map allocations", () => {
  const install = appInstallFromWire({
    request_id: "install-perf-1",
    operation: "update",
    review: {
      appId: "dev.acme.notes",
      version: "2.0.0",
      publisherName: "Acme Tools",
      capabilities: {
        network: [
          {
            origin: "https://api.acme.example",
            methods: ["GET", "POST"],
            credential: "acme",
            routes: [
              { method: "GET", path: "/notes", safety: "read" },
              { method: "POST", path: "/notes", safety: "write" },
            ],
          },
        ],
        clipboard: ["write", "read"],
        externalFiles: ["user_selected"],
        workflows: ["read", "activate"],
        agents: ["select"],
        connections: [{ generator: "dev.chariox.slack", actions: ["post", "list"] }],
      },
    },
  })!

  const origFilter = Array.prototype.filter
  const origMap = Array.prototype.map
  let allocCalls = 0
  Array.prototype.filter = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origFilter as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.filter
  Array.prototype.map = function (this: unknown[], ...args: unknown[]) {
    allocCalls++
    return (origMap as (...a: unknown[]) => unknown[]).apply(this, args)
  } as typeof Array.prototype.map
  let summary: ReturnType<typeof appInstallSummary>
  let accounts: ReturnType<typeof appInstallAccounts>
  try {
    summary = appInstallSummary(install)
    accounts = appInstallAccounts(install)
  } finally {
    Array.prototype.filter = origFilter
    Array.prototype.map = origMap
  }
  assert.equal(summary.heading, "Update dev.acme.notes")
  assert.equal(summary.detail, "Version 2.0.0 · Published by Acme Tools")
  assert.equal(accounts.length, 1)
  assert.equal(accounts[0]?.allow, "write")
  assert.ok(summary.access.includes('Allow your api.acme.example account up to "write"'))
  assert.equal(allocCalls, 0)
})
