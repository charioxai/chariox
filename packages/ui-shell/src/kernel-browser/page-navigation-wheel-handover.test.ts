// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import type { Mirror2Packet } from "../kernel/browser-mirror2.js"
import { BrowserNavigationTransition } from "./page-navigation.js"
import { startBrowserPage } from "./page-runtime.js"

const wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms))

function setupTransition(wheelSettleMs?: number) {
  const dom = new JSDOM("<!doctype html><div></div><canvas></canvas>", { pretendToBeVisual: true })
  const container = dom.window.document.querySelector("div")!
  const canvas = dom.window.document.querySelector("canvas")!
  const diagnostics: Array<[string, unknown]> = []
  const frames: Array<(changed: boolean) => void> = []
  let handedOverAt: number | null = null
  let scrollY = 0
  let syncedScrollY: number | null = null
  let seq = 1
  const mirrorPacket = (complete = true): Mirror2Packet => ({
    wire: 2,
    subscription_id: "sub-1",
    tab_id: "tab-1",
    generation: 1,
    document_id: "doc-1",
    sequence: ++seq,
    base_sequence: null,
    reset: true,
    snapshot_complete: complete,
    css_width: 768,
    css_height: 842,
    device_scale_factor: 2,
    scroll: [0, scrollY],
    focused: null,
    selection: null,
    resources: [],
    tiles: [],
  })
  const timers: Array<ReturnType<typeof setTimeout>> = []
  const transition = new BrowserNavigationTransition({
    container,
    canvas,
    ...(wheelSettleMs !== undefined ? { wheelSettleMs } : {}),
    attach: async () => ({
      tabDisplay: true,
      documentId: "doc-1",
      viewport: { width: 768, height: 842 },
      park: async () => {},
      next: () => new Promise<boolean>(resolve => { frames.push(resolve) }),
      input: async input => {
        if (input.kind === "scroll") {
          // Simulate Chromium's smooth mouseWheel notch animation settling after the input RPC resolves.
          const dy = input.delta_y
          timers.push(setTimeout(() => { scrollY += dy }, 60))
        }
        return {}
      },
      close: async () => {},
    }),
    mirror: () => ({
      renderer: {
        documentId: "doc-1",
        frame: dom.window.document.createElement("iframe"),
        readyForHandover: async () => true,
        handover: () => {},
      },
      synchronize: async () => {
        const pkt = mirrorPacket(true)
        syncedScrollY = pkt.scroll[1]
        return pkt
      },
    }),
    video: () => {},
    mirrorPaint: () => { handedOverAt = performance.now() },
    diagnostic: (stage, error) => { diagnostics.push([stage, error]) },
  })
  return {
    dom,
    transition,
    diagnostics,
    showVideo: async () => {
      transition.begin(mirrorPacket(false))
      await wait(10)
      for (const resolve of frames.splice(0)) resolve(true)
      await wait(10)
      assert.equal(transition.showing, true, "video preview is showing")
    },
    deliverReadyMirror: () => transition.packet(mirrorPacket(true)),
    get handedOverAt() { return handedOverAt },
    get syncedScrollY() { return syncedScrollY },
    get scrollY() { return scrollY },
    close: async () => {
      for (const t of timers) clearTimeout(t)
      const closing = transition.close()
      for (const resolve of frames.splice(0)) resolve(false)
      await closing
      dom.window.close()
    },
  }
}

test("Row 1944 / stripe: video-to-mirror handover waits for in-flight wheel scroll to settle before synchronizing scrollY", async () => {
  const ctx = setupTransition(120)
  try {
    await ctx.showVideo()
    const wheelSentAt = performance.now()
    await ctx.transition.input({ kind: "scroll", x: 384, y: 421, delta_x: 0, delta_y: 120 })
    // Mirror finishes right after the wheel RPC returns, while Chromium's 60 ms smooth-wheel animation is still at scrollY=0.
    ctx.deliverReadyMirror()
    await wait(25)
    assert.equal(ctx.handedOverAt, null, "handover must stay on video while the wheel notch animation is still settling")
    assert.equal(ctx.transition.showing, true, "video stays visible during wheel settle window")

    // Send a second consecutive notch 30 ms later: settle window extends cleanly across the burst.
    await ctx.transition.input({ kind: "scroll", x: 384, y: 421, delta_x: 0, delta_y: 120 })
    await wait(50)
    assert.equal(ctx.handedOverAt, null, "consecutive wheel notch extends the settle hold")

    // After the settle window elapses, handover completes with BOTH notches (240 px) synced into Mirror2.
    await wait(160)
    assert.notEqual(ctx.handedOverAt, null, "handover completes once wheel settles")
    assert(ctx.handedOverAt! - wheelSentAt >= 120, "handover waited past wheel settle window")
    assert.equal(ctx.syncedScrollY, 240, "Mirror2 synchronized the full 240 px settled scroll position (no dropped notch)")
  } finally {
    await ctx.close()
  }
})

