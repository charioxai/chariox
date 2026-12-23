// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { startBrowserPage } from "./page-runtime.js"
import { pageHoldsScreen } from "./screen-wake.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import type { Watched } from "./watched.js"

function makeWatched(initial: boolean): Watched & { set(next: boolean): void } {
  let current = initial
  const listeners = new Set<(value: boolean) => void>()
  return {
    get value() { return current },
    subscribe(fn: (value: boolean) => void) { listeners.add(fn); return () => { listeners.delete(fn) } },
    set(next: boolean) {
      if (current === next) return
      current = next
      for (const fn of [...listeners]) fn(next)
    },
  }
}

function makeFakeDom(): { container: HTMLElement; canvas: HTMLCanvasElement } {
  const doc = {
    activeElement: null,
    visibilityState: "visible",
    addEventListener() {},
    removeEventListener() {},
    defaultView: { addEventListener() {}, removeEventListener() {} },
  }
  const container = {
    style: {},
    inert: false,
    ownerDocument: doc,
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() { return true },
    getBoundingClientRect() { return { width: 1280, height: 800, x: 0, y: 0, left: 0, top: 0, right: 1280, bottom: 800 } },
  } as unknown as HTMLElement
  const canvas = {
    hidden: true,
    ownerDocument: doc,
  } as unknown as HTMLCanvasElement
  return { container, canvas }
}

const completePacket = {
  wire: 2,
  subscription_id: "sub-1",
  tab_id: "t-bg",
  generation: 1,
  document_id: "doc-1",
  reset: true,
  snapshot_complete: true,
  sequence: 1,
  base_sequence: null,
  css_width: 1280,
  css_height: 800,
  device_scale_factor: 1,
  scroll: [0, 0],
  focused: null,
  selection: null,
  resources: [],
  tiles: [],
  page_wheel: false,
}

test("Row 1449: hidden prefetched background tabs do not preload or open a parked tab display until watched", async t => {
  const watched = makeWatched(false)
  const { container, canvas } = makeFakeDom()
  const client = {
    localDaemonProtocolVersion: 1100,
    send: async () => ({ KernelBrowser: { result: {} } }),
  } as unknown as UserAppKernelClient

  let preloadCalls = 0
  let displayCalls = 0
  const fakeFrame = { inert: false, focus() {} }

  const page = startBrowserPage({
    client,
    binding: { tab_id: "t-bg", generation: 1, device_scale_factor: 1 },
    container,
    canvas,
    watched,
    prefetch: true,
    hideGraceMs: 5_000,
    onMode() {},
    onError() {},
    onMirror() {},
  }, {
    mirror: async () => { throw Error("v1 unused") },
    mirror2: async (_client, _container, _binding, callbacks) => {
      const mirror = {
        renderer: { frame: fakeFrame, painted: true, documentId: "doc-1" },
        close: async () => {},
        input: async () => {},
        synchronize: async () => {},
        wake() {},
      }
      queueMicrotask(() => callbacks.packet?.(completePacket as never))
      return mirror as never
    },
    display: async () => {
      displayCalls++
      return {
        tabDisplay: true,
        park: async () => {},
        next: () => new Promise(() => {}),
        close: async () => {},
      } as never
    },
    preloadDisplay: () => { preloadCalls++ },
  })
  t.after(async () => { await page.close() })

  // Wait past the 200ms warmTimer delay while the prefetched tab remains hidden.
  await new Promise(resolve => setTimeout(resolve, 280))
  assert.equal(preloadCalls, 0, "hidden prefetched tab must not preload display adapter")
  assert.equal(displayCalls, 0, "hidden prefetched tab must not open a kernel tab display stream")

  // Once the user switches to the tab (watched -> true), display warming runs normally.
  watched.set(true)
  assert.equal(preloadCalls, 1, "display adapter should preload once tab becomes watched")
  await new Promise(resolve => setTimeout(resolve, 260))
  assert.equal(displayCalls, 1, "parked tab display should warm once tab becomes watched")
})

test("Row 1449: hiding a foreground tab before the 200ms warm timer fires cancels display warming until shown again", async t => {
  const watched = makeWatched(true)
  const { container, canvas } = makeFakeDom()
  const client = {
    localDaemonProtocolVersion: 1100,
    send: async () => ({ KernelBrowser: { result: {} } }),
  } as unknown as UserAppKernelClient

  let displayCalls = 0
  const fakeFrame = { inert: false, focus() {} }

  const page = startBrowserPage({
    client,
    binding: { tab_id: "t-fg", generation: 1, device_scale_factor: 1 },
    container,
    canvas,
    watched,
    hideGraceMs: 5_000,
    onMode() {},
    onError() {},
    onMirror() {},
  }, {
    mirror: async () => { throw Error("v1 unused") },
    mirror2: async (_client, _container, _binding, callbacks) => {
      const mirror = {
        renderer: { frame: fakeFrame, painted: true, documentId: "doc-1" },
        close: async () => {},
        input: async () => {},
        synchronize: async () => {},
        wake() {},
      }
      queueMicrotask(() => callbacks.packet?.(completePacket as never))
      return mirror as never
    },
    display: async () => {
      displayCalls++
      return {
        tabDisplay: true,
        park: async () => {},
        next: () => new Promise(() => {}),
        close: async () => {},
      } as never
    },
    preloadDisplay: () => {},
  })
  t.after(async () => { await page.close() })

  // Let initial packet arrive, then hide the tab before the 200ms warmTimer fires.
  await new Promise(resolve => setTimeout(resolve, 40))
  watched.set(false)
  await new Promise(resolve => setTimeout(resolve, 260))
  assert.equal(displayCalls, 0, "tab hidden within 200ms must cancel warmTimer instead of opening a display stream")

  // Switching back to the tab resumes display warming.
  watched.set(true)
  await new Promise(resolve => setTimeout(resolve, 260))
  assert.equal(displayCalls, 1, "returning to the tab should warm its display")
})

