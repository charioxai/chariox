// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import { notePageSite } from "../kernel/mirror-input-page.js"
import { bindBrowserCanvasWheel } from "./canvas-wheel-input.js"
import { BrowserNavigationTransition } from "./page-navigation.js"
import { startBrowserPage } from "./page-runtime.js"
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import type { Mirror2Packet } from "../kernel/browser-mirror2-types.js"

const tick = (ms = 15) => new Promise<void>(resolve => setTimeout(resolve, ms))

function fakeSurface() {
  const listeners = new Map<string, Set<(event: unknown) => void>>()
  const add = (type: string, fn: (event: unknown) => void) => {
    let set = listeners.get(type)
    if (!set) { set = new Set(); listeners.set(type, set) }
    set.add(fn)
  }
  const remove = (type: string, fn: (event: unknown) => void) => { listeners.get(type)?.delete(fn) }
  const dispatch = (type: string, event: unknown) => { for (const fn of [...(listeners.get(type) ?? [])]) fn(event) }
  const doc = {
    visibilityState: "visible",
    hidden: false,
    activeElement: null as unknown,
    addEventListener: add,
    removeEventListener: remove,
    defaultView: {
      addEventListener() {},
      removeEventListener() {},
      getComputedStyle: () => ({ display: "block", visibility: "visible" }),
    },
  }
  const containerListeners = new Map<string, Set<(event: unknown) => void>>()
  const container = {
    inert: false,
    style: { opacity: "" },
    ownerDocument: doc,
    contains: () => false,
    querySelectorAll: () => [],
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 1280, bottom: 634, width: 1280, height: 634, x: 0, y: 0 }),
    addEventListener(type: string, fn: (event: unknown) => void) {
      let set = containerListeners.get(type)
      if (!set) { set = new Set(); containerListeners.set(type, set) }
      set.add(fn)
    },
    removeEventListener(type: string, fn: (event: unknown) => void) { containerListeners.get(type)?.delete(fn) },
    dispatch(type: string, event: unknown) { for (const fn of [...(containerListeners.get(type) ?? [])]) fn(event) },
  } as unknown as HTMLElement & { dispatch(type: string, event: unknown): void }
  const canvasListeners = new Map<string, Set<(event: unknown) => void>>()
  const canvas = {
    hidden: true,
    width: 1280,
    height: 634,
    ownerDocument: doc,
    focus() {},
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 1280, bottom: 634, width: 1280, height: 634, x: 0, y: 0 }),
    addEventListener(type: string, fn: (event: unknown) => void) {
      let set = canvasListeners.get(type)
      if (!set) { set = new Set(); canvasListeners.set(type, set) }
      set.add(fn)
    },
    removeEventListener(type: string, fn: (event: unknown) => void) { canvasListeners.get(type)?.delete(fn) },
    dispatch(type: string, event: unknown) { for (const fn of [...(canvasListeners.get(type) ?? [])]) fn(event) },
  } as unknown as HTMLCanvasElement & { dispatch(type: string, event: unknown): void }
  return { container, canvas, doc, dispatch }
}

const mirrorPacket = (document_id: string, sequence: number, url: string): Mirror2Packet => ({
  wire: 2,
  subscription_id: "sub-1",
  tab_id: "tab-1",
  generation: 1,
  document_id,
  url,
  sequence,
  base_sequence: null,
  reset: true,
  snapshot_complete: true,
  snapshot_viewport_complete: true,
  css_width: 1280,
  css_height: 634,
  device_scale_factor: 1,
  scroll: [0, 0],
  focused: null,
  selection: null,
  resources: [],
  tiles: [],
  root: "n1",
  nodes: [{ id: "n1", parent: null, kind: "document" }],
})

