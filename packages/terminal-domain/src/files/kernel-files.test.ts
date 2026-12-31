// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import { FileMissing, type FileFormat, type FileInfo, type FolderListing } from "./api.js"
import { FakeKernel, sleep, until } from "./fake-kernel.testing.js"
import { createDataStore } from "../data/store.js"
import { filesFileResource } from "../data/files-resources.js"
import { KernelFilesModel } from "./kernel-files.js"

const k1 = "k1" as KernelId
const pattern = (size: number): Uint8Array<ArrayBuffer> => Uint8Array.from({ length: size }, (_, index) => (index * 31 + (index >> 8)) & 255)
const model = (kernel: FakeKernel, pollMs = 5, visible = () => true, checksumLimitBytes?: number) => new KernelFilesModel(k1, kernel.send, { pollMs, visible, checksumLimitBytes, watch: kernel.watch })
const sha = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex")

test("FILES-01 the home folder is read once from the kernel's own answer for ~/", async () => {
  const kernel = new FakeKernel()
  const files = model(kernel)
  assert.equal(await files.home(), "/home/me")
  assert.equal(await files.home(), "/home/me")
  assert.deepEqual(kernel.requests, [{ StatKernelFile: { path: "~/", with_sha256: false } }])
})

test("FILES-01 trailing slash in kernel stat(~/) answer is normalized so home and pathChain share one cache key", async () => {
  const data = createDataStore({ principal: null, persistence: null })
  const send = async (request: Record<string, unknown>) => {
    if ("StatKernelFile" in request) {
      return { KernelFileStat: { stat: { exists: true, path: "/tmp/box/home/", kind: "directory", size: 0, modified_ms: null, revision: "r1", mode: 0o755 } } }
    }
    if ("ListKernelDirectory" in request) {
      const p = (request.ListKernelDirectory as { path: string }).path
      return { KernelDirectoryListed: { path: p, entries: [], truncated: false } }
    }
    throw new Error(`unexpected ${Object.keys(request)[0]}`)
  }
  const files = new KernelFilesModel(k1, send, { data, watch: () => () => {} })
  const home = await files.home()
  assert.equal(home, "/tmp/box/home", "home() strips trailing slash from kernel stat(~/ )")
  await files.list("/tmp/box/home")
  assert.ok(files.cached("/tmp/box/home") !== undefined, "canonical path hits cache")
  assert.ok(files.cached("/tmp/box/home/") !== undefined, "trailing-slash lookup hits the same cache entry")
})

test("FILES-01 a listing reads every page, sorts folders first, then files, then links, each by name without case", async () => {
  const kernel = new FakeKernel()
  kernel.pageSize = 3
  for (const name of ["b.txt", "A.txt", "zeta", "Alpha", "a.txt", "c.txt", ".hidden"]) kernel.put(`/home/me/${name}`, "x", name === "zeta" || name === "Alpha" ? "directory" : "file")
  kernel.put("/home/me/link", "", "symlink")
  kernel.put("/home/me/0pipe", "", "other")
  const files = model(kernel)
  const listing = await files.list("~")
  assert.equal(listing.path, "/home/me")
  assert.deepEqual(listing.entries.map(entry => `${entry.kind}:${entry.name}`), ["directory:Alpha", "directory:zeta", "file:.hidden", "file:A.txt", "file:a.txt", "file:b.txt", "file:c.txt", "other:0pipe", "symlink:link"])
  assert.equal(listing.entries[4]!.path, "/home/me/a.txt")
  assert.deepEqual(kernel.requests.map(request => (request as any).ListKernelDirectory.offset), [0, 3, 6])
  assert.equal(files.cached("~")?.path, "/home/me")
  assert.deepEqual(files.cached("/home/me"), listing)
})

test("a link lists as what it points to, and a link to nothing stays a link", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/real-folder/inside.txt", "x")
  kernel.put("/home/me/to-folder", "", "symlink", "directory")
  kernel.put("/home/me/to-file", "x", "symlink", "file")
  kernel.put("/home/me/to-nothing", "", "symlink")
  const listing = await model(kernel).list("~")
  assert.deepEqual(listing.entries.map(entry => `${entry.kind}:${entry.name}`), ["directory:real-folder", "directory:to-folder", "file:to-file", "symlink:to-nothing"])
})

