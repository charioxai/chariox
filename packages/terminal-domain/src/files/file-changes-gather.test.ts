// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "../store.js"
import { noKernels } from "../navigator/kernels-store.js"
import { kernelResourcesSentinel, type KernelEventRecord, type KernelId, type KernelLink, type KernelLinkStatus } from "../platform/kernel-link.js"
import type { FileInfo } from "./api.js"
import { FakeKernel } from "./fake-kernel.testing.js"
import { FileChanges } from "./file-changes.js"
import { FilesRegistry } from "./registry.js"

const k1 = "k1" as KernelId
const k2 = "k2" as KernelId

interface ControlledLink {
  readonly kernelId: KernelId
  readonly sets: string[][]
  readonly emit: (event: KernelEventRecord) => void
  readonly link: KernelLink
}

function makeLink(kernelId: KernelId, gone = new Set<string>()): ControlledLink {
  let listener = (_event: KernelEventRecord) => {}
  const sets: string[][] = []
  const link = {
    onEvent: (cb: (event: KernelEventRecord) => void) => { listener = cb; return () => { listener = () => {} } },
    watchResources: async (watches: readonly { params?: unknown }[]) => {
      const paths = ((watches[0]?.params ?? { paths: [] }) as { paths: string[] }).paths
      const missing = paths.find(path => gone.has(path))
      if (missing !== undefined) return [{ resource: "file_changes", params: { paths }, code: "invalid_request", message: `cannot watch ${missing}: No such file or directory (os error 2)` }]
      sets.push(paths)
      return []
    },
    send: async (request: { StatKernelFile?: { path: string } }) => {
      const path = request.StatKernelFile!.path
      return { KernelFileStat: { stat: gone.has(path) ? { exists: false } : { exists: true, path, kind: "directory" } } }
    },
    status: () => ({ state: "ready", protocol: null } as KernelLinkStatus),
    close: async () => {},
  } as unknown as KernelLink
  return { kernelId, sets, emit: event => listener(event), link }
}

const settle = async (turns = 25): Promise<void> => {
  for (let i = 0; i < turns; i += 1) await Promise.resolve()
}

const listCount = (kernel: FakeKernel): number =>
  kernel.requests.filter(request => "ListKernelDirectory" in request).length

const changeEvent = (seq: number): KernelEventRecord => ({
  event: "kernel_resource_changed",
  resource: "file_changes",
  revision: `1:${seq}`,
  body: { snapshot: { data: {} } },
} as unknown as KernelEventRecord)

test("Row 2680 A2: 10 changes in one burst with 4 columns open gather from 40 requests to 8, while 10 changes 1 s apart stay 40", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const kernel = new FakeKernel()
  const cols = ["/home/me", "/home/me/a", "/home/me/a/b", "/home/me/a/b/c"]
  for (const dir of cols) kernel.put(`${dir}/seed.txt`, "0")
  const watch = makeLink(k1)
  const registry = new FilesRegistry(
    { kernels: createStore(noKernels), requestKernel: (_id, req) => kernel.send(req), openFileWatchLink: () => watch.link },
    { pollMs: 50, visible: () => true },
  )
  const files = registry.forKernel(k1)
  const stops = cols.map(dir => files.watchFolder(dir))
  try {
    await settle()
    // Initial listings for all 4 columns before the burst.
    await Promise.all(cols.map(dir => files.refresh(dir)))
    kernel.requests.length = 0

    // Burst: 10 changes, 20 ms apart (180 ms total).
    for (let i = 1; i <= 10; i += 1) {
      kernel.put(`/home/me/a/b/c/burst-${i}.txt`, String(i))
      watch.emit(changeEvent(i))
      await settle()
      if (i === 1) {
        assert.equal(listCount(kernel), 4, "first change reads all 4 open columns immediately")
      }
      if (i < 10) t.mock.timers.tick(20)
    }
    assert.equal(listCount(kernel), 4, "changes 2..10 within 0.5 s are gathered instead of reading immediately")
    // Advance to the end of the 0.5 s window (180 + 320 = 500 ms).
    t.mock.timers.tick(320)
    await settle()
    assert.equal(listCount(kernel), 8, "10-change burst with 4 columns costs 8 ListKernelDirectory requests (2 rounds x 4)")
    assert.ok(files.cached("/home/me/a/b/c")?.entries.some(e => e.name === "burst-10.txt"), "last burst change is shown")

    // Idle after the trailing round: no timer should fire afterwards.
    t.mock.timers.tick(2_000)
    await settle()
    assert.equal(listCount(kernel), 8, "no timer exists at rest after the gathered reading")

    // 10 changes 1 second apart: each exceeds 0.5 s, so all 10 read immediately (40 requests, no saving).
    kernel.requests.length = 0
    for (let i = 1; i <= 10; i += 1) {
      kernel.put(`/home/me/a/b/c/slow-${i}.txt`, String(i))
      watch.emit(changeEvent(100 + i))
      await settle()
      assert.equal(listCount(kernel), i * 4, `change ${i} (1 s apart) reads immediately`)
      t.mock.timers.tick(1_000)
    }
    assert.equal(listCount(kernel), 40, "10 changes 1 s apart cost 40 requests (no saving)")
  } finally {
    for (const stop of stops) stop()
    registry.close()
  }
})

