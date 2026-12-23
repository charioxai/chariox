// Row 1449: verify visibleAfter in page-runtime wakes immediately on visibilitychange or signal abort
// instead of polling every 250 ms or hanging while hidden after abort.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || "esbuild")

async function loadVisibleAfter() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/page-runtime.ts")],
    bundle: true,
    write: false,
    format: "esm",
    platform: "neutral",
    target: "es2022",
    mainFields: ["module", "main"],
    plugins: [
      {
        name: "resolve-workspace-kernel-transport",
        setup(build) {
          build.onResolve({ filter: /^@chariox\/kernel-transport\/.+$/ }, args => ({
            path: path.join(root, "packages/kernel-transport/src", `${args.path.slice("@chariox/kernel-transport/".length)}.ts`),
          }))
        },
      },
    ],
  })
  const encoded = Buffer.from(built.outputFiles[0].text, "utf8").toString("base64")
  return import(`data:text/javascript;base64,${encoded}`)
}

test("Row 1449: visibleAfter wakes immediately on signal abort and visibilitychange while document is hidden", async () => {
  const { visibleAfter } = await loadVisibleAfter()
  assert.equal(typeof visibleAfter, "function", "visibleAfter must be exported for direct testing")

  // Case 1: signal aborts while document is hidden and active() is still true -> must resolve immediately (not hang forever!).
  let hidden = true
  const listeners = new Set()
  const doc = {
    get hidden() { return hidden },
    addEventListener(type, fn) { if (type === "visibilitychange") listeners.add(fn) },
    removeEventListener(type, fn) { if (type === "visibilitychange") listeners.delete(fn) },
  }
  const ac = new AbortController()
  const startAbort = Date.now()
  const waitingAbort = visibleAfter(doc, 0, () => true, ac.signal)
  setTimeout(() => ac.abort(), 15)
  await Promise.race([
    waitingAbort,
    new Promise((_, reject) => setTimeout(() => reject(new Error("visibleAfter hung while hidden after signal abort")), 150)),
  ])
  assert.ok(Date.now() - startAbort < 120, "aborted hidden visibleAfter must settle promptly")
  assert.equal(listeners.size, 0, "visibilitychange listener must be removed on abort")

  // Case 2: visibilitychange flips document.hidden to false -> must wake immediately (<< 250 ms polling interval).
  hidden = true
  const ac2 = new AbortController()
  const waitingVis = visibleAfter(doc, 0, () => true, ac2.signal)
  await new Promise(r => setTimeout(r, 15))
  const flipAt = Date.now()
  hidden = false
  for (const fn of [...listeners]) fn()
  await Promise.race([
    waitingVis,
    new Promise((_, reject) => setTimeout(() => reject(new Error("visibleAfter did not wake on visibilitychange")), 100)),
  ])
  assert.ok(Date.now() - flipAt < 60, "visibilitychange must wake visibleAfter immediately without 250ms poll delay")
  assert.equal(listeners.size, 0, "visibilitychange listener must be removed after waking")
})
