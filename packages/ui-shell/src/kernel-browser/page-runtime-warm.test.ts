// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { LOCAL_DAEMON_PROTOCOL_VERSION } from '@chariox/kernel-client/kernel-types'
import assert from "node:assert/strict"
import test from "node:test"
import { startBrowserPage } from "./page-runtime.js"
import { pageHoldsScreen } from "./screen-wake.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import type { Watched } from "./watched.js"
import { setPageScreenBlanked } from "../terminal-os/page-screen-blank.js"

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

function makeFakeDom(
  href = "https://app.chariox.test/terminal",
  size = { width: 1280, height: 800 },
  storage = new Map<string, string>(),
): { container: HTMLElement; canvas: HTMLCanvasElement; storage: Map<string, string> } {
  const doc = {
    activeElement: null,
    visibilityState: "visible",
    addEventListener() {},
    removeEventListener() {},
    defaultView: {
      location: { href },
      sessionStorage: {
        getItem: (key: string) => storage.get(key) ?? null,
        setItem: (key: string, value: string) => { storage.set(key, String(value)) },
      },
      addEventListener() {},
      removeEventListener() {},
    },
  }
  const container = {
    style: {},
    inert: false,
    ownerDocument: doc,
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() { return true },
    getBoundingClientRect() { return { width: size.width, height: size.height, x: 0, y: 0, left: 0, top: 0, right: size.width, bottom: size.height } },
  } as unknown as HTMLElement
  const canvas = {
    hidden: true,
    ownerDocument: doc,
  } as unknown as HTMLCanvasElement
  return { container, canvas, storage }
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

test("row 1905: a hidden page whose copy the kernel gave to another Tab waits, and asks for a new one when it is shown", async t => {
  const watched = makeWatched(true), { container, canvas } = makeFakeDom()
  let copies = 0, displays = 0, end: (error: Error) => void = () => {}
  const errors: string[] = []
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 1100, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-bg", generation: 1, device_scale_factor: 1 },
    container, canvas, watched, hideGraceMs: 5_000, mirrorRetryMs: 10, onMode() {}, onError: message => { if (message) errors.push(message) }, onMirror() {},
  }, {
    mirror2: async (_client, _container, _binding, callbacks) => {
      copies++
      end = error => callbacks.failure(error)
      queueMicrotask(() => callbacks.packet?.(completePacket as never))
      return { renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {}, rest() {} } as never
    },
    display: async () => { displays++; return { park: async () => {}, next: () => new Promise(() => {}), close: async () => {} } as never },
    preloadDisplay: () => {},
  })
  t.after(async () => { await page.close() })
  await new Promise(resolve => setTimeout(resolve, 40))
  watched.set(false)
  end(Error("kernel_browser_failed: MD-2: host browser operation failed; refresh state or check host browser readiness (Error mirror_subscription_retired kernel-browser-mirror.mjs:41)"))
  await new Promise(resolve => setTimeout(resolve, 150))
  assert.deepEqual([copies, displays, errors], [1, 0, []], "hidden: no new copy, no video, no message")
  watched.set(true)
  await new Promise(resolve => setTimeout(resolve, 80))
  assert.equal(copies, 2, "shown: a new copy")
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

test("row 1826: music goes on while the screen is dark: the page that was seen keeps its stream, whatever says it plays", async t => {
  t.after(() => setPageScreenBlanked(false))
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const settle = async () => { for (let i = 0; i < 5; i++) await new Promise(resolve => setImmediate(resolve)) }
  const minutes = async (count: number) => { for (let i = 0; i < count; i++) { t.mock.timers.tick(60_000); await settle() } }
  const open = async () => {
    const watched = makeWatched(true), { container, canvas } = makeFakeDom()
    let packet!: (packet: unknown) => void, released = 0
    const page = startBrowserPage({
      client: { localDaemonProtocolVersion: 1100, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
      binding: { tab_id: "t-bg", generation: 1, device_scale_factor: 1 },
      container, canvas, watched, onMode() {}, onError() {}, onMirror() {},
    }, {
      mirror2: async (_client, _container, _binding, callbacks) => {
        packet = (callbacks as { packet: typeof packet }).packet
        return { renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" }, close: async () => { released++ }, input: async () => {}, synchronize: async () => {}, wake() {}, rest() {} } as never
      },
      display: async () => { throw Error("unused") },
      preloadDisplay: () => {},
    })
    t.after(() => page.close())
    await settle()
    let sequence = 1
    return { watched, close: () => page.close(), says: (media_playing: boolean) => packet({ ...completePacket, sequence: sequence++, media_playing }), released: () => released }
  }

  const playlist = await open(), uncounted = await open(), hiddenBefore = await open(), closed = await open()
  playlist.says(true); uncounted.says(false); hiddenBefore.says(true)
  hiddenBefore.watched.set(false)
  t.mock.timers.tick(30_000)
  setPageScreenBlanked(true)
  for (const page of [playlist, uncounted, closed]) page.watched.set(false)
  await minutes(2)
  assert.equal(hiddenBefore.released(), 1, "hidden before the dark: released as before")
  playlist.says(false); await minutes(2); playlist.says(true)
  await minutes(5)
  assert.equal(playlist.released(), 0, "the gap between two tracks releases nothing")
  assert.equal(uncounted.released(), 0, "nor does a player the machine does not count")
  await closed.close()
  const afterClose = closed.released()

  // The screen comes on: one page is seen again, the other was hidden meanwhile and never is.
  setPageScreenBlanked(false)
  playlist.watched.set(true)
  await minutes(1)
  assert.equal(playlist.released(), 0, "seen again")
  assert.equal(uncounted.released(), 1, "still hidden with the screen on: released after the grace")
  assert.equal(closed.released(), afterClose, "a closed page hears nothing more")
  playlist.watched.set(false)
  await minutes(1)
  assert.equal(playlist.released(), 1, "hidden with the screen on: released as before")
})

test("row 2033: a page shown as one video tells its display when it was kept in the dark", async t => {
  t.after(() => setPageScreenBlanked(false))
  const settle = async () => { for (let i = 0; i < 20; i++) await new Promise(resolve => setImmediate(resolve)) }
  const watched = makeWatched(true), { container, canvas } = makeFakeDom()
  const halts: (boolean | undefined)[] = []
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 1100, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-video", generation: 1, device_scale_factor: 1 },
    container, canvas, watched, onMode() {}, onError() {}, onMirror() {},
  }, {
    mirror2: async (_client, _container, _binding, callbacks) => {
      queueMicrotask(() => callbacks.packet?.({ ...completePacket, fallback: "opaque_region" } as never))
      return { renderer: { frame: { inert: false, focus() {} }, painted: false, documentId: "doc-1" }, close: async () => {}, input: async () => {}, synchronize: async () => {}, wake() {}, rest() {} } as never
    },
    display: async (_client, _binding, _canvas, _load, callbacks) => {
      // As the presenter does: it pauses in the very moment the page is no longer watched.
      if (!callbacks?.tabDisplay) callbacks?.watched?.subscribe(value => { if (!value) halts.push(callbacks.keptInDark?.()) })
      let end!: () => void
      const ended = new Promise<boolean>(resolve => { end = () => resolve(false) })
      return { next: () => ended, close: async () => { end() }, viewport: null } as never
    },
    preloadDisplay: () => {},
  })
  t.after(() => page.close())
  await settle()
  watched.set(false)
  assert.deepEqual(halts, [false], "hidden with the screen on")
  watched.set(true)
  setPageScreenBlanked(true); watched.set(false)
  assert.deepEqual(halts, [false, true], "seen when the screen went dark")
  setPageScreenBlanked(false); watched.set(true); watched.set(false)
  assert.deepEqual(halts, [false, true, false], "the screen was on again")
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

test("row 2285 / 1826: viewer sends left:true on Home/lit-lock, omits left on dark/lock+dark, and keeps dark-screen stream across syncHideGrace", async t => {
  t.after(() => setPageScreenBlanked(false))
  const settle = async () => { for (let i = 0; i < 10; i++) await new Promise(resolve => setImmediate(resolve)) }
  const watched = makeWatched(true), { container, canvas } = makeFakeDom("http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1")
  const rests: Array<boolean> = []
  let closed = 0, graceMs = 60_000
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: LOCAL_DAEMON_PROTOCOL_VERSION, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-signals", generation: 1, device_scale_factor: 1 },
    container, canvas, watched, hideGraceMs: () => graceMs, onMode() {}, onError() {}, onMirror() {},
  }, {
    mirror2: async () => ({
      renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" },
      close: async () => { closed++ },
      input: async () => {},
      synchronize: async () => {},
      wake() {},
      rest(options?: { left?: boolean }) { rests.push(options?.left === true) },
    }) as never,
    display: async () => { throw Error("unused") },
    preloadDisplay: () => {},
  })
  t.after(() => page.close())
  await settle()

  // 1. Home (screen lit, watched=false): sends left:true.
  watched.set(false)
  assert.deepEqual(rests, [true], "Home sends left:true")
  watched.set(true)

  // 2. Screen dark by itself (or lock+dark): omits left, and phone syncHideGrace (graceMs=0) keeps the resting stream open.
  setPageScreenBlanked(true)
  graceMs = 0
  watched.set(false)
  page.syncHideGrace()
  assert.deepEqual(rests, [true, false], "dark screen / lock+dark omits left")
  assert.equal(closed, 0, "syncHideGrace keeps dark-screen resting stream alive")

  // 3. Screen turns back on while still locked/hidden (lit lock): closes immediately when graceMs=0.
  setPageScreenBlanked(false)
  await settle()
  assert.equal(closed, 1, "leaving dark screen into lit lock closes immediately when suspended (graceMs=0)")

  // 4. Phone dark -> lit-lock/Home while graceMs > 0: emits left:true immediately when screen wakes while still hidden.
  graceMs = 60_000
  watched.set(true)
  await settle()
  setPageScreenBlanked(true)
  watched.set(false)
  assert.deepEqual(rests, [true, false, false], "re-entering dark screen omits left")
  setPageScreenBlanked(false)
  assert.deepEqual(rests, [true, false, false, true], "screen waking while still hidden/locked sends left:true")
})

test("row 2285 / 1826: computer viewer sends plain flush without left across all four steps (including narrow window viewing phone)", async t => {
  t.after(() => setPageScreenBlanked(false))
  const settle = async () => { for (let i = 0; i < 10; i++) await new Promise(resolve => setImmediate(resolve)) }
  const watched = makeWatched(true), { container, canvas } = makeFakeDom("https://app.chariox.test/terminal")
  const rests: Array<boolean | undefined> = []
  let closed = 0, graceMs = 60_000
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: LOCAL_DAEMON_PROTOCOL_VERSION, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-desktop", generation: 1, device_scale_factor: 1 },
    container, canvas, watched, hideGraceMs: () => graceMs, onMode() {}, onError() {}, onMirror() {},
  }, {
    mirror2: async () => ({
      renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" },
      close: async () => { closed++ },
      input: async () => {},
      synchronize: async () => {},
      wake() {},
      rest(options?: { left?: boolean }) { rests.push(options?.left) },
    }) as never,
    display: async () => { throw Error("unused") },
    preloadDisplay: () => {},
  })
  t.after(() => page.close())
  await settle()

  // 1. Computer window covered / tab switched: plain flush without left.
  watched.set(false)
  assert.deepEqual(rests, [undefined], "computer hide omits left")
  watched.set(true)

  // 2. Cover/dark while hidden with graceMs=0: plain flush without left, stream kept alive.
  setPageScreenBlanked(true)
  graceMs = 0
  watched.set(false)
  page.syncHideGrace()
  assert.deepEqual(rests, [undefined, undefined], "dark screen omits left")
  assert.equal(closed, 0, "syncHideGrace keeps covered resting stream alive")

  // 3. Cover clears while graceMs=0: closes immediately as before.
  setPageScreenBlanked(false)
  await settle()
  assert.equal(closed, 1, "clearing cover closes immediately when graceMs=0")

  // 4. Cover clears while still hidden with graceMs > 0: plain flush without left on computer.
  graceMs = 60_000
  watched.set(true)
  await settle()
  setPageScreenBlanked(true)
  watched.set(false)
  assert.deepEqual(rests, [undefined, undefined, undefined], "re-entering cover omits left")
  setPageScreenBlanked(false)
  assert.deepEqual(rests, [undefined, undefined, undefined, undefined], "clearing cover while hidden on computer omits left")

  // 5. Narrow computer window viewing a phone remotely (no kiosk=1): counts as computer, omits left.
  const narrowWatched = makeWatched(true)
  const narrowDom = makeFakeDom("https://app.chariox.test/terminal?machine=phone-1", { width: 390, height: 844 })
  const narrowRests: Array<boolean | undefined> = []
  const narrowPage = startBrowserPage({
    client: { localDaemonProtocolVersion: LOCAL_DAEMON_PROTOCOL_VERSION, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-remote-phone", generation: 1, device_scale_factor: 2 },
    container: narrowDom.container, canvas: narrowDom.canvas, watched: narrowWatched, hideGraceMs: 60_000, onMode() {}, onError() {}, onMirror() {},
  }, {
    mirror2: async () => ({
      renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" },
      close: async () => {},
      input: async () => {},
      synchronize: async () => {},
      wake() {},
      rest(options?: { left?: boolean }) { narrowRests.push(options?.left) },
    }) as never,
    display: async () => { throw Error("unused") },
    preloadDisplay: () => {},
  })
  t.after(() => narrowPage.close())
  await settle()
  narrowWatched.set(false)
  assert.deepEqual(narrowRests, [undefined], "narrow computer viewing phone remotely omits left")
})

