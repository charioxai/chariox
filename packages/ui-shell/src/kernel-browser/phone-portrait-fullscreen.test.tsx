import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { BrowserMirror2Renderer } from "../kernel/browser-mirror2.js"
import type { Mirror2FullscreenState, Mirror2Packet, Mirror2WirePacket } from "../kernel/browser-mirror2-types.js"
import { BrowserPageSurface } from "./BrowserPageSurface.js"
import type { BrowserView } from "./controller.js"
import { browserInputPoint } from "./input.js"
import { webFeatureMinimumProtocolVersion } from "@chariox/kernel-transport/web-feature-protocol"

function allowJsdomIframeContent(dom: JSDOM) {
  const origSetAttr = dom.window.HTMLIFrameElement.prototype.setAttribute
  const origContentDoc = Object.getOwnPropertyDescriptor(dom.window.HTMLIFrameElement.prototype, "contentDocument")
  dom.window.HTMLIFrameElement.prototype.setAttribute = function (name: string, value: string) {
    if (name.toLowerCase() === "sandbox") return
    return origSetAttr.call(this, name, value)
  }
  if (origContentDoc?.get) {
    Object.defineProperty(dom.window.HTMLIFrameElement.prototype, "contentDocument", {
      configurable: true,
      get() {
        const doc = origContentDoc.get!.call(this) as (Document & { getAnimations?: () => unknown[]; elementFromPoint?: () => Element | null; elementsFromPoint?: () => Element[] }) | null
        if (doc) {
          if (typeof doc.getAnimations !== "function") Object.defineProperty(doc, "getAnimations", { configurable: true, value: () => [] })
          if (typeof doc.elementFromPoint !== "function") Object.defineProperty(doc, "elementFromPoint", { configurable: true, value: () => doc.body })
          if (typeof doc.elementsFromPoint !== "function") Object.defineProperty(doc, "elementsFromPoint", { configurable: true, value: () => (doc.body ? [doc.body] : []) })
        }
        return doc
      },
    })
  }
  return () => {
    dom.window.HTMLIFrameElement.prototype.setAttribute = origSetAttr
    if (origContentDoc) Object.defineProperty(dom.window.HTMLIFrameElement.prototype, "contentDocument", origContentDoc)
  }
}

function makePacket(
  sequence: number,
  options: {
    reset?: boolean
    width?: number
    height?: number
    nodes?: Mirror2Packet["nodes"]
    ops?: Mirror2Packet["ops"]
  },
): Mirror2Packet {
  return {
    wire: 2,
    subscription_id: "sub-2424",
    tab_id: "tab-2424",
    generation: 1,
    document_id: "doc-2424",
    sequence,
    base_sequence: options.reset ? null : sequence - 1,
    reset: Boolean(options.reset),
    snapshot_complete: true,
    root: options.reset ? "n1" : undefined,
    nodes: options.nodes,
    ops: options.ops,
    scroll: [0, 0],
    focused: null,
    selection: null,
    resources: [],
    tiles: [],
    css_width: options.width ?? 432,
    css_height: options.height ?? 912,
    device_scale_factor: 1,
  }
}

function makeWirePacket(
  sequence: number,
  options: {
    reset?: boolean
    width?: number
    height?: number
    nodes?: unknown[]
    ops?: Mirror2Packet["ops"]
  },
): Mirror2WirePacket {
  return {
    wire: 2,
    subscription_id: "sub-2424",
    tab_id: "tab-2424",
    generation: 1,
    document_id: "doc-2424",
    sequence,
    base_sequence: options.reset ? null : sequence - 1,
    reset: Boolean(options.reset),
    snapshot_complete: true,
    root: options.reset ? "n1" : undefined,
    nodes: options.nodes as unknown as Mirror2Packet["nodes"],
    ops: options.ops,
    scroll: [0, 0],
    focused: null,
    selection: null,
    resources: [],
    tiles: [],
    css_width: options.width ?? 432,
    css_height: options.height ?? 912,
    device_scale_factor: 1,
  }
}

