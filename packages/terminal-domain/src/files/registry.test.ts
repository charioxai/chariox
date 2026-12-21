// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { createStore } from "../store.js"
import type { KernelId } from "../platform/kernel-link.js"
import { noKernels, type KernelConnectivity, type KernelsState } from "../navigator/kernels-store.js"
import { createDataStore } from "../data/store.js"
import { memoryPersistence } from "../data/test-support.js"
import { filesFolderResource, filesHomeResource, filesTransfersResource } from "../data/files-resources.js"
import type { ClipboardItem, FileConflict } from "./api.js"
import { FakeKernel, sleep, until } from "./fake-kernel.testing.js"
import { FilesRegistry } from "./registry.js"

const k1 = "k1" as KernelId
const k2 = "k2" as KernelId

function setup(t: TestContext, pollMs = 5) {
  const kernels = { [k1]: new FakeKernel("k1"), [k2]: new FakeKernel("k2") }
  const registry = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: (id, request) => kernels[id as typeof k1].send(request) }, { pollMs, visible: () => true, watch: (path, changed) => { const stops = Object.values(kernels).map(kernel => kernel.watch(path, changed)); return () => stops.forEach(stop => stop()) } })
  t.after(() => registry.close())
  return { kernels, registry }
}
const item = (kernelId: KernelId, path: string, kind: "file" | "directory" = "file"): ClipboardItem => ({ kernelId, path, name: path.split("/").pop()!, kind })
const startOf = (kernel: FakeKernel, index = 0) => (kernel.requests.filter(request => "StartFileTransfer" in request)[index] as any).StartFileTransfer

test("FILES-10 one files model per machine, sending through the machine's shared connection", async t => {
  const { kernels, registry } = setup(t)
  assert.equal(registry.forKernel(k1), registry.forKernel(k1))
  assert.notEqual(registry.forKernel(k1), registry.forKernel(k2))
  assert.equal(await registry.forKernel(k2).home(), "/home/me")
  assert.equal(kernels[k1].requests.length, 0)
  assert.equal(kernels[k2].requests.length, 1)
  registry.close()
})

test("FILES-10 the clipboard holds references: copy, cut and clear", t => {
  const { registry } = setup(t)
  assert.equal(registry.clipboard.get(), null)
  registry.copy([item(k1, "/home/me/a.txt")])
  assert.deepEqual(registry.clipboard.get(), { mode: "copy", items: [item(k1, "/home/me/a.txt")] })
  registry.cut([item(k1, "/home/me/b.txt"), item(k2, "/home/me/c.txt")])
  assert.equal(registry.clipboard.get()?.mode, "cut")
  assert.equal(registry.clipboard.get()?.items.length, 2)
  registry.clearClipboard()
  assert.equal(registry.clipboard.get(), null)
  registry.copy([])
  assert.equal(registry.clipboard.get(), null)
})

test("FILES-10 a copy from another machine starts a transfer on the destination naming the source machine; the copy stays on the clipboard", async t => {
  const { kernels, registry } = setup(t)
  kernels[k1].put("/home/me/dest/.keep", "")
  registry.copy([item(k2, "/home/me/a.txt"), item(k2, "/home/me/pics", "directory")])
  const started = await registry.paste(k1, "/home/me/dest", registry.clipboard.get()!, { conflict: "fail" })
  assert.equal(started.length, 2)
  assert.deepEqual(startOf(kernels[k1], 0), { source: { kernel: "k2", path: "/home/me/a.txt" }, destination_folder: "/home/me/dest", conflict: "fail", move: false })
  assert.deepEqual(startOf(kernels[k1], 1).source, { kernel: "k2", path: "/home/me/pics" })
  assert.equal(kernels[k2].requests.length, 0, "the source machine is never asked by the client")
  assert.equal(registry.clipboard.get()?.items.length, 2)
  assert.ok(started.every(transfer => transfer.kernelId === k1 && transfer.sourceKernel === "k2" && !transfer.move))
})

test("FILES-10 an item from the destination's own machine names no source machine", async t => {
  const { kernels, registry } = setup(t)
  registry.copy([item(k1, "/home/me/a.txt")])
  await registry.paste(k1, "/home/me", registry.clipboard.get()!, { conflict: "keep_both" })
  assert.equal(startOf(kernels[k1]).source.kernel, null)
  assert.equal(startOf(kernels[k1]).conflict, "keep_both")
})