test("Row 2680 A2: continuous changes longer than 5 s run at most 2 rounds/s and show the very last change", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const kernel = new FakeKernel()
  const cols = ["/home/me", "/home/me/work"]
  for (const dir of cols) kernel.put(`${dir}/seed.txt`, "0")
  const watch = makeLink(k1)
  const registry = new FilesRegistry(
    { kernels: createStore(noKernels), requestKernel: (_id, req) => kernel.send(req), openFileWatchLink: () => watch.link },
    { pollMs: 50, visible: () => true },
  )
  const files = registry.forKernel(k1)
  const stops = cols.map(dir => files.watchFolder(dir))
  try {
    await settle()
    kernel.requests.length = 0

    // 105 changes every 50 ms = 5.20 s of continuous activity.
    for (let i = 0; i < 105; i += 1) {
      kernel.put(`/home/me/work/tick-${i}.txt`, String(i))
      watch.emit(changeEvent(i + 1))
      await settle()
      if (i < 104) t.mock.timers.tick(50)
    }
    // Wait out the final half-second so the last change is flushed.
    t.mock.timers.tick(500)
    await settle()

    const rounds = listCount(kernel) / cols.length
    // Over 5.5 s, at most 2 rounds/s (t = 0, 500, 1000, ..., 5500 -> 12 rounds).
    assert.ok(rounds <= 12, `expected at most 12 rounds over 5.5 s (<= 2/s), got ${rounds}`)
    assert.ok(rounds >= 11, `expected regular 0.5 s rounds (never waiting > 0.5 s), got ${rounds}`)
    assert.ok(files.cached("/home/me/work")?.entries.some(e => e.name === "tick-104.txt"), "the last change is shown")
  } finally {
    for (const stop of stops) stop()
    registry.close()
  }
})

