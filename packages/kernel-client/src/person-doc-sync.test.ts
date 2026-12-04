import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import test from "node:test"

import {
  PERSON_DOC_RESOURCE,
  readPersonDocSynced,
  syncPersonDocRequest,
  validatePersonDocEntry,
  type PersonDocEntry,
} from "./index.js"

// The kernel's pinned wire shape (its test checks the same bytes by SHA-256).
const fixture = JSON.parse(
  await readFile(
    new URL("../../../apps/kernel/src/local/api/tests/protocol_shapes/person-doc-1024.json", import.meta.url),
    "utf8",
  ),
) as {
  readonly requests: readonly { readonly SyncPersonDoc: { readonly after: number; readonly entries: readonly unknown[] } }[]
  readonly responses: readonly { readonly PersonDocSynced: unknown }[]
  readonly resource: { readonly resource: string }
}

test("a sync request is the kernel's SyncPersonDoc shape", () => {
  for (const { SyncPersonDoc: wire } of fixture.requests) {
    const entries = wire.entries.map(input => {
      const checked = validatePersonDocEntry(input)
      assert.ok(checked.ok)
      return checked.entry as PersonDocEntry
    })
    assert.deepEqual(syncPersonDocRequest(wire.after, entries), { SyncPersonDoc: wire })
  }
  assert.equal(fixture.resource.resource, PERSON_DOC_RESOURCE)
})

test("a sync answer is read with every entry checked", () => {
  const [first, empty] = fixture.responses.map(({ PersonDocSynced }) => readPersonDocSynced(PersonDocSynced))
  assert.equal(first?.sequence, 9)
  assert.equal(first?.entries[0]?.path, "appearance.active")
  assert.deepEqual(empty, { entries: [], sequence: 0 })
  assert.throws(
    () => readPersonDocSynced({ entries: [{ op: "set", path: "themes.x.colour" }], sequence: 1 }),
    /entry 0 refused \(shape\)/,
  )
  assert.throws(() => readPersonDocSynced({ entries: [], sequence: -1 }), /sequence/)
})
