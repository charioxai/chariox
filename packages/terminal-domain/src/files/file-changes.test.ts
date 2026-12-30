// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "../store.js"
import { noKernels } from "../navigator/kernels-store.js"
import { kernelResourcesSentinel, type KernelEventRecord, type KernelId, type KernelLink, type KernelLinkStatus } from "../platform/kernel-link.js"
import { FileChanges } from "./file-changes.js"
import { FilesRegistry } from "./registry.js"
import { FakeKernel, sleep } from "./fake-kernel.testing.js"

type TestLink = { kernel: KernelId; sets: unknown[]; emit: (event: KernelEventRecord) => void; closed: boolean }

/** A kernel link that refuses a whole set naming a path that is gone, in the kernel's words. */
function missingPathsLink(gone: Set<string>, sets: string[][]): KernelLink {
  return {
    onEvent: () => () => {},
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
    status: () => ({ state: "ready", protocol: null }),
    close: async () => {},
  } as unknown as KernelLink
}

/** A link of the navigator's per-machine kind; `fail` makes its registrations fail, `state` is what its status reports. */
function watchLink(kernel: KernelId, links: TestLink[], behaviour: { fail?: Error; state?: KernelLinkStatus["state"] } = {}): KernelLink {
  let listener = (_event: KernelEventRecord) => {}
  const link: TestLink = { kernel, sets: [], emit: event => listener(event), closed: false }
  links.push(link)
  return {
    onEvent: (changed: (event: KernelEventRecord) => void) => { listener = changed; return () => { listener = () => {} } },
    watchResources: async (watches: readonly { params?: unknown }[]) => {
      if (behaviour.fail) throw behaviour.fail
      const params = (watches[0]?.params ?? { paths: [] }) as { paths: string[]; kernel?: string }
      link.sets.push({ paths: params.paths, kernel: params.kernel })
      return []
    },
    status: () => ({ state: behaviour.state ?? "ready", protocol: null } as KernelLinkStatus),
    close: async () => { link.closed = true },
  } as unknown as KernelLink
}

test("FILES-WATCH every machine watches on its own link, shares path watches and releases its links", async () => {
  const a = "a" as KernelId, b = "b" as KernelId
  const kernels = { a: new FakeKernel(), b: new FakeKernel() }
  const links: TestLink[] = []
  const registry = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: (id, request) => kernels[id as "a"].send(request), openFileWatchLink: id => watchLink(id, links) })
  const stopA = registry.forKernel(a).watchFolder("/home/me"), stopB = registry.forKernel(b).watchFolder("/home/me")
  const stopSecond = registry.forKernel(b).watchFolder("/home/me")
  await sleep(10)
  assert.deepEqual(links.map(link => link.kernel), [a, b], "the second machine does not ride on the first one")
  assert.deepEqual(links[1]!.sets, [{ paths: ["/home/me"], kernel: undefined }])
  const count = kernels.b.requests.length
  links[1]!.emit({ event: "kernel_resource_changed", resource: "file_changes" } as KernelEventRecord)
  await sleep(10)
  assert.ok(kernels.b.requests.length > count, "an event refreshes its machine's data through the existing data layer")
  stopSecond()
  await sleep(5)
  assert.equal(links[1]!.sets.length, 1, "the other window still owns the path")
  stopA(); stopB()
  await sleep(5)
  assert.deepEqual(links[1]!.sets.at(-1), { paths: [], kernel: undefined }, "the last window gone, the set is empty")
  registry.close()
  assert.ok(links.every(link => link.closed))
})

test("FILES-WATCH a machine's watch needs no other machine", async () => {
  const a = "a" as KernelId, b = "b" as KernelId
  const links: TestLink[] = []
  const away = new Set<KernelId>([a])
  const registry = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: async () => ({}), openFileWatchLink: id => watchLink(id, links, away.has(id) ? { fail: new Error("away"), state: "unreachable" } : {}) })
  registry.forKernel(a).watchFolder("/a")
  const stop = registry.forKernel(b).watchFolder("/b")
  await sleep(10)
  const linkB = links.find(link => link.kernel === b)!
  assert.deepEqual(linkB.sets, [{ paths: ["/b"], kernel: undefined }], "machine B registered its watch while machine A was away")
  stop()
  registry.close()
})

