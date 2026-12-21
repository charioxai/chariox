// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A Project's Environment on one kernel as that kernel last answered it: the Environment window draws it on the first frame after a reload,
// and the window's reads replace it. Only names and states are kept: the kernel never sends a Secret value.
import { mergeValue } from "../data/merge.js"
import { defineResource } from "../data/resource.js"
import { isRecord, text, withoutSecretShapedFields } from "../data/sanitize.js"
import type { DataStore } from "../data/store.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { ProjectEnvironmentView } from "./project-environment.js"

const lists = ["secrets", "files", "mcps", "skills", "proposals"] as const
const finite = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value)

/** The record rebuilt field by field: Secrets keep only their name and presence (their field name would read as a secret to the generic filter). */
function environmentView(value: unknown): ProjectEnvironmentView | undefined {
  if (!isRecord(value) || text(value.projectId) === null || typeof value.exists !== "boolean" || !finite(value.revision) || typeof value.variables !== "string") return undefined
  if (!isRecord(value.setup) || typeof value.setup.script !== "string" || !isRecord(value.setupState) || typeof value.setupState.state !== "string") return undefined
  for (let i = 0; i < lists.length; i++) {
    const items = value[lists[i]!]
    if (!Array.isArray(items)) return undefined
    for (let j = 0; j < items.length; j++) {
      if (!isRecord(items[j])) return undefined
    }
  }
  const rawSecrets = value.secrets as Record<string, unknown>[]
  const secrets: { name: string; presence: "present" | "missing" | "locked" }[] = new Array(rawSecrets.length)
  for (let i = 0; i < rawSecrets.length; i++) {
    const secret = rawSecrets[i]!
    const name = secret.name
    const presence = secret.presence
    if (typeof name !== "string" || (presence !== "present" && presence !== "missing" && presence !== "locked")) return undefined
    secrets[i] = { name, presence }
  }
  return {
    ...withoutSecretShapedFields({ projectId: value.projectId, exists: value.exists, revision: value.revision, setup: { script: value.setup.script }, variables: value.variables, files: value.files, mcps: value.mcps, skills: value.skills, changedAtMs: value.changedAtMs, machineLabel: value.machineLabel, checkoutPath: value.checkoutPath, setupState: value.setupState, proposals: value.proposals }),
    secrets,
  } as unknown as ProjectEnvironmentView
}

export const projectEnvironmentResource = defineResource<ProjectEnvironmentView, { readonly projectId: string }>({
  name: "project.environment", scope: "kernel", params: { encode: params => JSON.stringify([params.projectId]) }, cache: "persist", maxBytes: 128 * 1024, limit: 50, schema: 1,
  revision: "kernel-poll", feed: null, owners: ["environment"],
  sanitize: environmentView, merge: mergeValue,
})

/** What a ProjectEnvironmentModel draws before the kernel's first answer, and where it keeps every answer. */
export interface RememberedEnvironment {
  readonly environment: ProjectEnvironmentView | null
  save(environment: ProjectEnvironmentView): void
}

/** The layer's copy of a Project's Environment on a kernel; nothing is remembered without a layer. */
export function rememberedEnvironment(store: DataStore | undefined, kernel: KernelId, projectId: string): RememberedEnvironment | undefined {
  if (!store) return undefined
  const view = store.view(projectEnvironmentResource, kernel, { projectId })
  return { environment: view.state === "data" ? view.data : null, save: environment => store.put(projectEnvironmentResource, kernel, { projectId }, environment) }
}
