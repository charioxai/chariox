// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { personDocHash, type ResolvedPersonDoc } from "@chariox/kernel-client/person-doc"

import { createDataStore } from "../data/store.js"
import { flushPromises, manualTime } from "../data/test-support.js"
import type { KernelId } from "../platform/kernel-link.js"
import { memoryPersonAssetStore } from "../platform/person-asset-store.js"
import { memoryPersonDocPersistence, type PersonDocPersistence } from "../platform/person-doc-persistence.js"
import { FakePersonDocKernel, fakePersonDocKernels } from "./fake-person-doc-kernel.testing.js"
import { editPauseMs, type PersonDocKernels } from "./person-doc-carrier.js"
import { startPersonDocClient } from "./person-doc-client.js"
import { newPersonDocCopy, resolvedPersonDoc, writePersonDoc } from "./person-doc-copy.js"
import { personDocResource } from "./person-doc-resource.js"
import {
  BUILT_IN_THEME_IDS,
  BUILT_IN_THEME_ORDER,
  buildCreateThemeWrites,
  buildDeleteThemeWrites,
  buildDuplicateThemeWrites,
  buildImportThemeWrites,
  buildRenameThemeWrites,
  buildRestoreThemeWrites,
  buildSaveBuiltInAsNewThemeWrites,
  isBuiltInThemeId,
  ownThemeIds,
  themeSlugId,
  type DeletedThemeSnapshot,
  type ThemeSource,
} from "./person-doc-themes.js"

const SEGMENT = /^[A-Za-z0-9_-]+$/
const id = (value: string) => value as KernelId
let replicas = 0
const nextReplica = () => (0xa0 + ++replicas).toString(16).padStart(16, "0")

const originalBuiltIn: ThemeSource = {
  base: "light",
  tokens: {
    global: { ink: "#25211f", desktop: "#ffffeb", accent: "#75513c" },
    services: { panes: { keyword: "#75513c", string: "#306d4c" } },
  },
}

const mochaBuiltIn: ThemeSource = {
  base: "dark",
  tokens: {
    global: { ink: "#cdd6f4", desktop: "#11111b", accent: "#b4befe" },
    services: { panes: { keyword: "#cba6f7" } },
  },
}

function emptyDoc(): ResolvedPersonDoc {
  return resolvedPersonDoc(newPersonDocCopy("person-1", "0000000000000001"))
}

function device(time: ReturnType<typeof manualTime>, kernels: PersonDocKernels, persistence: PersonDocPersistence = memoryPersonDocPersistence()) {
  const data = createDataStore({ principal: "person-1", persistence: null })
  const client = startPersonDocClient({
    data,
    resource: personDocResource,
    persistence,
    assets: memoryPersonAssetStore(),
    objectUrls: { create: () => "blob:none", revoke: () => {} },
    kernels,
    replica: nextReplica,
    now: time.now,
    schedule: time.schedule,
    report: () => {},
  })
  const doc = () => {
    const view = data.view(personDocResource, null, undefined)
    return view.state === "data" ? view.data : null
  }
  const hash = async () => personDocHash(((await persistence.read("person-1"))?.entries ?? []).map(item => item.entry))
  return { client, data, persistence, doc, hash }
}

async function settle(time: ReturnType<typeof manualTime>) {
  await flushPromises()
  time.advance(editPauseMs)
  await flushPromises()
}

test("personDocResource.sanitize keeps own theme tokens while stripping secret-shaped fields", () => {
  const sanitized = personDocResource.sanitize({
    themes: {
      "warm-forest": {
        name: "Warm forest",
        base: "light",
        tokens: { global: { accent: "#2f7d5b", api_key: "secret-1" }, services: { panes: { keyword: "#114422", token: "secret-2" } } },
        password: "secret-3",
      },
    },
    appearance: { active: "warm-forest", overrides: {}, secret: "secret-4" },
    layout: { desktop: { dock: { apps: {} } }, phone: { dock: { apps: {} } } },
    deviceOnly: [],
  })
  assert.ok(sanitized !== undefined)
  assert.equal(sanitized.themes["warm-forest"]?.tokens.global.accent, "#2f7d5b")
  assert.equal(sanitized.themes["warm-forest"]?.tokens.services.panes?.keyword, "#114422")
  const text = JSON.stringify(sanitized)
  assert.ok(!text.includes("secret-1") && !text.includes("secret-2") && !text.includes("secret-3") && !text.includes("secret-4"))
})