test("Row 2424: BrowserMirror2Renderer reports fullscreen active + media orientation (landscape, portrait, non-media, exit)", async () => {
  const dom = new JSDOM("<!doctype html><body><div id='host'></div></body>", { pretendToBeVisual: true, url: "http://localhost/" })
  const restoreSandbox = allowJsdomIframeContent(dom)
  const restore = new Map<string, PropertyDescriptor | undefined>()
  for (const [k, v] of Object.entries({ window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Node: dom.window.Node })) {
    restore.set(k, Object.getOwnPropertyDescriptor(globalThis, k))
    Object.defineProperty(globalThis, k, { configurable: true, writable: true, value: v })
  }
  const origGetContext = dom.window.HTMLCanvasElement.prototype.getContext
  dom.window.HTMLCanvasElement.prototype.getContext = (() => ({
    clearRect() {},
    drawImage() {},
    getImageData: () => ({ data: new Uint8ClampedArray([0, 0, 0, 255]) }),
  })) as unknown as typeof dom.window.HTMLCanvasElement.prototype.getContext
  try {
    const host = dom.window.document.getElementById("host")!
    const events: Mirror2FullscreenState[] = []
    const renderer = new BrowserMirror2Renderer(host, async () => ({}))
    renderer.onFullscreen = s => events.push(s)
    await renderer.ready()

    // Initial snapshot with wrapper #player containing a 16:9 landscape video and a plain #article div.
    await renderer.apply(makePacket(1, {
      reset: true,
      nodes: [
        { id: "n1", parent: null, kind: "document" },
        { id: "n2", parent: "n1", kind: "element", tag: "html" },
        { id: "n3", parent: "n2", kind: "element", tag: "body" },
        { id: "n4", parent: "n3", kind: "element", tag: "div", attrs: { id: "player" } },
        { id: "n5", parent: "n4", kind: "tile", tag: "video", size: [432, 242], attrs: { "chariox-intrinsic": "1280x720" } },
        { id: "n6", parent: "n3", kind: "element", tag: "div", attrs: { id: "article" } },
      ],
    }))
    assert.deepEqual(events, [], "no fullscreen event before fullscreen enters")

    // Enter fullscreen on #player (contains 1280x720 video) -> landscape
    await renderer.apply(makePacket(2, {
      ops: [{ op: "state", id: "n4", state: { fullscreen: true } }],
    }))
    assert.deepEqual(events.at(-1), { active: true, orientation: "landscape" })

    // Video switches to 720x1280 portrait while still in fullscreen -> portrait
    await renderer.apply(makePacket(3, {
      ops: [{ op: "attr", id: "n5", name: "chariox-intrinsic", value: "720x1280" }],
    }))
    assert.deepEqual(events.at(-1), { active: true, orientation: "portrait" })

    // Switch fullscreen to non-media #article -> any
    await renderer.apply(makePacket(4, {
      ops: [
        { op: "state", id: "n4", state: { fullscreen: false } },
        { op: "state", id: "n6", state: { fullscreen: true } },
      ],
    }))
    assert.deepEqual(events.at(-1), { active: true, orientation: "any" })

    // Exit fullscreen -> inactive
    await renderer.apply(makePacket(5, {
      ops: [{ op: "state", id: "n6", state: { fullscreen: false } }],
    }))
    assert.deepEqual(events.at(-1), { active: false, orientation: "any" })

    renderer.close()
  } finally {
    dom.window.HTMLCanvasElement.prototype.getContext = origGetContext
    restoreSandbox()
    for (const [k, d] of restore) {
      if (d) Object.defineProperty(globalThis, k, d)
      else delete (globalThis as Record<string, unknown>)[k]
    }
    dom.window.close()
  }
})