test("Row 2680 A2: own changes (rename, move, delete, restore, upload) read at once alone and mid-burst without extra requests", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const kA = new FakeKernel()
  const kB = new FakeKernel()
  kA.put("/home/me/src/one.txt", "1")
  kA.put("/home/me/src/two.txt", "2")
  kA.put("/home/me/src/three.txt", "3")
  kA.put("/home/me/dst/keep.txt", "k")
  kB.put("/remote/box/keep.txt", "r")
  const linkA = makeLink(k1)
  const linkB = makeLink(k2)
  const links = { [k1]: linkA, [k2]: linkB } as Record<KernelId, ControlledLink>
  const kernels = { [k1]: kA, [k2]: kB } as Record<KernelId, FakeKernel>
  const registry = new FilesRegistry(
    {
      kernels: createStore(noKernels),
      requestKernel: (id, req) => kernels[id]!.send(req),
      openFileWatchLink: id => links[id]!.link,
    },
    { pollMs: 50, visible: () => true },
  )
  const filesA = registry.forKernel(k1)
  const filesB = registry.forKernel(k2)
  const stops = [
    filesA.watchFolder("/home/me/src"),
    filesA.watchFolder("/home/me/dst"),
    filesB.watchFolder("/remote/box"),
  ]
  try {
    await settle()
    await Promise.all([filesA.refresh("/home/me/src"), filesA.refresh("/home/me/dst"), filesB.refresh("/remote/box")])

    // 1. Delete (trash) ALONE: request count must not exceed main (trash's readAgain = 1 + 1 event = 2 dirs = 3 total ListKernelDirectory).
    kA.requests.length = 0
    const trashed = await filesA.trash(["/home/me/src/one.txt"])
    const afterTrashAnswer = listCount(kA)
    assert.equal(afterTrashAnswer, 1, "trash alone adds no extra reading on top of readAgain")
    linkA.emit(changeEvent(1))
    await settle()
    assert.equal(listCount(kA), 3, "native event after trash reads at once (same count as main)")

    // Wait > 0.5 s so own-change window ends.
    t.mock.timers.tick(600)

    // 2. Delete (trash) IN THE MIDDLE OF A BURST: pending gather flushes on answer, and follow-up event within 0.5 s reads at once.
    kA.requests.length = 0
    kA.put("/home/me/src/ext-1.txt", "e1")
    linkA.emit(changeEvent(2))
    await settle()
    assert.equal(listCount(kA), 2)
    t.mock.timers.tick(50)
    kA.put("/home/me/src/ext-2.txt", "e2")
    linkA.emit(changeEvent(3)) // gathered!
    await settle()
    assert.equal(listCount(kA), 2, "burst change 2 is gathered before own action")

    // Own restore runs mid-burst (while gather timer is pending).
    await filesA.restore(trashed.trashed)
    await settle()
    assert.ok(listCount(kA) >= 4, "pending gather flushed right when restore answered")
    assert.ok(filesA.cached("/home/me/src")?.entries.some(e => e.name === "one.txt"), "restored file shown immediately")
    assert.ok(filesA.cached("/home/me/src")?.entries.some(e => e.name === "ext-2.txt"), "gathered burst change also shown")

    // Event arriving 100 ms after own action's answer (still inside 0.5 s post-answer window) reads at once.
    const beforeFollowUp = listCount(kA)
    t.mock.timers.tick(100)
    kA.put("/home/me/src/post-own.txt", "p")
    linkA.emit(changeEvent(4))
    await settle()
    assert.equal(listCount(kA), beforeFollowUp + 2, "event within 0.5 s of own action reads immediately")

    // 3. Rename & same-machine move (both columns) mid-burst: immediate without waiting 0.5 s.
    t.mock.timers.tick(600)
    kA.requests.length = 0
    linkA.emit(changeEvent(5))
    await settle()
    t.mock.timers.tick(50)
    linkA.emit(changeEvent(6)) // pending gather
    await settle()
    assert.equal(listCount(kA), 2)

    const moveJob = await filesA.startTransfer({ sourceKernel: k1, sourcePath: "/home/me/src/two.txt", folder: "/home/me/dst", name: "two-renamed.txt", conflict: "fail", move: true })
    await settle()
    const afterMoveAnswer = listCount(kA)
    assert.equal(afterMoveAnswer, 4, "move/rename flushes pending gather right when answer arrives")
    // Inotify event for the move arriving 30 ms later reads immediately on both columns.
    t.mock.timers.tick(30)
    kA.nodes.delete("/home/me/src/two.txt")
    kA.put("/home/me/dst/two-renamed.txt", "2")
    linkA.emit(changeEvent(7))
    await settle()
    assert.equal(listCount(kA), 6, "move event reads both columns immediately")
    assert.ok(filesA.cached("/home/me/dst")?.entries.some(e => e.name === "two-renamed.txt"))
    assert.ok(!filesA.cached("/home/me/src")?.entries.some(e => e.name === "two.txt"))
    kA.progress(moveJob.jobId, { state: "done" })
    await filesA.refreshTransfers()

    // 4. Upload alone and mid-burst: immediate, no extra requests when alone.
    t.mock.timers.tick(600)
    kA.requests.length = 0
    await filesA.upload(new File(["hello"], "up.txt"), "/home/me/dst", { conflict: "fail" })
    assert.equal(listCount(kA), 0, "upload alone triggers no extra ListKernelDirectory before native event")
    linkA.emit(changeEvent(8))
    await settle()
    assert.equal(listCount(kA), 2, "upload native event reads immediately")
    assert.ok(filesA.cached("/home/me/dst")?.entries.some(e => e.name === "up.txt"))

    // 5. Cross-machine move (k1 -> k2, move: true) counts for BOTH machines!
    t.mock.timers.tick(600)
    kA.requests.length = 0
    kB.requests.length = 0
    // Start bursts on BOTH machines so both have pending gather timers.
    linkA.emit(changeEvent(9)); linkB.emit(changeEvent(9))
    await settle()
    t.mock.timers.tick(50)
    linkA.emit(changeEvent(10)); linkB.emit(changeEvent(10)) // both gathered
    await settle()
    assert.equal(listCount(kA), 2)
    assert.equal(listCount(kB), 1)

    await filesB.startTransfer({ sourceKernel: k1, sourcePath: "/home/me/src/three.txt", folder: "/remote/box", conflict: "fail", move: true })
    await settle()
    assert.equal(listCount(kA), 4, "cross-machine move flushes source machine k1 immediately")
    assert.equal(listCount(kB), 2, "cross-machine move flushes destination machine k2 immediately")

    // Follow-up events on BOTH machines within 0.5 s also read at once.
    t.mock.timers.tick(40)
    linkA.emit(changeEvent(11)); linkB.emit(changeEvent(11))
    await settle()
    assert.equal(listCount(kA), 6, "source machine k1 reads immediately within 0.5 s of cross-machine move")
    assert.equal(listCount(kB), 3, "destination machine k2 reads immediately within 0.5 s of cross-machine move")
  } finally {
    for (const stop of stops) stop()
    registry.close()
  }
})