test("FILES-10 a cut moves, and clears the clipboard once the paste starts", async t => {
  const { kernels, registry } = setup(t)
  registry.cut([item(k2, "/home/me/a.txt"), item(k2, "/home/me/b.txt")])
  const pasting = registry.paste(k1, "/home/me", registry.clipboard.get()!, { conflict: "replace" })
  assert.equal(registry.clipboard.get(), null)
  const started = await pasting
  assert.ok(started.every(transfer => transfer.move))
  assert.equal(startOf(kernels[k1]).move, true)
  await assert.rejects(registry.paste(k1, "/home/me", registry.clipboard.get()!, { conflict: "fail" }), /nothing to paste/)
})

test("FILES-10 when a cut cannot start, the items that did not start go back on the clipboard", async t => {
  const kernels = { [k1]: new FakeKernel("k1") }
  let starts = 0
  const registry = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: async (_id, request) => { if ("StartFileTransfer" in request && ++starts === 2) throw Error("The other machine is offline. Try again."); return kernels[k1].send(request) } }, { pollMs: 5, visible: () => true })
  t.after(() => registry.close())
  registry.cut([item(k2, "/a"), item(k2, "/b"), item(k2, "/c")])
  await assert.rejects(registry.paste(k1, "/home/me", registry.clipboard.get()!, { conflict: "fail" }), /offline/)
  assert.deepEqual(registry.clipboard.get()?.items.map(entry => entry.path), ["/b", "/c"])
  assert.equal(registry.clipboard.get()?.mode, "cut")
})

test("FILES-11 clashes lists the clipboard items whose name the destination folder already holds", async t => {
  const { kernels, registry } = setup(t)
  kernels[k1].put("/home/me/dest/a.txt", "x")
  kernels[k1].put("/home/me/dest/pics", "", "directory")
  kernels[k1].put("/home/me/dest/other", "x")
  const items = [item(k2, "/home/me/a.txt"), item(k2, "/home/me/b.txt"), item(k2, "/home/me/pics", "directory")]
  const clashes = await registry.clashes(k1, "/home/me/dest", items)
  assert.deepEqual(clashes.map(clash => [clash.item.name, clash.existing]), [["a.txt", "/home/me/dest/a.txt"], ["pics", "/home/me/dest/pics"]])
  assert.deepEqual(await registry.clashes(k1, "/home/me/dest", [item(k2, "/x/new.txt")]), [])
  kernels[k1].put("/home/me/dest/new.txt", "x")
  assert.equal((await registry.clashes(k1, "/home/me/dest", [item(k2, "/x/new.txt")])).length, 1, "reads the folder as it is now")
})

test("FILES-11 paste picks the conflict per item by the existing path, else the one for all", async t => {
  const { kernels, registry } = setup(t)
  kernels[k1].put("/home/me/dest/a.txt", "x")
  kernels[k1].put("/home/me/dest/b.txt", "x")
  await registry.forKernel(k1).list("/home/me/dest")
  registry.copy([item(k2, "/s/a.txt"), item(k2, "/s/b.txt"), item(k2, "/s/c.txt")])
  const perItem = new Map<string, FileConflict>([["/home/me/dest/a.txt", "skip"], ["/home/me/dest/b.txt", "replace"]])
  await registry.paste(k1, "/home/me/dest", registry.clipboard.get()!, { conflict: "keep_both", perItem })
  assert.deepEqual([0, 1, 2].map(index => startOf(kernels[k1], index).conflict), ["skip", "replace", "keep_both"])
})

test("FILES-12 a started transfer is listed, polled while it runs, and kept when it ends", async t => {
  const { kernels, registry } = setup(t)
  const files = registry.forKernel(k1)
  registry.copy([item(k2, "/s/a.txt")])
  const [started] = await registry.paste(k1, "/home/me", registry.clipboard.get()!, { conflict: "fail" })
  assert.equal(files.transfers.get()[0]!.jobId, started!.jobId)
  assert.equal(files.transfers.get()[0]!.state, "copying")
  kernels[k1].progress(started!.jobId, { bytes_done: 40 })
  await until(() => files.transfers.get()[0]!.bytesDone === 40, "progress")
  kernels[k1].progress(started!.jobId, { state: "done", bytes_done: 100, destination: "/home/me/a.txt", finished_ms: 9000, sha256: "abc" })
  await until(() => files.transfers.get()[0]!.state === "done", "done")
  assert.deepEqual({ destination: files.transfers.get()[0]!.destination, finished: files.transfers.get()[0]!.finishedMs, sha: files.transfers.get()[0]!.sha256 }, { destination: "/home/me/a.txt", finished: 9000, sha: "abc" })
  await sleep(20)
  const settled = kernels[k1].requests.length
  await sleep(40)
  assert.equal(kernels[k1].requests.length, settled, "polling stops once every transfer has ended")
  kernels[k1].progress(started!.jobId, { state: "done" })
  assert.equal(files.transfers.get().length, 1)
  registry.close()
})