test("row 1524: only a video that moves in the shown page holds the screen, never its sound alone", async t => {
  t.mock.timers.enable({ apis: ["setInterval"] })
  let now = 1_000
  t.mock.method(performance, "now", () => now)
  const { container, canvas } = makeFakeDom()
  type Callbacks = { packet?(packet: unknown): void; regions?(slots: unknown[]): void }
  let mirror!: Callbacks, playing = false, moving = false
  const frames = new Map<string, () => void>()
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 1100, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-bg", generation: 1, device_scale_factor: 1 },
    container, canvas, watched: makeWatched(true), onMode() {}, onError() {}, onMirror() {},
    onMediaPlaying: value => { playing = value }, onVideoMoving: value => { moving = value },
  }, {
    mirror: async () => { throw Error("v1 unused") },
    mirror2: async (_client, _container, _binding, callbacks) => {
      mirror = callbacks as Callbacks
      return { renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} } as never
    },
    display: async (_client, binding, _canvas, _load, callbacks) => {
      const target = (binding as { target?: { region_id: string } }).target
      const [width, height] = target?.region_id === "pixel" ? [1, 1] : [640, 360]
      const region = { source_kind: "region", binding_id: "b", generation: 1, document_id: "doc-1", sequence: 1, device_scale_factor: 1, css_width: width, css_height: height, region_offset: { x: 0, y: 0 } }
      if (target) frames.set(target.region_id, () => callbacks?.presented?.(region as never))
      let end = () => {}
      const ended = new Promise((_resolve, reject) => { end = () => reject(Error("closed")) })
      ended.catch(() => {})
      return { region, next: () => ended, close: async () => end(), park: async () => {} } as never
    },
    preloadDisplay: () => {},
  })
  t.after(() => page.close())
  const settle = async () => { for (let i = 0; i < 5; i++) await new Promise(resolve => setImmediate(resolve)) }
  const slot = (id: string, video: boolean) => ({
    mirror_subscription_id: "sub-1", region_id: id, document_id: "doc-1", sequence: 1, size: [640, 360], device_scale_factor: 1, video,
    open: async () => ({ canvas: {}, present() {}, close() {} }),
  })
  const show = async (...slots: unknown[]) => { mirror.regions!(slots); await settle() }
  const run = (id: string, count: number) => { for (let i = 0; i < count; i++) { now += 40; frames.get(id)!() } }
  const wait = (seconds: number) => { for (let i = 0; i < seconds; i++) { now += 1_000; t.mock.timers.tick(1_000) } }
  const says = (media_playing: boolean) => mirror.packet!({ ...completePacket, media_playing })
  const holds = () => pageHoldsScreen("mirror", playing, moving)
  await settle()

  says(true)
  assert.equal(holds(), false, "sound only")
  const advert = slot("advert", false), pixel = slot("pixel", true)
  await show(advert, pixel)
  run("advert", 50)
  run("pixel", 50)
  assert.equal(holds(), false, "sound beside an animation and a video too small to watch")

  const video = slot("video", true)
  await show(video)
  run("video", 3)
  assert.equal(holds(), false, "a paused video's pictures when it is shown")
  run("video", 10)
  assert.equal(holds(), true, "a video with sound")
  for (let i = 0; i < 30; i++) { wait(1); run("video", 25) }
  assert.equal(holds(), true, "for as long as it plays")

  wait(12)
  assert.equal(holds(), false, "the video is paused, the sound beside it goes on")
  run("video", 10)
  assert.equal(holds(), true)
  says(false)
  assert.equal(holds(), false, "the sound is another tab's: this page plays nothing")

  says(true)
  await show()
  wait(1)
  assert.equal(holds(), false, "the video is scrolled away")
  await show(slot("video", true))
  run("video", 10)
  assert.equal(moving, true)
  await page.close()
  assert.equal(moving, false, "a page that ends holds nothing")
})

