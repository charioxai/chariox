// Row 1449: verify waitUntilDisplayReady races client.send against AbortSignal and ready=false,
// and never returns ready while ready.value flipped false mid-probe.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadDisplayReadinessModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/display-readiness.ts")],
    bundle: true,
    write: false,
    format: "esm",
    platform: "neutral",
    target: "es2022",
    mainFields: ["module", "main"],
    alias: {
      "@chariox/kernel-transport/browser-kernel-errors": path.join(
        root,
        "packages/kernel-transport/src/browser-kernel-errors.ts",
      ),
      "@chariox/kernel-transport/errors": path.join(
        root,
        "packages/kernel-transport/src/errors.ts",
      ),
    },
  })
  const encoded = Buffer.from(built.outputFiles[0].text, "utf8").toString("base64")
  return import(`data:text/javascript;base64,${encoded}`)
}

test("Row 1449: waitUntilDisplayReady stops immediately when signal aborts during an in-flight state probe", async () => {
  const { waitUntilDisplayReady } = await loadDisplayReadinessModule()
  const ac = new AbortController()
  let resolveSend
  const client = {
    send() {
      return new Promise(resolve => { resolveSend = resolve })
    },
  }
  const start = Date.now()
  const pending = waitUntilDisplayReady({
    client,
    signal: ac.signal,
    probeDelayMs: 5,
    maxProbeDelayMs: 10,
  })
  await new Promise(resolve => setTimeout(resolve, 25))
  assert.ok(resolveSend, "state probe should be in flight")
  ac.abort()
  await Promise.race([
    pending,
    new Promise((_, reject) => setTimeout(() => reject(new Error("waitUntilDisplayReady hung on aborted probe")), 150)),
  ])
  const elapsed = Date.now() - start
  assert.ok(elapsed < 150, `aborted probe should settle immediately, took ${elapsed}ms`)
  // Resolve the detached probe later; must not cause unhandled rejection.
  resolveSend({ KernelBrowser: { result: { state: "running", tabs: [{}] } } })
})

test("Row 1449: waitUntilDisplayReady waits on readiness gate if ready flips false while state probe is in flight", async () => {
  const { waitUntilDisplayReady } = await loadDisplayReadinessModule()
  let readyValue = true
  const listeners = new Set()
  const ready = {
    get value() { return readyValue },
    subscribe(fn) {
      listeners.add(fn)
      return () => listeners.delete(fn)
    },
  }
  const setReady = next => {
    readyValue = next
    for (const fn of [...listeners]) fn(next)
  }

  let resolveSend
  const client = {
    send() {
      return new Promise(resolve => { resolveSend = resolve })
    },
  }

  let finished = false
  const pending = waitUntilDisplayReady({
    client,
    ready,
    probeDelayMs: 5,
    maxProbeDelayMs: 10,
  }).then(() => { finished = true })

  await new Promise(resolve => setTimeout(resolve, 25))
  assert.ok(resolveSend, "state probe should be in flight")
  // Controller marks display unavailable while the probe is in flight.
  setReady(false)
  // Stale healthy reply from the pre-restart probe arrives while ready is STILL false!
  resolveSend({ KernelBrowser: { result: { state: "running", tabs: [{}] } } })
  await new Promise(resolve => setTimeout(resolve, 35))
  assert.equal(finished, false, "must NOT resolve ready while ready.value is false")

  // Once controller signals ready again, waitUntilDisplayReady resolves promptly.
  setReady(true)
  await Promise.race([
    pending,
    new Promise((_, reject) => setTimeout(() => reject(new Error("did not resolve after ready flipped true")), 150)),
  ])
  assert.equal(finished, true)
})