test("built-in theme ids match the eight canonical skins and are recognised by isBuiltInThemeId", () => {
  assert.deepEqual(BUILT_IN_THEME_ORDER, [
    "original",
    "neutral",
    "catppuccin-latte",
    "catppuccin-mocha",
    "tokyonight",
    "gruvbox",
    "nord",
    "dracula",
  ])
  assert.equal(BUILT_IN_THEME_IDS.size, 8)
  for (const builtIn of BUILT_IN_THEME_ORDER) assert.equal(isBuiltInThemeId(builtIn), true)
  assert.equal(isBuiltInThemeId("warm-forest"), false)
})

test("themeSlugId strips diacritics, falls back on empty/punctuation, enforces 48-char cap, and resolves built-in and existing collisions", () => {
  assert.equal(themeSlugId("Warm forest", []), "warm-forest")
  assert.equal(themeSlugId("  Café Crème!  ", []), "cafe-creme")
  assert.equal(themeSlugId("Naïve résumé", []), "naive-resume")
  assert.equal(themeSlugId("", []), "theme")
  assert.equal(themeSlugId("   ---!!!...   ", []), "theme")
  assert.equal(themeSlugId("日本語", []), "theme")

  const longName = "a".repeat(60)
  const capped = themeSlugId(longName, [])
  assert.equal(capped.length, 48)
  assert.equal(capped, "a".repeat(48))
  const cappedCollision = themeSlugId(longName, [capped])
  assert.ok(cappedCollision.length <= 48)
  assert.ok(cappedCollision.endsWith("-2"))
  assert.match(cappedCollision, SEGMENT)

  const trailingDashCut = themeSlugId(`${"a".repeat(47)}-bbb`, [])
  assert.equal(trailingDashCut, "a".repeat(47))

  assert.equal(themeSlugId("original", []), "original-2")
  assert.equal(themeSlugId("Catppuccin Mocha", []), "catppuccin-mocha-2")
  assert.equal(themeSlugId("original", ["original-2"]), "original-3")
  assert.equal(themeSlugId("Warm forest", ["warm-forest", "warm-forest-2"]), "warm-forest-3")

  for (const slug of [capped, cappedCollision, trailingDashCut, themeSlugId("original", []), themeSlugId("!!!", ["theme"])]) {
    assert.match(slug, SEGMENT)
  }
})

