// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { ClientStorage, ClientStorageKey } from "../platform/client-storage.js"
import { recoverCreationDrafts, rememberCreationDraft } from "./creation-drafts.js"
import { savePromptDraft } from "./drafts.js"

test("recoverCreationDrafts reads each draft once and retires ids in O(N) via Set", () => {
  const backing = new Map<string, string>()
  let reads = 0
  const storage: ClientStorage = {
    read<T>(key: ClientStorageKey<T>): T | undefined {
      reads += 1
      const raw = backing.get(key.name)
      return raw === undefined ? undefined : key.parse(raw)
    },
    write<T>(key: ClientStorageKey<T>, value: T) {
      backing.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }

  const principal = "person-1"
  const N = 40
  for (let i = 0; i < N; i += 1) {
    const id = JSON.stringify([null, "creatingRoom", `n-${i}`])
    rememberCreationDraft(storage, principal, id)
    if (i % 2 === 0) {
      savePromptDraft(storage, principal, id, { text: `draft ${i}`, attachments: [] })
    }
  }

  reads = 0
  let includesCalls = 0
  const origIncludes = Array.prototype.includes
  Array.prototype.includes = function <T>(this: T[], item: T, from?: number): boolean {
    includesCalls += 1
    return origIncludes.call(this, item, from)
  }
  let result: ReturnType<typeof recoverCreationDrafts>
  try {
    result = recoverCreationDrafts(storage, principal)
  } finally {
    Array.prototype.includes = origIncludes
  }

  assert.equal(result.saved, true)
  assert.equal(result.recovered, N / 2)
  // Each creation draft should be read once (not twice: ~N + 4 vs 2*N + 4 on origin/main)
  assert.ok(reads <= N + 5, `expected <= ${N + 5} storage reads (each draft read once), got ${reads}`)
  assert.equal(includesCalls, 0, `expected 0 Array.prototype.includes scans while retiring ids, got ${includesCalls}`)
})
