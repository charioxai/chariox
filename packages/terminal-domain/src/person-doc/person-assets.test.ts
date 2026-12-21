// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import test from "node:test"

import { PERSON_ASSET_CHUNK_BYTES, PERSON_ASSET_MAX_BYTES, type PersonAssetReference, type PersonDocEntry } from "@chariox/kernel-client/person-doc"

import { createDataStore } from "../data/store.js"
import { manualTime } from "../data/test-support.js"
import type { KernelId } from "../platform/kernel-link.js"
import { memoryPersonAssetStore, type PersonAssetStore } from "../platform/person-asset-store.js"
import { memoryPersonDocPersistence } from "../platform/person-doc-persistence.js"
import { readPersonAssetFrom } from "./person-asset-moves.js"
import { editPauseMs } from "./person-doc-carrier.js"
import { startPersonDocClient } from "./person-doc-client.js"
import { FakePersonDocKernel, fakePersonDocKernels } from "./fake-person-doc-kernel.testing.js"
import { personDocResource } from "./person-doc-resource.js"

const id = (value: string) => value as KernelId
const chunk = PERSON_ASSET_CHUNK_BYTES
let replicas = 0
const nextReplica = () => (++replicas).toString(16).padStart(16, "0")
const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex")
/** A file of `size` bytes whose content depends on `seed`. */
const file = (size: number, seed = 1) => Uint8Array.from({ length: size }, (_, index) => (index * 31 + seed) % 251)
const PNG_HEADER = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]
const AVIF_HEADER = [0x00, 0x00, 0x00, 0x18, 0x66, 0x74, 0x79, 0x70, 0x61, 0x76, 0x69, 0x66, 0x00, 0x00, 0x00, 0x00, 0x6d, 0x69, 0x66, 0x31, 0x61, 0x76, 0x69, 0x66]
const WOFF2_HEADER = [0x77, 0x4f, 0x46, 0x32]
const assetFile = (header: readonly number[], size: number, seed = 1) => {
  const bytes = file(size, seed)
  bytes.set(header, 0)
  return bytes
}

/** The real clock's tasks (hashing runs off the main thread) and the promises after them, until `done` holds (10 s at most). */
async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done() && Date.now() < deadline) await new Promise(resolve => setImmediate(resolve))
  assert.ok(done(), what)
}
const idle = async () => { for (let i = 0; i < 60; i++) await new Promise(resolve => setImmediate(resolve)) }

function device(time: ReturnType<typeof manualTime>, kernels: readonly FakePersonDocKernel[], store: PersonAssetStore = memoryPersonAssetStore(), principal = "person-1") {
  const data = createDataStore({ principal, persistence: null })
  const reports: string[] = []
  const urls = new Map<string, Blob>()
  const revoked: string[] = []
  const links = fakePersonDocKernels(kernels)
  const client = startPersonDocClient({
    data, resource: personDocResource, persistence: memoryPersonDocPersistence(), kernels: links.port, replica: nextReplica, now: time.now, schedule: time.schedule,
    report: message => reports.push(message), assets: store,
    objectUrls: { create: blob => { const url = `blob:test/${urls.size + 1}`; urls.set(url, blob); return url }, revoke: url => { revoked.push(url) } },
  })
  return { client, data, reports, store, links, urls, revoked }
}

/** The desktop's background image of the nord theme is `reference`, as the editor writes it. */
const backgroundPath = "appearance.overrides.nord.background-image"

const entriesOf = (reference: PersonAssetReference, ms: number): PersonDocEntry[] => [
  { path: backgroundPath, op: "set", value: reference as never, stamp: { ms, n: 0, r: "abcdefabcdefabcd" }, by: "painter" },
]

async function setTheme(client: ReturnType<typeof device>["client"], time: ReturnType<typeof manualTime>, reference: PersonAssetReference) {
  await client.set([{ path: backgroundPath, value: reference as never }])
  await idle()
  time.advance(editPauseMs)
}