test("Row 2680 A2: Downloads example in the same page (list view + second Files view) refreshes both as on main", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const kernel = new FakeKernel()
  kernel.put("/home/me/Downloads/old.txt", "0")
  kernel.put("/home/me/work/note.txt", "0")
  const watch = makeLink(k1)
  const registry = new FilesRegistry(
    { kernels: createStore(noKernels), requestKernel: (_id, req) => kernel.send(req), openFileWatchLink: () => watch.link },
    { pollMs: 50, visible: () => true },
  )
  const files = registry.forKernel(k1)
  // Window 1: list view at /home/me; Window 2: second Files view at /home/me/work.
  const stopList = files.watchFolder("/home/me")
  const stopWork = files.watchFolder("/home/me/work")
  try {
    await settle()
    await Promise.all([files.refresh("/home/me"), files.refresh("/home/me/work")])
    kernel.requests.length = 0

    // Change inside /home/me/work triggers a single event: BOTH /home/me and /home/me/work read at once!
    kernel.put("/home/me/Downloads/new-file.txt", "1")
    kernel.put("/home/me/work/note.txt", "updated")
    watch.emit(changeEvent(1))
    await settle()
    const listedPaths = kernel.requests
      .filter((r): r is { ListKernelDirectory: { path: string } } => "ListKernelDirectory" in r)
      .map(r => r.ListKernelDirectory.path)
      .sort()
    assert.deepEqual(listedPaths, ["/home/me", "/home/me/work"], "both views refresh together as on main")
  } finally {
    stopList(); stopWork(); registry.close()
  }
})

test("Row 2680 A2: hidden page never gathers, returning to visible gathers again, and close/unwatch cancel pending timer", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  let visible = false
  const kernel = new FakeKernel()
  kernel.put("/home/me/a.txt", "1")
  const watch = makeLink(k1)
  const registry = new FilesRegistry(
    { kernels: createStore(noKernels), requestKernel: (_id, req) => kernel.send(req), openFileWatchLink: () => watch.link },
    { pollMs: 50, visible: () => visible },
  )
  const files = registry.forKernel(k1)
  let stop = files.watchFolder("/home/me")
  try {
    await settle()
    kernel.requests.length = 0
    // Hidden page: 5 rapid events -> all 5 read at once, no gathering.
    for (let i = 1; i <= 5; i += 1) {
      watch.emit(changeEvent(i))
      await settle()
      t.mock.timers.tick(20)
    }
    assert.equal(listCount(kernel), 5, "hidden page delivers every change immediately without gathering")

    // Page comes back visible: first change reads at once, follow-ups within 0.5 s gather into 1.
    visible = true
    kernel.requests.length = 0
    watch.emit(changeEvent(10))
    await settle()
    assert.equal(listCount(kernel), 1, "first change after returning visible reads at once")
    t.mock.timers.tick(50)
    watch.emit(changeEvent(11))
    watch.emit(changeEvent(12))
    await settle()
    assert.equal(listCount(kernel), 1, "rapid changes while visible gather")
    t.mock.timers.tick(450)
    await settle()
    assert.equal(listCount(kernel), 2, "gathered change flushes at 0.5 s")

    // Unwatching the last path while a gathering is pending cancels the timer: zero reads afterwards.
    kernel.requests.length = 0
    t.mock.timers.tick(600)
    watch.emit(changeEvent(20))
    await settle()
    assert.equal(listCount(kernel), 1)
    t.mock.timers.tick(50)
    watch.emit(changeEvent(21)) // pending gather
    stop()
    t.mock.timers.tick(1_000)
    await settle()
    assert.equal(listCount(kernel), 1, "no read fires after the last path is unwatched")

    // close() while a gathering is pending cancels the timer: zero reads afterwards.
    kernel.put("/home/me/again/x.txt", "1")
    kernel.requests.length = 0
    stop = files.watchFolder("/home/me/again")
    await settle()
    watch.emit(changeEvent(30))
    await settle()
    assert.equal(listCount(kernel), 1)
    t.mock.timers.tick(50)
    watch.emit(changeEvent(31)) // pending gather
    registry.close()
    t.mock.timers.tick(1_000)
    await settle()
    assert.equal(listCount(kernel), 1, "no read fires after close()")
  } finally {
    stop()
    registry.close()
  }
})