test("buildCreateThemeWrites creates an own theme from a built-in or own theme without mutating the source", () => {
  let copy = newPersonDocCopy("person-1", "0000000000000010")
  const created = buildCreateThemeWrites(resolvedPersonDoc(copy), {
    name: "  Warm forest  ",
    fromId: "original",
    resolvedFrom: originalBuiltIn,
  })
  assert.equal(created.ok, true)
  if (!created.ok) return
  assert.equal(created.id, "warm-forest")
  assert.equal(created.name, "Warm forest")
  assert.deepEqual(created.writes[0], { op: "add", path: "themes.warm-forest" })
  assert.deepEqual(created.writes.at(-1), { path: "appearance.active", value: "warm-forest" })

  copy = writePersonDoc(copy, created.writes, 100)
  const doc1 = resolvedPersonDoc(copy)
  assert.equal(doc1.appearance.active, "warm-forest")
  assert.equal(doc1.themes["warm-forest"]?.name, "Warm forest")
  assert.equal(doc1.themes["warm-forest"]?.base, "light")
  assert.deepEqual(doc1.themes["warm-forest"]?.tokens.global, originalBuiltIn.tokens?.global)
  assert.deepEqual(doc1.themes["warm-forest"]?.tokens.services, originalBuiltIn.tokens?.services)
  assert.equal(doc1.themes["original"], undefined, "built-in theme is never written to doc.themes")

  // Create a second own theme starting from the first own theme (no resolvedFrom needed).
  const fromOwn = buildCreateThemeWrites(doc1, { name: "Moss", fromId: "warm-forest" })
  assert.equal(fromOwn.ok, true)
  if (!fromOwn.ok) return
  copy = writePersonDoc(copy, fromOwn.writes, 200)
  const doc2 = resolvedPersonDoc(copy)
  assert.equal(doc2.appearance.active, "moss")
  assert.deepEqual(doc2.themes["moss"]?.tokens, doc2.themes["warm-forest"]?.tokens)
  assert.deepEqual(ownThemeIds(doc2), ["moss", "warm-forest"], "stable sorted order")

  // Assets in resolvedFrom emit asset writes preserving content-addressed sha256 refs.
  const tileRef = { sha256: "a".repeat(64), size: 420, type: "image/svg+xml" }
  const withAssets = buildCreateThemeWrites(doc2, {
    name: "Forest Tiles",
    fromId: "original",
    resolvedFrom: { ...originalBuiltIn, assets: { tiles: { files: tileRef } } },
  })
  assert.equal(withAssets.ok, true)
  if (!withAssets.ok) return
  assert.ok(withAssets.writes.some(write => !("op" in write) && write.path === "themes.forest-tiles.assets.tiles.files" && JSON.stringify(write.value) === JSON.stringify(tileRef)))

  // Rejects empty name or built-in without resolvedFrom.
  const empty = buildCreateThemeWrites(doc2, { name: "   ", fromId: "warm-forest" })
  assert.equal(empty.ok, false)
  if (!empty.ok) assert.equal(empty.code, "empty_name")

  const missingResolved = buildCreateThemeWrites(doc2, { name: "No Source", fromId: "original" })
  assert.equal(missingResolved.ok, false)
  if (!missingResolved.ok) assert.equal(missingResolved.code, "invalid_source")
})

test("buildSaveBuiltInAsNewThemeWrites folds legacy overrides into the new own theme and clears them from the built-in", () => {
  let copy = newPersonDocCopy("person-1", "0000000000000011")
  copy = writePersonDoc(copy, [
    { path: "appearance.active", value: "original" },
    { path: "appearance.overrides.original.accent", value: "#2f7d5b" },
    { path: "appearance.overrides.original.pane-keyword", value: "#114422" },
    { path: "appearance.overrides.original.ap-text", value: "16px" },
  ], 100)

  const saved = buildSaveBuiltInAsNewThemeWrites(resolvedPersonDoc(copy), {
    builtInId: "original",
    name: "Original warm",
    resolvedFrom: originalBuiltIn,
  })
  assert.equal(saved.ok, true)
  if (!saved.ok) return
  assert.equal(saved.id, "original-warm")

  copy = writePersonDoc(copy, saved.writes, 200)
  const doc = resolvedPersonDoc(copy)
  assert.equal(doc.appearance.active, "original-warm")
  assert.equal(doc.themes["original-warm"]?.tokens.global.accent, "#2f7d5b", "global override folded")
  assert.equal(doc.themes["original-warm"]?.tokens.global.ink, "#25211f", "base token preserved")
  assert.equal(doc.themes["original-warm"]?.tokens.services.panes?.keyword, "#114422", "panes service override folded")
  assert.equal(doc.themes["original-warm"]?.tokens.services["agent-pane"]?.text, "16px", "agent-pane override folded")
  assert.deepEqual(doc.appearance.overrides["original"] ?? {}, {}, "legacy overrides cleared from built-in")

  const notBuiltIn = buildSaveBuiltInAsNewThemeWrites(doc, { builtInId: "original-warm", name: "Copy", resolvedFrom: originalBuiltIn })
  assert.equal(notBuiltIn.ok, false)
  if (!notBuiltIn.ok) assert.equal(notBuiltIn.code, "not_built_in")
})