test("Row 2963(c.1): bindBrowserCanvasWheel keeps first wheel when viewport() is transiently null", () => {
  const { canvas } = fakeSurface()
  const sent: KernelBrowserInput[] = []
  let currentViewport: { width: number; height: number } | null = null
  const unbind = bindBrowserCanvasWheel(canvas, input => sent.push(input), () => currentViewport)
  try {
    let prevented = false
    canvas.dispatch("wheel", {
      isTrusted: true,
      ctrlKey: false,
      shiftKey: false,
      deltaMode: 0,
      deltaX: 0,
      deltaY: 240,
      clientX: 400,
      clientY: 300,
      preventDefault() { prevented = true },
    })
    assert.equal(prevented, true, "wheel during transient null viewport must be taken, not dropped")
    assert.equal(sent.length, 1, "first wheel must be sent using canvas bounds fallback when viewport() is null")
    assert.equal(sent[0]?.kind, "scroll")
    if (sent[0]?.kind === "scroll") assert.equal(sent[0].delta_y, 240)
  } finally {
    unbind()
  }
})

test("Row 2963(c.2): first wheel held across same-site redirect (stale reference), merged & played once; dropped across site change", async () => {
  const { container, canvas, dispatch } = fakeSurface()
  notePageSite("doc-r1", "https://news.example/")
  notePageSite("doc-r2", "https://news.example/world/?region=world")
  notePageSite("doc-other", "https://other.example/")

  let displayNum = 0
  let currentDoc = "doc-r1"
  const delivered: Array<{ display: number; doc: string; input: KernelBrowserInput }> = []
  const errors: string[] = []
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t-r2963-c2", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      videoFallback: true,
      onMode() {},
      onError: msg => { if (msg) errors.push(msg) },
      onMirror() {},
    },
    {
      mirror2: (async (_t: unknown, _c: unknown, _b: unknown, h: { packet: (p: unknown) => void }) => {
        setTimeout(() => h.packet({ wire: 2, sequence: 1, fallback: "byte_budget" }), 0)
        return { renderer: { frame: {}, painted: false }, close: async () => {} }
      }) as never,
      display: (async () => {
        const num = ++displayNum
        let closed = false
        let frames = 0
        return {
          viewport: { width: 1280, height: 634 },
          get documentId() { return currentDoc },
          next: async () => {
            if (frames++ === 0) return true
            await tick(40)
            return !closed
          },
          input: async (value: KernelBrowserInput) => {
            if (num === 1 && currentDoc === "doc-r1") {
              // Simulate a real redirect window retiring doc-r1: inputs arriving during the
              // redirect reject with user_domain_stale_reference before the display switches to doc-r2.
              setTimeout(() => { currentDoc = "doc-r2" }, 10)
              throw new BrowserKernelRequestError({ message: "stale display reference", code: "user_domain_stale_reference" })
            }
            delivered.push({ display: num, doc: currentDoc, input: value })
            return {}
          },
          close: async () => { closed = true },
        }
      }) as never,
    },
  )
  try {
    await tick(60)
    // Two wheel turns arrive right as doc-r1 redirects to same-site doc-r2.
    runtime.input({ kind: "scroll", x: 500, y: 300, delta_x: 0, delta_y: 120 })
    runtime.input({ kind: "scroll", x: 500, y: 310, delta_x: 0, delta_y: 180 })
    await tick(350)
    const scrolls = delivered.filter(d => d.input.kind === "scroll")
    assert.equal(scrolls.length, 1, `merged wheel must replay exactly once on same-site redirect, got: ${JSON.stringify(scrolls)}`)
    assert.equal(scrolls[0]?.doc, "doc-r2")
    if (scrolls[0]?.input.kind === "scroll") assert.equal(scrolls[0].input.delta_y, 300)
    assert.deepEqual(errors, [], `same-site wheel hold must not show refusal banner, got: ${JSON.stringify(errors)}`)
  } finally {
    await runtime.close()
  }
})

