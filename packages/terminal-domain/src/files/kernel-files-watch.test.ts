// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { KernelFilesModel, type FilesModelOptions } from "./kernel-files.js"
import { FakeKernel, sleep } from "./fake-kernel.testing.js"

test("FILES-WATCH open folders and files make no idle read requests", async () => {
  const kernel = new FakeKernel()
  kernel.put("/home/me/note.txt", "before")
  const listeners = new Map<string, () => void>()
  const options = { pollMs: 5, watch: (path: string, changed: () => void) => { listeners.set(path, changed); queueMicrotask(changed); return () => { listeners.delete(path) } } } as FilesModelOptions
  const files = new KernelFilesModel("k1" as KernelId, kernel.send, options)
  let changed = 0
  const folder = files.watchFolder("/home/me")
  const file = files.watchFile("/home/me/note.txt", () => { changed++ }, () => {})
  try {
    await sleep(40)
    const before = kernel.requests.length
    await sleep(50)
    assert.equal(kernel.requests.length, before, "idle watches must not poll ListKernelDirectory or StatKernelFile")
    kernel.put("/home/me/note.txt", "after")
    listeners.get("/home/me/note.txt")!()
    await sleep(20)
    assert.equal(changed, 1)
  } finally { folder(); file(); files.close() }
  assert.equal(listeners.size, 0)
})

const settle = async () => { for (let turn = 0; turn < 30; turn++) await Promise.resolve() }

test("FILES-WATCH a folder whose read failed after a native change is read again until the read works, with no second change", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const kernel = new FakeKernel()
  kernel.put("/home/me/a.txt", "a")
  const listeners = new Map<string, () => void>()
  let failing = false
  const send = (request: KernelRequest) => failing && "ListKernelDirectory" in request ? Promise.reject(Error("The kernel connection attempt timed out.")) : kernel.send(request)
  const files = new KernelFilesModel("k1" as KernelId, send, { pollMs: 5, watch: (path, changed) => { listeners.set(path, changed); return () => { listeners.delete(path) } } } as FilesModelOptions)
  const warn = console.warn
  console.warn = () => {}
  const seen: string[][] = []
  const stop = files.watchFolder("/home/me", listing => seen.push(listing.entries.map(entry => entry.name)))
  try {
    await files.list("/home/me")
    kernel.put("/home/me/b.txt", "b")
    failing = true
    listeners.get("/home/me")!()
    await settle()
    t.mock.timers.tick(1_500)
    await settle()
    assert.deepEqual(seen, [], "the failed read showed nothing new")
    failing = false
    t.mock.timers.tick(2_600)
    await settle()
    assert.deepEqual(seen.at(-1), ["a.txt", "b.txt"], "the retry fetched the change nobody announced again")
  } finally { console.warn = warn; stop(); files.close() }
})

test("FILES-WATCH a file whose stat failed after a native change is read again and a stopped watch retries no more", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const kernel = new FakeKernel()
  kernel.put("/home/me/note.txt", "before")
  const listeners = new Map<string, () => void>()
  let failing = false
  const send = (request: KernelRequest) => failing && "StatKernelFile" in request ? Promise.reject(Error("The kernel connection attempt timed out.")) : kernel.send(request)
  const files = new KernelFilesModel("k1" as KernelId, send, { pollMs: 5, watch: (path, changed) => { listeners.set(path, changed); return () => { listeners.delete(path) } } } as FilesModelOptions)
  const warn = console.warn
  console.warn = () => {}
  const changes: string[] = []
  const stop = files.watchFile("/home/me/note.txt", info => changes.push(String(info.size)), () => {})
  try {
    await settle()
    kernel.put("/home/me/note.txt", "after it")
    failing = true
    listeners.get("/home/me/note.txt")!()
    await settle()
    failing = false
    t.mock.timers.tick(2_600)
    await settle()
    assert.deepEqual(changes, ["8"])
    failing = true
    kernel.put("/home/me/note.txt", "once more")
    listeners.get("/home/me/note.txt")!()
    await settle()
    stop()
    failing = false
    const before = kernel.requests.length
    t.mock.timers.tick(30_000)
    await settle()
    assert.equal(kernel.requests.length, before, "no read after the window closed")
  } finally { console.warn = warn; stop(); files.close() }
})