test("B3 a file put on this client is uploaded in protocol chunks to every kernel that names it missing after a sync", async () => {
  assert.equal(chunk, 512 * 1024, "512 KiB chunks fit under the relay request and reply bounds")
  const time = manualTime()
  const own = new FakePersonDocKernel(id("own")), laptop = new FakePersonDocKernel(id("laptop"))
  const client = device(time, [own, laptop])
  await idle()
  const bytes = assetFile(AVIF_HEADER, 2 * chunk + 300)
  const put = await client.client.assets.put(new Blob([bytes]), "image/avif")
  assert.ok(put.ok, put.ok ? "" : put.message)
  assert.deepEqual(put.reference, { sha256: sha256(bytes), size: bytes.length, type: "image/avif" })
  assert.equal(own.assetRequests.length, 0, "a file put is only stored: it moves once the document refers to it")
  await setTheme(client.client, time, put.reference)
  for (const kernel of [own, laptop]) {
    await until(() => kernel.files.has(put.reference.sha256), `${kernel.kernelId} holds the file`)
    assert.deepEqual(kernel.assetRequests, [0, chunk, 2 * chunk].map(offset => `write ${put.reference.sha256} ${offset}`))
    assert.deepEqual(kernel.missing(), [])
  }
  assert.ok(Buffer.from(own.files.get(put.reference.sha256)!).equals(bytes))
})

test("B3 an interrupted upload continues at the bytes the kernel has: the first chunk again, then from `received`", async () => {
  const time = manualTime()
  const own = new FakePersonDocKernel(id("own"))
  const bytes = file(3 * chunk + 5, 7)
  const hash = sha256(bytes)
  // An earlier page uploaded two chunks before it closed.
  own.partial.set(hash, bytes.slice(0, 2 * chunk))
  const store = memoryPersonAssetStore()
  await store.write("person-1", hash, bytes)
  const client = device(time, [own], store)
  await idle()
  await setTheme(client.client, time, { sha256: hash, size: bytes.length, type: "image/png" })
  await until(() => own.files.has(hash), "the kernel holds the file")
  assert.deepEqual(own.assetRequests, [`write ${hash} 0`, `write ${hash} ${2 * chunk}`, `write ${hash} ${3 * chunk}`])

  // The link drops in the middle of the next upload: the reason is logged and the upload is tried again later, from where the kernel is.
  const second = file(2 * chunk + 1, 9), secondHash = sha256(second)
  await store.write("person-1", secondHash, second)
  own.assetRequests.splice(0)
  const failSecondChunk = own.handle.bind(own)
  let writes = 0
  own.handle = request => {
    if ("WritePersonAsset" in (request as object) && ++writes === 2) throw new Error("Kernel request timed out")
    return failSecondChunk(request)
  }
  await setTheme(client.client, time, { sha256: secondHash, size: second.length, type: "image/png" })
  await until(() => client.reports.some(report => report.includes(secondHash)), "the failure is logged")
  assert.ok(!own.files.has(secondHash))
  time.advance(1_000)
  await until(() => own.files.has(secondHash), "the retry finished the upload")
  assert.deepEqual(own.assetRequests, [`write ${secondHash} 0`, `write ${secondHash} 0`, `write ${secondHash} ${chunk}`, `write ${secondHash} ${2 * chunk}`])
})

test("B3 a file this browser lacks is read from another of the person's kernels into the store, then uploaded; the kernels never talk", async () => {
  const time = manualTime()
  const studio = new FakePersonDocKernel(id("studio")), laptop = new FakePersonDocKernel(id("laptop"))
  const bytes = file(chunk + chunk / 2, 3)
  const reference: PersonAssetReference = { sha256: sha256(bytes), size: bytes.length, type: "image/webp" }
  // An agent on the studio kernel set the theme with a file it holds.
  studio.files.set(reference.sha256, bytes)
  studio.write(entriesOf(reference, time.now() + 1))
  const client = device(time, [studio, laptop])
  await until(() => laptop.files.has(reference.sha256), "the laptop kernel got the file")
  assert.deepEqual(studio.assetRequests, [`read ${reference.sha256} 0`, `read ${reference.sha256} ${chunk}`], "read from studio in chunks, never written back")
  assert.ok(Buffer.from((await client.store.read("person-1", reference.sha256))!).equals(bytes), "this browser keeps it")
  assert.ok(laptop.assetRequests.every(request => request.startsWith("write")), "the laptop kernel, which lacks it, is not read")
})

