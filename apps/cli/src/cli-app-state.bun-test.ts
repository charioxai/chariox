import { registerKernelProviders, testProviderCatalog, testProviderCommandCatalogs } from "./kernel-provider-registry.fixture.js"
import assert from "node:assert/strict"
import test from "node:test"
import { createCliAppState } from "./cli-app-state.js"
import { setProviderRegistry, unavailableProviderCatalog } from "./provider-catalog.js"
import { unavailableProviderCommandCatalogs } from "./provider-command-catalog.js"
import { selectedProviderAccountStartBlockReason } from "./waiting-room-provider-accounts.js"

test("offline app state leaves provider unselected until a kernel answers", () => {
  setProviderRegistry([])
  try {
    const state = createCliAppState({
      cwd: "/workspace",
      bootstrap: {
        client: { supportsKernelEvents: () => false } as never,
        binding: null,
        sessions: [],
        providerCatalog: unavailableProviderCatalog({ source: "local_fallback" }),
        providerCommandCatalogs: unavailableProviderCommandCatalogs({ catalogSource: "local_fallback" }),
        terminalCommandCatalog: null,
        options: { clientId: "test", detached: true, model: "default", accountProfile: "default", effort: "" },
        preferences: {},
      },
    })
    assert.equal(state.startState().providerId, "")
    assert.equal(state.workspaceShellContext().provider, "")
    assert.equal(state.initialSession.agent_defaults?.provider, "")
  } finally {
    registerKernelProviders()
  }
})

test("MP-08 / MP-11 cold account inventory does not tell a signed-in agent to sign in", () => {
  const state = createCliAppState({
    cwd: "/workspace",
    bootstrap: {
      client: { supportsKernelEvents: () => false } as never,
      binding: null, sessions: [],
      providerCatalog: testProviderCatalog(),
      providerCommandCatalogs: testProviderCommandCatalogs(),
      terminalCommandCatalog: null,
      options: { clientId: "test", model: "default", accountProfile: "default", effort: "" },
      preferences: {},
    },
  })
  assert.equal(selectedProviderAccountStartBlockReason(state.providerAccountsState(), "codex", "signed-in"), null)
})

test("MP-08 / MP-10 a startup attach with deferred history starts hydrating, never as an empty session", () => {
  const bootstrap = (deferred: object | undefined) => createCliAppState({
    cwd: "/workspace",
    bootstrap: {
      client: { supportsKernelEvents: () => false } as never,
      binding: null, sessions: [],
      providerCatalog: testProviderCatalog(),
      providerCommandCatalogs: testProviderCommandCatalogs(),
      terminalCommandCatalog: null,
      options: { clientId: "test", model: "default", accountProfile: "default", effort: "" },
      preferences: {},
      deferred,
    } as never,
  })
  assert.equal(bootstrap({ attachedHistory: new Promise(() => {}) }).sessionHydrating(), true)
  assert.equal(bootstrap(undefined).sessionHydrating(), false)
})