test("Row 2680 A2: initial ':0', error, reconnect do not start a half second, and substituted re-registration is never gathered", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const gone = new Set<string>(["/home/me/gone"])
  const watch = makeLink(k1, gone)
  const changes = new FileChanges(() => watch.link)
  let calls = 0
  const stopA = changes.watch("/home/me/gone", () => { calls += 1 })
  const stopB = changes.watch("/home/me/ok", () => { calls += 1 })
  try {
    await settle()
    // Initial ':0' reads at once and does NOT start a 0.5 s window.
    watch.emit({ event: "kernel_resource_changed", resource: "file_changes", revision: "1:0", body: { snapshot: { data: {} } } } as unknown as KernelEventRecord)
    assert.equal(calls, 2)
    t.mock.timers.tick(30)
    watch.emit(changeEvent(1))
    assert.equal(calls, 4, "first change 30 ms after ':0' reads immediately because ':0' does not start a half second")

    // Next change 20 ms later IS gathered for reads, BUT substituted path re-registration goes out AT ONCE!
    const setsBefore = watch.sets.length
    gone.delete("/home/me/gone")
    t.mock.timers.tick(20)
    watch.emit(changeEvent(2))
    await settle()
    assert.equal(calls, 4, "reads stay gathered within 0.5 s")
    assert.ok(watch.sets.length > setsBefore, "substituted re-registration goes out at once, never gathered")
    assert.deepEqual(watch.sets.at(-1), ["/home/me/gone", "/home/me/ok"])

    // Flush pending gather, then verify error event reads at once and does NOT start a half second.
    t.mock.timers.tick(500)
    assert.equal(calls, 6)
    const warn = console.warn
    console.warn = () => {}
    try {
      watch.emit({ event: "kernel_resource_changed", resource: "file_changes", revision: "2:1", body: { snapshot: { data: { error: "inotify full" } } } } as unknown as KernelEventRecord)
      assert.equal(calls, 8, "error event reads immediately")
      t.mock.timers.tick(40)
      watch.emit(changeEvent(3))
      assert.equal(calls, 10, "change 40 ms after error reads immediately because error does not start a half second")
    } finally {
      console.warn = warn
    }

    // Reconnect (transport_resumed) does not start a half second.
    t.mock.timers.tick(20)
    watch.emit({ event: "transport_resumed", session_id: kernelResourcesSentinel } as KernelEventRecord)
    await settle()
    watch.emit(changeEvent(4))
    assert.equal(calls, 12, "first change after reconnect reads immediately")
  } finally {
    stopA(); stopB(); changes.close()
  }
})

test("Row 2680 A2: watched file open in editor shows its second change within 0.5 s", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const kernel = new FakeKernel()
  kernel.put("/home/me/doc.txt", "v1")
  const watch = makeLink(k1)
  const registry = new FilesRegistry(
    { kernels: createStore(noKernels), requestKernel: (_id, req) => kernel.send(req), openFileWatchLink: () => watch.link },
    { pollMs: 50, visible: () => true },
  )
  const files = registry.forKernel(k1)
  const seen: FileInfo[] = []
  const stop = files.watchFile("/home/me/doc.txt", info => seen.push(info), () => {})
  try {
    await settle()
    assert.equal(seen.length, 0)

    // First write at t = 0 -> shown immediately.
    kernel.put("/home/me/doc.txt", "v2-short")
    watch.emit(changeEvent(1))
    await settle()
    assert.equal(seen.length, 1)
    assert.equal(seen[0]!.size, "v2-short".length)

    // Second write at t = 100 ms (within 0.5 s) -> gathered and shown at t = 500 ms.
    t.mock.timers.tick(100)
    kernel.put("/home/me/doc.txt", "v3-longer-content")
    watch.emit(changeEvent(2))
    await settle()
    assert.equal(seen.length, 1, "second change within 0.5 s is gathered")

    t.mock.timers.tick(400)
    await settle()
    assert.equal(seen.length, 2, "second change is shown at end of the 0.5 s window")
    assert.equal(seen[1]!.size, "v3-longer-content".length)
  } finally {
    stop()
    registry.close()
  }
})

test("Row 2680 A2: visibilitychange to hidden flushes a pending gather immediately and close removes the listener", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const listeners = new Set<() => void>()
  let state: "visible" | "hidden" = "visible"
  const priorDoc = (globalThis as { document?: unknown }).document
  ;(globalThis as { document?: unknown }).document = {
    get visibilityState() { return state },
    addEventListener: (type: string, cb: () => void) => { if (type === "visibilitychange") listeners.add(cb) },
    removeEventListener: (type: string, cb: () => void) => { if (type === "visibilitychange") listeners.delete(cb) },
  }
  const watch = makeLink(k1)
  const changes = new FileChanges(() => watch.link)
  let calls = 0
  const stop = changes.watch("/home/me", () => { calls += 1 })
  try {
    await settle()
    assert.equal(listeners.size, 1, "subscribes to visibilitychange")
    watch.emit(changeEvent(1))
    assert.equal(calls, 1)
    t.mock.timers.tick(50)
    watch.emit(changeEvent(2)) // gathered
    assert.equal(calls, 1)

    // Tab becomes hidden while gather timer is pending -> flushes immediately so Chrome/Safari throttling cannot delay it.
    state = "hidden"
    for (const cb of [...listeners]) cb()
    assert.equal(calls, 2, "hiding the page flushes a pending gather at once")

    // Advancing past 0.5 s does not trigger a duplicate read.
    t.mock.timers.tick(1_000)
    assert.equal(calls, 2, "no stale gather timer remains after flushing on hide")

    changes.close()
    assert.equal(listeners.size, 0, "close() removes the visibilitychange listener")
  } finally {
    stop()
    changes.close()
    if (priorDoc === undefined) delete (globalThis as { document?: unknown }).document
    else (globalThis as { document?: unknown }).document = priorDoc
  }
})

