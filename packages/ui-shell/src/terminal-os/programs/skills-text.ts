// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The sentences and sources the Skills window derives from the kernel's records.
import { providerLabel, type SkillCatalogAction, type SkillInstallSource, type SkillLoadRecord, type SkillProjection, type SkillState } from "@chariox/terminal-domain"

export const stateLabel = (state: SkillState): string => state[0]!.toUpperCase() + state.slice(1)

/** The source an Update form starts from: the folder or web address a skill was installed from; a repository member or a pasted skill starts from pasted content. */
export function updateSource(projection: SkillProjection): SkillInstallSource | null {
  const { kind, locator } = projection.skill.provenance
  if (!locator || kind === "repository") return null
  if (kind === "folder") return { kind: "folder", path: locator }
  return /^https?:\/\//.test(locator) ? { kind: "url", url: locator, pinned_revision: null } : null
}

export const packageNameFor = (locator: string): string => locator.replace(/\/+$/, "").split("/").pop()?.replace(/\.git$/, "") || "repository"

export function describeAction(action: SkillCatalogAction): string {
  switch (action.action) {
    case "install": return action.source.kind === "repository" ? `Install ${action.source.path || "the repository root"} at ${action.source.revision.slice(0, 12)}` : action.source.kind === "native" ? `Import ${action.source.selection.name}` : "Install a skill"
    case "update": return "Update a skill from its source"
    case "remove": return "Remove a skill"
    case "set_state": return action.state ? `Set a skill to ${stateLabel(action.state)}` : "Reset a skill to inherited"
    case "create_package": return `Create the package ${action.name}`
    case "rename_package": return `Rename a package to ${action.name}`
    case "regroup": return action.package_id ? "Move a skill into a package" : "Take a skill out of its package"
    case "remove_package": return action.remove_skills ? "Remove a package and its skills" : "Remove a package"
    case "set_package_state": return action.state ? `Set a package to ${stateLabel(action.state)}` : "Reset a package to inherited"
    case "move": return `Move a skill to ${action.destination.kind === "project" ? "the Project" : "Chariox"}`
  }
}

/** What the kernel did with this skill in the agent's turns: the revision it last loaded, if any. */
export function loadedText(projection: SkillProjection, loads: readonly SkillLoadRecord[]): string {
  const mine = loads.filter(load => load.skill_id === projection.skill.id)
  return mine.some(load => load.digest === projection.skill.digest) ? "Current revision loaded in this session" : mine.length ? "Earlier revision loaded" : "Not loaded in this session"
}

/** How a skill reaches the agent: from Chariox alone, or alongside a provider's own copy. */
export function deliveryText(projection: SkillProjection): string {
  const { delivery } = projection
  if (projection.also_in_provider) return `Also in ${providerLabel(projection.also_in_provider)}${projection.effective_state === "off" ? "; the provider copy stays available" : ""}`
  if (delivery.kind === "conflict") return `Different content in ${providerLabel(delivery.provider)}: Chariox wins $${projection.skill.name}`
  if (delivery.kind === "unverified") return "Provider skills could not be checked"
  return "Delivered by Chariox"
}
