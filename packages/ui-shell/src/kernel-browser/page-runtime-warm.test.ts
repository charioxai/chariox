// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { startBrowserPage } from "./page-runtime.js"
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