test("FILES-12 refreshTransfers reads what the kernel lists, newest first, including jobs started elsewhere and failures in the kernel's words", async t => {
  const { kernels, registry } = setup(t)
  const files = registry.forKernel(k1)
  await files.startTransfer({ sourceKernel: k2, sourcePath: "/s/one", folder: "/home/me", conflict: "fail", move: false })
  await files.startTransfer({ sourceKernel: k2, sourcePath: "/s/two", folder: "/home/me", name: "renamed", conflict: "skip", move: true })
  assert.equal(startOf(kernels[k1], 1).name, "renamed")
  kernels[k1].progress("job-1", { state: "failed", error: "The source machine is offline. Open it and try again.", finished_ms: 6000 })
  kernels[k1].progress("job-2", { state: "done", finished_ms: 6001 })
  await files.refreshTransfers()
  assert.deepEqual(files.transfers.get().map(transfer => [transfer.jobId, transfer.state]), [["job-2", "done"], ["job-1", "failed"]])
  assert.equal(files.transfers.get()[1]!.error, "The source machine is offline. Open it and try again.")
  assert.equal(files.transfers.get()[0]!.move, true)
})

test("FILES-12 cancelTransfer asks the kernel and shows the canceled job", async t => {
  const { kernels, registry } = setup(t)
  const files = registry.forKernel(k1)
  const job = await files.startTransfer({ sourceKernel: k2, sourcePath: "/s/one", folder: "/home/me", conflict: "fail", move: false })
  await files.cancelTransfer(job.jobId)
  assert.deepEqual(kernels[k1].requests.at(-1), { CancelFileTransfer: { job_id: job.jobId } })
  assert.equal(files.transfers.get()[0]!.state, "canceled")
  const after = kernels[k1].requests.length
  await sleep(30)
  assert.equal(kernels[k1].requests.length, after, "a canceled transfer is not polled")
  await assert.rejects(files.cancelTransfer("job-9"), /There is no transfer job-9\./)
})

test("FILES-12 every machine's transfers are kept in the data layer, newest first", async t => {
  const data = createDataStore({ principal: "p", persistence: null })
  const kernels = { [k1]: new FakeKernel("k1"), [k2]: new FakeKernel("k2") }
  const registry = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: (id, request) => kernels[id as typeof k1].send(request) }, { pollMs: 10_000, visible: () => true, data, watch: (path, changed) => kernels[k1].watch(path, changed) })
  t.after(() => registry.close())
  await registry.forKernel(k1).startTransfer({ sourceKernel: k2, sourcePath: "/s/a", folder: "/home/me", conflict: "fail", move: false })
  await registry.forKernel(k2).startTransfer({ sourceKernel: k1, sourcePath: "/s/b", folder: "/home/me", conflict: "fail", move: false })
  await registry.forKernel(k2).startTransfer({ sourceKernel: k1, sourcePath: "/s/c", folder: "/home/me", conflict: "fail", move: false })
  const held = () => data.holders(filesTransfersResource).flatMap(holder => holder.data.map(job => [job.kernelId, job.sourcePath, job.state]))
  assert.deepEqual(held().filter(([kernel]) => kernel === k2).map(([, path]) => path), ["/s/c", "/s/b"])
  assert.deepEqual(held().filter(([kernel]) => kernel === k1).map(([, path]) => path), ["/s/a"])
  kernels[k1].progress("job-1", { state: "done" })
  await registry.forKernel(k1).refreshTransfers()
  assert.equal(held().find(([kernel]) => kernel === k1)![2], "done")
})

