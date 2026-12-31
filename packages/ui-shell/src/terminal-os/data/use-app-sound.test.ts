// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, renderHook } from "@testing-library/react"
import type { FeedWatcher, KernelId, Navigator } from "@chariox/terminal-domain"
import { playAppSound, type AppSoundTools } from "./app-sound-runtime.js"
import { useAppSound } from "./use-app-sound.js"

function sound(load: (tools: AppSoundTools) => Promise<AppSoundTools> = async tools => tools) {
  const heard: string[] = []
  let watcher!: FeedWatcher
  let watched: unknown[] = []
  const tools: AppSoundTools = {
    createPlayer: () => { heard.push("begins"); return { configure() {}, playFrame: frame => heard.push(String(frame.timestampUs)), stop: () => heard.push("silent") } },
    frame: data => ({ data: new Uint8Array([1]), timestampUs: (data as { at: number }).at, durationUs: 20_000, codec: "opus", sampleRateHz: 48_000, channels: 2 }),
  }
  const stop = playAppSound({
    watchKernelFeed(kernelId, feed, params, given) { watched = [kernelId, feed, params]; watcher = given; return () => heard.push("unwatched") },
  }, "machine" as KernelId, () => load(tools))
  return { heard, stop, watched, frame: (at: number) => watcher.snapshot({ kind: "frame", at }, ""), tell: (data: unknown) => watcher.snapshot(data, ""), refuse: () => watcher.refused?.({ code: "device_locked", message: "" }) }
}
const settled = () => new Promise(resolve => setImmediate(resolve))

test("a sound of an App on another machine plays here, from its first frame, and is let go when it stops", async () => {
  const { heard, stop, watched, frame, tell } = sound()
  assert.deepEqual(watched, ["machine", "app_sound", {}])
  tell({ kind: "idle" })
  assert.deepEqual(heard, [], "nothing is loaded and no sound output is opened before there is sound")
  frame(1); frame(2)
  await settled()
  frame(3)
  assert.deepEqual(heard.splice(0), ["begins", "1", "2", "3"])
  tell({ kind: "idle" })
  assert.deepEqual(heard.splice(0), ["silent"])
  frame(4)
  stop()
  assert.deepEqual(heard, ["begins", "4", "unwatched", "silent"])
})

test("on the machine's own screen, after a refusal and after the end nothing plays", async () => {
  const own = sound()
  own.tell({ kind: "local_audio" })
  await settled()
  assert.deepEqual(own.heard, [])
  const { heard, stop, frame, refuse } = sound()
  frame(1)
  refuse()
  await settled()
  assert.deepEqual(heard, [], "what came before the player was loaded is not played late")
  frame(2)
  refuse()
  assert.deepEqual(heard.splice(0), ["begins", "2", "silent"])
  frame(3)
  heard.length = 0
  stop()
  assert.deepEqual(heard, ["unwatched", "silent"])
})

test("a player that did not load is asked for again with the next frame", async () => {
  let tries = 0
  const { heard, frame } = sound(async tools => { if (++tries === 1) throw new Error("offline"); return tools })
  frame(1)
  await settled()
  frame(2)
  await settled()
  assert.deepEqual([tries, heard], [2, ["begins", "2"]])
})

test("a browser that cannot decode the sound does not offer to play it", async t => {
  t.after(cleanup)
  const watched: string[] = []
  const navigator = { watchKernelFeed: (kernelId: string) => { watched.push(kernelId); return () => {} } } as unknown as Navigator
  const before = Object.getOwnPropertyDescriptor(globalThis, "AudioDecoder")
  t.after(() => { if (before) Object.defineProperty(globalThis, "AudioDecoder", before); else Reflect.deleteProperty(globalThis, "AudioDecoder") })
  Reflect.deleteProperty(globalThis, "AudioDecoder")
  renderHook(() => useAppSound(navigator, "one\ntwo"))
  await settled()
  assert.deepEqual(watched, [])
  Object.defineProperty(globalThis, "AudioDecoder", { configurable: true, value: class {} })
  renderHook(() => useAppSound(navigator, "one\ntwo"))
  await settled()
  assert.deepEqual(watched, ["one", "two"])
})

