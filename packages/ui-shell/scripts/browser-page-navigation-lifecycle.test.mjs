// Row 1449: verify BrowserNavigationTransition clears dead parked displays on idle watch()
// rejection, cancels blank-hold timers on resolve/close/navigation, and cancels rebind input timers.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadPageNavigationModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/page-navigation.ts")],
    bundle: true,
    write: false,
    format: "esm",
    platform: "neutral",
    target: "es2022",
    mainFields: ["module", "main"],
    plugins: [{
      name: "workspace-ts",
      setup(build) {
        build.onResolve({ filter: /^@chariox\/kernel-transport\/(.+)$/ }, args => ({
          path: path.join(root, "packages/kernel-transport/src", args.path.slice("@chariox/kernel-transport/".length) + ".ts"),
        }))
        build.onResolve({ filter: /\.js$/ }, args => {
          if (!args.path.startsWith(".")) return null
          return { path: path.resolve(args.resolveDir, args.path.slice(0, -3) + ".ts") }
        })
      },
    }],
  })
  const encoded = Buffer.from(built.outputFiles[0].text, "utf8").toString("base64")
  return import(`data:text/javascript;base64,${encoded}`)
}

function makeFakeDom() {
  const doc = {
    activeElement: null,
    addEventListener() {},
    removeEventListener() {},
    defaultView: {
      addEventListener() {},
      removeEventListener() {},
    },
  }
  const canvas = {
    hidden: true,
    ownerDocument: doc,
    closest() { return null },
  }
  const container = {
    inert: false,
    style: { opacity: "" },
    contains() { return false },
    addEventListener() {},
    removeEventListener() {},
  }
  return { canvas, container }
}

const flush = () => new Promise(r => setImmediate(r))

test("Row 1449: idle watch() rejection closes dead parked tabDisplay so next navigation attaches fresh without backoff", async () => {
  const { BrowserNavigationTransition } = await loadPageNavigationModule()
  const { canvas, container } = makeFakeDom()

  let rejectFirstWatch
  let firstClosed = 0
  let secondAttached = 0
  let secondNextCalls = 0
  const diagnostics = []

  const firstDisplay = {
    tabDisplay: true,
    documentId: "doc-0",
    viewport: { width: 800, height: 600 },
    async park() {},
    next() {
      return new Promise((_resolve, reject) => { rejectFirstWatch = reject })
    },
    async input() { return {} },
    async close() { firstClosed++ },
  }

  let wakeSecondNext
  const secondDisplay = {
    tabDisplay: true,
    documentId: "doc-1",
    viewport: { width: 800, height: 600 },
    async park() {},
    next() {
      secondNextCalls++
      if (secondNextCalls === 1) return Promise.resolve(true)
      return new Promise(resolve => { wakeSecondNext = () => resolve(false) })
    },
    async input() { return {} },
    async close() { wakeSecondNext?.() },
  }

  let attachCount = 0
  const nav = new BrowserNavigationTransition({
    canvas,
    container,
    mirror: () => ({ renderer: { documentId: "doc-0" }, synchronize: async () => ({ document_id: "doc-1", sequence: 1 }) }),
    attach: async () => {
      attachCount++
      if (attachCount === 1) return firstDisplay
      secondAttached++
      return secondDisplay
    },
    video() {},
    mirrorPaint() {},
    diagnostic(name, detail) { diagnostics.push({ name, detail }) },
  })

  try {
    // Warm parks firstDisplay and starts idle watch(firstDisplay).
    nav.warm()
    await flush()
    await flush()
    assert.equal(attachCount, 1)
    assert.ok(rejectFirstWatch, "warm() must start idle watch() on parked tabDisplay")

    // Simulate relay drop / retired display while idle.
    rejectFirstWatch(new Error("display retired while parked"))
    await flush()
    await flush()
    assert.equal(firstClosed, 1, "idle watch() rejection must close the dead parked display")

    // User navigates to doc-1: must attach a fresh display immediately without hitting navigation_preview_failed.
    nav.begin({ document_id: "doc-1", sequence: 1, css_width: 800, css_height: 600 })
    await flush()
    await flush()
    assert.equal(secondAttached, 1, "next navigation must immediately attach a fresh display")
    assert.ok(!diagnostics.some(d => d.name === "navigation_preview_failed"), "must not fail and incur retry backoff on dead parked display")
  } finally {
    await nav.close()
  }
})

test("Row 1449: close() during blankHold cancels the 10s timer and resolves immediately", async () => {
  const { BrowserNavigationTransition } = await loadPageNavigationModule()
  const { canvas, container } = makeFakeDom()

  let nextCalls = 0
  const display = {
    documentId: "doc-blank",
    viewport: { width: 800, height: 600 },
    blank: () => true,
    next() {
      nextCalls++
      if (nextCalls === 1) return Promise.resolve(true)
      // Simulate a stalled next() that does not immediately reject on close().
      return new Promise(() => {})
    },
    async input() { return {} },
    async close() {},
  }

  const nav = new BrowserNavigationTransition({
    canvas,
    container,
    blankHoldMs: 10_000,
    mirror: () => ({ renderer: { documentId: "doc-old" }, synchronize: async () => ({ document_id: "doc-blank", sequence: 1 }) }),
    attach: async () => display,
    video() {},
    mirrorPaint() {},
    diagnostic() {},
  })

  nav.begin({ document_id: "doc-blank", sequence: 1, css_width: 800, css_height: 600 })
  await flush()
  await flush()
  assert.equal(nextCalls, 2, "must be waiting inside blankHold on second next()")

  const startedAt = performance.now()
  const closed = await Promise.race([
    nav.close().then(() => true),
    new Promise(r => setTimeout(() => r(false), 300)),
  ])
  assert.equal(closed, true, "close() must cancel blankHold and resolve immediately instead of hanging 10s")
  assert.ok(performance.now() - startedAt < 250)
})

