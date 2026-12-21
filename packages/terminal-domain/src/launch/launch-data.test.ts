// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { providerAccountFamily } from "./account-options.js"
import { catalogRequest, readCatalogReply, type CatalogRevisions } from "./launch-data.js"
import {
  clearProviderRegistry,
  formatBackendProviderLabel,
  modelIdForBackend,
  providerCatalogBackendOptions,
  providerCatalogItemBelongsToBackend,
  providerCatalogModelOptions,
  readProviderRegistry,
  registeredProviders,
  type ProviderCatalog,
} from "./provider-catalog.js"
import { recordedKernelReply, registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"

test("legacy catalogs at 567 and 599 struct contracts never send null", () => {
  assert.deepEqual(catalogRequest(533, null), { GetProviderCatalog: {} })
  for (const protocol of [567, 599]) {
    const request = catalogRequest(protocol, null)
    assert.ok("GetClientCatalogSnapshot" in request)
    assert.equal(request.GetClientCatalogSnapshot?.scope.execution_location.kind, "local")
  }
})

test("catalogRequest clears known.provider_commands when the in-memory registry is empty", (t) => {
  t.after(() => clearProviderRegistry())
  const known: CatalogRevisions = {
    provider_accounts: "acc-1",
    provider_catalog: "cat-1",
    provider_commands: "cmd-1",
    terminal_commands: "term-1",
  }

  clearProviderRegistry()
  const emptyReq = catalogRequest(1029, known)
  assert.ok("GetClientCatalogSnapshot" in emptyReq)
  assert.deepEqual(emptyReq.GetClientCatalogSnapshot?.known, {
    provider_accounts: "acc-1",
    provider_catalog: "cat-1",
    provider_commands: "",
    terminal_commands: "term-1",
  })

  registerRecordedKernelProviders()
  const populatedReq = catalogRequest(1029, known)
  assert.ok("GetClientCatalogSnapshot" in populatedReq)
  assert.deepEqual(populatedReq.GetClientCatalogSnapshot?.known, known)
})

test("readCatalogReply stores providers on LaunchCatalog and preserves them when unchanged provider_commands is omitted", (t) => {
  t.after(() => clearProviderRegistry())
  clearProviderRegistry()
  const revisions: CatalogRevisions = {
    provider_accounts: "acc-1",
    provider_catalog: "cat-1",
    provider_commands: "cmd-1",
    terminal_commands: "term-1",
  }
  const first = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions,
        provider_catalog: { all: [], connected: [], default: {} },
        provider_accounts: [],
        provider_commands: recordedKernelReply("provider-command-catalogs").ProviderCommandCatalogs.catalogs,
      },
    },
  }, null)
  assert.ok(first)
  assert.deepEqual(first.providers?.map((entry) => entry.id), ["antigravity", "claude", "codex", "opencode"])
  assert.deepEqual(registeredProviders().map((entry) => entry.id), ["antigravity", "claude", "codex", "opencode"])

  const unchanged = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions,
      },
    },
  }, first)
  assert.ok(unchanged)
  assert.deepEqual(unchanged.providers, first.providers)
})