test("FILES-WATCH a watch link whose first connection failed is replaced and gets the whole watch set", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const kernel = "k" as KernelId
  const links: TestLink[] = []
  let attempts = 0
  const registry = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: async () => ({}), openFileWatchLink: id => watchLink(id, links, ++attempts === 1 ? { fail: new Error("The kernel connection attempt timed out."), state: "unreachable" } : {}) })
  const model = registry.forKernel(kernel)
  const stopA = model.watchFolder("/a"), stopB = model.watchFolder("/b")
  const settle = async () => { for (let turn = 0; turn < 20; turn++) await Promise.resolve() }
  try {
    await settle()
    assert.equal(links.length, 1, "the failed link is replaced when the pause after the failure is over, not before")
    t.mock.timers.tick(1_250)
    await settle()
    assert.equal(links.length, 2)
    assert.equal(links[0]!.closed, true)
    assert.deepEqual(links[1]!.sets.at(-1), { paths: ["/a", "/b"], kernel: undefined })
    links[1]!.emit({ event: "kernel_resource_changed", resource: "file_changes" } as KernelEventRecord)
    assert.equal(links.length, 2, "events of the new link are heard, and nothing opens another link")
  } finally { stopA(); stopB(); registry.close() }
})

test("FILES-WATCH a link that is winning its connection back is kept", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const links: TestLink[] = []
  const registry = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: async () => ({}), openFileWatchLink: id => watchLink(id, links, { fail: new Error("The connection to the relay was lost."), state: "reconnecting" }) })
  const stop = registry.forKernel("k" as KernelId).watchFolder("/a")
  try {
    for (let round = 0; round < 3; round++) { for (let turn = 0; turn < 20; turn++) await Promise.resolve(); t.mock.timers.tick(15_000) }
    assert.equal(links.length, 1, "a reconnecting link recovers on its own")
  } finally { stop(); registry.close() }
})

test("FILES-WATCH a new binding of the feed sends the watch set again", async () => {
  const sent: unknown[] = []
  let listener = (_event: KernelEventRecord) => {}
  const link = { onEvent: (changed: (event: KernelEventRecord) => void) => { listener = changed; return () => {} }, watchResources: async (watches: unknown) => { sent.push(watches); return [] }, status: () => ({ state: "ready", protocol: null }), close: async () => {} } as unknown as KernelLink
  const changes = new FileChanges(() => link)
  changes.watch("/home/me", () => {})
  await sleep(5)
  listener({ event: "transport_resumed", session_id: kernelResourcesSentinel } as KernelEventRecord)
  await sleep(5)
  assert.equal(sent.length, 2)
  assert.deepEqual(sent[1], [{ resource: "file_changes", params: { paths: ["/home/me"] }, known_revision: null }])
  changes.close()
})

test("FILES-WATCH a relay that refuses every socket is asked again with a growing pause, not once for each step of a person's navigation", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const links: TestLink[] = []
  let relay: "refusing" | "accepting" = "refusing"
  const registry = new FilesRegistry({ kernels: createStore(noKernels), requestKernel: async () => ({}), openFileWatchLink: id => watchLink(id, links, relay === "refusing" ? { fail: new Error("The kernel connection attempt timed out."), state: "unreachable" } : {}) })
  const settle = async () => { for (let turn = 0; turn < 20; turn++) await Promise.resolve() }
  const stops: (() => void)[] = []
  const windows = ["a", "b"].map(id => registry.forKernel(id as KernelId))
  try {
    // Five seconds of two windows opening and leaving folders, a quarter second apart.
    for (let step = 0; step < 20; step++) {
      for (const [index, model] of windows.entries()) { stops.push(model.watchFolder(`/w${index}/step${step}`)); if (stops.length > 4) stops.shift()!() }
      await settle()
      t.mock.timers.tick(250)
    }
    await settle()
    assert.ok(links.length <= 10, `${links.length} links were opened in five seconds for two windows`)
    // The relay is back: both windows send their whole watch set again within the longest pause plus its jitter.
    relay = "accepting"
    for (let step = 0; step < 6; step++) { await settle(); t.mock.timers.tick(1_000) }
    await settle()
    for (const id of ["a", "b"]) {
      const last = links.filter(link => link.kernel === id).at(-1)!
      assert.ok((last.sets.at(-1) as { paths: string[] } | undefined)?.paths.length, `machine ${id} watches again after the relay accepts`)
    }
  } finally { for (const stop of stops) stop(); registry.close() }
})