test("Row 2680 A2: own cross-machine move running 3 s reads every 100 ms event at once on both machines, including the last event before list says done", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const kA = new FakeKernel()
  const kB = new FakeKernel()
  kA.put("/home/me/src/seed.bin", "0")
  kB.put("/remote/dst/seed.bin", "0")
  const linkA = makeLink(k1)
  const linkB = makeLink(k2)
  const links = { [k1]: linkA, [k2]: linkB } as Record<KernelId, ControlledLink>
  let transferState: "copying" | "done" = "copying"
  const jobId = "job-async-move-3s"
  const sendTo = (id: KernelId, req: Record<string, unknown>): Promise<Record<string, unknown>> => {
    if (id === k2 && "StartFileTransfer" in req) {
      return Promise.resolve({
        FileTransfer: {
          job: {
            job_id: jobId, state: transferState,
            source: { kernel: k1, path: "/home/me/src/folder" }, destination: "/remote/dst/folder",
            delete_source: true, bytes_done: 0, bytes_total: 300, files_done: 0, files_total: 30, skipped: 0,
            current: null, sha256: null, error: null, started_ms: 100, finished_ms: null,
          },
        },
      })
    }
    if (id === k2 && "ListFileTransfers" in req) {
      return Promise.resolve({
        FileTransfers: {
          jobs: [{
            job_id: jobId, state: transferState,
            source: { kernel: k1, path: "/home/me/src/folder" }, destination: "/remote/dst/folder",
            delete_source: true, bytes_done: transferState === "done" ? 300 : 150, bytes_total: 300,
            files_done: transferState === "done" ? 30 : 15, files_total: 30, skipped: 0,
            current: null, sha256: null, error: null, started_ms: 100, finished_ms: transferState === "done" ? 3100 : null,
          }],
        },
      })
    }
    return (id === k1 ? kA : kB).send(req as never)
  }
  const registry = new FilesRegistry(
    { kernels: createStore(noKernels), requestKernel: sendTo as never, openFileWatchLink: id => links[id]!.link },
    { pollMs: 1_000, visible: () => true },
  )
  const filesA = registry.forKernel(k1)
  const filesB = registry.forKernel(k2)
  const stopA = filesA.watchFolder("/home/me/src")
  const stopB = filesB.watchFolder("/remote/dst")
  try {
    await settle()
    await filesB.startTransfer({ sourceKernel: k1, sourcePath: "/home/me/src/folder", folder: "/remote/dst", conflict: "fail", move: true })
    kA.requests.length = 0
    kB.requests.length = 0

    // 30 events, 100 ms apart = 3.0 s while transfer is still reported "copying"; the last event at 3.0 s arrives BEFORE list says "done".
    for (let i = 1; i <= 30; i += 1) {
      t.mock.timers.tick(100)
      kA.put(`/home/me/src/step-${i}.txt`, String(i))
      kB.put(`/remote/dst/step-${i}.txt`, String(i))
      linkA.emit(changeEvent(i))
      linkB.emit(changeEvent(i))
      await settle()
      assert.equal(listCount(kA), i, `source k1 reads event ${i} at ${i * 100} ms immediately while move runs`)
      assert.equal(listCount(kB), i, `destination k2 reads event ${i} at ${i * 100} ms immediately while move runs`)
    }
    assert.ok(filesA.cached("/home/me/src")?.entries.some(e => e.name === "step-30.txt"), "last move event read at once on k1 before list says done")
    assert.ok(filesB.cached("/remote/dst")?.entries.some(e => e.name === "step-30.txt"), "last move event read at once on k2 before list says done")

    // List now reports done -> own-change stays open for 0.5 s tail, then gathering resumes on both machines.
    transferState = "done"
    await filesB.refreshTransfers()
    await settle()

    // 100 ms after done: still within 0.5 s tail -> immediate on both machines.
    t.mock.timers.tick(100)
    linkA.emit(changeEvent(31)); linkB.emit(changeEvent(31))
    await settle()
    assert.equal(listCount(kA), 31, "k1 immediate within 0.5 s after transfer finishes")
    assert.equal(listCount(kB), 31, "k2 immediate within 0.5 s after transfer finishes")

    // 600 ms after done (past 0.5 s tail): gathering works again on both machines!
    t.mock.timers.tick(600)
    kA.requests.length = 0; kB.requests.length = 0
    linkA.emit(changeEvent(32)); linkB.emit(changeEvent(32))
    await settle()
    t.mock.timers.tick(50)
    linkA.emit(changeEvent(33)); linkB.emit(changeEvent(33))
    await settle()
    assert.equal(listCount(kA), 1, "k1 gathers again after transfer finished + 0.5 s")
    assert.equal(listCount(kB), 1, "k2 gathers again after transfer finished + 0.5 s")
    t.mock.timers.tick(450)
    await settle()
    assert.equal(listCount(kA), 2)
    assert.equal(listCount(kB), 2)
  } finally {
    stopA(); stopB(); registry.close()
  }
})