for (const [name, busy, other] of [["failed", false, false], ["found the display not ready", true, false], ["met a page that was just opening", false, true]] as const) test(`row 1448 preparing the parked stream comes again after it ${name}, and stops once it is there`, async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const watched = makeWatched(true), displayReady = makeWatched(true)
  const { container, canvas } = makeFakeDom()
  let displayCalls = 0, closes = 0
  const parks: boolean[] = []
  const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve() }
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 1100, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-bg", generation: 1, device_scale_factor: 1 }, container, canvas, watched, displayReady, onMode() {}, onError() {}, onMirror() {},
  }, {
    mirror: async () => { throw Error("v1 unused") },
    mirror2: async (_client, _container, _binding, callbacks) => {
      queueMicrotask(() => callbacks.packet?.(completePacket as never))
      return { renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} } as never
    },
    display: async () => {
      if (++displayCalls === 1 && other) return { tabDisplay: false, next: () => new Promise(() => {}), close: async () => { closes++ } } as never
      if (displayCalls === 1 && !busy) throw Error("display busy")
      return { tabDisplay: true, park: async (parked: boolean) => { parks.push(parked) }, next: () => new Promise(() => {}), close: async () => {} } as never
    },
  })
  t.after(async () => { await page.close() })
  await settle(); if (busy) displayReady.set(false)
  t.mock.timers.tick(200); await settle()
  assert.equal(displayCalls, busy ? 0 : 1); assert.deepEqual(parks, [])
  if (busy) displayReady.set(true)
  t.mock.timers.tick(1000); await settle()
  assert.equal(displayCalls, busy ? 1 : 2); assert.deepEqual(parks, [true])
  for (let i = 0; i < 40; i++) { t.mock.timers.tick(1000); await settle() }
  assert.equal(displayCalls, busy ? 1 : 2, "a prepared stream is not asked for again")
  assert.equal(closes, other ? 1 : 0)
})

test("row 1448 a preparation that fails only after a long wait still comes again", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { container, canvas } = makeFakeDom()
  let displayCalls = 0, fail = (_error: Error) => {}
  const parks: boolean[] = []
  const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve() }
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 1100, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-bg", generation: 1, device_scale_factor: 1 }, container, canvas, watched: makeWatched(true), onMode() {}, onError() {}, onMirror() {},
  }, {
    mirror: async () => { throw Error("v1 unused") },
    mirror2: async (_client, _container, _binding, callbacks) => {
      queueMicrotask(() => callbacks.packet?.(completePacket as never))
      return { renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} } as never
    },
    display: async () => {
      if (++displayCalls === 1) await new Promise((_, reject) => { fail = reject })
      return { tabDisplay: true, park: async (parked: boolean) => { parks.push(parked) }, next: () => new Promise(() => {}), close: async () => {} } as never
    },
  })
  t.after(async () => { await page.close() })
  await settle(); t.mock.timers.tick(200); await settle()
  for (let i = 0; i < 30; i++) { t.mock.timers.tick(1000); await settle() }
  assert.equal(displayCalls, 1, "one question at a time")
  fail(Error("no answer in 30 s")); await settle()
  for (let i = 0; i < 3; i++) { t.mock.timers.tick(1000); await settle() }
  assert.equal(displayCalls, 2); assert.deepEqual(parks, [true])
})

test("row 1448 a page that never gets a parked stream is asked three times, not for ever", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { container, canvas } = makeFakeDom()
  let displayCalls = 0, closes = 0
  const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve() }
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 1100, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-bg", generation: 1, device_scale_factor: 1 }, container, canvas, watched: makeWatched(true), onMode() {}, onError() {}, onMirror() {},
  }, {
    mirror: async () => { throw Error("v1 unused") },
    mirror2: async (_client, _container, _binding, callbacks) => {
      queueMicrotask(() => callbacks.packet?.(completePacket as never))
      return { renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} } as never
    },
    display: async () => { displayCalls++; return { tabDisplay: false, next: () => new Promise(() => {}), close: async () => { closes++ } } as never },
  })
  t.after(async () => { await page.close() })
  await settle()
  for (let i = 0; i < 60; i++) { t.mock.timers.tick(1000); await settle() }
  assert.equal(displayCalls, 3); assert.equal(closes, 3)
})

test("row 1448 a press in the page copy lets the first video picture through, only with a parked stream", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { container, canvas } = makeFakeDom()
  let armed = 0
  const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve() }
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 1100, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-bg", generation: 1, device_scale_factor: 1 }, container, canvas, watched: makeWatched(true), onMode() {}, onError() {}, onMirror() {},
  }, {
    mirror: async () => { throw Error("v1 unused") },
    mirror2: async (_client, _container, _binding, callbacks) => {
      queueMicrotask(() => callbacks.packet?.(completePacket as never))
      return { renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {} } as never
    },
    display: async () => ({ tabDisplay: true, armReveal: () => { armed++ }, park: async () => {}, next: () => new Promise(() => {}), close: async () => {} }) as never,
  })
  await settle(); page.pressed(); assert.equal(armed, 0)
  t.mock.timers.tick(200); await settle(); page.pressed(); assert.equal(armed, 1)
  await page.close(); page.pressed(); assert.equal(armed, 1)
})