test("FILES-WATCH a folder that vanished does not stop the watch of the folders that are still there", async () => {
  const gone = new Set<string>(), sets: string[][] = []
  const changes = new FileChanges(() => missingPathsLink(gone, sets))
  const stopA = changes.watch("/home/me/a", () => {}), stopB = changes.watch("/home/me/b", () => {})
  await sleep(5)
  assert.deepEqual(sets.at(-1), ["/home/me/a", "/home/me/b"])
  gone.add("/home/me/a")
  // The person goes on in the other window: the set goes out again with the folder that is gone still in it.
  const stopC = changes.watch("/home/me/c", () => {})
  await sleep(5)
  assert.deepEqual(sets.at(-1), ["/home/me", "/home/me/b", "/home/me/c"], "the vanished folder is watched through the folder that held it, the others keep their watch")
  gone.delete("/home/me/a")
  stopC()
  await sleep(5)
  assert.deepEqual(sets.at(-1), ["/home/me/a", "/home/me/b"], "the folder is watched itself again once it is back")
  stopA(); stopB(); changes.close()
})

test("FILES-WATCH a folder that came back is watched itself again by the event of the folder that held it, with no other change of the watch set", async () => {
  const gone = new Set<string>(), sets: string[][] = []
  let emit = (_event: KernelEventRecord) => {}
  const link = missingPathsLink(gone, sets) as unknown as { onEvent: (listener: (event: KernelEventRecord) => void) => () => void }
  link.onEvent = listener => { emit = listener; return () => {} }
  const changes = new FileChanges(() => link as unknown as KernelLink)
  const read: string[] = []
  const stopA = changes.watch("/home/me/a", () => read.push("a")), stopB = changes.watch("/home/me/b", () => {})
  await sleep(5)
  gone.add("/home/me/a")
  const stopC = changes.watch("/home/me/c", () => {})
  await sleep(5)
  assert.deepEqual(sets.at(-1), ["/home/me", "/home/me/b", "/home/me/c"])
  // The folder is created again: its parent reports it, and nobody opens or closes a folder.
  gone.delete("/home/me/a")
  emit({ event: "kernel_resource_changed", resource: "file_changes" } as KernelEventRecord)
  await sleep(5)
  assert.deepEqual(sets.at(-1), ["/home/me/a", "/home/me/b", "/home/me/c"], "the changes inside the folder are watched again")
  assert.ok(read.length > 0, "the folder reads its listing again")
  const count = sets.length
  emit({ event: "kernel_resource_changed", resource: "file_changes" } as KernelEventRecord)
  await sleep(5)
  assert.equal(sets.length, count, "a healthy watch set is not sent again by every event")
  stopA(); stopB(); stopC(); changes.close()
})

/** A link of a kernel that refuses paths that are gone and answers every successful registration with the first event of a new epoch, after `initialDelayMs`. */
function epochLink(gone: Set<string>, sets: string[][], initialDelayMs = 0, onRefusal: (count: number) => void = () => {}) {
  const state = { emit: (_event: KernelEventRecord) => {}, epoch: 0, refusals: 0 }
  const link = {
    onEvent: (listener: (event: KernelEventRecord) => void) => { state.emit = listener; return () => {} },
    watchResources: async (watches: readonly { params?: unknown }[]) => {
      const paths = ((watches[0]?.params ?? { paths: [] }) as { paths: string[] }).paths
      const missing = paths.find(path => gone.has(path))
      if (missing !== undefined) { onRefusal(++state.refusals); return [{ resource: "file_changes", params: { paths }, code: "invalid_request", message: `cannot watch ${missing}: No such file or directory (os error 2)` }] }
      sets.push(paths)
      const initial = `epoch${++state.epoch}:0`
      setTimeout(() => state.emit({ event: "kernel_resource_changed", resource: "file_changes", revision: initial } as unknown as KernelEventRecord), initialDelayMs)
      return []
    },
    send: async (request: { StatKernelFile?: { path: string } }) => {
      const path = request.StatKernelFile!.path
      return { KernelFileStat: { stat: gone.has(path) ? { exists: false } : { exists: true, path, kind: "directory" } } }
    },
    status: () => ({ state: "ready", protocol: null }),
    close: async () => {},
  } as unknown as KernelLink
  return { link, state }
}

