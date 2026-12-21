// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Skills catalog a window and the prompt's `$` picker show: the kernel's own list for a Project and an agent, remembered between visits.
import { mergeValue } from "../data/merge.js"
import { defineResource } from "../data/resource.js"
import { isRecord, withoutSecretShapedFields } from "../data/sanitize.js"
import type { SkillsV2Response } from "../requests/skills-v2-requests.js"

export type SkillCatalogView = Extract<SkillsV2Response, { kind: "catalog" }>

/** The catalog is read for one Project (or none: Chariox skills only) and one agent (whose provider skills are listed). */
export interface SkillsCatalogParams { readonly projectId: string | null; readonly agentId: string | null }

const finite = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value)

export function skillCatalogView(value: unknown): SkillCatalogView | undefined {
  if (!isRecord(value) || value.kind !== "catalog" || !finite(value.revision) || !finite(value.metadata_budget_percent)) return undefined
  if (![value.skills, value.packages, value.native].every(list => Array.isArray(list) && list.every(isRecord))) return undefined
  return withoutSecretShapedFields({ kind: "catalog", revision: value.revision, skills: value.skills, packages: value.packages, native: value.native, metadata_budget_percent: value.metadata_budget_percent }) as unknown as SkillCatalogView
}

export const skillsCatalogResource = defineResource<SkillCatalogView, SkillsCatalogParams>({
  name: "skills.catalog", scope: "kernel", params: { encode: params => JSON.stringify([params.projectId, params.agentId]) }, cache: "persist", maxBytes: 512 * 1024, limit: 20, schema: 1,
  revision: "kernel-poll", feed: null, owners: ["skills"],
  sanitize: skillCatalogView, merge: mergeValue,
})
