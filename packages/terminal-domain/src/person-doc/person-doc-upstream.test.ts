// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"

import { personDocAssetHashes, personDocHash, resolvePersonDoc, validatePersonDocEntry, type PersonDocEntry } from "@chariox/kernel-client/person-doc"

const repo = join(dirname(fileURLToPath(import.meta.url)), "../../../..")
const vectors = join(repo, "fixtures/person-doc/merge-vectors.json")

test("the shared client resolves the kernel merge vectors in both orders", async () => {
  const { merges } = JSON.parse(readFileSync(vectors, "utf8")) as { readonly merges: readonly { readonly name: string; readonly entries: readonly unknown[]; readonly expected: unknown; readonly hash: string; readonly assets: readonly string[] }[] }
  assert.ok(merges.length > 0)
  for (const merge of merges) {
    const entries = merge.entries.map(input => { const checked = validatePersonDocEntry(input); assert.ok(checked.ok, merge.name); return checked.entry as PersonDocEntry })
    for (const order of [entries, [...entries].reverse()]) {
      assert.deepEqual(resolvePersonDoc(order), merge.expected, merge.name)
      assert.equal(await personDocHash(order), merge.hash, merge.name)
      assert.deepEqual(personDocAssetHashes(resolvePersonDoc(order)), merge.assets, merge.name)
    }
  }
})
