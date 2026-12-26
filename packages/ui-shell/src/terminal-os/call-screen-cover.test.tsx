// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { startBrowserPage } from "../kernel-browser/page-runtime.js"
import { watchElement } from "../kernel-browser/watched.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { setPageScreenBlanked } from "./page-screen-blank.js"
import { CallBanners, CallDock, CallScreen } from "./programs/phone/call-layer.js"

const completePacket = {
  wire: 2,
  subscription_id: "sub-call-1",
  tab_id: "t-call",
  generation: 1,
  document_id: "doc-1",
  reset: true,
  snapshot_complete: true,
  sequence: 1,
  base_sequence: null,
  css_width: 390,
  css_height: 780,
  device_scale_factor: 2,
  scroll: [0, 0],
  focused: null,
  selection: null,
  resources: [],
  tiles: [],
  page_wheel: false,
}

function mountDom() {
  const dom = new JSDOM("<!doctype html><body><div class=\"terminal-os\"><div class=\"shell\"></div></div><div id=\"browser-root\"></div><div id=\"call-host\"></div></body>", { pretendToBeVisual: true })
  const win = dom.window
  const doc = win.document
  let hidden = false
  Object.defineProperty(doc, "hidden", { configurable: true, get: () => hidden })
  const setHidden = (value: boolean) => { hidden = value; doc.dispatchEvent(new win.Event("visibilitychange")) }

  const proto = win.HTMLDialogElement.prototype as HTMLDialogElement & { showModal?: () => void; close?: () => void }
  proto.showModal = function showModal() { this.setAttribute("open", "") }
  proto.close = function close() { this.removeAttribute("open") }
  const elemProto = win.HTMLElement.prototype as HTMLElement & { showPopover?: () => void; hidePopover?: () => void }
  elemProto.showPopover = () => {}
  elemProto.hidePopover = () => {}

  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevNode = globalThis.Node
  const prevHTMLElement = globalThis.HTMLElement
  const prevHTMLDialogElement = globalThis.HTMLDialogElement
  const prevMutationObserver = globalThis.MutationObserver
  const prevActEnv = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  Object.assign(globalThis, {
    window: win,
    document: doc,
    Node: win.Node,
    HTMLElement: win.HTMLElement,
    HTMLDialogElement: win.HTMLDialogElement,
    MutationObserver: win.MutationObserver,
    IS_REACT_ACT_ENVIRONMENT: true,
  })

  const root = createRoot(doc.getElementById("call-host")!)
  const cleanup = async () => {
    await act(async () => { root.unmount() })
    setPageScreenBlanked(false)
    Object.assign(globalThis, {
      window: prevWindow,
      document: prevDocument,
      Node: prevNode,
      HTMLElement: prevHTMLElement,
      HTMLDialogElement: prevHTMLDialogElement,
      MutationObserver: prevMutationObserver,
      IS_REACT_ACT_ENVIRONMENT: prevActEnv,
    })
    dom.window.close()
  }
  return {
    dom,
    doc,
    root,
    browserEl: doc.getElementById("browser-root")!,
    setHidden,
    cleanup,
  }
}

