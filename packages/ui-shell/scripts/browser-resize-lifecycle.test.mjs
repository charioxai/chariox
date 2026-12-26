// Row 1449: verify BrowserResize does not let a stale pre-deactivation flight block reactivation
// or clear a newer in-flight resize when the stale request settles.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadBrowserResizeModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/browser-resize.ts")],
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

function makeClock() {
  let nextId = 1
  const frames = new Map()
  const timers = new Map()
  return {
    clock: {
      requestAnimationFrame(fn) { const id = nextId++; frames.set(id, fn); return id },
      cancelAnimationFrame(id) { frames.delete(id) },
      setTimeout(fn, ms) { const id = nextId++; timers.set(id, { fn, ms }); return id },
      clearTimeout(id) { timers.delete(id) },
    },
    runFrames() {
      const list = [...frames.entries()]
      frames.clear()
      for (const [, fn] of list) fn(0)
    },
    frames,
    timers,
  }
}

const flush = () => new Promise(r => setImmediate(r))

test("Row 1449: reactivated BrowserResize sends immediately without waiting for stale pre-deactivate flight and ignores its finally", async () => {
  const { BrowserResize } = await loadBrowserResizeModule()
  const { clock, runFrames } = makeClock()
  const calls = []
  const outcomes = []
  let active = true
  const client = {
    send(req) {
      return new Promise((resolve, reject) => {
        calls.push({ req, resolve, reject })
      })
    },
  }
  const resize = new BrowserResize(
    client,
    { tab_id: "tab-1", generation: 1 },
    clock,
    (ok, err, retrying) => outcomes.push({ ok, err: err?.message, retrying }),
    () => active,
  )

  // Flight 1 starts for 1000x700 and stalls.
  resize.request({ width: 1000, height: 700 })
  runFrames()
  assert.equal(calls.length, 1, "initial resize sent")

  // Surface deactivates, then reactivates with 1200x800 while Flight 1 is still stuck in flight.
  active = false
  resize.deactivate()
  active = true
  resize.reconcile({ width: 1200, height: 800 })
  runFrames()
  assert.equal(calls.length, 2, "reactivated resize must send immediately instead of blocking on stale flight")
  assert.deepEqual(calls[1].req.KernelBrowser.command, { op: "resize", tab_id: "tab-1", generation: 1, width: 1200, height: 800 })

  // Queue a 3rd size while Flight 2 is still in flight.
  resize.request({ width: 1400, height: 900 })
  runFrames()
  assert.equal(calls.length, 2, "Flight 2 is active so 1400x900 waits in pending")

  // Now stale Flight 1 finally resolves: its finally must NOT clear Flight 2 or launch Flight 3 early.
  calls[0].resolve({ KernelBrowser: { result: { width: 1000, height: 700 } } })
  await flush()
  runFrames()
  assert.equal(calls.length, 2, "stale Flight 1 settlement must not clobber active Flight 2")
  assert.equal(outcomes.length, 0, "stale Flight 1 reports no outcome")

  // Flight 2 settles -> now pending 1400x900 flushes cleanly.
  calls[1].resolve({ KernelBrowser: { result: { width: 1200, height: 800 } } })
  await flush()
  runFrames()
  assert.equal(calls.length, 3, "pending 1400x900 sends once Flight 2 finishes")
  assert.deepEqual(calls[2].req.KernelBrowser.command, { op: "resize", tab_id: "tab-1", generation: 1, width: 1400, height: 900 })
  resize.close()
})

test("Row 2347: deactivate during an in-flight shrink clears shared resizeCache so enlarging back to the prior size is not dropped", async () => {
  const { BrowserResize } = await loadBrowserResizeModule()
  const { clock, runFrames } = makeClock()
  const calls = []
  let active = true
  const shared = { generation: 0 }
  const client = {
    send(req) {
      return new Promise((resolve, reject) => {
        calls.push({ req, resolve, reject })
      })
    },
  }
  const resize = new BrowserResize(
    client,
    { tab_id: "tab-1", generation: 1 },
    clock,
    () => {},
    () => active,
    shared,
  )

  // Step 1: Large window 1200x900 settles and populates shared.last = "1200x900".
  resize.request({ width: 1200, height: 900 })
  runFrames()
  assert.equal(calls.length, 1)
  calls[0].resolve({ KernelBrowser: { result: { width: 1200, height: 900 } } })
  await flush()

  // Step 2: Shrink to 640x360 starts in-flight (kernel applies 640x360), then deactivate() fires before reply arrives.
  resize.request({ width: 640, height: 360 })
  runFrames()
  assert.equal(calls.length, 2)
  active = false
  resize.deactivate()
  calls[1].resolve({ KernelBrowser: { result: { width: 640, height: 360 } } })
  await flush()

  // Step 3: Surface reactivates and enlarges back to 1200x900. Must send resize(1200, 900) rather than trusting stale shared.last.
  active = true
  resize.reconcile({ width: 1200, height: 900 })
  runFrames()
  assert.equal(calls.length, 3, "enlarging back to 1200x900 after deactivated shrink must send resize(1200, 900)")
  assert.deepEqual(calls[2].req.KernelBrowser.command, { op: "resize", tab_id: "tab-1", generation: 1, width: 1200, height: 900 })
  resize.close()
})