test("FILES-WATCH a folder that stays gone is not tried again by the kernel's initial event of each registration", async () => {
  const gone = new Set<string>(["/home/me/a"]), sets: string[][] = []
  const { link, state } = epochLink(gone, sets)
  const changes = new FileChanges(() => link)
  const read: string[] = []
  const stopA = changes.watch("/home/me/a", () => read.push("a")), stopB = changes.watch("/home/me/b", () => {})
  await sleep(20)
  const stopC = changes.watch("/home/me/c", () => {})
  await sleep(50)
  assert.deepEqual(sets.at(-1), ["/home/me", "/home/me/b", "/home/me/c"])
  assert.equal(sets.length, 2, "one registration for each change of the set and none for the initial events")
  const settled = sets.length
  await sleep(50)
  assert.equal(sets.length, settled, "registrations settle")
  // A real change of the folder that held it is still seen.
  gone.delete("/home/me/a")
  state.emit({ event: "kernel_resource_changed", resource: "file_changes", revision: `epoch${state.epoch}:1` } as unknown as KernelEventRecord)
  await sleep(20)
  assert.deepEqual(sets.at(-1), ["/home/me/a", "/home/me/b", "/home/me/c"], "the folder is watched itself again once it is back")
  stopA(); stopB(); stopC(); changes.close()
})

for (const recreatedAtRefusal of [1, 2, 3]) {
  test(`FILES-WATCH a folder that came back while the kernel was refusing its registration (refusal ${recreatedAtRefusal}) is watched itself again, whichever registration it was`, async () => {
    const gone = new Set<string>(["/home/me/a"]), sets: string[][] = []
    // The folder is created again after that refusal, before the fallback that replaces it is installed: the folder that held it reports nothing.
    let recreated = false
    const { link } = epochLink(gone, sets, 0, count => { if (count === recreatedAtRefusal) { gone.delete("/home/me/a"); recreated = true } })
    const changes = new FileChanges(() => link)
    const stopA = changes.watch("/home/me/a", () => {}), stopB = changes.watch("/home/me/b", () => {})
    await sleep(80)
    assert.deepEqual(sets.at(-1), recreated ? ["/home/me/a", "/home/me/b"] : ["/home/me", "/home/me/b"], "the folder is watched itself once it is back, so a write inside it is seen")
    stopA(); stopB(); changes.close()
  })
}

test("FILES-WATCH a folder opened through a link whose target is gone does not drop the healthy watches", async () => {
  // The kernel keeps the previous watch until a registration is accepted only if it is not refused: a refused set drops it, so a refused path must never be sent again.
  const dangling = new Set<string>(), sets: string[][] = []
  let active: string[] = [], refused = 0
  const link = {
    onEvent: () => () => {},
    watchResources: async (watches: readonly { params?: unknown }[]) => {
      const paths = ((watches[0]?.params ?? { paths: [] }) as { paths: string[] }).paths
      active = []
      const missing = paths.find(path => dangling.has(path))
      if (missing !== undefined) { refused++; return [{ resource: "file_changes", params: { paths }, code: "invalid_request", message: `cannot watch ${missing}: No such file or directory (os error 2)` }] }
      sets.push(paths)
      active = paths
      return []
    },
    // The kernel's stat follows a link, and falls back to the link itself when its target is gone.
    send: async (request: { StatKernelFile?: { path: string } }) => {
      const path = request.StatKernelFile!.path
      return { KernelFileStat: { stat: { exists: true, path, kind: dangling.has(path) ? "symlink" : "directory" } } }
    },
    status: () => ({ state: "ready", protocol: null }),
    close: async () => {},
  } as unknown as KernelLink
  const changes = new FileChanges(() => link)
  const stopLink = changes.watch("/home/me/link", () => {}), stopB = changes.watch("/home/me/b", () => {})
  await sleep(20)
  assert.deepEqual(sets.at(-1), ["/home/me/link", "/home/me/b"])
  dangling.add("/home/me/link")
  const stopC = changes.watch("/home/me/c", () => {})
  await sleep(50)
  assert.deepEqual(active, ["/home/me", "/home/me/b", "/home/me/c"], "the healthy folders keep their watch, the link is watched through the folder that holds it")
  const registrations = refused
  await sleep(50)
  assert.equal(refused, registrations, "the link is not registered again while its target is gone")
  stopLink(); stopB(); stopC(); changes.close()
})