test("dp-files a listing, a home folder and the transfers come from the layer after a reload, before any request", async t => {
  const shared = new Map()
  const first = memoryPersistence(shared)
  const before = createDataStore({ principal: "p", persistence: first.persistence })
  const kernel = new FakeKernel("k1")
  const registry = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: (_id, request) => kernel.send(request) }, { pollMs: 10_000, visible: () => true, data: before })
  const files = registry.forKernel(k1)
  const home = await files.home()
  const listing = await files.list(home)
  await files.startTransfer({ sourceKernel: k2, sourcePath: "/s/a", folder: home, conflict: "fail", move: false })
  await before.flush()
  registry.close()
  before.close()

  const requests = new FakeKernel("k1")
  const after = createDataStore({ principal: "p", persistence: null, remembered: await memoryPersistence(shared).persistence.readAll("p") })
  const reloaded = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: (_id, request) => requests.send(request) }, { pollMs: 10_000, visible: () => true, data: after })
  t.after(() => reloaded.close())
  assert.deepEqual(reloaded.forKernel(k1).cached(home)?.entries.map(entry => entry.name), listing.entries.map(entry => entry.name))
  assert.equal((after.view(filesHomeResource, k1, undefined) as { data: { path: string } }).data.path, home)
  assert.equal(after.holders(filesTransfersResource)[0]?.data[0]?.sourcePath, "/s/a")
  assert.equal(requests.requests.length, 0, "nothing was asked to draw them")
  assert.ok(after.view(filesFolderResource, k1, { path: home }).state === "data")
})

const machineIn = (state: KernelConnectivity["state"]): KernelsState => ({ order: [k1], byId: { [k1]: { id: k1, name: "Home", connectivity: { state } } as unknown as KernelsState["byId"][string] } })

test("dp-files a read waits for a machine that is being reached, and goes out when it answers; nothing fails meanwhile", async t => {
  const kernel = new FakeKernel("k1")
  const kernels = createStore(machineIn("connecting"))
  const registry = new FilesRegistry({ kernels, requestKernel: (_id, request) => kernel.send(request) }, { pollMs: 10_000, visible: () => true })
  t.after(() => registry.close())
  let home: string | undefined
  void registry.forKernel(k1).home().then(path => { home = path })
  await sleep(20)
  assert.equal(kernel.requests.length, 0, "an unknown or connecting machine is not asked yet")
  assert.equal(home, undefined)
  kernels.update(() => machineIn("connected"))
  await until(() => home !== undefined)
  assert.equal(home, "/home/me")
})

test("dp-files a machine that is away keeps its reads waiting but refuses an action in words", async t => {
  const kernel = new FakeKernel("k1")
  const registry = new FilesRegistry({ kernels: createStore(machineIn("offline")), requestKernel: (_id, request) => kernel.send(request) }, { pollMs: 10_000, visible: () => true })
  t.after(() => registry.close())
  let settled = false
  void registry.forKernel(k1).list("/home/me").then(() => { settled = true }, () => { settled = true })
  await sleep(20)
  assert.equal(settled, false, "a read neither fails nor shows anything while the machine is away")
  await assert.rejects(registry.forKernel(k1).startTransfer({ sourceKernel: k2, sourcePath: "/s/a", folder: "/home/me", conflict: "fail", move: false }), /Home cannot be reached right now/)
  assert.equal(kernel.requests.length, 0)
})

test("FILES-12 closing the registry stops every poll", async t => {
  const { kernels, registry } = setup(t)
  await registry.forKernel(k1).startTransfer({ sourceKernel: k2, sourcePath: "/s/a", folder: "/home/me", conflict: "fail", move: false })
  registry.forKernel(k1).watchFolder("/home/me", () => {})
  await sleep(20)
  registry.close()
  const after = kernels[k1].requests.length
  await sleep(40)
  assert.equal(kernels[k1].requests.length, after)
})

test("a failed paste of an older cut snapshot never restores it over a later clipboard action", async t => {
  let fail!: () => void
  const failed = new Promise<never>((_resolve, reject) => { fail = () => reject(Error("The source cannot be reached.")) })
  const registry = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: () => failed })
  t.after(() => registry.close())
  registry.cut([item(k1, "/a")])
  const checked = registry.clipboard.get()!
  registry.cut([item(k2, "/b")])
  const newer = registry.clipboard.get()
  const pasting = registry.paste(k1, "/dest", checked, { conflict: "replace" })
  assert.equal(registry.clipboard.get(), newer, "the older cut does not consume B")
  registry.clearClipboard()
  fail()
  await assert.rejects(pasting, /source cannot be reached/)
  assert.equal(registry.clipboard.get(), null, "only a consumed cut may be restored after failure")
})
