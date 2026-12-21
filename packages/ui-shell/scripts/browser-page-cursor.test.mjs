// Row 1449: verify newestCursor ignores post-close ask() and synchronous read() throws,
// and bindPageCursor clears cursor on pointercancel and out-of-viewport pointermove.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || "esbuild")

async function loadPageCursorModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/page-cursor.ts")],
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

test("Row 1449: newestCursor survives synchronous read() throws and ignores ask() after close()", async () => {
  const { newestCursor } = await loadPageCursorModule()
  const shown = []
  let calls = 0
  let unhandled = null
  const onUnhandled = err => { unhandled = err }
  process.once("unhandledRejection", onUnhandled)
  try {
    const cursor = newestCursor(
      () => {
        calls++
        if (calls === 1) throw new Error("sync read failure")
        return Promise.resolve("pointer")
      },
      c => shown.push(c),
    )
    cursor.ask(10, 10)
    await new Promise(r => setTimeout(r, 20))
    assert.equal(unhandled, null, "synchronous read() throw must not produce unhandledRejection")
    // Subsequent ask() must still work cleanly.
    cursor.ask(20, 20)
    await new Promise(r => setTimeout(r, 20))
    assert.deepEqual(shown, ["pointer"])

    cursor.close()
    cursor.ask(30, 30)
    await new Promise(r => setTimeout(r, 20))
    assert.equal(calls, 2, "ask() after close() must not invoke read()")
  } finally {
    process.off("unhandledRejection", onUnhandled)
  }
})

test("Row 1449: bindPageCursor clears cursor on pointercancel and pointermove outside painted viewport", async () => {
  const { bindPageCursor } = await loadPageCursorModule()
  const listeners = new Map()
  const canvas = {
    style: { cursor: "" },
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 200, height: 200, x: 0, y: 0 }),
    addEventListener(type, fn) { listeners.set(type, fn) },
    removeEventListener(type, fn) { if (listeners.get(type) === fn) listeners.delete(type) },
  }
  // Viewport is 200x100 centered inside 200x200 canvas -> top 50px & bottom 50px are letterbox bars.
  const unbind = bindPageCursor(
    canvas,
    async () => "pointer",
    () => ({ width: 200, height: 100 }),
  )
  // Move inside painted page rect -> sets cursor to "pointer".
  listeners.get("pointermove")({ isTrusted: true, pointerType: "mouse", clientX: 100, clientY: 100 })
  await new Promise(r => setTimeout(r, 20))
  assert.equal(canvas.style.cursor, "pointer")

  // Move into letterbox area outside painted rect -> must clear stale page cursor.
  listeners.get("pointermove")({ isTrusted: true, pointerType: "mouse", clientX: 100, clientY: 10 })
  assert.equal(canvas.style.cursor, "", "moving into letterbox padding must clear stale page cursor")

  // Re-enter painted rect, then pointercancel -> must clear cursor.
  listeners.get("pointermove")({ isTrusted: true, pointerType: "mouse", clientX: 100, clientY: 100 })
  await new Promise(r => setTimeout(r, 20))
  assert.equal(canvas.style.cursor, "pointer")
  assert.ok(listeners.has("pointercancel"), "bindPageCursor must listen to pointercancel")
  listeners.get("pointercancel")({ isTrusted: true, pointerType: "mouse" })
  assert.equal(canvas.style.cursor, "", "pointercancel must clear page cursor")

  unbind()
  assert.equal(listeners.size, 0, "unbind must remove all listeners including pointercancel")
})
