// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { filterVaultEntries, type VaultEntry } from "./entries.js"

test("filterVaultEntries matches fields directly without allocating per-entry search arrays", () => {
  const entries: VaultEntry[] = Array.from({ length: 100 }, (_, i) => ({
    id: `cred-${i}`,
    name: `Secret ${i}`,
    kind: "API key",
    hosts: [`api-${i}.example.com`],
    uses: ["http_header"],
    ownerCreated: true,
    usage: "Header auth",
    commandVariable: null,
    editableUse: null,
    paymentCard: null,
    vaultKey: `k-${i}`,
    creator: "You",
    provider: null,
    roomId: null,
    createdAt: 1000,
    updatedAt: 1000,
  }))

  let someCalls = 0
  const origSome = Array.prototype.some
  Array.prototype.some = function <T>(this: T[], predicate: (value: T, index: number, array: T[]) => unknown, thisArg?: unknown): boolean {
    someCalls += 1
    return origSome.call(this, predicate, thisArg)
  }
  try {
    assert.equal(filterVaultEntries(entries, "nonexistent-xyz", "").length, 0)
    assert.equal(filterVaultEntries(entries, "api-42.example.com", "http_header").length, 1)
    assert.equal(filterVaultEntries(entries, "Secret 77", "").length, 1)
    assert.equal(filterVaultEntries(entries, "Header auth", "http_header").length, 100)
  } finally {
    Array.prototype.some = origSome
  }
  assert.equal(someCalls, 0, `expected 0 Array.prototype.some calls on temporary per-entry arrays, got ${someCalls}`)
})
