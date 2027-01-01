import { testProviderCatalog } from "./kernel-provider-registry.fixture.js"
import assert from "node:assert/strict"
import test from "node:test"
import { createRoomListBootstrapDefaultsController as makeController, createRoomListBootstrapDefaultsController } from "./room-list-bootstrap-defaults.js"
import { createWaitingRoomState as makeState, createWaitingRoomState } from "./waiting-room-state.js"


test("background defaults reconcile only before user launch choices or attachment", () => {
  let state = createWaitingRoomState([], testProviderCatalog(), "opencode", "default", "")
  let revision = 0
  let attached = false
  const controller = createRoomListBootstrapDefaultsController({ state: () => state, ownershipRevision: () => revision, isAttached: () => attached, apply: next => { state = next } })
  controller.apply({ provider: "codex", model: "codex/gpt-6.1-sol", effort: "high" })
  assert.equal(state.providerId, "codex")
  assert.equal(state.modelId, "codex/gpt-6.1-sol")
  revision += 1
  controller.apply({ provider: "claude" })
  assert.equal(state.providerId, "codex")
  revision = 0; attached = true
  controller.apply({ provider: "claude" })
  assert.equal(state.providerId, "codex")
})


test("MP-08/MP-11 defaults never retry an authentication refusal", async () => {
  const { LocalIpcError } = await import("./ipc.js")
  const { readRoomListConfiguredDefaults } = await import("./room-list-bootstrap-defaults.js")
  let reads = 0, disposed = 0
  const client = { onKernelEvent: () => () => { disposed += 1 } }
  await assert.rejects(readRoomListConfiguredDefaults(client as never, async () => {
    reads += 1
    throw new LocalIpcError("read defaults", "permission denied", "authorization_denied", false)
  }), /permission denied/)
  assert.equal(reads, 1)
  assert.equal(disposed, 1)
})

test("bootstrap defaults load saved provider preferences when providerCommandCatalogs arrived first", () => {
  // Simulate providerCommandCatalogs arriving before configured defaults: startState moved
  // from "" to "antigravity" without bumping ownershipRevision.
  let state = makeState([], testProviderCatalog(), "antigravity", "antigravity/gemini-pro", "low")
  const controller = makeController({
    state: () => state,
    ownershipRevision: () => 0,
    isAttached: () => false,
    apply: next => { state = next },
    savedPreferences: providerId => providerId === "codex"
      ? { model: "codex/gpt-6.1-sol", effort: "high" }
      : undefined,
  })
  controller.apply({ provider: "codex" })
  assert.equal(state.providerId, "codex")
  assert.equal(state.modelId, "codex/gpt-6.1-sol")
  assert.equal(state.effort, "high")
})

test("bootstrap defaults preserve explicit --model and --effort flags when --provider is omitted", () => {
  // Case 1: configured defaults arrive before providerCommandCatalogs (providerId === ""), saved prefs exist.
  let stateBeforeCatalog = makeState([], testProviderCatalog(), "", "codex/gpt-explicit", "max")
  const c1 = makeController({
    state: () => stateBeforeCatalog,
    ownershipRevision: () => 0,
    isAttached: () => false,
    apply: next => { stateBeforeCatalog = next },
    savedPreferences: providerId => providerId === "codex"
      ? { model: "codex/gpt-saved", effort: "low" }
      : undefined,
    useConfiguredModel: false,
    useConfiguredEffort: false,
  })
  c1.apply({ provider: "codex" })
  assert.equal(stateBeforeCatalog.providerId, "codex")
  assert.equal(stateBeforeCatalog.modelId, "codex/gpt-explicit")
  assert.equal(stateBeforeCatalog.effort, "max")

  // Case 2: providerCommandCatalogs arrived first (providerChanged === true), no saved prefs.
  let stateAfterCatalog = makeState([], testProviderCatalog(), "antigravity", "codex/gpt-explicit", "max")
  const c2 = makeController({
    state: () => stateAfterCatalog,
    ownershipRevision: () => 0,
    isAttached: () => false,
    apply: next => { stateAfterCatalog = next },
    savedPreferences: () => undefined,
    useConfiguredModel: false,
    useConfiguredEffort: false,
  })
  c2.apply({ provider: "codex" })
  assert.equal(stateAfterCatalog.providerId, "codex")
  assert.equal(stateAfterCatalog.modelId, "codex/gpt-explicit")
  assert.equal(stateAfterCatalog.effort, "max")

  // Case 3: explicit --model only (effort unspecified) keeps model and applies saved effort.
  let stateModelOnly = makeState([], testProviderCatalog(), "", "codex/gpt-explicit", "")
  const c3 = makeController({
    state: () => stateModelOnly,
    ownershipRevision: () => 0,
    isAttached: () => false,
    apply: next => { stateModelOnly = next },
    savedPreferences: providerId => providerId === "codex"
      ? { model: "codex/gpt-saved", effort: "high" }
      : undefined,
    useConfiguredModel: false,
    useConfiguredEffort: true,
  })
  c3.apply({ provider: "codex" })
  assert.equal(stateModelOnly.providerId, "codex")
  assert.equal(stateModelOnly.modelId, "codex/gpt-explicit")
  assert.equal(stateModelOnly.effort, "high")
})

test("row 3381: configured defaults retry immediately on room_list_changed when >100 Rooms omit initial room_list_rows_changed", async () => {
  const { LocalIpcError } = await import("./ipc.js")
  const { readRoomListConfiguredDefaults } = await import("./room-list-bootstrap-defaults.js")
  let emit!: (event: { event: string }) => void
  let reads = 0
  let disposed = 0
  const client = {
    onKernelEvent: (handler: typeof emit) => {
      emit = handler
      return () => { disposed += 1 }
    },
  }
  const pending = readRoomListConfiguredDefaults(client as never, async () => {
    reads += 1
    if (reads === 1) {
      throw new LocalIpcError("read defaults", "target disconnected", "target_disconnected", true)
    }
    return { provider: "codex", model: "codex/gpt-6.1-sol", effort: "low" }
  })
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(reads, 1)
  emit({ event: "room_list_changed" })
  const result = await Promise.race([
    pending,
    new Promise<never>((_, reject) => setTimeout(() => reject(new Error("timed out waiting for room_list_changed retry")), 500)),
  ])
  assert.deepEqual(result, { provider: "codex", model: "codex/gpt-6.1-sol", effort: "low" })
  assert.equal(reads, 2)
  assert.equal(disposed, 1)
})
