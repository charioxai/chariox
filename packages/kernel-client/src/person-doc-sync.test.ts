import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import test from "node:test"

import {
  PERSON_DOC_RESOURCE,
  readPersonDocResource,
  readPersonDocSynced,
  syncPersonDocRequest,
  validatePersonDocEntry,
  type PersonDocEntry,
} from "./index.js"

// The kernel's pinned wire shape (its test checks the same bytes by SHA-256).
const fixture = JSON.parse(
  await readFile(
    new URL("../../../apps/kernel/base/src/local/api/tests/protocol_shapes/person-doc-1026.json", import.meta.url),
    "utf8",
  ),
) as {
  readonly requests: readonly { readonly SyncPersonDoc: { readonly after: number; readonly entries: readonly unknown[] } }[]
  readonly responses: readonly { readonly PersonDocSynced: unknown }[]
  readonly resources: readonly { readonly resource: string; readonly data: unknown }[]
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
  for (const { resource } of fixture.resources) assert.equal(resource, PERSON_DOC_RESOURCE)
})

test("a sync answer is read with every entry checked", () => {
  const [first, empty] = fixture.responses.map(({ PersonDocSynced }) => readPersonDocSynced(PersonDocSynced))
  assert.equal(first?.sequence, 9)
  assert.equal(first?.entries[0]?.path, "appearance.active")
  assert.deepEqual(empty, { entries: [], sequence: 0, missing: [] })
  assert.throws(
    () => readPersonDocSynced({ entries: [{ op: "set", path: "themes.x.colour" }], sequence: 1, missing: [] }),
    /entry 0 refused \(shape\)/,
  )
  assert.throws(() => readPersonDocSynced({ entries: [], sequence: -1, missing: [] }), /sequence/)
  assert.throws(() => readPersonDocSynced({ entries: [], sequence: 1 }), /missing/)
  assert.throws(() => readPersonDocSynced({ entries: [], sequence: 1, missing: ["background.avif"] }), /missing/)
})

test("the person_doc resource is read with its preview checked", () => {
  const [plain, previewed] = fixture.resources.map(({ data }) => readPersonDocResource(data))
  assert.deepEqual(plain, { sequence: 9, preview: null })
  assert.deepEqual(previewed?.preview, { tokens: { accent: "#ff0000", "pane-keyword": "#123456" }, seconds: 20, ends_at_ms: 1764806520000, by: "designer" })
  assert.throws(() => readPersonDocResource({ sequence: 1 }), /preview/)
  assert.throws(() => readPersonDocResource({ sequence: 1, preview: { tokens: { accent: 1 }, seconds: 2, ends_at_ms: 3, by: "a" } }), /tokens/)
  assert.throws(() => readPersonDocResource({ sequence: "1", preview: null }), /sequence/)
  assert.throws(() => readPersonDocResource([]), /object/)
  assert.throws(() => readPersonDocResource({ sequence: 1, preview: [] }), /preview/)
  assert.throws(() => readPersonDocSynced([]), /object/)
})
