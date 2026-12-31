// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { readdirSync, readFileSync } from "node:fs"
import test from "node:test"
import { clearProviderRegistry, registeredProviders, type ProviderCatalog } from "../launch/provider-catalog.js"
import { recordedKernelReply, registerRecordedKernelProviders } from "./recorded-kernel-wire.fixture.js"

const copy = new URL("../../../../apps/kernel/tests/client-wire/", import.meta.url)
test("each recorded reply is the one its manifest names", () => {
  const manifest = JSON.parse(readFileSync(new URL("manifest.json", copy), "utf8")) as { files: Record<string, { sha256: string }> }
  assert.deepEqual(readdirSync(copy).filter(name => name !== "manifest.json").sort(), Object.keys(manifest.files).sort())
  for (const [name, { sha256 }] of Object.entries(manifest.files)) {
    assert.equal(createHash("sha256").update(readFileSync(new URL(name, copy))).digest("hex"), sha256, `${name} was changed after the kernel recorded it`)
  }
})

test("the web reads the providers the recorded kernel lists", t => {
  t.after(() => clearProviderRegistry())
  const commands = recordedKernelReply("client-catalog-snapshot").ClientCatalogSnapshot.snapshot.provider_commands as Record<string, unknown>
  registerRecordedKernelProviders()
  assert.deepEqual(registeredProviders().map(entry => entry.id), Object.keys(commands).sort())
})

test("recorded client catalog snapshot accepts ProviderCatalog without variants and custom snapshot records", () => {
  const reply = recordedKernelReply("client-catalog-snapshot")
  const catalog: ProviderCatalog = { all: [{ id: "fifth", name: "Fifth", models: { m1: { id: "m1", name: "M1", status: "active" } } }], connected: ["fifth"], default: { fifth: "m1" } }
  reply.ClientCatalogSnapshot.snapshot.provider_catalog = catalog
  assert.equal(reply.ClientCatalogSnapshot.snapshot.provider_catalog.connected[0], "fifth")
  const custom: Record<string, unknown> = { revisions: { provider_catalog: "r1" } }
  reply.ClientCatalogSnapshot.snapshot = custom
  assert.equal((reply.ClientCatalogSnapshot.snapshot as Record<string, unknown>).revisions, custom.revisions)
})