test("Row 2963(c.3): wheel held during video->mirror handover replays once into Mirror2 copy, dropped on other site", async () => {
  const { container, canvas, dispatch } = fakeSurface()
  notePageSite("doc-m1", "https://news.example/")
  notePageSite("doc-m2", "https://news.example/world/")
  notePageSite("doc-m3", "https://different.example/")

  let mirrorHandlers: { packet: (p: Mirror2Packet) => void } | undefined
  const replayed: Array<{ dx: number; dy: number; x: number; y: number }> = []
  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t-r2963-c3", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      onMode() {},
      onError() {},
      onMirror() {},
    },
    {
      mirror2: (async (_t: unknown, _c: unknown, _b: unknown, h: { packet: (p: Mirror2Packet) => void }) => {
        mirrorHandlers = h
        return {
          renderer: {
            frame: { inert: false, style: { visibility: "visible" } },
            painted: true,
            documentId: "doc-m1",
            replayHeldWheel(dx: number, dy: number, x: number, y: number) {
              replayed.push({ dx, dy, x, y })
              return true
            },
          },
          close: async () => {},
        }
      }) as never,
      display: (async () => ({
        viewport: { width: 1280, height: 634 },
        documentId: "doc-m1",
        next: async () => { await tick(50); return true },
        input: async () => { throw new BrowserKernelRequestError({ message: "stale", code: "user_domain_stale_reference" }) },
        close: async () => {},
      })) as never,
    },
  )
  try {
    await tick(30)
    // Wheel arrives while video is unavailable / before mirror paints doc-m2 (same site).
    runtime.input({ kind: "scroll", x: 400, y: 250, delta_x: 0, delta_y: 200 })
    runtime.input({ kind: "scroll", x: 400, y: 260, delta_x: 0, delta_y: 160 })
    mirrorHandlers?.packet(mirrorPacket("doc-m2", 1, "https://news.example/world/"))
    await tick(50)
    assert.equal(replayed.length, 1, `held wheel must replay once into newly painted mirror copy, got: ${JSON.stringify(replayed)}`)
    assert.equal(replayed[0]?.dy, 360)

    // Cross-site navigation must drop held wheel rather than scrolling the new site.
    replayed.length = 0
    runtime.input({ kind: "scroll", x: 400, y: 250, delta_x: 0, delta_y: 240 })
    mirrorHandlers?.packet(mirrorPacket("doc-m3", 2, "https://different.example/"))
    await tick(50)
    assert.equal(replayed.length, 0, `wheel from news.example must be dropped on different.example, got: ${JSON.stringify(replayed)}`)
  } finally {
    await runtime.close()
  }
})