test("a Cloud tab names itself in sessionStorage so a reload keeps the same tab id and another tab gets its own", t => {
  const makeStorage = () => {
    const map = new Map<string, string>()
    return {
      getItem: (key: string) => map.get(key) ?? null,
      setItem: (key: string, value: string) => { map.set(key, value) },
    }
  }
  const before = Object.getOwnPropertyDescriptor(globalThis.window, "sessionStorage")
  const beforeLocks = Object.getOwnPropertyDescriptor(globalThis.navigator, "locks")
  t.after(() => {
    if (before) Object.defineProperty(globalThis.window, "sessionStorage", before)
    if (beforeLocks) Object.defineProperty(globalThis.navigator, "locks", beforeLocks)
    else Reflect.deleteProperty(globalThis.navigator, "locks")
  })
  // Node 24 ships a global navigator.locks; clear it here so this test exercises the sync sessionStorage-only fallback.
  Object.defineProperty(globalThis.navigator, "locks", { configurable: true, value: undefined })

  const tabOneStorage = makeStorage()
  Object.defineProperty(globalThis.window, "sessionStorage", { configurable: true, value: tabOneStorage })
  const first = sound()
  const firstTab = (first.watched[2] as { tab?: unknown })?.tab
  assert.equal(typeof firstTab, "string", "first load passes a tab id")
  assert.match(firstTab as string, /^[A-Za-z0-9_-]{1,128}$/)
  first.stop()

  // Same tab reloads: sessionStorage keeps the same tab id.
  const reloaded = sound()
  assert.deepEqual(reloaded.watched, ["machine", "app_sound", { tab: firstTab }])
  reloaded.stop()

  // Another tab starts with empty sessionStorage and gets a distinct tab id.
  const tabTwoStorage = makeStorage()
  Object.defineProperty(globalThis.window, "sessionStorage", { configurable: true, value: tabTwoStorage })
  const otherTab = sound()
  const secondTab = (otherTab.watched[2] as { tab?: unknown })?.tab
  assert.equal(typeof secondTab, "string")
  assert.notEqual(secondTab, firstTab)
  otherTab.stop()

  // Malformed stored values are replaced with a valid tab id.
  const brokenStorage = makeStorage()
  brokenStorage.setItem("chariox.app_sound.tab", "bad tab value!")
  Object.defineProperty(globalThis.window, "sessionStorage", { configurable: true, value: brokenStorage })
  const repaired = sound()
  const repairedTab = (repaired.watched[2] as { tab?: unknown })?.tab
  assert.equal(typeof repairedTab, "string")
  assert.match(repairedTab as string, /^[A-Za-z0-9_-]{1,128}$/)
  assert.notEqual(repairedTab, "bad tab value!")
  repaired.stop()
})

