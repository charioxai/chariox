import assert from "node:assert/strict"
import test from "node:test"

import { createPrimaryTranscriptRuntimeStoreController } from "./primary-transcript-runtime-store-controller.js"

test("MP-08 / MP-10 / MP-11 empty/loading primary frame releases cached startup cover", () => {
  const store = createPrimaryTranscriptRuntimeStoreController<{ wrapper: { y?: number } }, { id: string }, never>()
  assert.equal(store.hasMountedSurface(), false)
  store.setEmptyRenderable({ id: "loading-or-genuinely-empty" })
  assert.equal(store.hasMountedSurface(), true)
  store.setEmptyRenderable(undefined)
  assert.equal(store.hasMountedSurface(), false)
  store.transcriptRenderables.set(1, { wrapper: {} })
  assert.equal(store.hasMountedSurface(), true)
})

test("primary transcript runtime store sanitizes non-finite scrollTop and wrapper.y values", () => {
  const store = createPrimaryTranscriptRuntimeStoreController<{ wrapper: { y?: number } }, { id: string }, never>()
  store.setLastScrollTop(42)
  assert.equal(store.getLastScrollTop(), 42)
  store.setLastScrollTop(Number.NaN)
  assert.equal(store.getLastScrollTop(), 0)
  store.setLastScrollTop(-5)
  assert.equal(store.getLastScrollTop(), 0)

  store.transcriptRenderables.set(1, { wrapper: { y: 18 } })
  store.transcriptRenderables.set(2, { wrapper: { y: Number.NaN } })
  assert.equal(store.entryWrapperY(1), 18)
  assert.equal(store.entryWrapperY(2), null)
})