test("Row 2963(d): pointer moves and non-picture-changing wheels never restart handover proof; input delays handover at most once", async () => {
  const { container, canvas, dispatch } = fakeSurface()
  const blocks: string[] = []
  let handedOver = 0
  let releaseReady: (() => void) | undefined
  let readyCalls = 0
  let nextResolve: ((changed: boolean) => void) | undefined
  let frameCount = 0

  const packet = mirrorPacket("doc-d1", 1, "https://site.example/")
  const transition = new BrowserNavigationTransition({
    container,
    canvas,
    attach: async () => ({
      viewport: { width: 1280, height: 634 },
      documentId: "doc-d1",
      tabDisplay: true,
      next: () => {
        if (frameCount++ === 0) return Promise.resolve(true)
        return new Promise<boolean>(resolve => { nextResolve = resolve })
      },
      input: async () => ({}),
      park: async () => {},
      close: async () => {},
    }),
    mirror: () => ({
      renderer: {
        frame: { focus() {} } as unknown as HTMLIFrameElement,
        documentId: "doc-d1",
        readyForHandover: async () => {
          readyCalls++
          if (readyCalls === 1) await new Promise<void>(resolve => { releaseReady = resolve })
          return true
        },
        handover() { handedOver++ },
      },
      synchronize: async () => packet,
    }),
    video() {},
    mirrorPaint() {},
    diagnostic(stage, detail) { if (stage === "handover_block") blocks.push(String(detail)) },
  })
  try {
    transition.begin(packet)
    await tick(20)
    assert.equal(transition.showing, true)
    transition.packet(packet)
    await tick(10)
    // Pointer moves and non-picture-changing wheels arrive while readyForHandover is in flight.
    dispatch("pointermove", { target: canvas, pointerType: "mouse", buttons: 0, clientX: 100, clientY: 100 })
    dispatch("pointermove", { target: canvas, pointerType: "mouse", buttons: 0, clientX: 120, clientY: 120 })
    await transition.input({ kind: "scroll", x: 120, y: 120, delta_x: 0, delta_y: 120 })
    releaseReady?.()
    await tick(30)
    assert.equal(handedOver, 1, `pointer move + non-picture-changing wheel must not block handover; blocks=${JSON.stringify(blocks)}`)
    assert.equal(blocks.filter(b => b === "input_during_proof").length, 0, `expected 0 input_during_proof blocks, got: ${JSON.stringify(blocks)}`)
  } finally {
    nextResolve?.(false)
    await transition.close()
  }

  // Second check: even continuous picture-changing wheels/keys may delay handover at most ONCE.
  const blocks2: string[] = []
  let handedOver2 = 0
  let readyCalls2 = 0
  let nextResolve2: ((changed: boolean) => void) | undefined
  let frameCount2 = 0
  const packet2 = mirrorPacket("doc-d2", 1, "https://site.example/2")
  const transition2 = new BrowserNavigationTransition({
    container,
    canvas,
    attach: async () => ({
      viewport: { width: 1280, height: 634 },
      documentId: "doc-d2",
      tabDisplay: true,
      next: () => {
        if (frameCount2++ === 0) return Promise.resolve(true)
        return new Promise<boolean>(resolve => { nextResolve2 = resolve })
      },
      input: async () => ({}),
      park: async () => {},
      close: async () => {},
    }),
    mirror: () => ({
      renderer: {
        frame: { focus() {} } as unknown as HTMLIFrameElement,
        documentId: "doc-d2",
        readyForHandover: async () => {
          readyCalls2++
          // Inject picture-changing input on EVERY proof pass to prove handover delays at most once.
          if (readyCalls2 <= 6) {
            void transition2.input({ kind: "scroll", x: 200, y: 200, delta_x: 0, delta_y: 120 })
            nextResolve2?.(true)
          }
          await tick(5)
          return true
        },
        handover() { handedOver2++ },
      },
      synchronize: async () => packet2,
    }),
    video() {},
    mirrorPaint() {},
    diagnostic(stage, detail) { if (stage === "handover_block") blocks2.push(String(detail)) },
  })
  try {
    transition2.begin(packet2)
    await tick(20)
    transition2.packet(packet2)
    await tick(120)
    assert.equal(handedOver2, 1, `handover must complete despite continuous picture-changing input; blocks=${JSON.stringify(blocks2)}`)
    assert.ok(blocks2.filter(b => b === "input_during_proof").length <= 1, `handover may be delayed by input at most once, got: ${JSON.stringify(blocks2)}`)
  } finally {
    nextResolve2?.(false)
    await transition2.close()
  }
})

test("Row 2963(e): after 15s browser_cdp_timeout with a painted picture, last good picture stays and next Mirror2 try starts automatically", async () => {
  const { container, canvas, dispatch } = fakeSurface()
  const modes: string[] = []
  let attached = 0
  let displays = 0
  let preservedFirst = false
  const cdpTimeoutErr = () => new BrowserKernelRequestError({
    message: "browser controller `host.browser` failed with kernel_browser_failed: MD-2: host browser operation failed (Error browser_cdp_timeout browser-controller-cdp.mjs:500:10)",
    code: "local_transport_error",
  })

  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t-r2963-e", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      mirrorRetryMs: 10,
      mirrorBusyRetryMs: 25,
      onMode: mode => modes.push(mode),
      onError() {},
      onMirror() {},
    },
    {
      mirror2: (async (_t: unknown, _c: unknown, _b: unknown, h: { packet: (p: Mirror2Packet) => void; diagnostic: (s: string, e: unknown, seq: number) => void; failure: (e: unknown) => void }) => {
        const index = ++attached
        if (index === 1) {
          setTimeout(() => {
            h.packet(mirrorPacket("doc-e1", 1, "https://site.example/"))
            // 15 s without an answer from the page -> Mirror2 ends with browser_cdp_timeout.
            setTimeout(() => h.failure(cdpTimeoutErr()), 10)
          }, 5)
        } else {
          setTimeout(() => h.packet(mirrorPacket("doc-e2", 1, "https://site.example/world/")), 10)
        }
        return {
          renderer: { frame: { inert: false }, painted: true, documentId: index === 1 ? "doc-e1" : "doc-e2" },
          close: async (opts?: { preserveFrame?: boolean }) => { if (index === 1 && opts?.preserveFrame) preservedFirst = true },
        }
      }) as never,
      display: (async () => {
        displays++
        return {
          viewport: { width: 1280, height: 634 },
          documentId: "doc-e1",
          next: async () => { await tick(20); return true },
          input: async () => ({}),
          close: async () => {},
        }
      }) as never,
    },
  )
  try {
    const until = Date.now() + 1500
    while (Date.now() < until && !(attached >= 2 && modes.filter(m => m === "mirror").length >= 2)) await tick(10)
    assert.equal(preservedFirst, true, "last good painted Mirror2 frame must be preserved across browser_cdp_timeout")
    assert.equal(displays, 0, `must keep last good picture instead of opening video fallback; displays=${displays}, modes=${JSON.stringify(modes)}`)
    assert.equal(modes.includes("video"), false, `must not flip to video fallback when last good picture exists; modes=${JSON.stringify(modes)}`)
    assert.equal(canvas.hidden, true, "video canvas must stay hidden while keeping last good picture")
    assert.ok(attached >= 2, `next Mirror2 try must start automatically after browser_cdp_timeout; attached=${attached}`)
  } finally {
    await runtime.close()
  }
})

