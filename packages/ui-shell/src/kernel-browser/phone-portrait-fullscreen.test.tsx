import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { BrowserMirror2Renderer } from "../kernel/browser-mirror2.js"
import type { Mirror2FullscreenState, Mirror2Packet, Mirror2WirePacket } from "../kernel/browser-mirror2-types.js"
import { BrowserPageSurface } from "./BrowserPageSurface.js"
import { KernelBrowserController, type BrowserView } from "./controller.js"
import { browserInputPoint } from "./input.js"
import { KernelBrowserModal } from "./modal.js"
import { phoneBrowserStyles } from "./phone-browser-pages.js"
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
    ops: options.ops as Mirror2Packet["ops"],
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
    ops?: unknown[]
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
    ops: options.ops as unknown as Mirror2Packet["ops"],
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
  const origOffsetWidth = Object.getOwnPropertyDescriptor(dom.window.HTMLElement.prototype, "offsetWidth")
  const origOffsetHeight = Object.getOwnPropertyDescriptor(dom.window.HTMLElement.prototype, "offsetHeight")
  dom.window.HTMLElement.prototype.getBoundingClientRect = () => ({
    x: 0, y: 0, left: 0, top: 0, right: panel.width, bottom: panel.height,
    width: panel.width, height: panel.height,
    toJSON() { return this },
  }) as DOMRect
  Object.defineProperty(dom.window.HTMLElement.prototype, "offsetWidth", { configurable: true, get() { return panel.width } })
  Object.defineProperty(dom.window.HTMLElement.prototype, "offsetHeight", { configurable: true, get() { return panel.height } })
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
    const onFs = (state: Mirror2FullscreenState) => fsSeen.push(state)
    const noop = () => {}
    const waitPoll = async (): Promise<(packet: Mirror2WirePacket) => void> => {
      const deadline = Date.now() + 1500
      while (pendingPolls.length === 0 && Date.now() < deadline) await new Promise(r => setTimeout(r, 10))
      const deliver = pendingPolls.shift()
      assert.ok(deliver, "mirror_next poll waiting")
      return deliver
    }
    try {
    await act(async () => {
      root.render(
        <BrowserPageSurface
          view={view}
          current={true}
          layoutSettled={true}
          rotateLandscapeFullscreen={true}
          onFullscreen={onFs}
          onMode={noop}
          onError={noop}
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

    // Return phone to portrait, replace <video> inside fullscreen #player via children op -> portrait unrotates!
    await act(async () => {
      panel = { width: 432, height: 912 }
      for (const cb of resizeCallbacks) cb([{ contentRect: panel }])
      await new Promise(r => setTimeout(r, 60))
      const deliver = await waitPoll()
      deliver(makeWirePacket(5, {
        ops: [{
          op: "children",
          id: "n4",
          children: ["n6"],
          nodes: [[6, 0, 5, { "chariox-intrinsic": "720x1280" }, { tag: "video", size: [432, 768] }]],
        }],
      }))
      await new Promise(r => setTimeout(r, 80))
    })
    assert.deepEqual(fsSeen.at(-1), { active: true, orientation: "portrait" }, "swapped <video> via children op re-evaluates fullscreen orientation")
    assert.equal(surface.dataset.fullscreenRotated, undefined)

    // Switch back to landscape <video> via children op, then detach #player via children op on <body> -> clears fullscreen & rotation!
    await act(async () => {
      const deliver = await waitPoll()
      deliver(makeWirePacket(6, {
        ops: [{
          op: "children",
          id: "n4",
          children: ["n7"],
          nodes: [[7, 0, 5, { "chariox-intrinsic": "1280x720" }, { tag: "video", size: [912, 432] }]],
        }],
      }))
      await new Promise(r => setTimeout(r, 80))
    })
    assert.equal(surface.dataset.fullscreenRotated, "90")
    await act(async () => {
      const deliver = await waitPoll()
      deliver(makeWirePacket(7, { ops: [{ op: "children", id: "n3", children: [], nodes: [] }] }))
      await new Promise(r => setTimeout(r, 80))
    })
    assert.deepEqual(fsSeen.at(-1), { active: false, orientation: "any" }, "detaching [chariox-fullscreen] via children op clears fullscreen")
    assert.equal(surface.dataset.fullscreenRotated, undefined)
    assert.equal(inputs.style.transform, "")
    assert.deepEqual(resizes.at(-1), { width: 432, height: 912 })

    // Re-enter fullscreen via reset packet, then suspend -> clears rotation cleanly!
    await act(async () => {
      const deliver = await waitPoll()
      deliver(makeWirePacket(8, {
        reset: true,
        width: 432,
        height: 912,
        nodes: [
          [1, 0, 1],
          [1, 1, "html"],
          [1, 1, "body"],
          [1, 1, "div", { id: "player" }, { state: { fullscreen: true } }],
          [1, 1, 5, { "chariox-intrinsic": "1280x720" }, { tag: "video", size: [912, 432] }],
        ],
      }))
      await new Promise(r => setTimeout(r, 80))
    })
    assert.equal(surface.dataset.fullscreenRotated, "90")
    await act(async () => {
      root.render(
        <BrowserPageSurface
          view={view}
          current={true}
          suspended={true}
          layoutSettled={true}
          rotateLandscapeFullscreen={true}
          onFullscreen={onFs}
          onMode={noop}
          onError={noop}
        />,
      )
      await new Promise(r => setTimeout(r, 60))
    })
    assert.equal(surface.dataset.fullscreenRotated, undefined, "suspended layer clears 90deg rotation")
    assert.equal(inputs.style.transform, "")
    } finally {
      await act(async () => { root.unmount(); rejectPolls() })
    }
  } finally {
    dom.window.HTMLCanvasElement.prototype.getContext = origGetContext
    restoreSandbox()
    dom.window.HTMLElement.prototype.getBoundingClientRect = origRect
    if (origOffsetWidth) Object.defineProperty(dom.window.HTMLElement.prototype, "offsetWidth", origOffsetWidth)
    if (origOffsetHeight) Object.defineProperty(dom.window.HTMLElement.prototype, "offsetHeight", origOffsetHeight)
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

test("Row 2424: phone fullscreen CSS hides .phone-controls inside display:contents .phone-bar-host", () => {
  assert.match(
    phoneBrowserStyles,
    /\.terminal-os\[data-phone-browser-fullscreen="true"\]\s+\.shell\s*>\s*\.phone-bar-host\s*>\s*:is\(\.phone-controls,\s*\.phone-bar\)\s*\{\s*display:\s*none;\s*\}/,
  )
})

test("Row 2424: switching back to a retained fullscreen tab restores data-phone-browser-fullscreen on .terminal-os", async () => {
  const dom = new JSDOM("<!doctype html><body><div class=\"terminal-os\"><div id=\"mount\"></div></div></body>", {
    pretendToBeVisual: true,
    url: "https://chariox.test/",
  })
  const restoreSandbox = allowJsdomIframeContent(dom)
  const origGetContext = dom.window.HTMLCanvasElement.prototype.getContext
  const origRect = dom.window.HTMLElement.prototype.getBoundingClientRect
  const origOffsetWidth = Object.getOwnPropertyDescriptor(dom.window.HTMLElement.prototype, "offsetWidth")
  const origOffsetHeight = Object.getOwnPropertyDescriptor(dom.window.HTMLElement.prototype, "offsetHeight")
  dom.window.HTMLCanvasElement.prototype.getContext = (() => ({
    clearRect() {}, drawImage() {}, fillRect() {}, setTransform() {}, save() {}, restore() {},
  })) as unknown as typeof dom.window.HTMLCanvasElement.prototype.getContext
  dom.window.HTMLElement.prototype.getBoundingClientRect = function () {
    return { x: 0, y: 0, left: 0, top: 0, right: 432, bottom: 912, width: 432, height: 912, toJSON() {} } as DOMRect
  }
  Object.defineProperty(dom.window.HTMLElement.prototype, "offsetWidth", { configurable: true, get() { return 432 } })
  Object.defineProperty(dom.window.HTMLElement.prototype, "offsetHeight", { configurable: true, get() { return 912 } })
  const matchMedia = () => ({ matches: true, media: "", onchange: null, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, dispatchEvent: () => false })
  Object.defineProperty(dom.window, "matchMedia", { configurable: true, writable: true, value: matchMedia })
  const globals: Record<string, unknown> = {
    window: dom.window, document: dom.window.document, HTMLElement: dom.window.HTMLElement, Element: dom.window.Element,
    Node: dom.window.Node, CustomEvent: dom.window.CustomEvent, Event: dom.window.Event, MouseEvent: dom.window.MouseEvent,
    MutationObserver: dom.window.MutationObserver,
    DOMMatrixReadOnly: class { m11 = 1; m12 = 0; m21 = 0; m22 = 1; m41 = 0; m42 = 0; constructor() {} },
    matchMedia,
    requestAnimationFrame: (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0),
    cancelAnimationFrame: (id: number) => clearTimeout(id),
    ResizeObserver: class { observe() {} unobserve() {} disconnect() {} },
    IntersectionObserver: class {
      private cb: (entries: Array<{ isIntersecting: boolean; intersectionRatio: number; intersectionRect: DOMRectReadOnly }>) => void
      constructor(cb: (entries: Array<{ isIntersecting: boolean; intersectionRatio: number; intersectionRect: DOMRectReadOnly }>) => void) { this.cb = cb }
      observe() { this.cb([{ isIntersecting: true, intersectionRatio: 1, intersectionRect: { x: 0, y: 0, left: 0, top: 0, right: 432, bottom: 912, width: 432, height: 912, toJSON() {} } as DOMRectReadOnly }]) }
      unobserve() {} disconnect() {}
    },
    IS_REACT_ACT_ENVIRONMENT: true,
  }
  const restore = new Map<string, PropertyDescriptor | undefined>()
  for (const [k, v] of Object.entries(globals)) {
    restore.set(k, Object.getOwnPropertyDescriptor(globalThis, k))
    Object.defineProperty(globalThis, k, { configurable: true, writable: true, value: v })
  }

  const pendingPolls = new Map<string, Array<(p: Mirror2WirePacket) => void>>()
  const rejectAll = () => {
    for (const q of pendingPolls.values()) while (q.length) q.shift()!(makeWirePacket(99, {}))
  }
  let root: ReturnType<typeof createRoot> | null = null
  try {
    let activeTabId = "tab-a"
    const tabA = { tab_id: "tab-a", url: "https://a.test/", title: "Tab A", document_id: "doc-a" }
    const tabB = { tab_id: "tab-b", url: "https://b.test/", title: "Tab B", document_id: "doc-b" }
    const client = {
      localDaemonProtocolVersion: webFeatureMinimumProtocolVersion,
      async send<T>(request: unknown): Promise<T> {
        const cmd = (request as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
        if (!cmd) return {} as T
        const tabId = String(cmd.tab_id ?? activeTabId)
        if (cmd.op === "state" || cmd.op === "state_wait" || cmd.op === "start" || cmd.op === "focus" || cmd.op === "activate") {
          if ((cmd.op === "focus" || cmd.op === "activate") && typeof cmd.tab_id === "string") activeTabId = cmd.tab_id
          if (cmd.op === "state_wait" && typeof cmd.after_revision === "number" && cmd.after_revision >= 1) {
            return await new Promise<T>(resolve => {
              const list = pendingPolls.get("__state__") ?? []
              list.push(() => resolve({ KernelBrowser: { result: { generation: 1, revision: 2, active_tab_id: activeTabId, tabs: [tabA, tabB] } } } as T))
              pendingPolls.set("__state__", list)
            })
          }
          return { KernelBrowser: { result: { generation: 1, revision: 1, active_tab_id: activeTabId, tabs: [tabA, tabB] } } } as T
        }
        if (cmd.op === "mirror_subscribe") {
          return { KernelBrowser: { result: { subscription_id: `sub-${tabId}`, generation: 1 } } } as T
        }
        if (cmd.op === "mirror_next") {
          if (cmd.after_sequence === 0) {
            return {
              KernelBrowser: {
                result: {
                  ...makeWirePacket(1, {
                    reset: true,
                    width: 432,
                    height: 912,
                    nodes: tabId === "tab-a"
                      ? [[1, 0, 1], [1, 1, "html"], [1, 1, "body"], [1, 1, "div", { id: "player" }], [1, 1, 5, { "chariox-intrinsic": "1280x720" }, { tag: "video", size: [432, 242] }]]
                      : [[1, 0, 1], [1, 1, "html"], [1, 1, "body"], [1, 1, "p"]],
                  }),
                  subscription_id: `sub-${tabId}`,
                  tab_id: tabId,
                  document_id: tabId === "tab-a" ? "doc-a" : "doc-b",
                },
              },
            } as T
          }
          return await new Promise<T>(resolve => {
            const list = pendingPolls.get(tabId) ?? []
            list.push(packet => resolve({ KernelBrowser: { result: { ...packet, subscription_id: `sub-${tabId}`, tab_id: tabId, document_id: tabId === "tab-a" ? "doc-a" : "doc-b" } } } as T))
            pendingPolls.set(tabId, list)
          })
        }
        return { KernelBrowser: { result: {} } } as T
      },
    }

    const controller = new KernelBrowserController({ client: () => client as never, bindingKey: () => "phone", withoutBand: true, focused: true })

    const osRoot = dom.window.document.querySelector(".terminal-os") as HTMLElement
    root = createRoot(dom.window.document.getElementById("mount")!)
    await act(async () => {
      root!.render(<KernelBrowserModal controller={controller} open embedded />)
    })
    await act(async () => {
      const deadline = Date.now() + 1500
      while ((pendingPolls.get("tab-a")?.length ?? 0) === 0 && Date.now() < deadline) await new Promise(r => setTimeout(r, 10))
    })

    // Enter fullscreen on Tab A -> .terminal-os gets data-phone-browser-fullscreen="true"
    await act(async () => {
      pendingPolls.get("tab-a")!.shift()!(makeWirePacket(2, { ops: [{ op: "state", id: "n4", state: { fullscreen: true } }] }))
      await new Promise(r => setTimeout(r, 80))
    })
    assert.equal(osRoot.dataset.phoneBrowserFullscreen, "true", "Tab A fullscreen sets data-phone-browser-fullscreen")

    // Switch to Tab B (not fullscreen) -> .terminal-os clears data-phone-browser-fullscreen while Tab A stays retained
    await act(async () => {
      await controller.selectTab("tab-b")
      await new Promise(r => setTimeout(r, 80))
    })
    assert.equal(osRoot.dataset.phoneBrowserFullscreen, undefined, "switching to non-fullscreen Tab B clears phone fullscreen")

    // Switch back to retained fullscreen Tab A -> .terminal-os restores data-phone-browser-fullscreen="true"!
    await act(async () => {
      await controller.selectTab("tab-a")
      await new Promise(r => setTimeout(r, 80))
    })
    assert.equal(osRoot.dataset.phoneBrowserFullscreen, "true", "switching back to retained fullscreen Tab A restores data-phone-browser-fullscreen")
    const surfaceA = dom.window.document.querySelector('[data-browser-tab="tab-a"]') as HTMLElement
    assert.equal(surfaceA?.dataset.fullscreenRotated, "90", "retained Tab A also rotates 90deg")
  } finally {
    if (root) await act(async () => { root!.unmount(); rejectAll() })
    dom.window.HTMLCanvasElement.prototype.getContext = origGetContext
    restoreSandbox()
    dom.window.HTMLElement.prototype.getBoundingClientRect = origRect
    if (origOffsetWidth) Object.defineProperty(dom.window.HTMLElement.prototype, "offsetWidth", origOffsetWidth)
    if (origOffsetHeight) Object.defineProperty(dom.window.HTMLElement.prototype, "offsetHeight", origOffsetHeight)
    for (const [k, d] of restore) {
      if (d) Object.defineProperty(globalThis, k, d)
      else delete (globalThis as Record<string, unknown>)[k]
    }
    dom.window.close()
  }
})