test("FILES-01 a listing the model already holds answers at once and is refreshed behind, telling the folder's watchers", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/one.txt", "1")
  const files = model(kernel, 10_000)
  const first = await files.list("/home/me")
  kernel.put("/home/me/two.txt", "2")
  kernel.delayMs = 30
  const seen: FolderListing[] = []
  const stop = files.watchFolder("/home/me", listing => seen.push(listing))
  const started = Date.now()
  assert.equal(await files.list("/home/me"), first, "the cached listing")
  assert.ok(Date.now() - started < 20, "did not wait for the kernel")
  await until(() => seen.length === 1, "the refresh")
  assert.deepEqual(seen[0]!.entries.map(entry => entry.name), ["one.txt", "two.txt"])
  assert.equal(files.cached("/home/me"), seen[0])
  assert.equal((await files.refresh("/home/me")).entries.length, 2)
  stop()
})

test("a listing that is already being read is shared, and a failed read rejects with the kernel's words", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/a", "1")
  const files = model(kernel)
  const [a, b] = await Promise.all([files.refresh("/home/me"), files.refresh("/home/me")])
  assert.equal(a, b)
  assert.equal(kernel.requests.length, 1)
  await assert.rejects(files.list("/nowhere"), /\/nowhere is not a folder\./)
})

test("stat answers the file's details and refuses a path that does not exist", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/a.txt", "hello")
  const files = model(kernel)
  const info = await files.stat("/home/me/a.txt")
  assert.deepEqual({ kind: info.kind, size: info.size, path: info.path, mode: info.mode }, { kind: "file", size: 5, path: "/home/me/a.txt", mode: 0o644 })
  assert.ok(info.revision)
  await assert.rejects(files.stat("/home/me/none"), /no file or folder at \/home\/me\/none/)
})

test("FILES-04 readRange covers chunk boundaries with up to eight requests in flight and none above 64 KiB", async () => {
  const kernel = new FakeKernel()
  const content = pattern(600_000)
  kernel.put("/home/me/big.bin", content)
  kernel.delayMs = 3
  const files = model(kernel)
  const range = await files.readRange("/home/me/big.bin", 65_000, 400_000)
  assert.deepEqual(range, content.subarray(65_000, 465_000))
  assert.ok(kernel.reads.every(read => read.length <= 65536))
  assert.equal(kernel.reads.length, Math.ceil(400_000 / 65536))
  assert.equal(kernel.maxInFlight, 7)
  await files.readRange("/home/me/big.bin", 0, 600_000)
  assert.equal(kernel.maxInFlight, 8)
  assert.deepEqual(await files.readRange("/home/me/big.bin", 599_990, 100), content.subarray(599_990), "stops at the end of the file")
  assert.deepEqual(await files.readRange("/home/me/big.bin", 10, 0), new Uint8Array(0))
})

test("readAll refuses a file over the limit before reading and reports progress", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/img.bin", pattern(150_000))
  const files = model(kernel)
  await assert.rejects(files.readAll("/home/me/img.bin", 150_000, 100_000), /too large/)
  assert.equal(kernel.reads.length, 0)
  const steps: number[] = []
  const all = await files.readAll("/home/me/img.bin", 150_000, 200_000, undefined, progress => { assert.equal(progress.total, 150_000); steps.push(progress.done) })
  assert.deepEqual(all, pattern(150_000))
  assert.equal(steps.at(-1), 150_000)
  assert.deepEqual(steps, [...steps].sort((a, b) => a - b))
})

test("a read stops at once when its signal is aborted", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/big.bin", pattern(2_000_000))
  kernel.delayMs = 20
  const files = model(kernel)
  const controller = new AbortController()
  const reading = files.readRange("/home/me/big.bin", 0, 2_000_000, controller.signal)
  setTimeout(() => controller.abort(), 30)
  await assert.rejects(reading, (error: Error) => error.name === "AbortError")
  const sent = kernel.requests.length
  assert.ok(sent < Math.ceil(2_000_000 / 65536), "did not ask for the whole file")
  await sleep(100)
  assert.equal(kernel.requests.length, sent, "asked for nothing more")
  const before = controller.signal
  await assert.rejects(files.readRange("/home/me/big.bin", 0, 10, before), (error: Error) => error.name === "AbortError")
})

