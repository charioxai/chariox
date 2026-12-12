import assert from "node:assert/strict"
import test from "node:test"

import { createAgentPaneRuntimeStoreController } from "./agent-pane-runtime-store-controller.js"

test("MP-08 / MP-10 / MP-11 only the selected mounted auxiliary surface releases startup", () => {
  const store = createAgentPaneRuntimeStoreController<never, { id: number }, { id: string }, never>()
  assert.equal(store.hasMountedSurface("agent-1"), false)
  store.emptyRenderables.set("agent-1", { id: "loading-or-genuinely-empty" })
  assert.equal(store.hasMountedSurface("agent-1"), true)
  assert.equal(store.hasMountedSurface("agent-2"), false)
  store.emptyRenderables.delete("agent-1")
  assert.equal(store.hasMountedSurface("agent-1"), false)
  store.entryRenderables.set("agent-1", new Map([[1, { id: 1 }]]))
  assert.equal(store.hasMountedSurface("agent-1"), true)
})
