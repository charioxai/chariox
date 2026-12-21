// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  clearProviderRegistry,
  formatBackendProviderLabel,
  isBackendProviderId,
  modelIdForBackend,
  providerCatalogItemBelongsToBackend,
  providerFamilyId,
  providerFamilyName,
  providerRank,
  setProviderRegistry,
  type ProviderRegistryEntry,
} from "./provider-catalog.js"

test("provider registry lookups run in O(1) via indexed maps without rescanning registry backends", () => {
  let backendIdReads = 0
  const entries: ProviderRegistryEntry[] = Array.from({ length: 20 }, (_, i) => {
    const id = `prov-${String(i).padStart(2, "0")}`
    const backends = [0, 1].map(b => {
      const backendId = `${id}-b${b}`
      const backend = { label: `Prov ${i} B${b}` }
      Object.defineProperty(backend, "id", {
        enumerable: true,
        get() { backendIdReads += 1; return backendId },
      })
      return backend as { readonly id: string; readonly label: string }
    })
    return { id, display_name: `Provider ${i}`, backends, hosts_third_party_models: i === 19 }
  })

  try {
    clearProviderRegistry()
    setProviderRegistry(entries)
    // Reset counter after registry indexing so we measure lookup work only.
    backendIdReads = 0

    for (let round = 0; round < 10; round += 1) {
      assert.equal(isBackendProviderId("prov-19-b1"), true)
      assert.equal(isBackendProviderId("unknown"), false)
      assert.equal(providerFamilyId("prov-19-b1"), "prov-19")
      assert.equal(providerFamilyName("prov-19-b1"), "Provider 19")
      assert.equal(providerRank("prov-19-b1"), 19)
      assert.equal(formatBackendProviderLabel("prov-19-b1"), "Prov 19 B1")
      assert.equal(providerCatalogItemBelongsToBackend("prov-19-b1", "prov-19-b1"), true)
      assert.equal(providerCatalogItemBelongsToBackend("third-party", "prov-19-b1"), true)
      assert.equal(modelIdForBackend("prov-19-b1/model-x", "prov-19-b1"), "prov-19-b1/model-x")
      assert.equal(modelIdForBackend("prov-01-b0/model-x", "prov-01"), "model-x")
    }
    assert.equal(backendIdReads, 0, `expected 0 backend.id rescans during O(1) lookups, got ${backendIdReads}`)
  } finally {
    clearProviderRegistry()
  }
})