test("FILES-WATCH a folder opened through a link whose target returns elsewhere is watched itself again without any change of the watch set", async t => {
  // The pinned kernel watches non-recursively and only the registered paths: the parent of the link reports nothing when /srv/releases/a is created again.
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const dangling = new Set<string>(), sets: string[][] = []
  let active: string[] = [], registrations = 0, stats = 0
  const link = {
    onEvent: () => () => {},
    watchResources: async (watches: readonly { params?: unknown }[]) => {
      registrations++
      const paths = ((watches[0]?.params ?? { paths: [] }) as { paths: string[] }).paths
      const missing = paths.find(path => dangling.has(path))
      if (missing !== undefined) { active = []; return [{ resource: "file_changes", params: { paths }, code: "invalid_request", message: `cannot watch ${missing}: No such file or directory (os error 2)` }] }
      sets.push(paths)
      active = paths
      return []
    },
    send: async (request: { StatKernelFile?: { path: string } }) => {
      stats++
      const path = request.StatKernelFile!.path
      return { KernelFileStat: { stat: { exists: true, path, kind: dangling.has(path) ? "symlink" : "directory" } } }
    },
    status: () => ({ state: "ready", protocol: null }),
    close: async () => {},
  } as unknown as KernelLink
  const settle = async () => { for (let turn = 0; turn < 2_000; turn++) await Promise.resolve() }
  const changes = new FileChanges(() => link)
  try {
    const stopLink = changes.watch("/home/me/links/current", () => {}), stopB = changes.watch("/home/me/b", () => {})
    await settle()
    dangling.add("/home/me/links/current")
    const stopC = changes.watch("/home/me/c", () => {})
    await settle()
    assert.deepEqual(active, ["/home/me/links", "/home/me/b", "/home/me/c"], "the healthy folders keep their watch, the link is watched through its folder")
    // While the target stays gone, revalidating only looks at the link: the watches are not sent again.
    const before = registrations
    for (let round = 0; round < 4; round++) { t.mock.timers.tick(6_250); await settle() }
    assert.equal(registrations, before, "a dangling link does not replace the healthy watches")
    assert.ok(stats > 0, "the link itself is looked at again")
    // The target is created again elsewhere than the link's folder: no event reports it.
    dangling.delete("/home/me/links/current")
    for (let round = 0; round < 2; round++) { t.mock.timers.tick(6_250); await settle() }
    assert.deepEqual(active, ["/home/me/links/current", "/home/me/b", "/home/me/c"], "the link is watched itself once its target is back")
    // Nothing keeps looking once the link is watched itself.
    const settled = stats
    for (let round = 0; round < 3; round++) { t.mock.timers.tick(6_250); await settle() }
    assert.equal(stats, settled, "a link that is watched itself is not looked at again")
    stopLink(); stopB(); stopC()
  } finally { changes.close() }
})

test("FILES-WATCH closing a link whose target is gone stops looking at it", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  let stats = 0
  const link = {
    onEvent: () => () => {},
    watchResources: async (watches: readonly { params?: unknown }[]) => {
      const paths = ((watches[0]?.params ?? { paths: [] }) as { paths: string[] }).paths
      return paths.includes("/home/me/links/current") ? [{ resource: "file_changes", params: { paths }, code: "invalid_request", message: "cannot watch /home/me/links/current: No such file or directory (os error 2)" }] : []
    },
    send: async (request: { StatKernelFile?: { path: string } }) => { stats++; return { KernelFileStat: { stat: { exists: true, path: request.StatKernelFile!.path, kind: "symlink" } } } },
    status: () => ({ state: "ready", protocol: null }),
    close: async () => {},
  } as unknown as KernelLink
  const settle = async () => { for (let turn = 0; turn < 2_000; turn++) await Promise.resolve() }
  const changes = new FileChanges(() => link)
  const stop = changes.watch("/home/me/links/current", () => {}), other = changes.watch("/home/me/b", () => {})
  await settle()
  stop()
  await settle()
  const settled = stats
  for (let round = 0; round < 3; round++) { t.mock.timers.tick(6_250); await settle() }
  assert.equal(stats, settled, "a path nobody watches is not looked at")
  other(); changes.close()
})

