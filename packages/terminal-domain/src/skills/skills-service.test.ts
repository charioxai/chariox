// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { previewSkillChange, publishSkillChange, readNativeSkill, readSkillCatalog, requireReview, resolveRepository, resolveRepositoryUpdate, skillsSend, type SkillsSend } from "./skills-service.js"
import { skillsCatalogResource } from "./skills-catalog.js"
import type { Navigator } from "../navigator/navigator.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { SkillCatalogMutation, SkillReviewReceipt, SkillSelection, SkillsV2Response } from "../requests/skills-v2-requests.js"

const mutation: SkillCatalogMutation = { scope: { kind: "chariox" }, expected_revision: 1, actions: [] }
const receipt = (expires = Date.now() + 60_000): SkillReviewReceipt => ({ id: "r1", mutation_sha256: "hash", expires_at_ms: expires, sources: [] }) as SkillReviewReceipt
const catalog: SkillsV2Response = { kind: "catalog", revision: 1, skills: [], packages: [], native: [], metadata_budget_percent: 1 }
const answering = (result: (action: string) => SkillsV2Response, seen: string[] = []): SkillsSend => async request => { seen.push(request.action); return result(request.action) }

test("a catalog reply of another kind is refused instead of read as an empty catalog", async () => {
  await assert.rejects(readSkillCatalog(answering(() => ({ kind: "published", revision: 1, changed_skill_ids: [], removed_skill_ids: [] })), null, null), /skills catalog/)
  assert.equal((await readSkillCatalog(answering(() => catalog), null, null)).revision, 1)
})
test("a preview with a collision or another revision never reaches publishing", async () => {
  const preview = (over: object): SkillsV2Response => ({ kind: "preview", expected_revision: 1, affected: [], collisions: [], review_receipt: receipt(), ...over }) as SkillsV2Response
  await assert.rejects(previewSkillChange(answering(() => preview({ collisions: ["name exists"] })), mutation), /name exists.*Rename or explicitly replace/)
  await assert.rejects(previewSkillChange(answering(() => preview({ expected_revision: 2 })), mutation), /changed while you were reviewing/)
  await assert.rejects(previewSkillChange(answering(() => preview({ review_receipt: receipt(Date.now() - 1) })), mutation), /Review the changes again/)
  assert.equal((await previewSkillChange(answering(() => preview({})), mutation)).kind, "preview")
})
test("a missing or expired review receipt cannot publish and sends nothing", async () => {
  const seen: string[] = []
  for (const bad of [undefined, receipt(Date.now() - 1)]) await assert.rejects(publishSkillChange(answering(() => catalog, seen), mutation, bad as never), /Review the changes again/)
  assert.deepEqual(seen, [])
  assert.throws(() => requireReview(undefined), /receipt is missing or expired/)
  await assert.rejects(publishSkillChange(answering(() => catalog, seen), mutation, receipt()), /did not publish/)
  await publishSkillChange(answering(() => ({ kind: "published", revision: 2, changed_skill_ids: [], removed_skill_ids: [] }), seen), mutation, receipt())
  assert.deepEqual(seen, ["mutate", "mutate"])
})
test("a provider skill is read only for its own entry, with or without a focused agent", async () => {
  const selection: SkillSelection = { source: "native", name: "review", entry_id: "n1", provider: "codex", account_profile: "acct", execution_id: "local", inventory_revision: "i1" }
  const details = (entry: SkillSelection) => ({ kind: "native_details", details: { entry: { selection: entry } } }) as unknown as SkillsV2Response
  await assert.rejects(readNativeSkill(answering(() => details(selection)), null, { source: "chariox", skill_id: "s1" } as unknown as SkillSelection), /Choose a skill From a provider/)
  assert.equal((await readNativeSkill(answering(() => details(selection)), null, selection)).entry.selection, selection)
  await assert.rejects(readNativeSkill(answering(() => details({ ...selection, entry_id: "n2" })), "a1", selection), /changed/)
  assert.equal((await readNativeSkill(answering(() => details(selection)), "a1", selection)).entry.selection, selection)
})
test("a repository listing keeps the address it was read from", async () => {
  const listing = await resolveRepository(answering(() => ({ kind: "repository", locator: "x", revision: "abc", skills: [], skipped: [] })), "https://github.com/a/b")
  assert.equal(listing.url, "https://github.com/a/b")
  await assert.rejects(resolveRepository(answering(() => catalog), "https://github.com/a/b"), /repository/)
})
test("the kernel's refusal reaches the person as its own sentence", async () => {
  const navigator = { requestKernel: async () => ({ Error: { message: "Skills are read-only on this machine." } }) } as unknown as Navigator
  await assert.rejects(skillsSend(navigator, "k" as KernelId)({ action: "catalog", project_id: null, agent_id: null }), /read-only on this machine/)
  const silent = { requestKernel: async () => ({}) } as unknown as Navigator
  await assert.rejects(skillsSend(silent, "k" as KernelId)({ action: "catalog", project_id: null, agent_id: null }), /did not answer with Skills/)
})
test("the remembered catalog keeps the skills and drops anything shaped like a secret", () => {
  const stored = skillsCatalogResource.sanitize({ ...catalog, skills: [{ skill: { name: "review", api_token: "t" } }] }) as { skills: { skill: Record<string, unknown> }[] }
  assert.deepEqual(stored.skills[0]!.skill, { name: "review" })
  assert.equal(skillsCatalogResource.sanitize({ kind: "published" }), undefined)
})
test("a package update is the kernel's change for that package only", async () => {
  const update = { kind: "repository_update", package_id: "p1", locator: "x", from_revision: "a", revision: "b", changed: [], added: [], removed: [], unchanged: [], skipped: [], mutation: { scope: { kind: "chariox" }, expected_revision: 1, actions: [] } } as unknown as SkillsV2Response
  assert.equal((await resolveRepositoryUpdate(answering(() => update), "p1")).revision, "b")
  await assert.rejects(resolveRepositoryUpdate(answering(() => update), "p2"), /package's update/)
  await assert.rejects(resolveRepositoryUpdate(answering(() => catalog), "p1"), /package's update/)
})
