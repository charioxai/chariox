import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import test from "node:test"

import {
  PERSON_ASSET_CHUNK_BYTES,
  PERSON_ASSET_ERRORS,
  PERSON_ASSET_MAX_BYTES,
  PERSON_ASSETS_MAX_TOTAL_BYTES,
  personDocAssetHashes,
  readPersonAssetChunk,
  readPersonAssetRequest,
  readPersonAssetWritten,
  readPersonDocSynced,
  resolvePersonDoc,
  validatePersonDocEntry,
  writePersonAssetRequest,
  type PersonDocEntry,
} from "./index.js"

// The kernel's pinned wire shape (its test checks the same bytes by SHA-256).
const fixture = JSON.parse(
  await readFile(
    new URL("../../../apps/kernel/base/src/local/api/tests/protocol_shapes/person-assets-1031.json", import.meta.url),
    "utf8",
  ),
) as {
  readonly limits: unknown
  readonly errors: readonly string[]
  readonly requests: readonly Record<string, Record<string, unknown>>[]
  readonly responses: readonly Record<string, unknown>[]
}

test("the limits and error codes are the kernel's", () => {
  assert.equal(PERSON_ASSET_CHUNK_BYTES, 512 * 1024)
  assert.deepEqual(fixture.limits, {
    file_max_bytes: PERSON_ASSET_MAX_BYTES,
    total_max_bytes: PERSON_ASSETS_MAX_TOTAL_BYTES,
    chunk_bytes: PERSON_ASSET_CHUNK_BYTES,
  })
  assert.deepEqual(fixture.errors, ["not_owner", ...Object.values(PERSON_ASSET_ERRORS)])
})

test("asset requests are the kernel's ReadPersonAsset and WritePersonAsset shapes", () => {
  const [sync, read, ...writes] = fixture.requests
  assert.deepEqual(readPersonAssetRequest(read?.ReadPersonAsset?.sha256 as string, 0), read)
  for (const write of writes) {
    const { sha256, size, offset, data_base64: data } = write.WritePersonAsset as Record<string, unknown>
    assert.deepEqual(writePersonAssetRequest(sha256 as string, size as number, offset as number, data as string), write)
  }
  // The theme's image token and files are asset references; the kernel lacks the three it names as missing.
  const entries = (sync?.SyncPersonDoc?.entries as unknown[]).map(input => {
    const checked = validatePersonDocEntry(input)
    assert.ok(checked.ok, checked.ok ? "" : checked.reason)
    return checked.entry as PersonDocEntry
  })
  const referred = personDocAssetHashes(resolvePersonDoc(entries))
  const synced = readPersonDocSynced(fixture.responses[0]?.PersonDocSynced)
  assert.equal(referred.length, 4)
  assert.ok(synced.missing.every(hash => referred.includes(hash)))
})

test("asset answers are read with their fields checked", () => {
  const [, chunk, written, partial] = fixture.responses
  const read = readPersonAssetChunk(chunk?.PersonAssetChunk)
  assert.equal(Buffer.from(read.dataBase64, "base64").length, read.size)
  assert.equal(read.eof, true)
  assert.deepEqual(readPersonAssetWritten(written?.PersonAssetWritten), {
    sha256: read.sha256,
    received: read.size,
    complete: true,
  })
  assert.equal(readPersonAssetWritten(partial?.PersonAssetWritten).complete, false)
  assert.throws(() => readPersonAssetWritten({ sha256: "harbour.avif", received: 1, complete: true }), /sha256/)
  assert.throws(() => readPersonAssetChunk({ sha256: read.sha256, offset: -1, data_base64: "", size: 1, eof: true }), /offset/)
  assert.throws(() => readPersonAssetChunk([]), /object/)
  assert.throws(() => readPersonAssetChunk({ sha256: read.sha256, offset: 2, data_base64: "", size: 1, eof: true }), /offset/)
  assert.throws(() => readPersonAssetChunk({ sha256: read.sha256, offset: 0, data_base64: "", size: PERSON_ASSET_MAX_BYTES + 1, eof: false }), /size/)
  assert.throws(() => readPersonAssetWritten([]), /object/)
  assert.throws(() => readPersonAssetWritten({ sha256: read.sha256, received: PERSON_ASSET_MAX_BYTES + 1, complete: false }), /received/)
})