test("Row 1449: input() during rebind cancels its REBIND_INPUT_MS timer when closed", async () => {
  const { BrowserNavigationTransition } = await loadPageNavigationModule()
  const { canvas, container } = makeFakeDom()

  const activeTimers = new Set()
  const origSetTimeout = globalThis.setTimeout
  const origClearTimeout = globalThis.clearTimeout
  globalThis.setTimeout = (...args) => {
    const id = origSetTimeout(...args)
    activeTimers.add(id)
    return id
  }
  globalThis.clearTimeout = (id) => {
    activeTimers.delete(id)
    return origClearTimeout(id)
  }

  let nextCalls = 0
  let rejectSecondNext
  const display = {
    documentId: "doc-1",
    viewport: { width: 800, height: 600 },
    next() {
      nextCalls++
      if (nextCalls === 1) return Promise.resolve(true)
      return new Promise((_resolve, reject) => { rejectSecondNext = reject })
    },
    async input() { return {} },
    async close() {},
  }

  const nav = new BrowserNavigationTransition({
    canvas,
    container,
    mirror: () => ({ renderer: { documentId: "doc-0" }, synchronize: async () => ({ document_id: "doc-1", sequence: 1 }) }),
    attach: async () => display,
    video() {},
    mirrorPaint() {},
    diagnostic() {},
  })

  try {
    nav.begin({ document_id: "doc-1", sequence: 1, css_width: 800, css_height: 600 })
    await flush()
    await flush()
    // Fail the active display so this.showing === true while this.display === undefined (rebinding backoff).
    rejectSecondNext(new Error("transient drop"))
    await flush()

    const pendingInput = nav.input({ kind: "click", x: 10, y: 10 }).catch(err => err)
    await nav.close()
    const err = await pendingInput
    assert.ok(err instanceof Error)
    assert.equal(activeTimers.size, 0, "close() must leave zero leaked rebind/retry timers")
  } finally {
    globalThis.setTimeout = origSetTimeout
    globalThis.clearTimeout = origClearTimeout
    for (const id of activeTimers) origClearTimeout(id)
  }
})

test("a picture of the page stays until the copy has its images and fonts; without one the text comes first", async () => {
  const { BrowserNavigationTransition } = await loadPageNavigationModule()
  const { canvas, container } = makeFakeDom()
  const asked = []
  let showFrame, ready = false, painted = 0
  const packet = { document_id: "doc-1", sequence: 1, css_width: 800, css_height: 600, snapshot_complete: true }
  const display = {
    documentId: "doc-1", viewport: { width: 800, height: 600 },
    next: () => new Promise(resolve => { showFrame = () => resolve(true) }),
    async input() { return {} }, async close() { showFrame?.() },
  }
  const nav = new BrowserNavigationTransition({
    canvas, container, attach: async () => display, video() {}, mirrorPaint() { painted++ }, diagnostic() {},
    mirror: () => ({ renderer: { documentId: "doc-1", readyForHandover: async progressive => { asked.push(progressive); return progressive && nav.showing || ready }, handover() {} }, synchronize: async () => packet }),
  })
  try {
    nav.begin(packet); nav.packet(packet)
    for (let i = 0; i < 4; i++) await flush()
    assert.deepEqual([...new Set(asked)], [true], "nothing of the page is on screen: its text does not wait for images")
    asked.length = 0
    showFrame()
    for (let i = 0; i < 4; i++) await flush()
    assert.equal(nav.showing, true)
    nav.packet({ ...packet, sequence: 2 })
    for (let i = 0; i < 4; i++) await flush()
    assert.deepEqual([...new Set(asked)], [false], "the picture on screen has its images: the copy waits for them")
    assert.equal(painted, 0)
    ready = true
    nav.packet({ ...packet, sequence: 3 })
    for (let i = 0; i < 6; i++) await flush()
    assert.equal(painted, 1)
  } finally {
    await nav.close()
  }
})

test("the picture of the page before does not hold the next page back until its images are here", async () => {
  const { BrowserNavigationTransition } = await loadPageNavigationModule()
  const { canvas, container } = makeFakeDom()
  const asked = [], shown = []
  let showFrame, current = "doc-1"
  const packet = document_id => ({ document_id, sequence: 1, css_width: 800, css_height: 600, snapshot_complete: true })
  const display = {
    documentId: "doc-1", viewport: { width: 800, height: 600 },
    next: () => new Promise(resolve => { showFrame = () => resolve(true) }),
    async input() { return {} }, async close() { showFrame?.() },
  }
  const nav = new BrowserNavigationTransition({
    canvas, container, attach: async () => display, video() {}, mirrorPaint(painted) { shown.push(painted.document_id) }, diagnostic() {},
    mirror: () => ({ renderer: { get documentId() { return current }, readyForHandover: async progressive => { asked.push(progressive); return progressive }, handover() {} }, synchronize: async () => packet(current) }),
  })
  try {
    nav.begin(packet("doc-1"))
    for (let i = 0; i < 4; i++) await flush()
    showFrame()
    for (let i = 0; i < 4; i++) await flush()
    assert.equal(nav.shownDocument, "doc-1")
    // A second link, and no picture of its page yet.
    current = "doc-2"
    nav.begin(packet("doc-2")); nav.packet(packet("doc-2"))
    for (let i = 0; i < 6; i++) await flush()
    assert.equal(nav.shownDocument, "doc-1", "only the page before has a picture")
    assert.deepEqual([...new Set(asked)], [true])
    assert.deepEqual(shown, ["doc-2"])
  } finally {
    await nav.close()
  }
})