test("FILES-WATCH more watched paths than the kernel takes leave every window usable and every path is read again within a bounded time while all others stay open", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const sets: string[][] = []
  const link = { onEvent: () => () => {}, watchResources: async (watches: readonly { params?: unknown }[]) => { sets.push(((watches[0]?.params ?? { paths: [] }) as { paths: string[] }).paths); return [] }, status: () => ({ state: "ready", protocol: null }), close: async () => {} } as unknown as KernelLink
  const changes = new FileChanges(() => link)
  const warn = console.warn
  console.warn = () => {}
  const settle = async () => { for (let turn = 0; turn < 2_000; turn++) await Promise.resolve() }
  try {
    const resynced = new Map<string, number>()
    for (let index = 0; index < 66; index++) { const path = `/tree/${index}`; changes.watch(path, () => resynced.set(path, (resynced.get(path) ?? 0) + 1)) }
    await settle()
    assert.equal(sets.at(-1)!.length, 64, "the kernel's bound is kept")
    assert.ok(!sets.at(-1)!.includes("/tree/64") && !sets.at(-1)!.includes("/tree/65"))
    resynced.clear()
    // No path is closed: the paths beyond the bound still get their turn, so an external change in one of them is read.
    for (let round = 0; round < 4; round++) { t.mock.timers.tick(5_000); await settle() }
    assert.ok(sets.at(-1)!.length === 64, "the bound is kept while paths rotate")
    for (const path of ["/tree/64", "/tree/65"]) assert.ok((resynced.get(path) ?? 0) > 0, `${path} was registered and read again without any path closing`)
    const everyPath = new Set(sets.flat())
    assert.equal(everyPath.size, 66, "every path was registered at some point")
  } finally { console.warn = warn; changes.close() }
})

test("FILES-WATCH closing a path frees its place for the first path that waited", async () => {
  const sets: string[][] = []
  const link = { onEvent: () => () => {}, watchResources: async (watches: readonly { params?: unknown }[]) => { sets.push(((watches[0]?.params ?? { paths: [] }) as { paths: string[] }).paths); return [] }, status: () => ({ state: "ready", protocol: null }), close: async () => {} } as unknown as KernelLink
  const changes = new FileChanges(() => link)
  const warn = console.warn
  console.warn = () => {}
  try {
    const stops = new Map<string, () => void>(), resynced: string[] = []
    for (let index = 0; index < 66; index++) { const path = `/tree/${index}`; stops.set(path, changes.watch(path, () => resynced.push(path))) }
    await sleep(5)
    stops.get("/tree/3")!()
    await sleep(5)
    assert.equal(sets.at(-1)!.length, 64)
    assert.ok(sets.at(-1)!.includes("/tree/64") && !sets.at(-1)!.includes("/tree/3"), "the first path that waited takes the freed place")
    assert.deepEqual(resynced, ["/tree/64"], "it reads again, as it missed what changed while it was not watched")
  } finally { console.warn = warn; changes.close() }
})

test("Row 1467: repeated file_changes snapshot.data.error backs off instead of tight-looping warnings and watch registrations", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const links: TestLink[] = []
  const warnSpy = t.mock.method(console, "warn", () => {})
  const changes = new FileChanges(() => watchLink("k" as KernelId, links))
  const stop = changes.watch("/a", () => {})
  const settle = async () => { for (let turn = 0; turn < 12; turn++) await Promise.resolve() }
  try {
    await settle()
    const initialSets = links[0]!.sets.length
    assert.equal(initialSets, 1)

    // Simulate 20 rapid native watch error events (e.g. ENOSPC inotify limit).
    for (let i = 0; i < 20; i += 1) {
      links[0]!.emit({
        event: "kernel_resource_changed",
        resource: "file_changes",
        body: { snapshot: { data: { error: "inotify watch limit reached" } } },
      } as unknown as KernelEventRecord)
      await settle()
    }

    assert.equal(links[0]!.sets.length, initialSets, "error snapshots must back off via timer instead of immediately re-sending in a tight loop")
    assert.equal(warnSpy.mock.callCount(), 1, "repeated native watch errors log once per failure streak instead of spamming console.warn")

    // After the first backoff window (~1s with jitter <= 1.25s), retry #1 runs.
    t.mock.timers.tick(1_300)
    await settle()
    assert.equal(links[0]!.sets.length, initialSets + 1, "scheduled backoff retry #1 re-registers the watch set")

    // Consecutive async watch errors must grow backoff exponentially rather than resetting failures on register().
    links[0]!.emit({
      event: "kernel_resource_changed",
      resource: "file_changes",
      body: { snapshot: { data: { error: "inotify watch limit reached" } } },
    } as unknown as KernelEventRecord)
    await settle()
    // Attempt 2 delay is 2000ms * [0.75..1.25] = [1500..2500]ms, so 1300ms must NOT fire yet!
    t.mock.timers.tick(1_300)
    await settle()
    assert.equal(links[0]!.sets.length, initialSets + 1, "attempt #2 backoff exceeds attempt #1 window (exponential growth preserved)")
    t.mock.timers.tick(1_300)
    await settle()
    assert.equal(links[0]!.sets.length, initialSets + 2, "attempt #2 fires after grown backoff window")

    // Attempt 3 delay is 4000ms * [0.75..1.25] = [3000..5000]ms, so 2600ms must NOT fire yet!
    links[0]!.emit({
      event: "kernel_resource_changed",
      resource: "file_changes",
      body: { snapshot: { data: { error: "inotify watch limit reached" } } },
    } as unknown as KernelEventRecord)
    await settle()
    t.mock.timers.tick(2_600)
    await settle()
    assert.equal(links[0]!.sets.length, initialSets + 2, "attempt #3 backoff grows beyond attempt #2 window")
    t.mock.timers.tick(2_600)
    await settle()
    assert.equal(links[0]!.sets.length, initialSets + 3, "attempt #3 fires after grown backoff window")
    assert.equal(warnSpy.mock.callCount(), 1, "still only 1 console.warn across the entire failure streak")

    // A healthy snapshot resets the failure streak and backoff counter.
    links[0]!.emit({
      event: "kernel_resource_changed",
      resource: "file_changes",
      body: { snapshot: { data: {} } },
    } as unknown as KernelEventRecord)
    await settle()
    links[0]!.emit({
      event: "kernel_resource_changed",
      resource: "file_changes",
      body: { snapshot: { data: { error: "inotify watch limit reached" } } },
    } as unknown as KernelEventRecord)
    await settle()
    assert.equal(warnSpy.mock.callCount(), 2, "new error after healthy recovery logs once again")
    t.mock.timers.tick(1_300)
    await settle()
    assert.equal(links[0]!.sets.length, initialSets + 4, "backoff reset back to initial window after healthy snapshot")
  } finally { stop(); changes.close() }
})