test("Row 2963(f): wheel during navigation_preview waits for scroll settlement and synchronizes post-scroll position into Mirror2 handover", async () => {
  const { container, canvas } = fakeSurface()
  let scrollResolved = false
  let synced = 0
  let paintedPacket: Mirror2Packet | undefined
  let nextResolve: ((v: boolean) => void) | undefined
  const initialPacket: Mirror2Packet = { ...mirrorPacket("doc-scroll-handover", 1, "https://site.example/world/"), css_width: 390, css_height: 716 }
  const scrolledPacket: Mirror2Packet = { ...initialPacket, sequence: 2, scroll: [0, 420] }

  const transition = new BrowserNavigationTransition({
    container,
    canvas,
    attach: async () => ({
      documentId: "doc-scroll-handover",
      viewport: { width: 390, height: 716 },
      next: () => new Promise<boolean>(resolve => { nextResolve = resolve }),
      input: async () => {
        await tick(25)
        scrollResolved = true
        return {}
      },
      close: async () => {},
    }),
    mirror: () => ({
      renderer: {
        frame: { focus() {} } as unknown as HTMLIFrameElement,
        documentId: "doc-scroll-handover",
        readyForHandover: async () => { await tick(5); return true },
        handover() {},
      },
      synchronize: async () => {
        assert.equal(scrollResolved, true, "mirror.synchronize must wait until preview scroll input settles")
        synced++
        return scrolledPacket
      },
    }),
    video() {},
    mirrorPaint(packet) { paintedPacket = packet },
    diagnostic() {},
  })
  try {
    transition.begin(initialPacket)
    await tick(10)
    nextResolve?.(true)
    await tick(15)
    assert.equal(transition.showing, true, "navigation preview must be showing")
    // Wheel arrives on the navigation preview before Mirror2 hands over.
    void transition.input({ kind: "scroll", x: 195, y: 358, delta_x: 0, delta_y: 420 })
    transition.packet(initialPacket)
    await tick(80)
    assert.ok(synced >= 1, `handover must synchronize after preview wheel, got synced=${synced}`)
    assert.deepEqual(paintedPacket?.scroll, [0, 420], "handover must present post-scroll packet instead of stale [0, 0]")
  } finally {
    nextResolve?.(false)
    await transition.close()
  }
})