test("Row 1944: non-scroll video input (click) does not trigger a wheel settle hold", async () => {
  const ctx = setupTransition(300)
  try {
    await ctx.showVideo()
    await ctx.transition.input({ kind: "click", x: 100, y: 100 })
    ctx.deliverReadyMirror()
    await wait(40)
    assert.notEqual(ctx.handedOverAt, null, "click hands over without waiting 300 ms")
  } finally {
    await ctx.close()
  }
})

function fakePageSurface() {
  const doc = {
    hidden: false,
    activeElement: null,
    addEventListener() {},
    removeEventListener() {},
  }
  const container = {
    style: { opacity: "", setProperty() {}, removeProperty() {} },
    inert: false,
    ownerDocument: doc,
    addEventListener() {},
    removeEventListener() {},
  } as unknown as HTMLElement
  const canvas = {
    hidden: false,
    width: 768,
    height: 842,
    ownerDocument: doc,
    focus() {},
  } as unknown as HTMLCanvasElement
  return { container, canvas }
}

test("Row 1944: background fallback promotion waits for wheel settle and re-synchronizes if a wheel arrives during synchronize/readyForHandover", async () => {
  const { container, canvas } = fakePageSurface()
  const modes: string[] = []
  const handlers: any[] = []
  const timers: Array<ReturnType<typeof setTimeout>> = []
  let mirrors = 0
  let scrollY = 0
  let syncCalls = 0
  let syncedScrollY: number | null = null
  let handoverCount = 0
  let releaseReady!: () => void
  let injectedDuringReady = false

  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1100, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 2 },
      container,
      canvas,
      transientFallbackRetryMs: 20,
      onMode: mode => modes.push(mode),
      onError: assert.fail,
      onMirror() {},
    },
    {
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        const index = ++mirrors
        handlers.push(h)
        return {
          renderer: {
            frame: { id: `m${index}`, focus() {} },
            painted: true,
            readyForHandover: async () => {
              if (index === 2 && !injectedDuringReady) {
                injectedDuringReady = true
                // A second wheel notch lands while readyForHandover is in flight; promotion must loop back,
                // wait for the second notch to settle, and re-synchronize before calling handover().
                runtime.input({ kind: "scroll", x: 384, y: 421, delta_x: 0, delta_y: 120 })
                await new Promise<void>(resolve => { releaseReady = resolve })
              }
              return true
            },
            handover: () => { handoverCount++ },
          },
          synchronize: async () => {
            syncCalls++
            const pkt: Mirror2Packet = {
              wire: 2,
              subscription_id: "sub-2",
              tab_id: "t",
              generation: 1,
              document_id: "doc-1",
              sequence: 10 + syncCalls,
              base_sequence: null,
              reset: true,
              snapshot_complete: true,
              css_width: 768,
              css_height: 842,
              device_scale_factor: 2,
              scroll: [0, scrollY],
              focused: null,
              selection: null,
              resources: [],
              tiles: [],
            }
            syncedScrollY = scrollY
            return pkt
          },
          close: async () => {},
        }
      }) as any,
      display: async () => {
        let closed = false
        return {
          viewport: { width: 768, height: 842 },
          documentId: "doc-1",
          next: async () => {
            if (closed) return false
            await wait(10)
            return !closed
          },
          input: async (input: any) => {
            if (input.kind === "scroll") {
              const dy = input.delta_y
              timers.push(setTimeout(() => { scrollY += dy }, 60))
            }
          },
          close: async () => { closed = true },
        }
      },
    },
  )

  try {
    await wait(10)
    // Enter video fallback via transient byte_budget.
    handlers[0].packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, css_width: 768, css_height: 842, device_scale_factor: 2, scroll: [0, 0] })
    handlers[0].packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
    for (let i = 0; i < 60 && mirrors < 2; i++) await wait(10)
    assert.equal(mirrors, 2, "background mirror probe attached")
    assert.deepEqual(modes, ["mirror", "video"])

    // First wheel notch on live fallback video, then background mirror completes immediately.
    runtime.input({ kind: "scroll", x: 384, y: 421, delta_x: 0, delta_y: 120 })
    await wait(10)
    handlers[1].packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, css_width: 768, css_height: 842, device_scale_factor: 2, scroll: [0, 0] })

    // Must stay on video during the first 300 ms wheel settle window.
    await wait(120)
    assert.equal(handoverCount, 0, "must not promote while first wheel notch is still settling")
    assert.equal(modes.filter(m => m === "mirror").length, 1)

    // Wait until readyForHandover starts and injects the second wheel notch, then release it.
    for (let i = 0; i < 80 && !releaseReady; i++) await wait(10)
    assert.ok(releaseReady, "readyForHandover was reached after first settle")
    assert.equal(syncCalls, 1, "first synchronize ran after first wheel settled")
    assert.equal(syncedScrollY, 120)
    releaseReady()

    // Because a second wheel arrived during readyForHandover, handover must NOT run immediately;
    // it must wait another 300 ms settle window and re-synchronize scrollY=240.
    await wait(120)
    assert.equal(handoverCount, 0, "must not promote before second wheel notch settles")

    for (let i = 0; i < 80 && handoverCount === 0; i++) await wait(15)
    assert.equal(handoverCount, 1, "handover runs exactly once after second wheel settles")
    assert.equal(syncCalls, 2, "second synchronize captured scrollY after second wheel settled")
    assert.equal(syncedScrollY, 240, "promoted Mirror2 synchronized BOTH wheel notches (240 px)")
    assert.equal(modes.at(-1), "mirror")
  } finally {
    for (const t of timers) clearTimeout(t)
    releaseReady?.()
    await runtime.close()
  }
})