test("head reads the first bytes only", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/big.bin", pattern(300_000))
  const files = model(kernel)
  const head = await files.head("/home/me/big.bin")
  assert.deepEqual(head, pattern(300_000).subarray(0, head.length))
  assert.ok(head.length >= 4096 && head.length <= 65536)
})

test("FILES-06 download returns the file as a Blob with progress, and can be aborted", async () => {
  const kernel = new FakeKernel()
  const content = pattern(200_000)
  kernel.put("/home/me/d.bin", content)
  const files = model(kernel)
  const steps: number[] = []
  const blob = await files.download("/home/me/d.bin", 200_000, { progress: progress => steps.push(progress.done) })
  assert.equal(blob.size, 200_000)
  assert.deepEqual(new Uint8Array(await blob.arrayBuffer()), content)
  assert.equal(steps.at(-1), 200_000)
  const controller = new AbortController()
  controller.abort()
  await assert.rejects(files.download("/home/me/d.bin", 200_000, { signal: controller.signal }), (error: Error) => error.name === "AbortError")
})

test("FILES-05 upload sends 64 KiB chunks in file order, up to four in flight, with the file's sha256, and the file appears whole", async () => {
  const kernel = new FakeKernel()
  const content = pattern(300_000)
  kernel.delayMs = 3
  const files = model(kernel)
  const steps: number[] = []
  const result = await files.upload(new File([content], "up.bin"), "/home/me", { conflict: "fail", progress: progress => { assert.equal(progress.total, 300_000); steps.push(progress.done) } })
  assert.deepEqual(result, { path: "/home/me/up.bin" })
  assert.deepEqual(kernel.bytes("/home/me/up.bin"), content)
  assert.match(kernel.writes[0]!.uploadId, /^[0-9a-f]{8}-[0-9a-f-]{27}$/i)
  assert.equal(new Set(kernel.writes.map(write => write.uploadId)).size, 1)
  assert.deepEqual(kernel.writes.map(write => write.offset), [0, 65536, 131072, 196608, 262144])
  assert.ok(kernel.writes.every(write => write.length <= 65536 && write.sha256 === sha(content) && !write.overwrite))
  assert.ok(kernel.maxInFlight <= 4 + 1)
  assert.equal(steps.at(-1), 300_000)
  assert.equal(kernel.partials.size, 0)
})

test("FILES-05 an empty file uploads, and a file over 64 MiB is sent without a checksum", async () => {
  const kernel = new FakeKernel()
  const files = model(kernel)
  assert.deepEqual(await files.upload(new File([], "empty"), "/home/me", { conflict: "fail" }), { path: "/home/me/empty" })
  assert.equal(kernel.bytes("/home/me/empty")?.length, 0)
  const big = { name: "huge.bin", size: 70 * 1024 * 1024, slice: () => ({ arrayBuffer: async () => new ArrayBuffer(0) }) } as unknown as File
  let first: any
  const probe = new KernelFilesModel(k1, async request => { if ("WriteKernelFile" in request) { first = request; throw Error("stop") } return kernel.send(request) }, { pollMs: 5 })
  await assert.rejects(probe.upload(big, "/home/me", { conflict: "fail" }), /stop/)
  assert.equal(first.WriteKernelFile.sha256, null)
})

test("FILES-05 an interrupted upload resumes from the kernel's partial size", async () => {
  const kernel = new FakeKernel()
  const content = pattern(300_000)
  kernel.failWrite = { at: 3, message: "The link dropped." }
  const files = model(kernel)
  await assert.rejects(files.upload(new File([content], "r.bin"), "/home/me", { conflict: "fail" }), /link dropped/)
  const staged = kernel.partials.get("/home/me/r.bin")!.length
  assert.ok(staged > 0 && staged < 300_000)
  kernel.failWrite = null
  kernel.writes.length = 0
  const steps: number[] = []
  await files.upload(new File([content], "r.bin"), "/home/me", { conflict: "fail", progress: progress => steps.push(progress.done) })
  assert.equal(kernel.writes[0]!.offset, staged)
  assert.equal(steps[0], staged)
  assert.deepEqual(kernel.bytes("/home/me/r.bin"), content)
})