test("B3 bytes that do not hash to their name are never kept or uploaded: a wrong read is retried, a wrong copy in this browser is dropped and read again", async () => {
  const time = manualTime()
  const studio = new FakePersonDocKernel(id("studio")), laptop = new FakePersonDocKernel(id("laptop"))
  const bytes = file(4096, 5)
  const reference: PersonAssetReference = { sha256: sha256(bytes), size: bytes.length, type: "image/png" }
  studio.files.set(reference.sha256, bytes)
  studio.corrupt = file(4096, 6)
  studio.write(entriesOf(reference, time.now() + 1))
  const store = memoryPersonAssetStore()
  const client = device(time, [studio, laptop], store)
  await until(() => client.reports.some(report => report.includes(`${reference.sha256} was not read from kernel studio`)), "the wrong bytes are logged")
  await idle()
  assert.equal(await store.read("person-1", reference.sha256), undefined, "not kept")
  assert.ok(!laptop.assetRequests.some(request => request.startsWith("write")), "not uploaded")

  // This browser's own copy is wrong (written by a broken page): it is dropped before it is sent, and the file is read again.
  await store.write("person-1", reference.sha256, file(4096, 8))
  studio.corrupt = null
  time.advance(1_000)
  await until(() => laptop.files.has(reference.sha256), "the laptop kernel got the right file")
  assert.ok(client.reports.some(report => report.includes("this browser's copy")))
  assert.deepEqual(laptop.assetRequests, [`write ${reference.sha256} 0`], "the wrong copy was never sent")
  assert.ok(Buffer.from((await store.read("person-1", reference.sha256))!).equals(bytes), "the store holds the right bytes now")
})

test("B3 a kernel that refuses the person's files with not_owner is left alone for the rest of the page", async () => {
  const time = manualTime()
  const own = new FakePersonDocKernel(id("own")), gone = new FakePersonDocKernel(id("gone"))
  gone.assetOwner = false
  const client = device(time, [own, gone])
  await idle()
  const put = await client.client.assets.put(new Blob([assetFile(PNG_HEADER, 1000)]), "image/png")
  assert.ok(put.ok)
  await setTheme(client.client, time, put.reference)
  await until(() => own.files.has(put.reference.sha256), "the person's kernel got the file")
  await idle()
  const syncs = gone.requests.length
  assert.deepEqual(gone.assetRequests, [`write ${put.reference.sha256} 0`])
  await client.client.set([{ path: "appearance.active", value: "nord" }])
  await idle()
  time.advance(editPauseMs)
  time.advance(60_000)
  await idle()
  assert.equal(gone.requests.length, syncs, "no sync either")
  assert.equal(gone.assetRequests.length, 1)
  assert.ok(client.reports.some(report => report.includes("gone") && report.includes("not the person's")))
})

test("B3 put checks the kernel's limits: a file over 64 MiB, an empty one or one that is not an image or a font is refused and not stored", async () => {
  const time = manualTime()
  const store = memoryPersonAssetStore()
  const client = device(time, [], store)
  const tooLarge = await client.client.assets.put(new Blob([new Uint8Array(PERSON_ASSET_MAX_BYTES + 1)]), "image/png")
  assert.deepEqual(tooLarge.ok ? null : tooLarge.reason, "too-large")
  assert.match(tooLarge.ok ? "" : tooLarge.message, /67108865 bytes.*64 MiB/)
  const empty = await client.client.assets.put(new Blob([]), "image/png")
  assert.deepEqual(empty.ok ? null : empty.reason, "empty")
  const text = await client.client.assets.put(new Blob(["hello"]), "text/plain")
  assert.deepEqual(text.ok ? null : text.reason, "type")
  const font = await client.client.assets.put(new Blob([assetFile(WOFF2_HEADER, PERSON_ASSET_CHUNK_BYTES)]), "font/woff2")
  assert.ok(font.ok)
  assert.equal((await store.read("person-1", font.reference.sha256))?.length, PERSON_ASSET_CHUNK_BYTES)
})

test("B3 url gives an object URL from this browser's store, or from a linked kernel that holds the file; one URL per file, revoked on close", async () => {
  const time = manualTime()
  const studio = new FakePersonDocKernel(id("studio"))
  const held = assetFile(PNG_HEADER, 2000, 11), remote = file(3000, 12)
  const remoteReference: PersonAssetReference = { sha256: sha256(remote), size: remote.length, type: "font/woff2" }
  studio.files.set(remoteReference.sha256, remote)
  const client = device(time, [studio])
  await idle()
  const put = await client.client.assets.put(new Blob([held]), "image/png")
  assert.ok(put.ok)
  const local = await client.client.assets.url(put.reference)
  assert.equal(local, "blob:test/1")
  assert.equal(await client.client.assets.url(put.reference), local, "one URL per file")
  assert.equal(client.urls.get(local!)?.type, "image/png")
  assert.equal(studio.assetRequests.length, 0)
  const fetched = await client.client.assets.url(remoteReference)
  assert.ok(fetched)
  assert.ok(Buffer.from(await client.urls.get(fetched)!.arrayBuffer()).equals(remote))
  assert.deepEqual(studio.assetRequests, [`read ${remoteReference.sha256} 0`])
  assert.ok(await client.store.read("person-1", remoteReference.sha256), "kept for the next page")
  const nowhere = await client.client.assets.url({ sha256: "f".repeat(64), size: 1, type: "image/png" })
  assert.equal(nowhere, null, "no kernel holds it: nothing to show, and the reason is logged")
  assert.ok(client.reports.some(report => report.includes("f".repeat(64))))
  client.client.close()
  assert.deepEqual(client.revoked.sort(), [local, fetched].sort())
})