test("Row 1944: background fallback promotion aborts cleanly if synchronize returns fallback", async () => {
  const { container, canvas } = fakePageSurface()
  const modes: string[] = []
  const handlers: any[] = []
  let mirrors = 0
  let handoverCount = 0

  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1100, send: async <T>() => ({} as T) },
      binding: { tab_id: "t", generation: 1, device_scale_factor: 2 },
      container,
      canvas,
      transientFallbackRetryMs: 20,
      onMode: mode => modes.push(mode),
      onError: assert.fail,
      onMirror() {},
    },
    {
      mirror2: (async (_t: any, _c: any, _b: any, h: any) => {
        const index = ++mirrors
        handlers.push(h)
        return {
          renderer: {
            frame: { id: `m${index}`, focus() {} },
            painted: true,
            readyForHandover: async () => true,
            handover: () => { handoverCount++ },
          },
          synchronize: async () => ({
            wire: 2,
            sequence: 9,
            fallback: "byte_budget",
          } as any),
          close: async () => {},
        }
      }) as any,
      display: async () => {
        let closed = false
        return {
          viewport: { width: 768, height: 842 },
          documentId: "doc-1",
          next: async () => {
            if (closed) return false
            await wait(10)
            return !closed
          },
          input: async () => {},
          close: async () => { closed = true },
        }
      },
    },
  )

  try {
    await wait(10)
    handlers[0].packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, css_width: 768, css_height: 842, device_scale_factor: 2, scroll: [0, 0] })
    handlers[0].packet({ wire: 2, sequence: 2, fallback: "byte_budget" })
    for (let i = 0; i < 60 && mirrors < 2; i++) await wait(10)
    runtime.input({ kind: "scroll", x: 384, y: 421, delta_x: 0, delta_y: 120 })
    await wait(10)
    handlers[1].packet({ wire: 2, sequence: 1, reset: true, snapshot_complete: true, css_width: 768, css_height: 842, device_scale_factor: 2, scroll: [0, 0] })
    await wait(420)
    assert.equal(handoverCount, 0, "must not hand over when synchronize returns fallback")
    assert.equal(modes.at(-1), "video", "stays on live video when synchronize returns fallback")
  } finally {
    await runtime.close()
  }
})