test("Row 2424: portrait phone BrowserPageSurface rotates 90deg and resizes kernel to 912x432 on landscape fullscreen, stays upright for portrait video, and restores on exit", async () => {
  const dom = new JSDOM("<!doctype html><body><div id='mount'></div></body>", { pretendToBeVisual: true, url: "http://localhost/" })
  const restoreSandbox = allowJsdomIframeContent(dom)
  let panel = { width: 432, height: 912 }
  const resizeCallbacks: Array<(entries?: unknown[]) => void> = []
  const origRect = dom.window.HTMLElement.prototype.getBoundingClientRect
  dom.window.HTMLElement.prototype.getBoundingClientRect = () => ({
    x: 0, y: 0, left: 0, top: 0, right: panel.width, bottom: panel.height,
    width: panel.width, height: panel.height,
    toJSON() { return this },
  }) as DOMRect
  let rafSeq = 1
  const rafTimers = new Map<number, ReturnType<typeof setTimeout>>()
  dom.window.requestAnimationFrame = ((cb: FrameRequestCallback) => {
    const id = rafSeq++
    rafTimers.set(id, setTimeout(() => { rafTimers.delete(id); cb(0) }, 0))
    return id
  }) as unknown as typeof dom.window.requestAnimationFrame
  dom.window.cancelAnimationFrame = ((id: number) => {
    const t = rafTimers.get(id)
    if (t !== undefined) { clearTimeout(t); rafTimers.delete(id) }
  }) as unknown as typeof dom.window.cancelAnimationFrame
  ;(dom.window as unknown as { matchMedia?: unknown }).matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} })
  const restore = new Map<string, PropertyDescriptor | undefined>()
  for (const [key, value] of Object.entries({
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    CustomEvent: dom.window.CustomEvent,
    DOMMatrixReadOnly: class { is2D = true; a = 1; b = 0; c = 0; d = 1; e = 0; f = 0 },
    requestAnimationFrame: dom.window.requestAnimationFrame,
    cancelAnimationFrame: dom.window.cancelAnimationFrame,
    IS_REACT_ACT_ENVIRONMENT: true,
    ResizeObserver: class {
      private cb: (entries?: unknown[]) => void
      constructor(cb: (entries?: unknown[]) => void) { this.cb = cb; resizeCallbacks.push(cb) }
      observe() { queueMicrotask(() => this.cb([{ contentRect: panel }])) }
      disconnect() {}
    },
    IntersectionObserver: class {
      constructor(private cb: (entries: Array<{ isIntersecting: boolean; target: unknown; intersectionRect: { width: number; height: number } }>) => void) {}
      observe(target: unknown) { this.cb([{ isIntersecting: true, target, intersectionRect: { width: 432, height: 242 } }]) }
      unobserve() {}
      disconnect() {}
    },
  })) {
    restore.set(key, Object.getOwnPropertyDescriptor(globalThis, key))
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  }

  const origGetContext = dom.window.HTMLCanvasElement.prototype.getContext
  dom.window.HTMLCanvasElement.prototype.getContext = (() => ({
    clearRect() {},
    drawImage() {},
    getImageData: () => ({ data: new Uint8ClampedArray([0, 0, 0, 255]) }),
  })) as unknown as typeof dom.window.HTMLCanvasElement.prototype.getContext
  try {
    const resizes: Array<{ width: number; height: number }> = []
    const pendingPolls: Array<(packet: Mirror2WirePacket) => void> = []
    const rejectPolls = () => {
      while (pendingPolls.length) {
        const resolve = pendingPolls.shift()!
        resolve({ wire: 2, sequence: 999 } as Mirror2WirePacket)
      }
    }
    const client = {
      localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
      onKernelEvent: () => () => {},
      send: async <T,>(request: { KernelBrowser?: { command?: Record<string, unknown> } }): Promise<T> => {
        const cmd = request.KernelBrowser?.command ?? {}
        if (cmd.op === "resize") {
          const w = Number(cmd.width), h = Number(cmd.height)
          resizes.push({ width: w, height: h })
          return { KernelBrowser: { result: { width: w, height: h } } } as T
        }
        if (cmd.op === "mirror_subscribe") {
          return {
            KernelBrowser: {
              result: {
                subscription_id: "sub-2424",
                tab_id: "tab-2424",
                generation: 1,
              },
            },
          } as T
        }
        if (cmd.op === "mirror_next") {
          if (cmd.after_sequence === 0) {
            return {
              KernelBrowser: {
                result: makeWirePacket(1, {
                  reset: true,
                  width: 432,
                  height: 912,
                  // Compact wire rows: [delta, back, head, attrs?, extra?] (KINDS[1]=document, KINDS[5]=tile)
                  nodes: [
                    [1, 0, 1],
                    [1, 1, "html"],
                    [1, 1, "body"],
                    [1, 1, "div", { id: "player" }],
                    [1, 1, 5, { "chariox-intrinsic": "1280x720" }, { tag: "video", size: [432, 242] }],
                  ],
                }),
              },
            } as T
          }
          return await new Promise<T>(resolve => {
            pendingPolls.push(packet => resolve({ KernelBrowser: { result: packet } } as T))
          })
        }
        return { KernelBrowser: { result: {} } } as T
      },
    }

    const view = {
      client,
      tab: { tab_id: "tab-2424", url: "https://video.test/", title: "Video", document_id: "doc-2424" },
      generation: 1,
      attachmentRevision: 1,
      deviceScaleFactor: 1 as const,
    } as unknown as BrowserView

    const mount = dom.window.document.getElementById("mount")!
    const root = createRoot(mount)
    const fsSeen: Mirror2FullscreenState[] = []
    const waitPoll = async (): Promise<(packet: Mirror2WirePacket) => void> => {
      const deadline = Date.now() + 1500
      while (pendingPolls.length === 0 && Date.now() < deadline) await new Promise(r => setTimeout(r, 10))
      const deliver = pendingPolls.shift()
      assert.ok(deliver, "mirror_next poll waiting")
      return deliver
    }
    await act(async () => {
      root.render(
        <BrowserPageSurface
          view={view}
          current={true}
          layoutSettled={true}
          rotateLandscapeFullscreen={true}
          onFullscreen={state => fsSeen.push(state)}
          onMode={() => {}}
          onError={() => {}}
        />,
      )
    })
    await act(async () => {
      const deadline = Date.now() + 1500
      while ((pendingPolls.length === 0 || resizes.length === 0) && Date.now() < deadline) await new Promise(r => setTimeout(r, 10))
    })

    const surface = mount.querySelector(".kernel-browser-page-surface") as HTMLElement
    const inputs = mount.querySelector(".kernel-browser-page-inputs") as HTMLElement
    const mirror = mount.querySelector(".kernel-browser-mirror") as HTMLElement
    assert.ok(surface && inputs && mirror)
    assert.equal(surface.dataset.fullscreenRotated, undefined, "upright before fullscreen")
    assert.deepEqual(resizes.at(-1), { width: 432, height: 912 })

    // Deliver fullscreen enter on #player (landscape 1280x720 video)
    await act(async () => {
      const deliver = await waitPoll()
      deliver(makeWirePacket(2, { ops: [{ op: "state", id: "n4", state: { fullscreen: true } }] }))
      await new Promise(r => setTimeout(r, 80))
    })

    assert.deepEqual(fsSeen.at(-1), { active: true, orientation: "landscape" })
    assert.equal(surface.dataset.fullscreenRotated, "90", "portrait phone rotates landscape fullscreen 90deg")
    assert.equal(inputs.style.width, "912px")
    assert.equal(inputs.style.height, "432px")
    assert.equal(inputs.style.transform, "translateX(432px) rotate(90deg)")
    assert.equal(mirror.style.getPropertyValue("--mirror-frame-width"), "912px")
    assert.equal(mirror.style.getPropertyValue("--mirror-frame-height"), "432px")
    assert.deepEqual(resizes.at(-1), { width: 912, height: 432 }, "kernel BrowserResize requested landscape 912x432")

    // Switch video to portrait 720x1280 while still fullscreen -> unrotate back to 432x912!
    await act(async () => {
      const deliver = await waitPoll()
      deliver(makeWirePacket(3, { ops: [{ op: "attr", id: "n5", name: "chariox-intrinsic", value: "720x1280" }] }))
      await new Promise(r => setTimeout(r, 80))
    })
    assert.equal(surface.dataset.fullscreenRotated, undefined, "portrait video stays upright in fullscreen")
    assert.deepEqual(resizes.at(-1), { width: 432, height: 912 })

    // Switch back to landscape 1280x720, then physically turn phone to landscape (912x432) -> no CSS double rotation!
    await act(async () => {
      const deliver = await waitPoll()
      deliver(makeWirePacket(4, { ops: [{ op: "attr", id: "n5", name: "chariox-intrinsic", value: "1280x720" }] }))
      await new Promise(r => setTimeout(r, 80))
    })
    assert.equal(surface.dataset.fullscreenRotated, "90")
    await act(async () => {
      panel = { width: 912, height: 432 }
      for (const cb of resizeCallbacks) cb([{ contentRect: panel }])
      await new Promise(r => setTimeout(r, 80))
    })
    assert.equal(surface.dataset.fullscreenRotated, undefined, "physically landscape phone must not double-rotate")

    // Return phone to portrait and exit fullscreen -> clean restore to 432x912
    await act(async () => {
      panel = { width: 432, height: 912 }
      for (const cb of resizeCallbacks) cb([{ contentRect: panel }])
      await new Promise(r => setTimeout(r, 60))
      const deliver = await waitPoll()
      deliver(makeWirePacket(5, { ops: [{ op: "state", id: "n4", state: { fullscreen: false } }] }))
      await new Promise(r => setTimeout(r, 80))
    })
    assert.equal(surface.dataset.fullscreenRotated, undefined)
    assert.equal(inputs.style.transform, "")
    assert.deepEqual(resizes.at(-1), { width: 432, height: 912 })

    await act(async () => { root.unmount(); rejectPolls() })
  } finally {
    dom.window.HTMLCanvasElement.prototype.getContext = origGetContext
    restoreSandbox()
    dom.window.HTMLElement.prototype.getBoundingClientRect = origRect
    for (const [k, d] of restore) {
      if (d) Object.defineProperty(globalThis, k, d)
      else delete (globalThis as Record<string, unknown>)[k]
    }
    dom.window.close()
  }
})

test("Row 2424: browserInputPoint inverse-rotates 90deg clockwise canvas coordinates", () => {
  const bounds = { x: 0, y: 0, left: 0, top: 0, right: 432, bottom: 912, width: 432, height: 912 } as DOMRect
  const viewport = { width: 912, height: 432 }
  // Portrait top-right (400, 100) maps to landscape (x = 100, y = 432 - 400 = 32).
  assert.deepEqual(browserInputPoint(bounds, 400, 100, viewport, 90), { x: 100, y: 32 })
  // Portrait bottom-left (20, 880) maps to landscape (x = 880, y = 432 - 20 = 412).
  assert.deepEqual(browserInputPoint(bounds, 20, 880, viewport, 90), { x: 880, y: 412 })
})