test("buildRenameThemeWrites keeps id stable and refuses built-in ids, missing themes, and blank names", () => {
  let copy = newPersonDocCopy("person-1", "0000000000000012")
  const created = buildCreateThemeWrites(resolvedPersonDoc(copy), { name: "Warm forest", fromId: "original", resolvedFrom: originalBuiltIn })
  assert.equal(created.ok, true)
  if (!created.ok) return
  copy = writePersonDoc(copy, created.writes, 100)

  const renamed = buildRenameThemeWrites(resolvedPersonDoc(copy), { id: "warm-forest", name: "  Warm pine  " })
  assert.equal(renamed.ok, true)
  if (!renamed.ok) return
  assert.equal(renamed.id, "warm-forest")
  assert.equal(renamed.name, "Warm pine")
  assert.deepEqual(renamed.writes, [{ path: "themes.warm-forest.name", value: "Warm pine" }])

  copy = writePersonDoc(copy, renamed.writes, 200)
  const doc = resolvedPersonDoc(copy)
  assert.equal(doc.appearance.active, "warm-forest", "id stayed stable so active selection is intact")
  assert.equal(doc.themes["warm-forest"]?.name, "Warm pine")

  const builtIn = buildRenameThemeWrites(doc, { id: "original", name: "My Original" })
  assert.equal(builtIn.ok, false)
  if (!builtIn.ok) assert.equal(builtIn.code, "built_in_read_only")

  const missing = buildRenameThemeWrites(doc, { id: "missing", name: "Nope" })
  assert.equal(missing.ok, false)
  if (!missing.ok) assert.equal(missing.code, "theme_not_found")

  const blank = buildRenameThemeWrites(doc, { id: "warm-forest", name: "   " })
  assert.equal(blank.ok, false)
  if (!blank.ok) assert.equal(blank.code, "empty_name")
})

test("buildDuplicateThemeWrites shares content-addressed sha256 asset refs without changing the source theme", () => {
  const bgRef = { sha256: "b".repeat(64), size: 91234, type: "image/avif" }
  const tileRef = { sha256: "c".repeat(64), size: 2048, type: "image/svg+xml" }
  let copy = newPersonDocCopy("person-1", "0000000000000013")
  const created = buildCreateThemeWrites(resolvedPersonDoc(copy), {
    name: "Harbour",
    fromId: "catppuccin-mocha",
    resolvedFrom: {
      base: "dark",
      tokens: {
        global: { accent: "#3fb27f", "background-image": bgRef },
        services: { panes: { keyword: "#cba6f7" } },
      },
    },
  })
  assert.equal(created.ok, true)
  if (!created.ok) return
  copy = writePersonDoc(copy, created.writes, 100)
  const beforeSource = structuredClone(resolvedPersonDoc(copy).themes["harbour"])

  const dup = buildDuplicateThemeWrites(resolvedPersonDoc(copy), { fromId: "harbour", name: "Harbour" })
  assert.equal(dup.ok, true)
  if (!dup.ok) return
  assert.equal(dup.id, "harbour-2")
  copy = writePersonDoc(copy, dup.writes, 200)
  const doc = resolvedPersonDoc(copy)
  assert.equal(doc.appearance.active, "harbour-2")
  assert.deepEqual(doc.themes["harbour-2"]?.tokens.global["background-image"], bgRef, "shared content-addressed ref preserved")
  assert.deepEqual(doc.themes["harbour"], beforeSource, "source theme untouched")

  // Also verify asset-group duplication when resolvedFrom includes assets.
  const dupWithAssets = buildDuplicateThemeWrites(doc, {
    fromId: "harbour",
    name: "Harbour Tiles",
    resolvedFrom: {
      base: "dark",
      tokens: doc.themes["harbour"]!.tokens,
      assets: { tiles: { files: tileRef } },
    },
  })
  assert.equal(dupWithAssets.ok, true)
  if (!dupWithAssets.ok) return
  assert.ok(dupWithAssets.writes.some(write => !("op" in write) && write.path === "themes.harbour-tiles.assets.tiles.files" && JSON.stringify(write.value) === JSON.stringify(tileRef)))

  const builtInDup = buildDuplicateThemeWrites(doc, { fromId: "nord", name: "Nord Copy" })
  assert.equal(builtInDup.ok, false)
  if (!builtInDup.ok) assert.equal(builtInDup.code, "built_in_read_only")
})