// A different file of the same name and size must never inherit the bytes an earlier, unfinished upload staged.
// Digests are compared: the diff of a failed deepEqual over 400 KB arrays would fill the memory.
const sameSizeOtherFile = (content: Uint8Array<ArrayBuffer>, from = 0): Uint8Array<ArrayBuffer> => content.map((byte, index) => index >= from ? (byte ^ 0x5a) : byte)
async function interrupt(kernel: FakeKernel, files: KernelFilesModel, file: File, conflict: "fail" | "replace" = "fail") {
  kernel.failWriteAfter(4, "The link dropped.")
  await assert.rejects(files.upload(file, "/home/me", { conflict }), /link dropped/)
  kernel.failWrite = null
  const staged = kernel.partials.get(`/home/me/${file.name}`)!.length
  assert.ok(staged > 0 && staged < file.size, `some of the file is staged (${staged})`)
  return staged
}

for (const [what, limit] of [["with the checksum the kernel checks", undefined], ["without a checksum (a file over the limit)", 0]] as const) {
  test(`FILES-05 ${what}: a different file of the same name and size does not resume the old prefix`, async () => {
    const kernel = new FakeKernel()
    const first = pattern(400_000)
    const second = sameSizeOtherFile(first)
    const files = model(kernel, 5, () => true, limit)
    await interrupt(kernel, files, new File([first], "same.bin"))
    const firstId = kernel.writes[0]!.uploadId
    kernel.writes.length = 0
    assert.deepEqual(await files.upload(new File([second], "same.bin"), "/home/me", { conflict: "fail" }), { path: "/home/me/same.bin" })
    assert.equal(kernel.writes[0]!.offset, 0, "starts over")
    assert.notEqual(kernel.writes[0]!.uploadId, firstId)
    assert.equal(sha(kernel.bytes("/home/me/same.bin")!), sha(second))
    assert.equal(kernel.partials.size, 0)
  })

  test(`FILES-05 ${what}: Replace never leaves mixed bytes in the existing good file`, async () => {
    const kernel = new FakeKernel()
    const good = pattern(400_000).map(byte => byte ^ 0x33)
    kernel.put("/home/me/same.bin", good)
    const first = pattern(400_000)
    const second = sameSizeOtherFile(first)
    const files = model(kernel, 5, () => true, limit)
    await interrupt(kernel, files, new File([first], "same.bin"), "replace")
    assert.equal(sha(kernel.bytes("/home/me/same.bin")!), sha(good), "the good file is untouched while an upload is unfinished")
    await files.upload(new File([second], "same.bin"), "/home/me", { conflict: "replace" })
    assert.equal(sha(kernel.bytes("/home/me/same.bin")!), sha(second))
  })

  test(`FILES-05 ${what}: the same file resumes, and so does a file that only differs after the staged bytes`, async () => {
    const kernel = new FakeKernel()
    const first = pattern(400_000)
    const files = model(kernel, 5, () => true, limit)
    const staged = await interrupt(kernel, files, new File([first], "same.bin"))
    kernel.writes.length = 0
    await files.upload(new File([first], "same.bin", { lastModified: 5 }), "/home/me", { conflict: "fail" })
    assert.equal(kernel.writes[0]!.offset, staged)
    assert.equal(sha(kernel.bytes("/home/me/same.bin")!), sha(first))

    const edited = sameSizeOtherFile(first, 350_000)
    await interrupt(kernel, files, new File([first], "tail.bin"))
    kernel.writes.length = 0
    await files.upload(new File([edited], "tail.bin"), "/home/me", { conflict: "fail" })
    assert.ok(kernel.writes[0]!.offset > 0, "the staged prefix is the same, so it is kept")
    assert.equal(sha(kernel.bytes("/home/me/tail.bin")!), sha(edited))
  })

  test(`FILES-05 ${what}: a staged partial longer than the new file is started over`, async () => {
    const kernel = new FakeKernel()
    const files = model(kernel, 5, () => true, limit)
    await interrupt(kernel, files, new File([pattern(400_000)], "same.bin"))
    const small = pattern(70_000)
    await files.upload(new File([small], "same.bin"), "/home/me", { conflict: "fail" })
    assert.equal(sha(kernel.bytes("/home/me/same.bin")!), sha(small))
  })
}