test("B3 the files belong to the signed-in person: another person's are deleted at start, and sign-out deletes them and revokes URLs at once", async () => {
  const time = manualTime()
  const store = memoryPersonAssetStore()
  const bytes = file(10, 4)
  const hash = sha256(bytes)
  await store.write("person-0", "a".repeat(64), file(10))
  await store.write("person-1", hash, bytes)
  const client = device(time, [], store)
  await idle()
  assert.equal(await store.read("person-0", "a".repeat(64)), undefined)
  assert.ok(await store.read("person-1", hash))
  const url = await client.client.assets.url({ sha256: hash, size: bytes.length, type: "image/png" })
  assert.ok(url)
  await client.data.settlePrincipal(null)
  await idle()
  assert.equal(await store.read("person-1", hash), undefined, "sign-out deletes the signed-out person's files")
  assert.deepEqual(client.revoked, [url], "handed-out URLs are revoked on sign-out")
  client.client.close()
})

test("B3 a read of a zero-byte file is refused even if the hash matches empty bytes", async () => {
  const emptyHash = sha256(new Uint8Array(0))
  await assert.rejects(
    readPersonAssetFrom(async () => ({ PersonAssetChunk: { sha256: emptyHash, offset: 0, data_base64: "", size: 0, eof: true } }), id("studio"), emptyHash),
    /empty|0 bytes/,
  )
})

test("B3 put sniffs actual file bytes: a renamed executable, an SVG with active script and a mismatched type are refused with nothing stored", async t => {
  await t.test("renamed .exe declared as image/png is refused and not stored", async () => {
    const time = manualTime()
    const store = memoryPersonAssetStore()
    const client = device(time, [], store)
    const exe = Uint8Array.from([0x4d, 0x5a, 0x90, 0x00, 0x03, 0x00, 0x00, 0x00])
    const badExe = await client.client.assets.put(new Blob([exe]), "image/png")
    assert.equal(badExe.ok, false, "renamed .exe declared as image/png must be refused")
    assert.equal(badExe.reason, "type")
    assert.match(badExe.message, /executable|MZ|not image\/png/i)
    assert.equal(await store.read("person-1", sha256(exe)), undefined, "nothing written to store for renamed .exe")
  })

  await t.test("SVG with <script> is refused and not stored", async () => {
    const time = manualTime()
    const store = memoryPersonAssetStore()
    const client = device(time, [], store)
    const badSvgBytes = new TextEncoder().encode(`<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>`)
    const badSvg = await client.client.assets.put(new Blob([badSvgBytes]), "image/svg+xml")
    assert.equal(badSvg.ok, false, "SVG with <script> must be refused")
    assert.equal(badSvg.reason, "type")
    assert.match(badSvg.message, /script|unsafe/i)
    assert.equal(await store.read("person-1", sha256(badSvgBytes)), undefined, "nothing written to store for unsafe SVG")
  })

  await t.test("JPEG bytes declared as image/png are refused and not stored", async () => {
    const time = manualTime()
    const store = memoryPersonAssetStore()
    const client = device(time, [], store)
    const jpeg = Uint8Array.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46])
    const mismatch = await client.client.assets.put(new Blob([jpeg]), "image/png")
    assert.equal(mismatch.ok, false, "JPEG bytes declared as image/png must be refused")
    assert.equal(mismatch.reason, "type")
    assert.match(mismatch.message, /image\/jpeg.*image\/png|mismatch/i)
    assert.equal(await store.read("person-1", sha256(jpeg)), undefined, "nothing written to store for mismatched type")
  })

  await t.test("canonical sniffed MIME type is stored when declared type is omitted or a compatible font alias", async () => {
    const time = manualTime()
    const store = memoryPersonAssetStore()
    const client = device(time, [], store)
    const png = assetFile(PNG_HEADER, 64, 2)
    const omitted = await client.client.assets.put(new Blob([png]))
    assert.ok(omitted.ok, omitted.ok ? "" : omitted.message)
    assert.equal(omitted.reference.type, "image/png")

    const woff = assetFile([0x77, 0x4f, 0x46, 0x46], 64, 3)
    const aliased = await client.client.assets.put(new Blob([woff]), "application/font-woff")
    assert.ok(aliased.ok, aliased.ok ? "" : aliased.message)
    assert.equal(aliased.reference.type, "font/woff")
  })
})