test("buildDeleteThemeWrites tombstones seen add-stamps, switches active fallback, refuses built-ins, and buildRestoreThemeWrites resurrects intact", () => {
  const bgRef = { sha256: "d".repeat(64), size: 5500, type: "image/webp" }
  let copy = newPersonDocCopy("person-1", "0000000000000014")
  const darkCreated = buildCreateThemeWrites(resolvedPersonDoc(copy), {
    name: "Night Pine",
    fromId: "catppuccin-mocha",
    resolvedFrom: { ...mochaBuiltIn, tokens: { global: { ...mochaBuiltIn.tokens?.global, "background-image": bgRef }, services: mochaBuiltIn.tokens?.services } },
  })
  assert.equal(darkCreated.ok, true)
  if (!darkCreated.ok) return
  copy = writePersonDoc(copy, darkCreated.writes, 100)

  const lightCreated = buildCreateThemeWrites(resolvedPersonDoc(copy), {
    name: "Warm Forest",
    fromId: "original",
    resolvedFrom: originalBuiltIn,
  })
  assert.equal(lightCreated.ok, true)
  if (!lightCreated.ok) return
  copy = writePersonDoc(copy, lightCreated.writes, 200)

  // Refuses built-in and missing.
  const delBuiltIn = buildDeleteThemeWrites(resolvedPersonDoc(copy), { id: "original" })
  assert.equal(delBuiltIn.ok, false)
  if (!delBuiltIn.ok) assert.equal(delBuiltIn.code, "built_in_read_only")

  const delMissing = buildDeleteThemeWrites(resolvedPersonDoc(copy), { id: "nope" })
  assert.equal(delMissing.ok, false)
  if (!delMissing.ok) assert.equal(delMissing.code, "theme_not_found")

  // Delete active light theme -> falls back to "original".
  const delLight = buildDeleteThemeWrites(resolvedPersonDoc(copy), { id: "warm-forest" })
  assert.equal(delLight.ok, true)
  if (!delLight.ok) return
  assert.deepEqual(delLight.snapshot, { id: "warm-forest", name: "Warm Forest", wasActive: true, previousActive: "warm-forest" })
  copy = writePersonDoc(copy, delLight.writes, 300)
  const removeEntry = copy.entries.find(({ entry }) => entry.op === "remove" && entry.path === "themes.warm-forest")?.entry
  assert.ok(removeEntry && removeEntry.op === "remove" && removeEntry.seen.length >= 4, "remove entry carries seen add/set stamps as tombstone")
  assert.equal(resolvedPersonDoc(copy).themes["warm-forest"], undefined)
  assert.equal(resolvedPersonDoc(copy).appearance.active, "original")

  // Undo restore resurrects light theme with all fields and restores selection.
  copy = writePersonDoc(copy, buildRestoreThemeWrites(delLight.snapshot), 400)
  const restoredLight = resolvedPersonDoc(copy)
  assert.equal(restoredLight.appearance.active, "warm-forest")
  assert.equal(restoredLight.themes["warm-forest"]?.name, "Warm Forest")
  assert.equal(restoredLight.themes["warm-forest"]?.base, "light")
  assert.deepEqual(restoredLight.themes["warm-forest"]?.tokens.global, originalBuiltIn.tokens?.global)

  // Delete inactive dark theme -> active stays "warm-forest"; restore does NOT steal active.
  const delInactiveDark = buildDeleteThemeWrites(restoredLight, { id: "night-pine" })
  assert.equal(delInactiveDark.ok, true)
  if (!delInactiveDark.ok) return
  assert.equal(delInactiveDark.snapshot.wasActive, false)
  copy = writePersonDoc(copy, delInactiveDark.writes, 500)
  assert.equal(resolvedPersonDoc(copy).themes["night-pine"], undefined)
  assert.equal(resolvedPersonDoc(copy).appearance.active, "warm-forest")

  copy = writePersonDoc(copy, buildRestoreThemeWrites(delInactiveDark.snapshot), 600)
  const afterRestoreDark = resolvedPersonDoc(copy)
  assert.equal(afterRestoreDark.appearance.active, "warm-forest")
  assert.deepEqual(afterRestoreDark.themes["night-pine"]?.tokens.global["background-image"], bgRef)

  // Select dark theme, delete it -> falls back to "catppuccin-mocha" (or explicit fallbackId).
  copy = writePersonDoc(copy, [{ path: "appearance.active", value: "night-pine" }], 700)
  const delActiveDark = buildDeleteThemeWrites(resolvedPersonDoc(copy), { id: "night-pine" })
  assert.equal(delActiveDark.ok, true)
  if (!delActiveDark.ok) return
  copy = writePersonDoc(copy, delActiveDark.writes, 800)
  assert.equal(resolvedPersonDoc(copy).appearance.active, "catppuccin-mocha")

  // Restore dark theme and delete with explicit fallbackId.
  copy = writePersonDoc(copy, buildRestoreThemeWrites(delActiveDark.snapshot), 900)
  assert.equal(resolvedPersonDoc(copy).appearance.active, "night-pine")
  const delWithFallback = buildDeleteThemeWrites(resolvedPersonDoc(copy), { id: "night-pine", fallbackId: "nord" })
  assert.equal(delWithFallback.ok, true)
  if (!delWithFallback.ok) return
  copy = writePersonDoc(copy, delWithFallback.writes, 1000)
  assert.equal(resolvedPersonDoc(copy).appearance.active, "nord")
})

