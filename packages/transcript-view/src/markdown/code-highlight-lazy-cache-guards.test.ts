import assert from "node:assert/strict"
import test from "node:test"
import { highlightLanguage } from "./code-highlight.js"
import { createLazyRenderer } from "./lazy-render-cache.js"

test("highlightLanguage rejects prototype keys and resolves known aliases", () => {
  assert.equal(highlightLanguage("toString"), null)
  assert.equal(highlightLanguage("constructor"), null)
  assert.equal(highlightLanguage("__proto__"), null)
  assert.equal(highlightLanguage(" TS "), "typescript")
})

test("createLazyRenderer guards non-serializable inputs and clears scheduled timers on reset", async () => {
  let rendered = 0
  const renderer = createLazyRenderer<unknown>({
    attribute: "data-test-key",
    available: () => true,
    load: async () => async () => {
      rendered += 1
      return "<span>ok</span>"
    },
    apply: () => {},
  })

  const circular: Record<string, unknown> = {}
  circular.self = circular
  assert.equal(renderer.key(circular), "oversized")
  assert.equal(renderer.key(undefined), "oversized")

  renderer.request("k-circ", circular)
  assert.equal(renderer.cached("k-circ"), null)

  // Queue a valid item, then immediately reset; the debounced timer must be cancelled.
  const k = renderer.key({ text: "hello" })
  renderer.request(k, { text: "hello" })
  renderer.setRenderForTests(null)
  await renderer.flush()
  assert.equal(rendered, 0)
})