test("Row 1640: transport_subscription_dropped for kernel resources re-registers the watch set after backoff and ignores other sessions or empty sets", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const links: TestLink[] = []
  const changes = new FileChanges(() => watchLink("k" as KernelId, links))
  const settle = async () => { for (let turn = 0; turn < 20; turn++) await Promise.resolve() }
  const stop = changes.watch("/home/me", () => {})
  try {
    await settle()
    const initialSets = links[0]!.sets.length
    assert.equal(initialSets, 1)

    // Unrelated session drops must not trigger a file_changes re-registration.
    links[0]!.emit({ event: "transport_subscription_dropped", session_id: "session-other", message: "storage full" } as KernelEventRecord)
    links[0]!.emit({ event: "transport_subscription_dropped", session_id: "__ui_surface__", message: "storage full" } as KernelEventRecord)
    t.mock.timers.tick(5_000)
    await settle()
    assert.equal(links[0]!.sets.length, initialSets, "other subscription drops do not re-register file_changes")

    // Kernel resources drop schedules one backed-off re-registration (deduplicated if repeated before firing).
    links[0]!.emit({ event: "transport_subscription_dropped", session_id: kernelResourcesSentinel, message: "storage full" } as KernelEventRecord)
    links[0]!.emit({ event: "transport_subscription_dropped", session_id: kernelResourcesSentinel, message: "storage full" } as KernelEventRecord)
    await settle()
    assert.equal(links[0]!.sets.length, initialSets, "re-registration waits out backoff instead of retrying synchronously")
    t.mock.timers.tick(1_300)
    await settle()
    assert.equal(links[0]!.sets.length, initialSets + 1, "watch set re-registered once after backoff")
    assert.deepEqual(links[0]!.sets.at(-1), { paths: ["/home/me"], kernel: undefined })

    // When no paths are watched, a kernel resources drop schedules nothing.
    stop()
    await settle()
    const afterStopSets = links[0]!.sets.length
    links[0]!.emit({ event: "transport_subscription_dropped", session_id: kernelResourcesSentinel, message: "storage full" } as KernelEventRecord)
    t.mock.timers.tick(5_000)
    await settle()
    assert.equal(links[0]!.sets.length, afterStopSets, "no retry scheduled when watch set is empty")
  } finally { stop(); changes.close() }
})

