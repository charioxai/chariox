// Row 1449: verify browserReadCadence preserves wakes arriving on timer-expiry microtask boundary
// and removes its online listener from the original defaultView even after document detachment.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadReadCadenceModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/read-cadence.ts")],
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

test("Row 1449: wake() called after timer fires before pause() microtask resumes is preserved for the next pause()", async () => {
  const { browserReadCadence } = await loadReadCadenceModule()
  const origSetTimeout = globalThis.setTimeout
  const origClearTimeout = globalThis.clearTimeout
  const timers = []
  globalThis.setTimeout = (fn, ms) => { const entry = { fn, ms, cleared: false }; timers.push(entry); return entry }
  globalThis.clearTimeout = entry => { if (entry) entry.cleared = true }
  try {
    const cadence = browserReadCadence()
    const first = cadence.pause(true)
    assert.equal(timers.length, 1)
    assert.equal(timers[0].ms, 250)

    // Timer fires synchronously, and wake() arrives in the same tick before `await` resumes.
    timers[0].fn()
    cadence.wake()
    await first

    // Because wake() arrived right as the previous wait finished, the next pause must return immediately without scheduling a timer.
    await cadence.pause(false)
    assert.equal(timers.length, 1, "preserved wake must skip scheduling a second sleep timer")
    cadence.close()
  } finally {
    globalThis.setTimeout = origSetTimeout
    globalThis.clearTimeout = origClearTimeout
  }
})

test("Row 1449: close() unsubscribes online listener from original defaultView even if document detaches", async () => {
  const { browserReadCadence } = await loadReadCadenceModule()
  const onlineListeners = new Set()
  const visListeners = new Set()
  const win = {
    addEventListener(type, fn) { if (type === "online") onlineListeners.add(fn) },
    removeEventListener(type, fn) { if (type === "online") onlineListeners.delete(fn) },
  }
  const doc = {
    visibilityState: "visible",
    defaultView: win,
    addEventListener(type, fn) { if (type === "visibilitychange") visListeners.add(fn) },
    removeEventListener(type, fn) { if (type === "visibilitychange") visListeners.delete(fn) },
  }
  const cadence = browserReadCadence(doc)
  assert.equal(onlineListeners.size, 1)
  assert.equal(visListeners.size, 1)
  // Document detaches (defaultView becomes null) before close().
  doc.defaultView = null
  cadence.close()
  assert.equal(visListeners.size, 0, "visibilitychange listener removed")
  assert.equal(onlineListeners.size, 0, "online listener removed from original defaultView")
})
