// Row 1449: verify browserTabShortcut ignores IME composition and dual Ctrl+Meta chords,
// and tabStripKey ignores modified keys and IME composition so browser navigation chords pass through.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadTabStripKeysModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/tab-strip-keys.ts")],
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

test("Row 1449: browserTabShortcut ignores IME composition and simultaneous Ctrl+Meta chords", async () => {
  const { browserTabShortcut } = await loadTabStripKeysModule()
  assert.equal(
    browserTabShortcut({ key: "t", ctrlKey: true, metaKey: false, altKey: false, shiftKey: false, isComposing: true }),
    null,
    "IME composing Ctrl+T must not open a new tab",
  )
  assert.equal(
    browserTabShortcut({ key: "w", ctrlKey: false, metaKey: true, altKey: false, shiftKey: false, nativeEvent: { isComposing: true } }),
    null,
    "React synthetic IME composing Cmd+W must not close tab",
  )
  assert.equal(
    browserTabShortcut({ key: "w", ctrlKey: true, metaKey: true, altKey: false, shiftKey: false }),
    null,
    "Ctrl+Meta+W must not be treated as close tab",
  )
  assert.equal(
    browserTabShortcut({ key: "t", ctrlKey: true, metaKey: false, altKey: false, shiftKey: false }),
    "new",
  )
})

test("Row 1449: tabStripKey ignores modified arrows/Delete and IME composition", async () => {
  const { tabStripKey } = await loadTabStripKeysModule()
  let focused = null
  const tabs = [
    { dataset: { tabId: "tab-1" }, focus() { focused = "tab-1" } },
    { dataset: { tabId: "tab-2" }, focus() { focused = "tab-2" } },
  ]
  const currentTarget = { querySelectorAll: () => tabs }
  const closed = []

  // Alt+ArrowLeft (history back) on a focused tab must not be prevented or move tab focus.
  let prevented = false
  tabStripKey(
    {
      key: "ArrowLeft",
      altKey: true,
      ctrlKey: false,
      metaKey: false,
      shiftKey: false,
      target: tabs[1],
      currentTarget,
      preventDefault() { prevented = true },
    },
    id => closed.push(id),
  )
  assert.equal(prevented, false, "Alt+ArrowLeft must not be prevented by tabStripKey")
  assert.equal(focused, null, "Alt+ArrowLeft must not steal focus")

  // Ctrl+Delete must not close tab.
  tabStripKey(
    {
      key: "Delete",
      altKey: false,
      ctrlKey: true,
      metaKey: false,
      shiftKey: false,
      target: tabs[0],
      currentTarget,
      preventDefault() { prevented = true },
    },
    id => closed.push(id),
  )
  assert.deepEqual(closed, [], "Ctrl+Delete must not close tab")

  // Plain ArrowRight still moves roving focus normally.
  tabStripKey(
    {
      key: "ArrowRight",
      altKey: false,
      ctrlKey: false,
      metaKey: false,
      shiftKey: false,
      target: tabs[0],
      currentTarget,
      preventDefault() { prevented = true },
    },
    id => closed.push(id),
  )
  assert.equal(prevented, true)
  assert.equal(focused, "tab-2")
})