test("FILES-05 an upload aborted midway stops sending, and keeps what arrived for a resume", async () => {
  const kernel = new FakeKernel()
  const content = pattern(1_000_000)
  kernel.delayMs = 10
  const files = model(kernel)
  const controller = new AbortController()
  const sending = files.upload(new File([content], "a.bin"), "/home/me", { conflict: "fail", signal: controller.signal, progress: progress => { if (progress.done > 100_000) controller.abort() } })
  await assert.rejects(sending, (error: Error) => error.name === "AbortError")
  await sleep(80)
  const sent = kernel.writes.length
  await sleep(60)
  assert.equal(kernel.writes.length, sent)
  assert.ok(sent < 16)
  assert.ok(kernel.partials.get("/home/me/a.bin")!.length > 0)
})

test("row 3036: upload with discardPartialOnFailure removes staged partial bytes on abort and on error", async () => {
  const kernel = new FakeKernel()
  const content = pattern(1_000_000)
  kernel.delayMs = 10
  const files = model(kernel)
  const controller = new AbortController()
  const sending = files.upload(new File([content], "cancel.bin"), "/home/me", {
    conflict: "replace",
    signal: controller.signal,
    discardPartialOnFailure: true,
    progress: progress => { if (progress.done > 100_000) controller.abort() },
  })
  await assert.rejects(sending, (error: Error) => error.name === "AbortError")
  assert.equal(kernel.partials.size, 0, "aborted upload leaves no .chariox-partial")
  assert.equal(kernel.bytes("/home/me/cancel.bin"), undefined, "aborted upload publishes no target file")
  assert.equal(kernel.trashed.size, 0, "discard never pollutes OS Trash")

  kernel.failWriteAfter(3, "No space left on device (os error 28)")
  await assert.rejects(
    files.upload(new File([content], "full.bin"), "/home/me", { conflict: "replace", discardPartialOnFailure: true }),
    /No space left on device/,
  )
  assert.equal(kernel.partials.size, 0, "failed upload leaves no .chariox-partial")
  assert.equal(kernel.bytes("/home/me/full.bin"), undefined)
})

test("FILES-07 upload conflicts: fail is refused by the kernel, replace overwrites, skip keeps the existing file, keep both numbers the name", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/a.txt", "old")
  const files = model(kernel)
  await assert.rejects(files.upload(new File(["new"], "a.txt"), "/home/me", { conflict: "fail" }), (error: Error & { code?: string }) => error.code === "file_exists" && /already exists/.test(error.message))
  assert.equal(kernel.text("/home/me/a.txt"), "old")

  kernel.writes.length = 0
  assert.deepEqual(await files.upload(new File(["new"], "a.txt"), "/home/me", { conflict: "skip" }), { path: "/home/me/a.txt" })
  assert.equal(kernel.writes.length, 0)
  assert.deepEqual(await files.upload(new File(["fresh"], "b.txt"), "/home/me", { conflict: "skip" }), { path: "/home/me/b.txt" })
  assert.equal(kernel.text("/home/me/b.txt"), "fresh")

  assert.deepEqual(await files.upload(new File(["new"], "a.txt"), "/home/me", { conflict: "replace" }), { path: "/home/me/a.txt" })
  assert.equal(kernel.text("/home/me/a.txt"), "new")

  assert.deepEqual(await files.upload(new File(["2"], "a.txt"), "/home/me", { conflict: "keep_both" }), { path: "/home/me/a (2).txt" })
  assert.deepEqual(await files.upload(new File(["3"], "a.txt"), "/home/me", { conflict: "keep_both" }), { path: "/home/me/a (3).txt" })
  assert.deepEqual(await files.upload(new File(["x"], "fresh.txt"), "/home/me", { conflict: "keep_both" }), { path: "/home/me/fresh.txt" })
  kernel.put("/home/me/archive", "x")
  kernel.put("/home/me/.rc", "x")
  assert.deepEqual(await files.upload(new File(["x"], "archive"), "/home/me", { conflict: "keep_both" }), { path: "/home/me/archive (2)" })
  assert.deepEqual(await files.upload(new File(["x"], ".rc"), "/home/me", { conflict: "keep_both" }), { path: "/home/me/.rc (2)" })
  assert.equal(kernel.text("/home/me/a (3).txt"), "3")
})

