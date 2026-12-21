// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { clearProviderRegistry, setProviderRegistry } from "../launch/provider-catalog.js"
import type { NativeSkillEntry, SkillPackageRecord, SkillProjection } from "../requests/skills-v2-requests.js"
import { reconcileSkillChips, skillGroups, skillPickerRows, type SkillChip } from "./skills-references.js"

clearProviderRegistry()
setProviderRegistry([
  { id: "claude", display_name: "Claude", backends: [{ id: "claude-p", label: "Claude -p" }], hosts_third_party_models: false },
  { id: "codex", display_name: "Codex", backends: [{ id: "codex", label: "Codex" }], hosts_third_party_models: false },
])

test("skillPickerRows, skillGroups, and reconcileSkillChips run in linear time via Set/Map", () => {
  const skillCount = 60
  const nativeCount = 50
  const pkgCount = 50
  let providerReads = 0
  let packageIdReads = 0

  const skills: SkillProjection[] = Array.from({ length: skillCount }, (_, i) => {
    const pkgId = `pkg-${i % pkgCount}`
    const skillObj = {
      id: `s-${i}`,
      name: `skill-${i}`,
      scope: { kind: "chariox" },
      description: `Skill ${i}`,
      digest: `dig-${i}`,
      default_state: "auto",
      state_override: null,
      files: [],
      provenance: {},
      compatibility_notes: [],
    }
    Object.defineProperty(skillObj, "package_id", {
      enumerable: true,
      get() { packageIdReads += 1; return pkgId },
    })
    const proj = {
      skill: skillObj,
      effective_state: "auto",
      project_override: null,
      delivery: { kind: "provided_by", provider: "codex", entry_id: `e-${i}` },
    }
    Object.defineProperty(proj, "also_in_provider", {
      enumerable: true,
      get() { providerReads += 1; return "codex" },
    })
    return proj as unknown as SkillProjection
  })

  const nativeEntries: NativeSkillEntry[] = Array.from({ length: nativeCount }, (_, i) => ({
    selection: {
      source: "native",
      name: `native-${i}`,
      entry_id: `n-${i}`,
      provider: "codex",
      account_profile: "acct",
      execution_id: "local",
      inventory_revision: "r1",
    },
    description: `Native ${i}`,
    exposure: "confirmed",
    default_state: "auto",
    digest: `nat-dig-${i}`,
    complete_manifest: true,
    supports_load_ack: true,
    discovery_error: null,
  }))

  const rows = skillPickerRows(skills, nativeEntries, 1, { provider: "codex", account: "acct", execution: "local" }, "")
  assert.equal(rows.length, skillCount + nativeCount)
  assert.ok(providerReads <= skillCount * 3, `expected <= ${skillCount * 3} also_in_provider reads (O(S + N)), got ${providerReads}`)

  const packages: SkillPackageRecord[] = Array.from({ length: pkgCount }, (_, i) => ({
    id: `pkg-${i}`,
    name: `Pkg ${i}`,
    custom: true,
  })) as unknown as SkillPackageRecord[]
  const groups = skillGroups(skills, packages)
  assert.equal(groups.length, pkgCount + 1)
  assert.ok(packageIdReads <= skillCount * 2, `expected <= ${skillCount * 2} package_id reads (O(S + P)), got ${packageIdReads}`)

  let text = ""
  const chips: SkillChip[] = []
  for (let i = 0; i < 40; i += 1) {
    const token = `$native-${nativeCount - 1 - i}`
    const start = text.length
    text += `${token} `
    chips.push({ start, end: start + token.length, selection: nativeEntries[nativeCount - 1 - i]!.selection, invalid: null })
  }
  const origStringify = JSON.stringify
  let stringifyCalls = 0
  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCalls += 1
    return origStringify(...args)
  }) as typeof JSON.stringify
  let reconciled: SkillChip[]
  try {
    reconciled = reconcileSkillChips(chips, text, nativeEntries, { provider: "codex", account: "acct", execution: "local" })
  } finally {
    JSON.stringify = origStringify
  }
  assert.equal(reconciled.length, 40)
  assert.ok(reconciled.every(c => c.invalid === null))
  assert.ok(stringifyCalls <= nativeCount + chips.length + 5, `expected <= ${nativeCount + chips.length + 5} JSON.stringify calls (O(C + N)), got ${stringifyCalls}`)
})
