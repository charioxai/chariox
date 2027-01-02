import assert from "node:assert/strict"
import test from "node:test"

import { kernelProviderCommandCatalogs, registerKernelProviders, testProviderCommandCatalogs } from "./kernel-provider-registry.fixture.js"
import { backendProviderIds, backendProviderLabel, isBackendProviderId, normalizeBackendProviderId } from "./provider-catalog.js"
import {
  registerProviderCommandCatalogs,
  unavailableProviderCommandCatalogs,
  parseProviderNamespaceCommand,
  providerNamespace,
  providerNamespaceDescription,
} from "./provider-command-catalog.js"

test("with no kernel answer the CLI knows no providers and invents none", () => {
  registerProviderCommandCatalogs(unavailableProviderCommandCatalogs())
  assert.deepEqual(unavailableProviderCommandCatalogs({ catalogSource: "local_fallback", unavailableReason: "daemon down" }), {})
  assert.deepEqual(backendProviderIds(), [])
  assert.equal(isBackendProviderId("codex"), false)
})

test("the CLI's providers are the kernel's: ids, labels and default backend come from the catalogs", () => {
  registerKernelProviders()
  assert.deepEqual(backendProviderIds(), ["antigravity", "claude-p", "codex", "opencode"])
  assert.equal(backendProviderLabel("claude-p"), "Claude")
  assert.equal(backendProviderLabel("claude-headless"), "Claude")
  assert.equal(normalizeBackendProviderId("claude"), "claude-p")
  assert.equal(normalizeBackendProviderId("claude-headless"), "claude-p")
  assert.equal(normalizeBackendProviderId("codex"), "codex")
  // A provider the kernel adds later needs no CLI change, and an id the CLI does not know is not turned into another provider.
  registerProviderCommandCatalogs({
    ...kernelProviderCommandCatalogs(),
    fifth: { ...kernelProviderCommandCatalogs().codex!, provider: "fifth", display_name: "Fifth", backends: [{ id: "fifth", label: "Fifth" }] },
  })
  assert.equal(isBackendProviderId("fifth"), true)
  assert.equal(backendProviderLabel("fifth"), "Fifth")
  assert.equal(normalizeBackendProviderId("unheard-of"), "unheard-of")
  registerProviderCommandCatalogs(testProviderCommandCatalogs())
  assert.deepEqual(backendProviderIds(), ["antigravity", "claude-p", "codex", "opencode"])
  registerKernelProviders()
})

test("parseProviderNamespaceCommand rewrites focused provider namespaces", () => {
  assert.deepEqual(parseProviderNamespaceCommand("/opencode compact", "opencode"), {
    raw: "/opencode compact",
    provider: "opencode",
    forwardedCommand: "/compact",
  })
  assert.deepEqual(parseProviderNamespaceCommand("/codex compact", "opencode"), {
    raw: "/codex compact",
    provider: "codex",
    forwardedCommand: "/compact",
  })
  assert.equal(parseProviderNamespaceCommand("/claude compact", "claude-p"), null)
  assert.equal(providerNamespace("codex"), "/codex")
})

test("registerProviderCommandCatalogs deduplicates repeated backend ids within a single catalog", () => {
  const base = kernelProviderCommandCatalogs()
  try {
    registerProviderCommandCatalogs({
      dup: {
        ...base.codex!,
        provider: "dup",
        display_name: "Dup",
        backends: [
          { id: "dup", label: "Dup primary" },
          { id: "dup", label: "Dup duplicate" },
        ],
      },
    })
    assert.deepEqual(backendProviderIds(), ["dup"])
    assert.equal(backendProviderLabel("dup"), "Dup primary")
  } finally {
    registerKernelProviders()
  }
})