test("Row 2680 A2: cancelled, failed, and vanished transfer jobs end own-change time so gathering resumes", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const kA = new FakeKernel()
  const kB = new FakeKernel()
  kA.put("/home/me/src/a.bin", "1")
  kB.put("/remote/dst/b.bin", "1")
  const linkA = makeLink(k1)
  const linkB = makeLink(k2)
  const links = { [k1]: linkA, [k2]: linkB } as Record<KernelId, ControlledLink>
  let jobs: Array<Record<string, unknown>> = []
  let seq = 0
  const makeJob = (id: string, state: string) => ({
    job_id: id, state,
    source: { kernel: k1, path: "/home/me/src/a.bin" }, destination: "/remote/dst/a.bin",
    delete_source: true, bytes_done: 0, bytes_total: 100, files_done: 0, files_total: 1, skipped: 0,
    current: null, sha256: null, error: null, started_ms: 100, finished_ms: state === "copying" ? null : 500,
  })
  const sendTo = (id: KernelId, req: Record<string, unknown>): Promise<Record<string, unknown>> => {
    if (id === k2 && "StartFileTransfer" in req) {
      const job = makeJob(`job-${++seq}`, "copying")
      jobs = [job]
      return Promise.resolve({ FileTransfer: { job } })
    }
    if (id === k2 && "CancelFileTransfer" in req) {
      const jobId = (req.CancelFileTransfer as { job_id: string }).job_id
      const job = makeJob(jobId, "canceled")
      jobs = [job]
      return Promise.resolve({ FileTransfer: { job } })
    }
    if (id === k2 && "ListFileTransfers" in req) {
      return Promise.resolve({ FileTransfers: { jobs } })
    }
    return (id === k1 ? kA : kB).send(req as never)
  }
  const registry = new FilesRegistry(
    { kernels: createStore(noKernels), requestKernel: sendTo as never, openFileWatchLink: id => links[id]!.link },
    { pollMs: 5_000, visible: () => true },
  )
  const filesA = registry.forKernel(k1)
  const filesB = registry.forKernel(k2)
  const stopA = filesA.watchFolder("/home/me/src")
  const stopB = filesB.watchFolder("/remote/dst")
  const assertGatheringActive = async (label: string) => {
    kA.requests.length = 0; kB.requests.length = 0
    linkA.emit(changeEvent(++seq * 10 + 1)); linkB.emit(changeEvent(seq * 10 + 1))
    await settle()
    t.mock.timers.tick(50)
    linkA.emit(changeEvent(seq * 10 + 2)); linkB.emit(changeEvent(seq * 10 + 2))
    await settle()
    assert.equal(listCount(kA), 1, `${label}: k1 gathers again`)
    assert.equal(listCount(kB), 1, `${label}: k2 gathers again`)
    t.mock.timers.tick(500)
    await settle()
    assert.equal(listCount(kA), 2, `${label}: k1 flushes gathered read`)
    assert.equal(listCount(kB), 2, `${label}: k2 flushes gathered read`)
  }
  try {
    await settle()

    // 1. Cancelled transfer ends own-change -> gathering works again after 0.5 s.
    const j1 = await filesB.startTransfer({ sourceKernel: k1, sourcePath: "/home/me/src/a.bin", folder: "/remote/dst", conflict: "fail", move: true })
    t.mock.timers.tick(1_000) // still running past 0.5 s
    await filesB.cancelTransfer(j1.jobId)
    t.mock.timers.tick(600)
    await assertGatheringActive("after cancelTransfer")

    // 2. Failed transfer seen in refreshTransfers ends own-change -> gathering works again after 0.5 s.
    const j2 = await filesB.startTransfer({ sourceKernel: k1, sourcePath: "/home/me/src/a.bin", folder: "/remote/dst", conflict: "fail", move: true })
    t.mock.timers.tick(1_000)
    jobs = [makeJob(j2.jobId, "failed")]
    await filesB.refreshTransfers()
    t.mock.timers.tick(600)
    await assertGatheringActive("after failed transfer")

    // 3. Vanished transfer (no longer listed by ListFileTransfers) ends own-change -> gathering works again after 0.5 s.
    await filesB.startTransfer({ sourceKernel: k1, sourcePath: "/home/me/src/a.bin", folder: "/remote/dst", conflict: "fail", move: true })
    t.mock.timers.tick(1_000)
    jobs = []
    await filesB.refreshTransfers()
    t.mock.timers.tick(600)
    await assertGatheringActive("after vanished transfer")

    // 4. Closing destination model while a cross-machine move is still running releases source machine k1's own-change hold!
    await filesB.startTransfer({ sourceKernel: k1, sourcePath: "/home/me/src/a.bin", folder: "/remote/dst", conflict: "fail", move: true })
    t.mock.timers.tick(1_000)
    filesB.close()
    t.mock.timers.tick(600)
    kA.requests.length = 0
    linkA.emit(changeEvent(901))
    await settle()
    t.mock.timers.tick(50)
    linkA.emit(changeEvent(902))
    await settle()
    assert.equal(listCount(kA), 1, "closing destination model releases source machine k1 own-change hold so k1 gathers again")
    t.mock.timers.tick(500)
    await settle()
    assert.equal(listCount(kA), 2)
  } finally {
    stopA(); stopB(); registry.close()
  }
})