test("row 1001: readCatalogReply derives provider registry from L18.3 provider_commands without display_name or backends", (t) => {
  t.after(() => clearProviderRegistry())
  clearProviderRegistry()
  const revisions: CatalogRevisions = {
    provider_accounts: "acc-1025",
    provider_catalog: "cat-1025",
    provider_commands: "cmd-1025",
    terminal_commands: "term-1025",
  }
  // Exact OSS L18.3 (protocol 1025) ProviderCommandCatalog shape: no display_name, backends, or hosts_third_party_models.
  const l183ProviderCommands = {
    antigravity: { provider: "antigravity", source: "shipped", discovery: "none", commands: [] },
    claude: { provider: "claude", source: "shipped", discovery: "none", commands: [] },
    codex: { provider: "codex", source: "shipped", discovery: "none", commands: [] },
    opencode: { provider: "opencode", source: "shipped", discovery: "none", commands: [] },
  }
  const l183Catalog: ProviderCatalog = {
    // Offline claude_provider_catalog() puts claude-headless before claude-p; derivation must still keep claude-p default.
    all: [
      { id: "antigravity", name: "Antigravity", models: { "gemini-4-neon": { id: "gemini-4-neon", name: "Gemini 4 Neon", status: "available", variants: { high: {} } } } },
      { id: "claude-headless", name: "Claude headless", models: { "claude-sonnet-5-5": { id: "claude-sonnet-5-5", name: "Sonnet", status: "available", variants: { high: {} } } } },
      { id: "claude-p", name: "Claude -p", models: { "claude-sonnet-5-5": { id: "claude-sonnet-5-5", name: "Sonnet", status: "available", variants: { high: {} } } } },
      { id: "codex", name: "Codex", models: { "gpt-0.2-example": { id: "gpt-0.2-example", name: "GPT-0.2-Example", status: "active", variants: { high: {} } } } },
      { id: "opencode", name: "OpenCode", models: { "big-pickle": { id: "big-pickle", name: "Big Pickle", status: "active", variants: {} } } },
      { id: "opencode-go", name: "OpenCode Go", models: { "gpt-5.6-luna": { id: "gpt-5.6-luna", name: "GPT-5.6-Luna", status: "active", variants: { high: {} } } } },
    ],
    connected: ["antigravity", "claude-headless", "claude-p", "codex", "opencode", "opencode-go"],
    default: { antigravity: "gemini-4-neon", "claude-p": "claude-sonnet-5-5", codex: "gpt-0.2-example", opencode: "big-pickle" },
  }

  const parsed = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions,
        provider_catalog: l183Catalog,
        provider_accounts: [],
        provider_commands: l183ProviderCommands,
      },
    },
  }, null)
  assert.ok(parsed)
  assert.deepEqual(registeredProviders().map((entry) => entry.id), ["antigravity", "claude", "codex", "opencode"])
  assert.deepEqual(parsed.providers?.map((entry) => entry.id), ["antigravity", "claude", "codex", "opencode"])
  assert.deepEqual(providerCatalogBackendOptions(parsed.catalog), ["antigravity", "claude-p", "claude-headless", "codex", "opencode"])
  assert.equal(providerAccountFamily("claude-p"), "claude")
  assert.equal(providerAccountFamily("claude-headless"), "claude")
  assert.equal(formatBackendProviderLabel("claude"), "Claude")
  assert.equal(formatBackendProviderLabel("claude-headless"), "Claude headless")
  assert.equal(formatBackendProviderLabel("opencode"), "OpenCode")
  assert.equal(formatBackendProviderLabel("antigravity"), "Antigravity")
  assert.deepEqual(
    providerCatalogModelOptions(parsed.catalog, "opencode").map((item) => item.id),
    ["opencode/big-pickle", "opencode-go/gpt-5.6-luna"],
  )
  assert.equal(modelIdForBackend("opencode-go/gpt-5.6-luna", "opencode"), "opencode-go/gpt-5.6-luna")
  assert.equal(modelIdForBackend("claude-p/claude-sonnet-5-5", "claude-p"), "claude-sonnet-5-5")

  // Malformed rich entries must still be rejected as null.
  assert.equal(readProviderRegistry({ broken: { provider: "codex", display_name: 123, backends: "bad" } }, l183Catalog), null)

  // Delta catalog refresh after an initially empty catalog still picks up prefixed backends when provider_commands is omitted.
  clearProviderRegistry()
  const initialEmpty = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions: { ...revisions, provider_catalog: "cat-empty" },
        provider_catalog: { all: [], connected: [], default: {} },
        provider_accounts: [],
        provider_commands: l183ProviderCommands,
      },
    },
  }, null)
  assert.ok(initialEmpty)
  assert.deepEqual(providerCatalogBackendOptions(initialEmpty.catalog), [])
  const afterSignIn = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions,
        provider_catalog: l183Catalog,
      },
    },
  }, initialEmpty)
  assert.ok(afterSignIn)
  assert.deepEqual(providerCatalogBackendOptions(afterSignIn.catalog), ["antigravity", "claude-p", "claude-headless", "codex", "opencode"])
})