test("FILES-05 an upload the kernel did not complete, or whose checksum came back different, is an error that says what to do", async () => {
  const kernel = new FakeKernel()
  const files = model(kernel)
  const incomplete = new KernelFilesModel(k1, async request => "WriteKernelFile" in request ? { KernelFileWritten: { path: "/home/me/x", received: 1, complete: false, sha256: null } } : kernel.send(request), { pollMs: 5 })
  await assert.rejects(incomplete.upload(new File(["abc"], "x"), "/home/me", { conflict: "fail" }), /Upload it again/)
  const altered = new KernelFilesModel(k1, async request => "WriteKernelFile" in request ? { KernelFileWritten: { path: "/home/me/x", received: 3, complete: true, sha256: "00" } } : kernel.send(request), { pollMs: 5 })
  await assert.rejects(altered.upload(new File(["abc"], "x"), "/home/me", { conflict: "fail" }), /checksum differs/)
  void files
})

test("FILES-08 watchFolder reports an added, removed or rewritten file and not an unchanged folder", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/a.txt", "1")
  const files = model(kernel)
  await files.list("/home/me")
  const seen: string[][] = []
  const stop = files.watchFolder("/home/me", listing => seen.push(listing.entries.map(entry => entry.name)))
  await sleep(40)
  assert.deepEqual(seen, [])
  kernel.put("/home/me/b.txt", "1")
  await until(() => seen.length === 1, "the added file")
  assert.deepEqual(seen[0], ["a.txt", "b.txt"])
  kernel.put("/home/me/a.txt", "rewritten")
  await until(() => seen.length === 2, "the rewritten file")
  kernel.nodes.delete("/home/me/b.txt"); kernel.invalidate("/home/me/b.txt")
  await until(() => seen.length === 3, "the removed file")
  assert.deepEqual(seen[2], ["a.txt"])
  stop()
  const after = kernel.requests.length
  await sleep(40)
  assert.equal(kernel.requests.length, after, "no request once stopped")
})

test("FILES-08 native events update hidden pages, share one watch and end with the last", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/a.txt", "1")
  let visible = false
  const files = model(kernel, 5, () => visible)
  await files.list("/home/me")
  kernel.requests.length = 0
  const first: string[] = []
  const second: string[] = []
  const stopFirst = files.watchFolder("/home/me", () => first.push("x"))
  const stopSecond = files.watchFolder("/home/me", () => second.push("x"))
  kernel.put("/home/me/b.txt", "1")
  await sleep(40)
  assert.ok(kernel.requests.length >= 1 && kernel.requests.length <= 2, "native resync and the write update a hidden page without a timer")
  visible = true
  await until(() => first.length === 1 && second.length === 1, "both watchers")
  stopFirst()
  kernel.put("/home/me/c.txt", "1")
  await until(() => second.length === 2, "the remaining watcher")
  assert.equal(first.length, 1)
  stopSecond()
  const after = kernel.requests.length
  await sleep(30)
  assert.equal(kernel.requests.length, after)
})

test("FILES-08 watchFile reports a new revision, and gone once the file is removed, then stops", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/w.txt", "1")
  const files = model(kernel)
  const changes: FileInfo[] = []
  let gone = 0
  const stop = files.watchFile("/home/me/w.txt", info => changes.push(info), () => gone++)
  await sleep(30)
  assert.equal(changes.length, 0)
  kernel.put("/home/me/w.txt", "22")
  await until(() => changes.length === 1, "the change")
  assert.equal(changes[0]!.size, 2)
  await sleep(30)
  assert.equal(changes.length, 1)
  kernel.nodes.delete("/home/me/w.txt"); kernel.invalidate("/home/me/w.txt")
  await until(() => gone === 1, "gone")
  const after = kernel.requests.length
  await sleep(30)
  assert.equal(kernel.requests.length, after)
  assert.equal(gone, 1)
  stop()
})

test("FILES-08 a failed read does not end the native watch", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/w.txt", "1")
  let broken = false
  const files = new KernelFilesModel(k1, async request => { if (broken) throw Error("link down"); return kernel.send(request) }, { pollMs: 5, watch: kernel.watch })
  let changes = 0
  const stop = files.watchFile("/home/me/w.txt", () => changes++, () => {})
  await sleep(20)
  broken = true
  await sleep(20)
  broken = false
  kernel.put("/home/me/w.txt", "changed")
  await until(() => changes === 1, "the change after the outage")
  stop()
})