test("full-screen CallScreen suspends Browser watched state and restores immediately on unmount; CallBanners and CallDock suspend nothing", async t => {
  const env = mountDom()
  t.after(env.cleanup)

  const seen: boolean[] = []
  const watched = watchElement(env.browserEl, { retain: () => true })
  t.after(() => watched.close())
  watched.subscribe(value => seen.push(value))
  assert.equal(watched.value, true)

  // Small incoming call notice (CallBanners) and minimized CallDock must suspend nothing.
  await act(async () => {
    env.root.render(
      <>
        <CallBanners><span>Incoming call notice</span></CallBanners>
        <CallDock><span>Active call pill</span></CallDock>
      </>,
    )
  })
  assert.equal(watched.value, true, "CallBanners and CallDock must not suspend Browser picture")
  assert.deepEqual(seen, [])

  // Mounting a full-screen CallScreen suspends watched state immediately.
  await act(async () => {
    env.root.render(<CallScreen aria-label="Phone call"><span>In call</span></CallScreen>)
  })
  assert.equal(watched.value, false, "full-screen CallScreen must suspend Browser picture")
  assert.deepEqual(seen, [false])

  // Overlapping CallScreen (e.g. incoming full-screen handing over to active full-screen) stays covered without flicker.
  await act(async () => {
    env.root.render(
      <>
        <CallScreen key="a" aria-label="Incoming call"><span>Ringing</span></CallScreen>
        <CallScreen key="b" aria-label="Active call"><span>Active</span></CallScreen>
      </>,
    )
  })
  assert.equal(watched.value, false)
  await act(async () => {
    env.root.render(<CallScreen key="b" aria-label="Active call"><span>Active</span></CallScreen>)
  })
  assert.equal(watched.value, false, "removing one of two CallScreens must stay covered")
  assert.deepEqual(seen, [false])

  // Unmounting the last CallScreen wakes immediately.
  await act(async () => {
    env.root.render(null)
  })
  assert.equal(watched.value, true, "closing CallScreen must restore Browser watched state at once")
  assert.deepEqual(seen, [false, true])

  // Interaction with screen blanking: ending CallScreen while screen is dark stays unwatched until screen wakes.
  await act(async () => {
    env.root.render(<CallScreen aria-label="Phone call"><span>In call</span></CallScreen>)
  })
  setPageScreenBlanked(true)
  await act(async () => {
    env.root.render(null)
  })
  assert.equal(watched.value, false, "closing CallScreen while screen is dark stays unwatched")
  setPageScreenBlanked(false)
  assert.equal(watched.value, true, "turning screen back on after CallScreen closed restores watched state")
})

test("full-screen CallScreen pauses Browser region video while keeping Mirror2 alive (sound untouched) and wakes immediately", async t => {
  const env = mountDom()
  t.after(env.cleanup)
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const settle = async () => { for (let i = 0; i < 6; i++) await new Promise(resolve => setImmediate(resolve)) }

  const watched = watchElement(env.browserEl, { retain: () => true })
  t.after(() => watched.close())
  const canvas = env.doc.createElement("canvas")
  canvas.hidden = true

  let mirrorClosed = 0, mirrorRests = 0, mirrorWakes = 0
  let mirrorCallbacks!: { packet?(packet: unknown): void; regions?(slots: unknown[]): void }
  const regionWatchedEvents: boolean[] = []

  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 1100, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-call", generation: 1, device_scale_factor: 2 },
    container: env.browserEl,
    canvas,
    watched,
    hideGraceMs: 60_000,
    onMode() {},
    onError() {},
    onMirror() {},
  }, {
    mirror2: async (_client, _container, _binding, callbacks) => {
      mirrorCallbacks = callbacks as typeof mirrorCallbacks
      queueMicrotask(() => callbacks.packet?.({ ...completePacket, media_playing: true } as never))
      return {
        renderer: { frame: { inert: false, focus() {} }, painted: true, documentId: "doc-1" },
        close: async () => { mirrorClosed++ },
        input: async () => {},
        synchronize: async () => {},
        rest() { mirrorRests++ },
        wake() { mirrorWakes++ },
      } as never
    },
    display: async (_client, binding, _canvas, _load, callbacks) => {
      const target = (binding as { target?: { region_id: string } }).target
      if (target) {
        regionWatchedEvents.push(Boolean(callbacks?.watched?.value))
        callbacks?.watched?.subscribe(v => regionWatchedEvents.push(v))
      }
      const region = { source_kind: "region", binding_id: "b", generation: 1, document_id: "doc-1", sequence: 1, device_scale_factor: 2, css_width: 390, css_height: 220, region_offset: { x: 0, y: 0 } }
      let end = () => {}
      const ended = new Promise((_resolve, reject) => { end = () => reject(Error("closed")) })
      ended.catch(() => {})
      return { region, next: () => ended, close: async () => end(), park: async () => {} } as never
    },
    preloadDisplay: () => {},
  })
  t.after(() => page.close())
  await settle()

  mirrorCallbacks.regions!([{
    mirror_subscription_id: "sub-call-1",
    region_id: "video-1",
    document_id: "doc-1",
    sequence: 1,
    size: [390, 220],
    device_scale_factor: 2,
    video: true,
    open: async () => ({ canvas: {}, present() {}, close() {} }),
  }])
  await settle()
  assert.deepEqual(regionWatchedEvents, [true])

  // Open full-screen CallScreen: region display receives watched=false (pausing capture), Mirror2 enters rest() and is NOT released even after 5 minutes (so playing film sound stays untouched).
  await act(async () => {
    env.root.render(<CallScreen aria-label="Phone call"><span>In call</span></CallScreen>)
  })
  assert.deepEqual(regionWatchedEvents, [true, false], "region display must pause behind CallScreen")
  assert.equal(mirrorRests, 1, "Mirror2 must enter rest() behind CallScreen")
  for (let i = 0; i < 5; i++) { t.mock.timers.tick(60_000); await settle() }
  assert.equal(mirrorClosed, 0, "Mirror2 must remain subscribed behind CallScreen so kernel never pauses film sound")

  // Close CallScreen: Mirror2 wakes and region display resumes immediately.
  await act(async () => {
    env.root.render(null)
  })
  assert.deepEqual(regionWatchedEvents, [true, false, true], "region display must resume at once when CallScreen closes")
  assert.equal(mirrorWakes, 1, "Mirror2 must wake at once when CallScreen closes")
  assert.equal(mirrorClosed, 0)
})