test("a duplicated tab with copied sessionStorage gets a distinct tab id while a genuine reload keeps its id", async t => {
  const makeStorage = (initial?: Map<string, string>) => {
    const map = new Map<string, string>(initial)
    return {
      map,
      getItem: (key: string) => map.get(key) ?? null,
      setItem: (key: string, value: string) => { map.set(key, value) },
    }
  }
  const heldLocks = new Set<string>()
  const locks = {
    async request(name: string, options: { readonly ifAvailable: true }, callback: (lock: unknown | null) => Promise<void> | void) {
      if (options.ifAvailable && heldLocks.has(name)) {
        await callback(null)
        return
      }
      heldLocks.add(name)
      try {
        await callback({ name })
      } finally {
        heldLocks.delete(name)
      }
    },
  }
  const beforeStorage = Object.getOwnPropertyDescriptor(globalThis.window, "sessionStorage")
  const beforeLocks = Object.getOwnPropertyDescriptor(globalThis.navigator, "locks")
  t.after(() => {
    globalThis.window.dispatchEvent(new globalThis.window.Event("pagehide"))
    if (beforeStorage) Object.defineProperty(globalThis.window, "sessionStorage", beforeStorage)
    if (beforeLocks) Object.defineProperty(globalThis.navigator, "locks", beforeLocks)
    else Reflect.deleteProperty(globalThis.navigator, "locks")
  })
  Object.defineProperty(globalThis.navigator, "locks", { configurable: true, value: locks })

  const watchTab = async (storage: ReturnType<typeof makeStorage>) => {
    Object.defineProperty(globalThis.window, "sessionStorage", { configurable: true, value: storage })
    let watchedTab: string | undefined
    const stop = playAppSound({
      watchKernelFeed(_kernelId, _feed, given) {
        watchedTab = (given as Record<string, string>).tab
        return () => {}
      },
    }, "machine" as KernelId)
    await settled()
    await settled()
    return { tab: watchedTab, stop }
  }

  // Tab A opens and holds an exclusive lock on its tab id.
  const tabAStorage = makeStorage()
  const tabA = await watchTab(tabAStorage)
  assert.equal(typeof tabA.tab, "string")
  assert.equal(tabAStorage.getItem("chariox.app_sound.tab"), tabA.tab)

  // Watching a second kernel inside the same live Tab A reuses Tab A's claimed tab id.
  const tabASecondKernel = await watchTab(tabAStorage)
  assert.equal(tabASecondKernel.tab, tabA.tab)
  tabASecondKernel.stop()

  // Duplicating Tab A into Tab B copies Tab A's sessionStorage while Tab A is still open.
  // Because Tab A holds the Web Lock, Tab B must mint its own distinct id and update its storage.
  const tabBStorage = makeStorage(tabAStorage.map)
  assert.equal(tabBStorage.getItem("chariox.app_sound.tab"), tabA.tab)
  const tabB = await watchTab(tabBStorage)
  assert.equal(typeof tabB.tab, "string")
  assert.notEqual(tabB.tab, tabA.tab, "duplicated tab must not inherit open original tab id")
  assert.equal(tabBStorage.getItem("chariox.app_sound.tab"), tabB.tab)

  // Genuine reload of Tab A: Tab A unloads (pagehide releases its Web Lock), then Load 2 runs
  // with Tab A's preserved sessionStorage and keeps Tab A's original tab id.
  tabA.stop()
  tabB.stop()
  globalThis.window.dispatchEvent(new globalThis.window.Event("pagehide"))
  await settled()
  const tabAReloadedStorage = makeStorage(tabAStorage.map)
  const tabAReloaded = await watchTab(tabAReloadedStorage)
  assert.equal(tabAReloaded.tab, tabA.tab, "genuine reload preserves original tab id")
  tabAReloaded.stop()
})

test("playAppSound and useAppSound report active Web Audio playback so silent updates do not interrupt Music", async t => {
  t.after(cleanup)
  const states: boolean[] = []
  let watcher!: FeedWatcher
  const tools: AppSoundTools = {
    createPlayer: () => ({ configure() {}, playFrame() {}, stop() {} }),
    frame: data => ({ data: new Uint8Array([1]), timestampUs: (data as { at: number }).at, durationUs: 20_000, codec: "opus", sampleRateHz: 48_000, channels: 2 }),
  }
  const stop = playAppSound({
    watchKernelFeed(_kernelId, _feed, _params, given) { watcher = given; return () => {} },
  }, "machine" as KernelId, async () => tools, playing => states.push(playing))

  watcher.snapshot({ kind: "idle" }, "")
  assert.deepEqual(states, [])
  watcher.snapshot({ kind: "frame", at: 1 }, "")
  await settled()
  assert.deepEqual(states, [true])
  watcher.snapshot({ kind: "idle" }, "")
  assert.deepEqual(states, [true, false])
  watcher.snapshot({ kind: "frame", at: 2 }, "")
  stop()
  assert.deepEqual(states, [true, false, true, false])
})