test("trash asks the kernel to move the paths, reads their folders again and returns where each went", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/a.txt", "a")
  kernel.put("/home/me/dir/b.txt", "b")
  const files = model(kernel)
  await files.list("~")
  const result = await files.trash(["/home/me/a.txt", "/home/me/dir"])
  assert.deepEqual(kernel.requests.find(request => "TrashKernelFiles" in request), { TrashKernelFiles: { paths: ["/home/me/a.txt", "/home/me/dir"] } })
  assert.deepEqual(result.trashed.map(item => item.path), ["/home/me/a.txt", "/home/me/dir"])
  assert.ok(result.trashed.every(item => item.trashPath.includes("/Trash/files/")))
  assert.deepEqual(files.cached("/home/me")!.entries, [], "the folder was read again")
  assert.equal(kernel.nodes.has("/home/me/dir/b.txt"), false)
})

test("restore puts the items back, reads the folder again, and a taken path is refused in the kernel's words", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/a.txt", "a")
  const files = model(kernel)
  await files.list("~")
  const { trashed } = await files.trash(["/home/me/a.txt"])
  const back = await files.restore(trashed)
  assert.deepEqual(back.restored, ["/home/me/a.txt"])
  assert.deepEqual(files.cached("/home/me")!.entries.map(entry => entry.name), ["a.txt"])
  const again = await files.trash(["/home/me/a.txt"])
  kernel.put("/home/me/a.txt", "new")
  await assert.rejects(files.restore(again.trashed), /is taken, so the item stays in the Trash/)
  assert.equal(kernel.text("/home/me/a.txt"), "new")
})

test("open stats the file and reads its head once, keeps what the file is for the data layer, and forgets a file that is gone", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/a.txt", "hello")
  const data = createDataStore({ principal: null, persistence: null })
  const files = new KernelFilesModel(k1, kernel.send, { pollMs: 5, visible: () => true, watch: kernel.watch, data })
  const names: string[] = []
  const detect = (name: string): FileFormat => { names.push(name); return { kind: "text", language: null } }
  const opened = await files.open("/home/me/a.txt", detect)
  assert.deepEqual([opened.info.size, opened.format, names], [5, { kind: "text", language: null }, ["a.txt"]])
  const view = data.view(filesFileResource, k1, { path: "/home/me/a.txt" })
  assert.ok(view.state === "data" && view.data.info.size === 5, "the layer holds it for the next visit")
  const reads = kernel.requests.length
  await files.open("/home/me/a.txt", detect, opened.info)
  assert.equal(kernel.requests.length - reads, 1, "a change the watcher reported is not stat again: only the head is read")
  kernel.nodes.delete("/home/me/a.txt")
  await assert.rejects(files.open("/home/me/a.txt", detect), FileMissing)
  assert.notEqual(data.view(filesFileResource, k1, { path: "/home/me/a.txt" }).state, "data")
})

test("open: a late answer for an earlier open never replaces what a newer open wrote", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/a.txt", "hello")
  const data = createDataStore({ principal: null, persistence: null })
  const files = new KernelFilesModel(k1, kernel.send, { pollMs: 5, visible: () => true, watch: kernel.watch, data })
  const detect = (): FileFormat => ({ kind: "text", language: null })
  const old = await files.stat("/home/me/a.txt")
  const grown = { ...old, size: 99, revision: "newer" }
  const head = files.head.bind(files)
  let release: () => void = () => {}
  const gate = new Promise<void>(resolve => { release = resolve })
  let first = true
  files.head = async path => { if (first) { first = false; await gate } return head(path) }
  const earlier = files.open("/home/me/a.txt", detect, old)
  await files.open("/home/me/a.txt", detect, grown)
  release()
  await earlier
  const view = data.view(filesFileResource, k1, { path: "/home/me/a.txt" })
  assert.ok(view.state === "data" && view.data.info.size === 99 && view.data.info.revision === "newer", "the newer open's info stays")
})

test("the first watched stat reports a replacement directory at the preview path", async () => {
  const kernel = new FakeKernel()
  const path = "/home/me/w.txt"
  kernel.put(path, "old")
  const files = model(kernel)
  const previous = await files.stat(path)
  kernel.put(path, "", "directory")
  const seen: FileInfo[] = []
  const stop = files.watchFile(path, info => seen.push(info), () => {}, previous)
  try {
    await sleep(30)
    assert.deepEqual(seen.map(info => info.kind), ["directory"])
  } finally { stop(); files.close() }
})