test("full-screen CallScreen keeps whole-tab video fallback sound alive (keptInDark) and resumes on close", async t => {
  const env = mountDom()
  t.after(env.cleanup)
  const settle = async () => { for (let i = 0; i < 20; i++) await new Promise(resolve => setImmediate(resolve)) }

  const watched = watchElement(env.browserEl, { retain: () => true })
  t.after(() => watched.close())
  const canvas = env.doc.createElement("canvas")
  canvas.hidden = true

  const halts: (boolean | undefined)[] = []
  const page = startBrowserPage({
    client: { localDaemonProtocolVersion: 1100, send: async () => ({ KernelBrowser: { result: {} } }) } as unknown as UserAppKernelClient,
    binding: { tab_id: "t-video-call", generation: 1, device_scale_factor: 2 },
    container: env.browserEl,
    canvas,
    watched,
    onMode() {},
    onError() {},
    onMirror() {},
  }, {
    mirror2: async (_client, _container, _binding, callbacks) => {
      queueMicrotask(() => callbacks.packet?.({ ...completePacket, fallback: "opaque_region" } as never))
      return {
        renderer: { frame: { inert: false, focus() {} }, painted: false, documentId: "doc-1" },
        close: async () => {},
        input: async () => {},
        synchronize: async () => {},
        wake() {},
        rest() {},
      } as never
    },
    display: async (_client, _binding, _canvas, _load, callbacks) => {
      if (!callbacks?.tabDisplay) callbacks?.watched?.subscribe(value => { if (!value) halts.push(callbacks.keptInDark?.()) })
      let end!: () => void
      const ended = new Promise<boolean>(resolve => { end = () => resolve(false) })
      return { next: () => ended, close: async () => { end() }, viewport: null } as never
    },
    preloadDisplay: () => {},
  })
  t.after(() => page.close())
  await settle()

  await act(async () => {
    env.root.render(<CallScreen aria-label="Phone call"><span>In call</span></CallScreen>)
  })
  assert.deepEqual(halts, [true], "whole-tab video fallback must report keptInDark=true behind CallScreen so sound is untouched")

  await act(async () => {
    env.root.render(null)
  })
  env.setHidden(true)
  assert.deepEqual(halts, [true, false], "hiding tab after CallScreen closed reports keptInDark=false")
})
