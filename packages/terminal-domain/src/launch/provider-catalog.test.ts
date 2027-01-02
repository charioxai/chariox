// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { providerAccountFamily } from "./account-options.js"
import {
  catalogModelDisplayName,
  clearProviderRegistry,
  formatBackendProviderLabel,
  isBackendProviderId,
  modelIdForBackend,
  modelDisplayName,
  providerCatalogBackendOptions,
  providerCatalogItemBelongsToBackend,
  providerCatalogModelLeaf,
  providerCatalogModelOptions,
  providerRegistryVersion,
  normalizeBackendProviderId,
  recognizedBackendProviderId,
  setProviderRegistry,
  subscribeProviderRegistry,
} from "./provider-catalog.js"
import type { ProviderCatalog } from "./provider-catalog.js"
import { registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"

registerRecordedKernelProviders()

test("provider catalog projection owns backend grouping and labels", () => {
  const catalog = providerCatalog()

  assert.deepEqual(providerCatalogBackendOptions(catalog), ["antigravity", "claude-p", "codex", "opencode"])
  assert.deepEqual(providerCatalogBackendOptions(null), [])
  assert.equal(providerCatalogItemBelongsToBackend("codex", "codex"), true)
  assert.equal(providerCatalogItemBelongsToBackend("openrouter", "opencode"), true)
  assert.equal(providerCatalogItemBelongsToBackend("opencode-go", "opencode"), true)
  assert.equal(providerCatalogItemBelongsToBackend("claude", "opencode"), false)
  assert.equal(providerCatalogItemBelongsToBackend("antigravity", "opencode"), false)
  assert.equal(providerCatalogItemBelongsToBackend("antigravity", "antigravity"), true)
  assert.equal(providerCatalogItemBelongsToBackend("claude", "claude-p"), true)
  assert.equal(providerCatalogItemBelongsToBackend("claude-p", "claude"), true)
  assert.equal(providerCatalogItemBelongsToBackend("claude-headless", "claude-headless"), true)
  assert.equal(formatBackendProviderLabel("codex"), "Codex")
  assert.equal(formatBackendProviderLabel("opencode"), "OpenCode")
  assert.equal(formatBackendProviderLabel("antigravity"), "Antigravity")
  assert.equal(formatBackendProviderLabel("claude-headless"), "Claude")
  assert.equal(formatBackendProviderLabel("claude-p"), "Claude")
  assert.equal(formatBackendProviderLabel("claude"), "Claude")
  assert.equal(isBackendProviderId("claude-p"), true)
  assert.equal(isBackendProviderId("antigravity"), true)
  assert.equal(isBackendProviderId("dev-stub"), false)
  assert.equal(isBackendProviderId("claude"), false)
  assert.equal(normalizeBackendProviderId("claude"), "claude-p")
  assert.equal(recognizedBackendProviderId("claude"), "claude-p")
  assert.equal(recognizedBackendProviderId("dev-stub"), null)
  assert.equal(isBackendProviderId("openrouter"), false)
  assert.equal(formatBackendProviderLabel(""), "No provider selected")
  assert.equal(isBackendProviderId(""), false)
})

test("provider catalog projection keeps models under their selected backend", () => {
  const catalog = providerCatalog()

  assert.deepEqual(
    providerCatalogModelOptions(catalog, "opencode").map((option) => option.id),
    ["opencode-go/gpt-5.4", "opencode/gpt-5.4"],
  )
  assert.deepEqual(
    providerCatalogModelOptions(catalog, "claude-headless").map((option) => option.id),
    ["claude-p/opus", "claude-headless/opus"],
  )
  assert.deepEqual(
    providerCatalogModelOptions(catalog, "claude-p").map((option) => option.id),
    ["claude-p/opus", "claude-headless/opus"],
  )
  assert.deepEqual(
    providerCatalogModelOptions(catalog, "claude").map((option) => option.id),
    ["claude-p/opus", "claude-headless/opus"],
  )
  assert.deepEqual(
    providerCatalogModelOptions(catalog, "antigravity").map((option) => option.id),
    ["antigravity/gemini-4-neon"],
  )
  assert.deepEqual(
    providerCatalogModelOptions(catalog, "dev-stub").map((option) => option.id),
    [],
  )
  assert.equal(modelIdForBackend("antigravity/gemini-4-neon", "antigravity"), "gemini-4-neon")
  assert.equal(providerCatalogModelLeaf("claude-headless/opus"), "opus")
  assert.equal(modelIdForBackend("claude-headless/opus", "claude-headless"), "opus")
  assert.equal(modelIdForBackend("claude-p/opus", "claude"), "opus")
  assert.equal(modelIdForBackend("opencode/gpt-5.4", "opencode"), "opencode/gpt-5.4")
  assert.equal(modelIdForBackend("opencode-go/gpt-5.4", "opencode"), "opencode-go/gpt-5.4")
})

function providerCatalog(): ProviderCatalog {
  return {
    connected: ["codex", "opencode", "opencode-go", "claude-headless", "claude-p", "antigravity", "dev-stub"],
    default: {},
    all: [
      {
        id: "codex",
        name: "Codex",
        models: {
          "gpt-5.4": {
            id: "gpt-5.4",
            name: "GPT-5.4",
            status: "ready",
            variants: { high: {} },
          },
        },
      },
      {
        id: "opencode",
        name: "OpenCode Zen",
        models: {
          "gpt-5.4": {
            id: "gpt-5.4",
            name: "GPT-5.4",
            status: "ready",
            variants: { normal: {}, max: {} },
          },
          legacy: {
            id: "legacy",
            name: "Legacy",
            status: "deprecated",
            variants: {},
          },
        },
      },
      {
        id: "opencode-go",
        name: "OpenCode Go",
        models: {
          "gpt-5.4": {
            id: "gpt-5.4",
            name: "GPT-5.4",
            status: "ready",
            variants: { high: {} },
          },
        },
      },
      {
        id: "claude-headless",
        name: "Claude headless",
        models: {
          opus: {
            id: "opus",
            name: "Opus",
            status: "ready",
            variants: { high: {}, max: {} },
          },
        },
      },
      {
        id: "claude-p",
        name: "Claude -p",
        models: {
          opus: {
            id: "opus",
            name: "Opus",
            status: "ready",
            variants: { high: {}, max: {} },
          },
        },
      },
      {
        id: "antigravity",
        name: "Antigravity",
        models: {
          "gemini-4-neon": {
            id: "gemini-4-neon",
            name: "Gemini 4 Neon",
            status: "ready",
            variants: { low: {}, medium: {}, high: {} },
          },
        },
      },
      {
        id: "dev-stub",
        name: "Dev Stub",
        models: {
          default: {
            id: "default",
            name: "Default",
            status: "ready",
            variants: { default: {} },
          },
        },
      },
    ],
  }
}

test("UIHC-LEAKS a model shows in a person's words, not as its raw id", () => {
  assert.equal(modelDisplayName("claude-haiku-5-5"), "Haiku 5.5")
  assert.equal(modelDisplayName("claude-opus-5-5-20261001"), "Opus 5.5")
  assert.equal(modelDisplayName("gpt-0-demo"), "GPT-0 Demo")
  assert.equal(modelDisplayName("opencode-go/deepseek-v4.1-flash"), "DeepSeek V4.1 Flash")
  assert.equal(modelDisplayName("opencode/mimo-v2.6-flash-free"), "MiMo V2.6 Flash Free")
  assert.equal(modelDisplayName("sonnet"), "Sonnet")
  const mixedCatalog: ProviderCatalog = {
    connected: ["opencode"],
    default: { opencode: "mimo-v2.6-flash-free" },
    all: [{
      id: "opencode",
      name: "OpenCode Zen",
      models: {
        "mimo-v2.6-flash-free": { id: "mimo-v2.6-flash-free", name: "MiMo V2.6 Flash Free", status: "active", variants: {} },
        "customx-v1": { id: "customx-v1", name: "CustomX V1", status: "active", variants: {} },
        "raw-slug-v2": { id: "raw-slug-v2", name: "opencode/raw-slug-v2", status: "active", variants: {} },
        "empty-name-v1": { id: "empty-name-v1", name: "", status: "active", variants: {} },
      },
    }, {
      id: "claude-p",
      name: "Claude",
      models: {
        "claude-sonnet-5-5": { id: "claude-sonnet-5-5", name: "Claude Sonnet 5.5", status: "active", variants: {} },
      },
    }],
  }
  assert.equal(catalogModelDisplayName(mixedCatalog, "opencode/mimo-v2.6-flash-free", "opencode"), "MiMo V2.6 Flash Free")
  assert.equal(catalogModelDisplayName(mixedCatalog, "opencode/customx-v1", "opencode"), "CustomX V1")
  assert.equal(catalogModelDisplayName(mixedCatalog, "opencode/customx-v1"), "CustomX V1")
  assert.equal(catalogModelDisplayName(mixedCatalog, "opencode/raw-slug-v2", "opencode"), "Raw Slug V2")
  assert.equal(catalogModelDisplayName(mixedCatalog, "opencode/raw-slug-v2"), "Raw Slug V2")
  assert.equal(catalogModelDisplayName(mixedCatalog, "opencode/empty-name-v1", "opencode"), "Empty Name V1")
  assert.equal(catalogModelDisplayName(mixedCatalog, "claude-p/claude-sonnet-5-5", "claude-p"), "Sonnet 5.5")
  assert.equal(catalogModelDisplayName(null, "opencode/mimo-v2.6-flash-free", "opencode"), "MiMo V2.6 Flash Free")
})

test("row 1167: Claude single-integer, dated, legacy, context-window, and provider-prefixed model ids format uniformly without a Claude prefix", () => {
  assert.equal(modelDisplayName("claude-fable-5"), "Fable 5")
  assert.equal(modelDisplayName("claude-fable-5-1"), "Fable 5.1")
  assert.equal(modelDisplayName("claude-fable-5-1[1m]"), "Fable 5.1 (1M)")
  assert.equal(modelDisplayName("claude-sonnet-5"), "Sonnet 5")
  assert.equal(modelDisplayName("claude-sonnet-5-5"), "Sonnet 5.5")
  assert.equal(modelDisplayName("claude-sonnet-5-20261001"), "Sonnet 5")
  assert.equal(modelDisplayName("claude-3-7-sonnet-20250219"), "Sonnet 3.7")
  assert.equal(modelDisplayName("claude-p/claude-fable-5"), "Fable 5")
  assert.equal(modelDisplayName("claude-headless/claude-sonnet-5"), "Sonnet 5")
  assert.equal(modelDisplayName("claude-fable-5-fast"), "Fable 5 Fast")
})

test("provider registry notifies subscribers once per change and ignores identical lists", (t) => {
  t.after(() => registerRecordedKernelProviders())
  clearProviderRegistry()
  let notifications = 0
  const unsubscribe = subscribeProviderRegistry(() => { notifications += 1 })
  const initialVersion = providerRegistryVersion()

  clearProviderRegistry()
  assert.equal(notifications, 0, "clearing an already empty registry does not notify")
  assert.equal(providerRegistryVersion(), initialVersion)

  const codex = { id: "codex", display_name: "Codex", backends: [{ id: "codex", label: "Codex" }], hosts_third_party_models: false }
  const claude = { id: "claude", display_name: "Claude", backends: [{ id: "claude-p", label: "Claude -p" }], hosts_third_party_models: false }

  setProviderRegistry([codex, claude])
  assert.equal(notifications, 1)
  assert.equal(providerRegistryVersion(), initialVersion + 1)

  // Identical content (different input order and fresh object instances) must not notify.
  setProviderRegistry([
    { ...claude, backends: claude.backends.map((backend) => ({ ...backend })) },
    { ...codex, backends: codex.backends.map((backend) => ({ ...backend })) },
  ])
  assert.equal(notifications, 1)
  assert.equal(providerRegistryVersion(), initialVersion + 1)

  // Changing a display name or backend label notifies once.
  setProviderRegistry([{ ...codex, display_name: "Codex CLI" }])
  assert.equal(notifications, 2)
  assert.equal(providerRegistryVersion(), initialVersion + 2)

  // Clearing a populated registry notifies once.
  clearProviderRegistry()
  assert.equal(notifications, 3)
  assert.equal(providerRegistryVersion(), initialVersion + 3)

  unsubscribe()
  setProviderRegistry([codex])
  assert.equal(notifications, 3, "unsubscribed listener is not notified")
})

test("providerAccountFamily resolves multi-backend 5th provider variants via the registry", (t) => {
  t.after(() => registerRecordedKernelProviders())
  setProviderRegistry([
    {
      id: "acme",
      display_name: "Acme",
      backends: [
        { id: "acme-p", label: "Acme -p" },
        { id: "acme-headless", label: "Acme headless" },
      ],
      hosts_third_party_models: false,
    },
  ])
  assert.equal(providerAccountFamily("acme-p"), "acme")
  assert.equal(providerAccountFamily("acme-headless"), "acme")
  assert.equal(providerAccountFamily("acme"), "acme")
})