test("PR6 open() hands full head bytes to textPage(0) once without a duplicate ReadKernelFile RTT", async () => {
  const kernel = new FakeKernel()
  const path = "/home/me/small.txt"
  const content = "hello world\nsecond line\n"
  kernel.put(path, content)
  const files = model(kernel)
  const info = await files.stat(path)
  const readsBefore = kernel.requests.filter(request => "ReadKernelFile" in request).length
  const opened = await files.open(path, () => ({ kind: "text", language: null }), info)
  assert.equal(opened.format.kind, "text")
  assert.equal(kernel.requests.filter(request => "ReadKernelFile" in request).length, readsBefore + 1, "open() reads head once")
  const page = await files.textPage(path, info.size, 0, 64 * 1024)
  assert.equal(page.text, content)
  assert.equal(kernel.requests.filter(request => "ReadKernelFile" in request).length, readsBefore + 1, "textPage(0) reuses head bytes without a second ReadKernelFile RTT")
  const page2 = await files.textPage(path, info.size, 0, 64 * 1024)
  assert.equal(page2.text, content)
  assert.equal(kernel.requests.filter(request => "ReadKernelFile" in request).length, readsBefore + 2, "second textPage(0) reads fresh from the kernel")
  files.close()
})

test("row 2120: a listing preserves the kernel's natural order across pages without re-sorting", async () => {
  const pages = [
    {
      path: "/home/me/photos",
      truncated: true,
      entries: [
        { name: "dir-1", kind: "directory", size: 0, modified_ms: 1, revision: "r1", mode: 0o755 },
        { name: "dir-2", kind: "directory", size: 0, modified_ms: 1, revision: "r2", mode: 0o755 },
        { name: "dir-10", kind: "directory", size: 0, modified_ms: 1, revision: "r3", mode: 0o755 },
      ],
    },
    {
      path: "/home/me/photos",
      truncated: false,
      entries: [
        { name: "file-1.png", kind: "file", size: 1, modified_ms: 1, revision: "r4", mode: 0o644 },
        { name: "file-2.png", kind: "file", size: 1, modified_ms: 1, revision: "r5", mode: 0o644 },
        { name: "file-10.png", kind: "file", size: 1, modified_ms: 1, revision: "r6", mode: 0o644 },
        { name: "file-100.png", kind: "file", size: 1, modified_ms: 1, revision: "r7", mode: 0o644 },
        { name: "file-1000.png", kind: "file", size: 1, modified_ms: 1, revision: "r8", mode: 0o644 },
        { name: "file-1001.png", kind: "file", size: 1, modified_ms: 1, revision: "r9", mode: 0o644 },
      ],
    },
  ]
  const seenOffsets: number[] = []
  const files = new KernelFilesModel(
    k1,
    async request => {
      const offset = (request as { ListKernelDirectory?: { offset?: number } }).ListKernelDirectory?.offset ?? 0
      seenOffsets.push(offset)
      return { KernelDirectoryListed: offset === 0 ? pages[0] : pages[1] }
    },
    { watch: () => () => {} },
  )
  const listing = await files.list("/home/me/photos")
  assert.deepEqual(seenOffsets, [0, 3])
  assert.deepEqual(
    listing.entries.map(entry => entry.name),
    ["dir-1", "dir-2", "dir-10", "file-1.png", "file-2.png", "file-10.png", "file-100.png", "file-1000.png", "file-1001.png"],
  )
  files.close()
})

test("row 2120: paginated FakeKernel listing returns folders and numbered files in Finder order", async () => {
  const kernel = new FakeKernel()
  kernel.pageSize = 3
  for (const name of ["dir-10", "dir-2", "dir-1"]) kernel.put(`/home/me/nums/${name}`, "", "directory")
  for (const name of ["file-1001", "file-1000", "file-100", "file-10", "file-2", "file-1"]) kernel.put(`/home/me/nums/${name}`, "x")
  const files = model(kernel)
  const listing = await files.list("/home/me/nums")
  assert.deepEqual(
    listing.entries.map(entry => `${entry.kind}:${entry.name}`),
    [
      "directory:dir-1",
      "directory:dir-2",
      "directory:dir-10",
      "file:file-1",
      "file:file-2",
      "file:file-10",
      "file:file-100",
      "file:file-1000",
      "file:file-1001",
    ],
  )
  files.close()
})