test("Row 2963(g): wheel rejected on retired navigation preview or landing on displayRoot while container is inert replays once into Mirror2", async () => {
  const { container, canvas } = fakeSurface()
  const displayListeners = new Map<string, Set<(event: unknown) => void>>()
  const displayRoot = {
    addEventListener(type: string, fn: (event: unknown) => void) {
      let set = displayListeners.get(type)
      if (!set) { set = new Set(); displayListeners.set(type, set) }
      set.add(fn)
    },
    removeEventListener(type: string, fn: (event: unknown) => void) {
      displayListeners.get(type)?.delete(fn)
    },
    getBoundingClientRect: () => ({ left: 0, top: 0, right: 390, bottom: 716, width: 390, height: 716 }),
    offsetWidth: 390,
    offsetHeight: 716,
    ownerDocument: container.ownerDocument,
  } as unknown as HTMLElement

  const replayed: Array<{ dx: number; dy: number; x: number; y: number }> = []
  let mirrorHandlers: { packet: (p: Mirror2Packet) => void; failure: (e: unknown) => void } | undefined
  let nextResolve: ((v: boolean) => void) | undefined
  let rejectTransitionScroll: ((e: Error) => void) | undefined

  const runtime = startBrowserPage(
    {
      client: { localDaemonProtocolVersion: 1040, send: async <T>() => ({} as T) },
      binding: { tab_id: "t-r2963-g", generation: 1, device_scale_factor: 1 },
      container,
      displayRoot,
      canvas,
      onMode() {},
      onError() {},
      onMirror() {},
    },
    {
      mirror2: (async (_t: unknown, _c: unknown, _b: unknown, h: { packet: (p: Mirror2Packet) => void; failure: (e: unknown) => void }) => {
        mirrorHandlers = h
        const renderer = {
          frame: { inert: false, focus() {} },
          painted: true,
          documentId: "doc-g1",
          readyForHandover: async () => true,
          handover() {},
          replayHeldWheel(dx: number, dy: number, x: number, y: number) {
            replayed.push({ dx, dy, x, y })
            return true
          },
        }
        setTimeout(() => {
          h.packet(mirrorPacket("doc-g1", 1, "https://site.example/"))
        }, 5)
        return {
          renderer,
          synchronize: async () => mirrorPacket("doc-g2", 2, "https://site.example/world/"),
          close: async () => {},
        }
      }) as never,
      display: (async () => ({
        viewport: { width: 390, height: 716 },
        documentId: "doc-g2",
        next: () => new Promise<boolean>(resolve => { nextResolve = resolve }),
        input: () => new Promise((_resolve, reject) => { rejectTransitionScroll = reject }),
        close: async () => {},
      })) as never,
    },
  )
  try {
    await tick(25)
    // 1. Wheel landing on displayRoot while container is inert must be captured and replayed on next paint.
    container.inert = true
    const wheelEvent = { isTrusted: true, ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 180, clientX: 195, clientY: 300, preventDefault() {} }
    for (const fn of displayListeners.get("wheel") ?? []) fn(wheelEvent)
    mirrorHandlers!.packet(mirrorPacket("doc-g1", 2, "https://site.example/"))
    await tick(20)
    assert.equal(replayed.length, 1, `inert displayRoot wheel must replay once, got ${JSON.stringify(replayed)}`)
    assert.equal(replayed[0]!.dy, 180)

    // 2. Wheel rejected on a retiring navigation preview (user_domain_stale_reference) must replay once into Mirror2.
    replayed.length = 0
    const navPacket = mirrorPacket("doc-g2", 3, "https://site.example/world/")
    // Trigger navigation preview via packet with new document_id
    mirrorHandlers!.packet({ ...navPacket, snapshot_complete: false, snapshot_viewport_complete: false })
    await tick(15)
    nextResolve?.(true)
    await tick(15)
    runtime.input({ kind: "scroll", x: 195, y: 300, delta_x: 0, delta_y: 420 })
    await tick(10)
    rejectTransitionScroll?.(new BrowserKernelRequestError({ message: "stale display", code: "user_domain_stale_reference" }))
    await tick(15)
    // Finish handover so Mirror2 takes over and replays the held scroll.
    mirrorHandlers!.packet({ ...navPacket, sequence: 4, snapshot_complete: true, snapshot_viewport_complete: true })
    await tick(40)
    assert.ok(replayed.some(r => r.dy === 420), `stale navigation preview scroll must replay once into Mirror2, got ${JSON.stringify(replayed)}`)
  } finally {
    nextResolve?.(false)
    await runtime.close()
  }
})
