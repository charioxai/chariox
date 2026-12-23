// Row 1449: verify phone-keyboard-sink clears currentMirrorTarget on target unregister/disconnect
// and snapshots listener sets during notification so re-entrant subscriptions do not double-fire.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadPhoneKeyboardSinkModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/phone-keyboard-sink.ts")],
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

test("Row 1449: unregistering or disconnecting the active keyboard target clears currentMirrorTarget and notifies listeners", async () => {
  const mod = await loadPhoneKeyboardSinkModule()
  const focusEvents = []
  const offFocus = mod.subscribeBrowserKeyboardFocus(t => focusEvents.push(t))
  const el = { tagName: "TEXTAREA" }
  let connected = true
  const target = { element: el, sendText() {}, sendKey() {}, isConnected: () => connected }

  const unregister = mod.registerBrowserKeyboardTarget(el, target)
  mod.notifyBrowserKeyboardFocus(target)
  assert.equal(mod.getCurrentMirrorKeyboardTarget(), target)

  // Unregistering the focused target must clear currentMirrorTarget and notify focus listeners with null.
  unregister()
  assert.equal(mod.getCurrentMirrorKeyboardTarget(), null, "currentMirrorTarget cleared on unregister")
  assert.deepEqual(focusEvents, [target, null], "focus listeners notified null on unregister")

  // Re-focus a target that later disconnects: getCurrentMirrorKeyboardTarget() must not return a detached target.
  const el2 = { tagName: "INPUT" }
  const target2 = { element: el2, sendText() {}, sendKey() {}, isConnected: () => connected }
  const unregister2 = mod.registerBrowserKeyboardTarget(el2, target2)
  mod.notifyBrowserKeyboardFocus(target2)
  connected = false
  assert.equal(mod.getCurrentMirrorKeyboardTarget(), null, "disconnected mirror target is cleared instead of returned")
  unregister2()
  offFocus()
})

test("Row 1449: re-entrant subscribe during notification does not invoke the newly added listener in the same pass", async () => {
  const mod = await loadPhoneKeyboardSinkModule()
  const seen = []
  let offInner = null
  const offOuter = mod.subscribeBrowserKeyboardTap(target => {
    seen.push(["outer", target])
    if (!offInner) {
      offInner = mod.subscribeBrowserKeyboardTap(t => seen.push(["inner", t]))
    }
  })
  mod.notifyBrowserKeyboardTap(null)
  assert.deepEqual(seen, [["outer", null]], "newly added listener must not fire during the same dispatch")
  offOuter()
  offInner?.()
})
