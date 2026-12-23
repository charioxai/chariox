// Row 1449: verify startBrowserPage flushes held canvas typing when a navigation preview
// paints its first frame and clears held canvas typing/timers when the DOM mirror paints.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadPageRuntime() {
  const built = await esbuild.build({
    stdin: {
      contents: 'export * from "./kernel-browser/page-runtime.js"; export { notePageSite } from "./kernel/mirror-input-page.js"',
      resolveDir: path.join(root, "packages/ui-shell/src"), loader: "ts",
    },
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
          path: path.join(root, "packages/kernel-transport/src", `${args.path.slice("@chariox/kernel-transport/".length)}.ts`),
        }))
        build.onResolve({ filter: /^\.\/display\.js$/ }, () => ({
          path: "virtual:display-stub",
          namespace: "stub",
        }))
        build.onLoad({ filter: /.*/, namespace: "stub" }, () => ({
          contents: "export const browserWindowDisplayMinimumProtocol = 560; export function preloadBrowserDisplay() {} export async function attachBrowserDisplay() { throw new Error('unused'); }",
        }))
      },
    }],
  })
  const code = built.outputFiles[0].text
  return import(`data:text/javascript;base64,${Buffer.from(code, "utf8").toString("base64")}`)
}

function makeFakeDom() {
  const listeners = new Map()
  const addEventListener = (type, fn) => {
    let set = listeners.get(type)
    if (!set) { set = new Set(); listeners.set(type, set) }
    set.add(fn)
  }
  const removeEventListener = (type, fn) => { listeners.get(type)?.delete(fn) }
  const view = { addEventListener, removeEventListener, innerWidth: 1280, innerHeight: 800 }
  const doc = {
    hidden: false,
    activeElement: null,
    defaultView: view,
    addEventListener,
    removeEventListener,
  }
  const container = {
    ownerDocument: doc,
    style: { opacity: "", setProperty() {}, removeProperty() {} },
    inert: false,
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() {},
    contains() { return false },
    getBoundingClientRect() { return { width: 1280, height: 800 } },
  }
  const canvas = {
    ownerDocument: doc,
    hidden: true,
    width: 1280,
    height: 800,
    style: {},
    focus() {},
    closest() { return null },
  }
  const frame = {
    ownerDocument: doc,
    inert: false,
    focus() {},
  }
  return { doc, container, canvas, frame }
}

