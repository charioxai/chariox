// Row 1449: verify historyShortcut ignores IME composition events and recognizes editable hosts across Shadow DOM.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadHistoryShortcutModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/history-shortcut.ts")],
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

test("Row 1449: historyShortcut ignores isComposing IME events and detects Shadow DOM contenteditable ancestors", async () => {
  const { historyShortcut } = await loadHistoryShortcutModule()
  const prevWindow = globalThis.window
  globalThis.window = { navigator: { platform: "MacIntel" } }
  try {
    // IME composition must not trigger history navigation.
    assert.equal(
      historyShortcut({ key: "ArrowLeft", altKey: false, ctrlKey: false, metaKey: true, shiftKey: false, isComposing: true }),
      null,
      "IME composing Cmd+ArrowLeft must not navigate history",
    )
    assert.equal(
      historyShortcut({ key: "[", altKey: false, ctrlKey: false, metaKey: true, shiftKey: false, isComposing: true }),
      null,
      "IME composing Cmd+[ must not navigate history",
    )

    // Element inside a ShadowRoot whose host is contenteditable must be treated as editable on Mac Cmd+ArrowLeft.
    const host = {
      nodeType: 1,
      localName: "div",
      parentElement: null,
      parentNode: null,
      getAttribute(name) { return name === "contenteditable" ? "true" : null },
    }
    const shadowRoot = { nodeType: 11, host }
    const innerSpan = {
      nodeType: 1,
      localName: "span",
      parentElement: null,
      parentNode: shadowRoot,
      getRootNode() { return shadowRoot },
      getAttribute() { return null },
    }
    assert.equal(
      historyShortcut({
        key: "ArrowLeft",
        altKey: false,
        ctrlKey: false,
        metaKey: true,
        shiftKey: false,
        target: innerSpan,
        composedPath: () => [innerSpan, shadowRoot, host],
      }),
      null,
      "Cmd+ArrowLeft inside shadow DOM of contenteditable host must not trigger back navigation",
    )

    // Text node directly under a ShadowRoot whose host is contenteditable must also be treated as editable.
    const textNode = {
      nodeType: 3,
      parentElement: null,
      parentNode: shadowRoot,
    }
    assert.equal(
      historyShortcut({
        key: "ArrowRight",
        altKey: false,
        ctrlKey: false,
        metaKey: true,
        shiftKey: false,
        target: textNode,
        composedPath: () => [textNode, shadowRoot, host],
      }),
      null,
      "Cmd+ArrowRight on text node inside contenteditable shadow root must not trigger forward navigation",
    )

    // Non-editable element still triggers back/forward normally.
    const plainDiv = {
      nodeType: 1,
      localName: "div",
      parentElement: null,
      parentNode: null,
      getAttribute() { return null },
    }
    assert.equal(
      historyShortcut({
        key: "ArrowLeft",
        altKey: false,
        ctrlKey: false,
        metaKey: true,
        shiftKey: false,
        target: plainDiv,
        composedPath: () => [plainDiv],
      }),
      "back",
    )
  } finally {
    if (prevWindow === undefined) delete globalThis.window
    else globalThis.window = prevWindow
  }
})