test("Row 2680 A2: stale in-flight refreshTransfers does not prematurely end own-change hold for a transfer started mid-poll", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] })
  const kA = new FakeKernel()
  kA.put("/home/me/src/a.bin", "1")
  const linkA = makeLink(k1)
  let releaseList!: (value: Record<string, unknown>) => void
  let listCalls = 0
  const runningJob = {
    job_id: "job-mid-poll", state: "copying",
    source: { kernel: null, path: "/home/me/src/a.bin" }, destination: "/home/me/dst/a.bin",
    delete_source: true, bytes_done: 0, bytes_total: 100, files_done: 0, files_total: 1, skipped: 0,
    current: null, sha256: null, error: null, started_ms: 200, finished_ms: null,
  }
  const sendTo = (_id: KernelId, req: Record<string, unknown>): Promise<Record<string, unknown>> => {
    if ("ListFileTransfers" in req) {
      listCalls += 1
      if (listCalls === 1) return new Promise(resolve => { releaseList = resolve })
      return Promise.resolve({ FileTransfers: { jobs: [{ ...runningJob, state: "done", finished_ms: 900 }] } })
    }
    if ("StartFileTransfer" in req) return Promise.resolve({ FileTransfer: { job: runningJob } })
    return kA.send(req as never)
  }
  const registry = new FilesRegistry(
    { kernels: createStore(noKernels), requestKernel: sendTo as never, openFileWatchLink: () => linkA.link },
    { pollMs: 5_000, visible: () => true },
  )
  const files = registry.forKernel(k1)
  const stop = files.watchFolder("/home/me/src")
  try {
    await settle()
    // Start a refreshTransfers poll BEFORE startTransfer; keep it in flight.
    const stalePoll = files.refreshTransfers()
    // Start a running transfer while that poll is in flight.
    await files.startTransfer({ sourceKernel: k1, sourcePath: "/home/me/src/a.bin", folder: "/home/me/dst", conflict: "fail", move: true })
    // Now the stale poll returns [] (it ran before startTransfer!).
    releaseList({ FileTransfers: { jobs: [] } })
    await stalePoll
    // Move past 0.5 s: transfer is still running, so own-change hold MUST still be open!
    t.mock.timers.tick(700)
    kA.requests.length = 0
    linkA.emit(changeEvent(1))
    await settle()
    t.mock.timers.tick(50)
    linkA.emit(changeEvent(2))
    await settle()
    assert.equal(listCount(kA), 2, "stale refreshTransfers did not drop own-change hold for mid-poll transfer")

    // Once a subsequent poll reports done, own-change ends and gathering resumes after 0.5 s.
    await files.refreshTransfers()
    t.mock.timers.tick(600)
    kA.requests.length = 0
    linkA.emit(changeEvent(3))
    await settle()
    t.mock.timers.tick(50)
    linkA.emit(changeEvent(4))
    await settle()
    assert.equal(listCount(kA), 1, "gathering resumes once mid-poll transfer finishes")
  } finally {
    stop(); registry.close()
  }
})