test("Row 2680: scoped file_changes events call only named paths, fall back to full resync in doubt, and preserve substituted gone paths", async () => {
  const links: TestLink[] = []
  const changes = new FileChanges(() => watchLink("k" as KernelId, links))
  const hits: Record<string, number> = { "/": 0, "/a": 0, "/a/b": 0, "/a/b/c": 0 }
  const stops = Object.keys(hits).map(path => changes.watch(path, () => { hits[path]! += 1 }))
  const reset = () => { for (const k of Object.keys(hits)) hits[k] = 0 }
  try {
    await sleep(10)
    assert.deepEqual(links[0]!.sets.at(-1), { paths: ["/", "/a", "/a/b", "/a/b/c"], kernel: undefined })

    // Scoped single-folder event: only /a runs.
    links[0]!.emit({
      event: "kernel_resource_changed",
      resource: "file_changes",
      revision: "e1:1",
      body: { snapshot: { data: { resync: false, paths: ["/a"], error: null } } },
    } as unknown as KernelEventRecord)
    assert.deepEqual(hits, { "/": 0, "/a": 1, "/a/b": 0, "/a/b/c": 0 }, "scoped single-path event calls only /a")

    // Scoped two-folder event (new file in /a/b updates /a/b and parent /a): only those two run.
    reset()
    links[0]!.emit({
      event: "kernel_resource_changed",
      resource: "file_changes",
      revision: "e1:2",
      body: { snapshot: { data: { resync: false, paths: ["/a", "/a/b"], error: null } } },
    } as unknown as KernelEventRecord)
    assert.deepEqual(hits, { "/": 0, "/a": 1, "/a/b": 1, "/a/b/c": 0 }, "scoped two-path event calls only /a and /a/b")

    // Every fallback / doubt case still runs all watched callbacks.
    const fullCases: readonly [string, Record<string, unknown>][] = [
      ["explicit resync:true", { revision: "e1:3", body: { snapshot: { data: { resync: true, error: null } } } }],
      ["initial :0 revision", { revision: "e1:0", body: { snapshot: { data: { resync: false, paths: ["/a"], error: null } } } }],
      ["missing paths", { revision: "e1:4", body: { snapshot: { data: { resync: false, error: null } } } }],
      ["empty paths", { revision: "e1:5", body: { snapshot: { data: { resync: false, paths: [], error: null } } } }],
      ["older kernel without resync/paths", { revision: "e1:6", body: { snapshot: { data: {} } } }],
      ["watcher error", { revision: "e1:7", body: { snapshot: { data: { resync: false, paths: ["/a"], error: "watch ended" } } } }],
    ]
    for (const [label, payload] of fullCases) {
      reset()
      links[0]!.emit({ event: "kernel_resource_changed", resource: "file_changes", ...payload } as unknown as KernelEventRecord)
      assert.deepEqual(hits, { "/": 1, "/a": 1, "/a/b": 1, "/a/b/c": 1 }, `${label} must resync every watched path`)
    }
  } finally {
    for (const stop of stops) stop()
    changes.close()
  }

  // Substituted gone path: unrelated scoped event does not re-register; event on its standing-in parent does.
  const gone = new Set(["/a/gone"])
  const sets: string[][] = []
  let listener: (event: KernelEventRecord) => void = () => {}
  const subLink: KernelLink = {
    ...missingPathsLink(gone, sets),
    onEvent: (cb: (event: KernelEventRecord) => void) => { listener = cb; return () => { listener = () => {} } },
  } as unknown as KernelLink
  const subChanges = new FileChanges(() => subLink)
  let goneHits = 0
  let otherHits = 0
  const stopGone = subChanges.watch("/a/gone", () => { goneHits += 1 })
  const stopOther = subChanges.watch("/other", () => { otherHits += 1 })
  try {
    await sleep(15)
    assert.deepEqual(sets.at(-1), ["/a", "/other"], "/a stands in for gone /a/gone")
    const setsBefore = sets.length

    listener({
      event: "kernel_resource_changed",
      resource: "file_changes",
      revision: "e2:1",
      body: { snapshot: { data: { resync: false, paths: ["/other"], error: null } } },
    } as unknown as KernelEventRecord)
    await sleep(15)
    assert.equal(otherHits, 1)
    assert.equal(goneHits, 0)
    assert.equal(sets.length, setsBefore, "unrelated scoped path does not re-register substituted watch")

    gone.delete("/a/gone")
    listener({
      event: "kernel_resource_changed",
      resource: "file_changes",
      revision: "e2:2",
      body: { snapshot: { data: { resync: false, paths: ["/a"], error: null } } },
    } as unknown as KernelEventRecord)
    await sleep(15)
    assert.ok(goneHits >= 1, "scoped event on standing-in parent notifies substituted path")
    assert.deepEqual(sets.at(-1), ["/a/gone", "/other"], "scoped event on standing-in parent re-registers returned path")
  } finally {
    stopGone()
    stopOther()
    subChanges.close()
  }
})