test("row 1001 P1: pre-registry derived entries never overwrite authoritative wire entries or downgrade multi-backend entries", (t) => {
  t.after(() => clearProviderRegistry())
  clearProviderRegistry()
  const revisions: CatalogRevisions = {
    provider_accounts: "acc-1",
    provider_catalog: "cat-1",
    provider_commands: "cmd-1",
    terminal_commands: "term-1",
  }
  const l183Commands = {
    claude: { provider: "claude", source: "shipped", discovery: "none", commands: [] },
    codex: { provider: "codex", source: "shipped", discovery: "none", commands: [] },
  }
  const emptyCatalog: ProviderCatalog = { all: [], connected: [], default: {} }
  const claudeMultiCatalog: ProviderCatalog = {
    all: [
      { id: "claude-headless", name: "Claude headless", models: { "claude-sonnet-5-5": { id: "claude-sonnet-5-5", name: "Sonnet", status: "available", variants: { high: {} } } } },
      { id: "claude-p", name: "Claude -p", models: { "claude-sonnet-5-5": { id: "claude-sonnet-5-5", name: "Sonnet", status: "available", variants: { high: {} } } } },
    ],
    connected: ["claude-headless", "claude-p"],
    default: { "claude-p": "claude-sonnet-5-5" },
  }

  // 1. Authoritative L19+ kernel registers first; degraded L18.3 kernel replies second and must not overwrite it.
  const l19 = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions,
        provider_catalog: claudeMultiCatalog,
        provider_accounts: [],
        provider_commands: recordedKernelReply("provider-command-catalogs").ProviderCommandCatalogs.catalogs,
      },
    },
  }, null)
  assert.ok(l19)
  const degradedL183 = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions,
        provider_catalog: emptyCatalog,
        provider_accounts: [],
        provider_commands: l183Commands,
      },
    },
  }, null)
  assert.ok(degradedL183)
  assert.deepEqual(
    registeredProviders().find((entry) => entry.id === "claude")?.backends.map((b) => b.id),
    ["claude-p", "claude-headless"],
    "degraded L18.3 entry must not overwrite authoritative L19+ claude backends",
  )
  assert.deepEqual(providerCatalogBackendOptions(claudeMultiCatalog), ["claude-p", "claude-headless"])

  // 2. Two L18.3 kernels: multi-backend derived entry must not be downgraded by a second degraded L18.3 kernel.
  clearProviderRegistry()
  const richL183 = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions,
        provider_catalog: claudeMultiCatalog,
        provider_accounts: [],
        provider_commands: l183Commands,
      },
    },
  }, null)
  assert.ok(richL183)
  readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions,
        provider_catalog: emptyCatalog,
        provider_accounts: [],
        provider_commands: l183Commands,
      },
    },
  }, null)
  assert.deepEqual(
    registeredProviders().find((entry) => entry.id === "claude")?.backends.map((b) => b.id),
    ["claude-p", "claude-headless"],
    "degraded L18.3 fallback must not downgrade an existing multi-backend derived entry",
  )

  // 3. Degraded L18.3 replies first; authoritative L19+ kernel replies second and replaces it.
  clearProviderRegistry()
  readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions,
        provider_catalog: emptyCatalog,
        provider_accounts: [],
        provider_commands: l183Commands,
      },
    },
  }, null)
  readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions,
        provider_catalog: claudeMultiCatalog,
        provider_accounts: [],
        provider_commands: recordedKernelReply("provider-command-catalogs").ProviderCommandCatalogs.catalogs,
      },
    },
  }, null)
  assert.deepEqual(
    registeredProviders().find((entry) => entry.id === "claude")?.backends.map((b) => b.id),
    ["claude-p", "claude-headless"],
  )
})