test("buildImportThemeWrites avoids built-in and existing own-theme collisions without mutating originals", () => {
  const assetRef = { sha256: "e".repeat(64), size: 1200, type: "font/woff2" }
  let copy = newPersonDocCopy("person-1", "0000000000000015")

  // Collision with built-in "original" -> allocates "original-2" and never mutates built-in "original".
  const importedBuiltInCollision = buildImportThemeWrites(resolvedPersonDoc(copy), {
    id: "original",
    name: "Original",
    base: "light",
    tokens: { global: { accent: "#00aa55" }, services: { panes: { keyword: "#0055aa" } } },
  })
  assert.equal(importedBuiltInCollision.ok, true)
  if (!importedBuiltInCollision.ok) return
  assert.equal(importedBuiltInCollision.id, "original-2")
  copy = writePersonDoc(copy, importedBuiltInCollision.writes, 100)
  const doc1 = resolvedPersonDoc(copy)
  assert.equal(doc1.appearance.active, "original-2")
  assert.equal(doc1.themes["original"], undefined)
  assert.equal(doc1.themes["original-2"]?.tokens.global.accent, "#00aa55")

  // Collision with existing own theme "original-2" -> allocates "original-2-2" (or unique id) without clobbering "original-2".
  const secondImport = buildImportThemeWrites(doc1, {
    id: "original",
    name: "Original Remix",
    base: "light",
    tokens: { global: { accent: "#ff6600" } },
  })
  assert.equal(secondImport.ok, true)
  if (!secondImport.ok) return
  assert.equal(secondImport.id, "original-3")
  copy = writePersonDoc(copy, secondImport.writes, 200)
  const doc2 = resolvedPersonDoc(copy)
  assert.equal(doc2.themes["original-2"]?.tokens.global.accent, "#00aa55", "existing own theme untouched")
  assert.equal(doc2.themes["original-3"]?.tokens.global.accent, "#ff6600")

  // Import carrying assets emits asset writes.
  const withAssets = buildImportThemeWrites(emptyDoc(), {
    id: "harbour",
    name: "Harbour",
    base: "dark",
    tokens: { global: { accent: "#3fb27f" } },
    assets: { fonts: { inter: assetRef } },
  })
  assert.equal(withAssets.ok, true)
  if (!withAssets.ok) return
  assert.equal(withAssets.id, "harbour")
  assert.ok(withAssets.writes.some(write => !("op" in write) && write.path === "themes.harbour.assets.fonts.inter" && JSON.stringify(write.value) === JSON.stringify(assetRef)))
})

