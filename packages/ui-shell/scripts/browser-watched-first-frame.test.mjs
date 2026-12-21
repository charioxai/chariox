// Row 1449: verify watchElement guards empty IntersectionObserver entries and post-close calls,
// and firstFrameDeadline prevents duplicate leaked timers on synchronous subscribe.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadModule(relPath) {
  const built = await esbuild.build({
    entryPoints: [path.join(root, relPath)],
    bundle: true,
    write: false,
    format: "esm",
    platform: "neutral",
    target: "es2022",
    mainFields: ["module", "main"],
  })
  const encoded = Buffer.from(built.outputFiles[0].text, "utf8").toString("base64")
  return import(`data:text/javascript;base64,${encoded}`)
}

test("Row 1449: watchElement ignores empty IntersectionObserver callbacks and blocks post-close refresh/subscribe", async () => {
  const { watchElement } = await loadModule("packages/ui-shell/src/kernel-browser/watched.ts")
  let ioCallback = null
  let computedStyleCalls = 0
  let docHidden = false
  const listeners = new Map()
  const doc = {
    get hidden() { return docHidden },
    addEventListener(type, fn) { listeners.set(type, fn) },
    removeEventListener(type, fn) { if (listeners.get(type) === fn) listeners.delete(type) },
    defaultView: {
      getComputedStyle() {
        computedStyleCalls++
        return { visibility: "visible" }
      },
      IntersectionObserver: class {
        constructor(cb) { ioCallback = cb }
        observe() {}
        disconnect() {}
      },
    },
  }
  const el = { ownerDocument: doc, parentElement: null }
  const watched = watchElement(el)
  assert.equal(watched.value, true)
  // Empty entries array must not throw TypeError.
  assert.doesNotThrow(() => ioCallback([]))
  assert.equal(watched.value, true)

  // After close(), subscribe() and refresh() must be no-ops (no style queries or listener notifications).
  watched.close()
  const afterCloseCalls = computedStyleCalls
  const seen = []
  const off = watched.subscribe(v => seen.push(v))
  docHidden = true
  watched.refresh()
  assert.equal(computedStyleCalls, afterCloseCalls, "refresh() after close() must not recompute style")
  assert.deepEqual(seen, [], "subscribers registered after close() must never be notified")
  off()
})

test("Row 1449: firstFrameDeadline does not leak a duplicate timer when subscribe notifies synchronously", async () => {
  const { firstFrameDeadline } = await loadModule("packages/ui-shell/src/kernel-browser/band-first-frame.ts")
  let onChange = null
  const watched = {
    value: true,
    subscribe(listener) {
      onChange = listener
      // Synchronous initial notification with value=true while watched.value is already true.
      listener(true)
      return () => { onChange = null }
    },
  }
  let nowMs = 0
  const deadline = firstFrameDeadline(watched, 40, () => nowMs)
  // Immediately pause (hidden tab): if a duplicate timer was leaked, it would still fire at 40 ms!
  nowMs = 5
  onChange(false)
  let timedOut = false
  const neverFrame = new Promise(() => {})
  const raced = deadline.within(neverFrame).catch(() => { timedOut = true })
  await new Promise(resolve => setTimeout(resolve, 90))
  assert.equal(timedOut, false, "paused deadline must not fire from a leaked synchronous-subscribe timer")
  deadline.close()
  await Promise.race([raced, new Promise(resolve => setTimeout(resolve, 10))])
})