test("row 1001 P2: catalog deltas never mutate authoritative L19+ entries, and derived entries recover exact matches", (t) => {
  t.after(() => clearProviderRegistry())
  clearProviderRegistry()
  const rev1: CatalogRevisions = {
    provider_accounts: "acc-1",
    provider_catalog: "cat-1",
    provider_commands: "cmd-1",
    terminal_commands: "term-1",
  }
  const rev2: CatalogRevisions = { ...rev1, provider_catalog: "cat-2" }
  const thirdPartyProxyCatalog: ProviderCatalog = {
    all: [
      { id: "opencode", name: "OpenCode", models: { "big-pickle": { id: "big-pickle", name: "Big Pickle", status: "active", variants: {} } } },
      { id: "codex-proxy", name: "Codex Proxy", models: { "gpt-x": { id: "gpt-x", name: "GPT-X", status: "active", variants: {} } } },
    ],
    connected: ["opencode", "codex-proxy"],
    default: { opencode: "big-pickle" },
  }

  // 1. Authoritative L19+ codex entry must not be mutated when delta catalog has codex-proxy without codex.
  // The web's reader trusts display_name and backends when provider_commands carries them, but the pinned kernel does not send
  // them (test-fixtures/oss-client-wire): this entry is the one shape here typed by hand, kept until a kernel that sends them is pinned.
  const listingKernelCommands = {
    codex: { provider: "codex", display_name: "Codex", backends: [{ id: "codex", label: "Codex" }], hosts_third_party_models: false, source: "shipped", discovery: "none", commands: [] },
    opencode: { provider: "opencode", display_name: "OpenCode", backends: [{ id: "opencode", label: "OpenCode" }], hosts_third_party_models: true, source: "shipped", discovery: "none", commands: [] },
  }
  const l19First = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions: rev1,
        provider_catalog: { all: [], connected: [], default: {} },
        provider_accounts: [],
        provider_commands: listingKernelCommands,
      },
    },
  }, null)
  assert.ok(l19First)
  const l19Delta = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions: rev2,
        provider_catalog: thirdPartyProxyCatalog,
      },
    },
  }, l19First)
  assert.ok(l19Delta)
  assert.deepEqual(
    registeredProviders().find((entry) => entry.id === "codex")?.backends,
    [{ id: "codex", label: "Codex" }],
    "authoritative L19+ codex entry must stay untouched",
  )
  assert.equal(providerCatalogItemBelongsToBackend("codex-proxy", "opencode"), true)

  // 2. Derived L18.3 entry that initially matched codex-proxy recovers exact codex when codex appears in a later delta.
  clearProviderRegistry()
  const l183Commands = {
    codex: { provider: "codex", source: "shipped", discovery: "none", commands: [] },
    opencode: { provider: "opencode", source: "shipped", discovery: "none", commands: [] },
  }
  const derivedFirst = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions: rev1,
        provider_catalog: thirdPartyProxyCatalog,
        provider_accounts: [],
        provider_commands: l183Commands,
      },
    },
  }, null)
  assert.ok(derivedFirst)
  const exactCodexCatalog: ProviderCatalog = {
    all: [
      ...thirdPartyProxyCatalog.all,
      { id: "codex", name: "Codex", models: { "gpt-0.2-example": { id: "gpt-0.2-example", name: "GPT-0.2-Example", status: "active", variants: { high: {} } } } },
    ],
    connected: ["opencode", "codex-proxy", "codex"],
    default: { opencode: "big-pickle", codex: "gpt-0.2-example" },
  }
  const derivedRecovered = readCatalogReply({
    ClientCatalogSnapshot: {
      snapshot: {
        revisions: rev2,
        provider_catalog: exactCodexCatalog,
      },
    },
  }, derivedFirst)
  assert.ok(derivedRecovered)
  assert.deepEqual(
    registeredProviders().find((entry) => entry.id === "codex")?.backends,
    [{ id: "codex", label: "Codex" }],
    "derived L18.3 entry must recover exact backend match when codex later signs in",
  )
  assert.equal(providerCatalogItemBelongsToBackend("codex-proxy", "opencode"), true)
})