test("Row 1449: navigation preview paint immediately flushes held canvas typing without 15s drop error", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { startBrowserPage, notePageSite } = await loadPageRuntime()
  notePageSite("doc-1", "https://a.example/one"); notePageSite("doc-2", "https://a.example/two")
  const { container, canvas, frame } = makeFakeDom()

  const errors = []
  const modes = []
  const displayInputs = []
  let mirrorHooks
  let releaseFrame
  let nextCalls = 0

  const page = startBrowserPage(
    {
      client: {
        localDaemonProtocolVersion: 1041,
        async send() { return { KernelBrowser: { result: {} } } },
      },
      binding: { tab_id: "tab-1", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      watched: { value: true, subscribe: () => () => {} },
      onMode: (mode, preview) => modes.push([mode, preview]),
      onError: message => { if (message) errors.push(message) },
      onMirror: () => {},
    },
    {
      mirror: async () => { throw new Error("unused v1") },
      preloadDisplay: () => {},
      mirror2: async (_transport, _container, _binding, hooks) => {
        mirrorHooks = hooks
        return {
          renderer: {
            frame,
            documentId: "doc-1",
            painted: true,
            acceptsInput: true,
            readyForHandover: async () => false,
            handover() {},
          },
          synchronize: async () => ({
            tab_id: "tab-1", generation: 1, document_id: "doc-2", subscription_id: "sub-1",
            sequence: 2, css_width: 1280, css_height: 800, device_scale_factor: 1,
          }),
          close: async () => {},
        }
      },
      display: async () => {
        let resolveWait
        const state = {
          documentId: "doc-2",
          viewport: { width: 1280, height: 800 },
          async next() {
            nextCalls += 1
            if (nextCalls === 1) {
              await new Promise(resolve => { releaseFrame = resolve })
              return true
            }
            return new Promise(resolve => { resolveWait = resolve })
          },
          async input(value) {
            displayInputs.push(value)
            return {}
          },
          async close() { resolveWait?.(false) },
        }
        return state
      },
    },
  )

  try {
    await Promise.resolve()
    await Promise.resolve()
    mirrorHooks.packet({
      tab_id: "tab-1", generation: 1, document_id: "doc-1", subscription_id: "sub-1",
      sequence: 1, css_width: 1280, css_height: 800, device_scale_factor: 1, reset: true,
    })
    // Start a navigation transition; preview display attaches and waits for first frame.
    mirrorHooks.preparing({
      tab_id: "tab-1", generation: 1, document_id: "doc-2", subscription_id: "sub-1",
      sequence: 2, css_width: 1280, css_height: 800, device_scale_factor: 1, reset: true,
    })
    await Promise.resolve()
    await Promise.resolve()

    // User types while the navigation preview is attaching (before first frame paints).
    page.input({ kind: "text", text: "early-nav-text" })
    assert.deepEqual(displayInputs, [], "input must wait until preview paints")

    // First navigation preview frame arrives -> transition.video() fires.
    assert.ok(releaseFrame, "preview display should be awaiting first frame")
    releaseFrame()
    for (let i = 0; i < 6; i++) await Promise.resolve()

    assert.deepEqual(
      displayInputs,
      [{ kind: "text", text: "early-nav-text" }],
      "held canvas typing must flush as soon as the navigation preview paints",
    )
    t.mock.timers.tick(16_000)
    assert.deepEqual(errors, [], "flushed held typing must not trigger the 15s drop timeout error")
  } finally {
    await page.close()
  }
})

test("Row 1449: mirror paint clears stale held canvas typing so 15s video drop error never fires", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const { startBrowserPage } = await loadPageRuntime()
  const { container, canvas, frame } = makeFakeDom()

  const errors = []
  let mirrorHooks

  const page = startBrowserPage(
    {
      client: {
        localDaemonProtocolVersion: 1041,
        async send() { return { KernelBrowser: { result: {} } } },
      },
      binding: { tab_id: "tab-1", generation: 1, device_scale_factor: 1 },
      container,
      canvas,
      watched: { value: true, subscribe: () => () => {} },
      onMode: () => {},
      onError: message => { if (message) errors.push(message) },
      onMirror: () => {},
    },
    {
      mirror: async () => { throw new Error("unused v1") },
      preloadDisplay: () => {},
      mirror2: async (_transport, _container, _binding, hooks) => {
        mirrorHooks = hooks
        return {
          renderer: {
            frame,
            documentId: "doc-1",
            painted: true,
            acceptsInput: true,
          },
          close: async () => {},
        }
      },
      display: async () => { throw new Error("unused display") },
    },
  )

  try {
    await Promise.resolve()
    await Promise.resolve()

    // User types before any video/mirror document paints -> enters heldTyping + arms 15s timer.
    page.input({ kind: "text", text: "before-mirror" })

    // Mirror paints directly (no video fallback needed).
    mirrorHooks.packet({
      tab_id: "tab-1", generation: 1, document_id: "doc-1", subscription_id: "sub-1",
      sequence: 1, css_width: 1280, css_height: 800, device_scale_factor: 1,
      reset: true, snapshot_complete: true,
    })
    await Promise.resolve()

    // 15s later on the healthy mirror page: must NOT flash a bogus "video did not reconnect" error.
    t.mock.timers.tick(16_000)
    // Row 1666 / 918caf1f488: what was typed before any page showed stays kept for the first document; the 15s video-drop timer must not fire.
    assert.deepEqual(errors, ["Reconnecting… what you typed is kept and goes out when the page is back"], "mirror paint must cancel stale heldTyping drop timer")
  } finally {
    await page.close()
  }
})