test("concurrent offline edit vs delete across two PersonDocClient replicas and two fake kernels keeps the edited theme and converges to identical personDocHash", async () => {
  const time = manualTime()
  const b3 = new FakePersonDocKernel(id("b3"))
  const guest = new FakePersonDocKernel(id("guest"))
  const kernelsA = fakePersonDocKernels([b3, guest])
  const kernelsB = fakePersonDocKernels([b3])
  const clientA = device(time, kernelsA.port)
  const clientB = device(time, kernelsB.port)
  await flushPromises()

  // Replica A creates an own theme and syncs to both kernels and Replica B.
  await clientA.client.write(doc => {
    const created = buildCreateThemeWrites(doc, { name: "Warm forest", fromId: "original", resolvedFrom: originalBuiltIn })
    assert.equal(created.ok, true)
    return created.ok ? created.writes : []
  })
  await settle(time)
  await settle(time)

  assert.equal(clientB.doc()?.themes["warm-forest"]?.name, "Warm forest")
  assert.equal(await b3.hash(), await guest.hash())

  // Both replicas go offline.
  kernelsA.set(id("b3"), "down")
  kernelsA.set(id("guest"), "down")
  kernelsB.set(id("b3"), "down")

  // Replica A edits the own theme offline; Replica B deletes the same own theme offline.
  await clientA.client.write([{ path: "themes.warm-forest.tokens.global.accent", value: "#2f7d5b" }])
  await clientB.client.write(doc => {
    const deleted = buildDeleteThemeWrites(doc, { id: "warm-forest" })
    assert.equal(deleted.ok, true)
    return deleted.ok ? deleted.writes : []
  })
  assert.equal(clientA.doc()?.themes["warm-forest"]?.tokens.global.accent, "#2f7d5b")
  assert.equal(clientB.doc()?.themes["warm-forest"], undefined, "deleted locally on B while offline")

  // Reconnect both replicas and let them sync through b3 and guest.
  kernelsA.set(id("b3"), 1024)
  kernelsA.set(id("guest"), 1024)
  kernelsB.set(id("b3"), 1024)
  await settle(time)
  await settle(time)
  await settle(time)

  // Add-wins semantics: Replica A's concurrent edit kept the theme alive everywhere.
  assert.equal(clientA.doc()?.themes["warm-forest"]?.tokens.global.accent, "#2f7d5b")
  assert.equal(clientB.doc()?.themes["warm-forest"]?.tokens.global.accent, "#2f7d5b")
  const [hashA, hashB, hashB3, hashGuest] = await Promise.all([clientA.hash(), clientB.hash(), b3.hash(), guest.hash()])
  assert.equal(hashA, hashB, "both clients converged to identical personDocHash")
  assert.equal(hashA, hashB3, "client and b3 kernel converged")
  assert.equal(hashB3, hashGuest, "both kernels converged to identical personDocHash")

  // Now Replica B deletes (seeing A's edit) and then restores via Undo; all four copies converge again.
  const snapshots: DeletedThemeSnapshot[] = []
  await clientB.client.write(doc => {
    const deleted = buildDeleteThemeWrites(doc, { id: "warm-forest" })
    assert.equal(deleted.ok, true)
    if (!deleted.ok) return []
    snapshots.push(deleted.snapshot)
    return deleted.writes
  })
  await settle(time)
  await settle(time)
  assert.equal(clientA.doc()?.themes["warm-forest"], undefined)
  assert.equal(clientB.doc()?.themes["warm-forest"], undefined)

  const restoreSnapshot = snapshots.at(-1)
  assert.ok(restoreSnapshot !== undefined)
  await clientB.client.write(buildRestoreThemeWrites(restoreSnapshot))
  await settle(time)
  await settle(time)

  assert.equal(clientA.doc()?.themes["warm-forest"]?.name, "Warm forest")
  assert.equal(clientA.doc()?.themes["warm-forest"]?.tokens.global.accent, "#2f7d5b")
  assert.equal(clientB.doc()?.themes["warm-forest"]?.tokens.global.accent, "#2f7d5b")
  const [rHashA, rHashB, rHashB3, rHashGuest] = await Promise.all([clientA.hash(), clientB.hash(), b3.hash(), guest.hash()])
  assert.equal(rHashA, rHashB)
  assert.equal(rHashA, rHashB3)
  assert.equal(rHashB3, rHashGuest)

  clientA.client.close()
  clientB.client.close()
})