test("row 2285 / 1826: phone kiosk remembers kiosk=1 in sessionStorage across reloads without lock state", async t => {
  t.after(() => setPageScreenBlanked(false))
  const settle = async () => { for (let i = 0; i < 10; i++) await new Promise(resolve => setImmediate(resolve)) }
  const storage = new Map<string, string>()
  const firstWatched = makeWatched(true)
  const firstDom = makeFakeDom("http://127.0.0.1:44123/terminal?kiosk=1", { width: 390, height: 844 }, storage)
  const firstRests: Array<boolean | undefined> = []
  const firstPage = startBrowserPage({
    client: { localDaemonProtocolVersion: LOCAL_DAEMON_PROTOCOL_VERSION, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-kiosk-1", generation: 1, device_scale_factor: 2 },
    container: firstDom.container, canvas: firstDom.canvas, watched: firstWatched, hideGraceMs: 60_000, onMode() {}, onError() {}, onMirror() {},
  }, {
    mirror2: async () => ({
      renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" },
      close: async () => {},
      input: async () => {},
      synchronize: async () => {},
      wake() {},
      rest(options?: { left?: boolean }) { firstRests.push(options?.left) },
    }) as never,
    display: async () => { throw Error("unused") },
    preloadDisplay: () => {},
  })
  t.after(() => firstPage.close())
  await settle()
  firstWatched.set(false)
  assert.deepEqual(firstRests, [true], "fresh kiosk start without lock sends left:true on Home")

  // Same window after reload/navigation without kiosk=1 in URL still remembers kiosk via sessionStorage.
  const secondWatched = makeWatched(true)
  const secondDom = makeFakeDom("http://127.0.0.1:44123/terminal", { width: 390, height: 844 }, storage)
  const secondRests: Array<boolean | undefined> = []
  const secondPage = startBrowserPage({
    client: { localDaemonProtocolVersion: LOCAL_DAEMON_PROTOCOL_VERSION, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-kiosk-2", generation: 1, device_scale_factor: 2 },
    container: secondDom.container, canvas: secondDom.canvas, watched: secondWatched, hideGraceMs: 60_000, onMode() {}, onError() {}, onMirror() {},
  }, {
    mirror2: async () => ({
      renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" },
      close: async () => {},
      input: async () => {},
      synchronize: async () => {},
      wake() {},
      rest(options?: { left?: boolean }) { secondRests.push(options?.left) },
    }) as never,
    display: async () => { throw Error("unused") },
    preloadDisplay: () => {},
  })
  t.after(() => secondPage.close())
  await settle()
  setPageScreenBlanked(true)
  secondWatched.set(false)
  setPageScreenBlanked(false)
  assert.deepEqual(secondRests, [undefined, true], "reloaded kiosk window omits left while dark and sends left:true when screen lights up on Home")
})

test("Row 3011: hidden prefetch passes prefetch:true, parks on deferred_tab_prefetch without video fallback, and loads visibly without prefetch once watched", async t => {
  const watched = makeWatched(false)
  const { container, canvas } = makeFakeDom()
  const client = {
    localDaemonProtocolVersion: 1135,
    send: async () => ({ KernelBrowser: { result: {} } }),
  } as unknown as UserAppKernelClient

  const attachCalls: Array<{ prefetch?: boolean }> = []
  let displayCalls = 0
  const modes: string[] = []
  const page = startBrowserPage({
    client,
    binding: { tab_id: "t-def", generation: 1, device_scale_factor: 1 },
    container,
    canvas,
    watched,
    prefetch: true,
    hideGraceMs: 5_000,
    mirrorRetryMs: 10,
    onMode: mode => { modes.push(mode) },
    onError() {},
    onMirror() {},
  }, {
    mirror2: async (_client, _container, _binding, callbacks, options) => {
      attachCalls.push({ prefetch: (options as { prefetch?: boolean } | undefined)?.prefetch })
      if ((options as { prefetch?: boolean } | undefined)?.prefetch) {
        throw new Error("MD-2: host browser operation failed; refresh state or check host browser readiness (deferred_tab_prefetch)")
      }
      queueMicrotask(() => callbacks.packet?.(completePacket as never))
      return {
        renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" },
        close: async () => {},
        input: async () => {},
        synchronize: async () => {},
        wake() {},
      } as never
    },
    display: async () => {
      displayCalls++
      return { park: async () => {}, next: () => new Promise(() => {}), close: async () => {} } as never
    },
    preloadDisplay: () => {},
  })
  t.after(async () => { await page.close() })

  await new Promise(resolve => setTimeout(resolve, 120))
  assert.deepEqual(attachCalls, [{ prefetch: true }], "hidden prewarm must pass prefetch:true once and park on deferred_tab_prefetch without retrying")
  assert.equal(displayCalls, 0, "deferred_tab_prefetch while hidden must never fall back to display_subscribe")
  assert.equal(modes.length, 0, "hidden deferred tab must not paint while parked")

  watched.set(true)
  await new Promise(resolve => setTimeout(resolve, 80))
  assert.deepEqual(attachCalls, [{ prefetch: true }, { prefetch: false }], "visible open must attach without prefetch:true")
  assert.equal(displayCalls, 0)
  assert.ok(modes.includes("mirror"), "visible open must paint the real page once watched")
})

test("Row 3011: deferred_tab_prefetch arriving after the person clicks the tab retries mirror without video fallback", async t => {
  const watched = makeWatched(false)
  const { container, canvas } = makeFakeDom()
  const client = {
    localDaemonProtocolVersion: 1135,
    send: async () => ({ KernelBrowser: { result: {} } }),
  } as unknown as UserAppKernelClient

  const attachCalls: Array<{ prefetch?: boolean }> = []
  let displayCalls = 0
  const modes: string[] = []
  let rejectPrefetch!: (error: Error) => void
  const page = startBrowserPage({
    client,
    binding: { tab_id: "t-def-race", generation: 1, device_scale_factor: 1 },
    container,
    canvas,
    watched,
    prefetch: true,
    hideGraceMs: 5_000,
    mirrorRetryMs: 10,
    onMode: mode => { modes.push(mode) },
    onError() {},
    onMirror() {},
  }, {
    mirror2: async (_client, _container, _binding, callbacks, options) => {
      attachCalls.push({ prefetch: (options as { prefetch?: boolean } | undefined)?.prefetch })
      if ((options as { prefetch?: boolean } | undefined)?.prefetch) {
        return await new Promise<never>((_resolve, reject) => { rejectPrefetch = reject })
      }
      queueMicrotask(() => callbacks.packet?.(completePacket as never))
      return {
        renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" },
        close: async () => {},
        input: async () => {},
        synchronize: async () => {},
        wake() {},
      } as never
    },
    display: async () => {
      displayCalls++
      return { park: async () => {}, next: () => new Promise(() => {}), close: async () => {} } as never
    },
    preloadDisplay: () => {},
  })
  t.after(async () => { await page.close() })

  await new Promise(resolve => setTimeout(resolve, 40))
  assert.deepEqual(attachCalls, [{ prefetch: true }])
  watched.set(true)
  rejectPrefetch(new Error("MD-2: host browser operation failed; refresh state or check host browser readiness (deferred_tab_prefetch)"))
  await new Promise(resolve => setTimeout(resolve, 80))
  assert.deepEqual(attachCalls, [{ prefetch: true }, { prefetch: false }], "clicking during in-flight prefetch must retry visibly without prefetch:true")
  assert.equal(displayCalls, 0, "in-flight deferred_tab_prefetch must never flash video fallback")
  assert.ok(modes.includes("mirror"), "visible retry must paint mirror")
})
