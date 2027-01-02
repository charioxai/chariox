// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a New Room needs to know about a kernel before it can be created: where
// the kernel creates Rooms and which provider, model and effort its owner chose
// as default. Both are read from the kernel; the defaults may also come from the
// last page, shown until the kernel answers.
import type { PromptAgentConfiguration } from "../prompt/prompt-service.js"
import type { LaunchTarget, ProjectSource } from "../inventory/public-snapshot.js"
import type { LaunchCatalog, LaunchWorktrees } from "../launch/launch-data.js"
import type { KernelId } from "../platform/kernel-link.js"

/** The provider, model and effort in the kernel's user config (`providers.default/model/effort`); null for what is not configured. */
export interface LaunchDefaults {
  readonly provider: string | null
  readonly model: string | null
  readonly effort: string | null
}

export interface KernelLaunch {
  readonly agentConfigurations?: Readonly<Record<string, PromptAgentConfiguration>>
  readonly workspaceWorktrees?: Readonly<Record<string, LaunchWorktrees>>
  readonly workspaceWorktreeProblems?: Readonly<Record<string, string>>
  /** Where the kernel's last Room list said to create a Room; null until that list arrives. */
  readonly target: LaunchTarget | null
  /** Null until read from the kernel or remembered from the last page. */
  readonly defaults: LaunchDefaults | null
  /** The kernel's providers, models and accounts; null until read or remembered from the last page. */
  readonly catalog: LaunchCatalog | null
  /** Account-specific catalogs, including their own known revisions, warmed independently of the popup. */
  readonly accountCatalogs?: Readonly<Record<string, LaunchCatalog>>
  readonly accountCatalogProblems?: Readonly<Record<string, string>>
  /** The Projects of the kernel's last Room list; null until that list arrives. */
  readonly projects: readonly ProjectSource[] | null
  /** The worktrees of the launch target's workspace; null until read or remembered from the last page. */
  readonly worktrees: LaunchWorktrees | null
  /** Last kernel-suggested Room name per workspace, kept until the kernel answers or a Room uses it. */
  readonly roomNames?: Readonly<Record<string, string>>
  /** Runtime-only flag: true while a live catalog or defaults refresh is in flight for this kernel. */
  readonly refreshing?: boolean
  /** Runtime-only error from the last failed catalog read; cleared on success, retry, or link recovery. */
  readonly catalogProblem?: string | null
}

export interface LaunchState {
  readonly byKernel: Readonly<Record<string, KernelLaunch>>
}

export const noLaunch: LaunchState = { byKernel: {} }
const unknownLaunch: KernelLaunch = { target: null, defaults: null, catalog: null, projects: null, worktrees: null }

export function launchOf(state: LaunchState, kernelId: KernelId): KernelLaunch {
  return state.byKernel[kernelId] ?? unknownLaunch
}

/** Replaces the parts named in `patch`; the state keeps its identity when every named part is already what it says. */
export function applyLaunch(state: LaunchState, kernelId: KernelId, patch: Partial<KernelLaunch>): LaunchState {
  const previous = launchOf(state, kernelId)
  const changed = (Object.keys(patch) as (keyof KernelLaunch)[]).filter(key => previous[key] !== patch[key])
  return changed.length === 0 ? state : { byKernel: { ...state.byKernel, [kernelId]: { ...previous, ...patch } } }
}

export function applyLaunchTarget(state: LaunchState, kernelId: KernelId, target: LaunchTarget | null): LaunchState {
  const previous = launchOf(state, kernelId).target
  const same = previous?.workspace_id === target?.workspace_id && previous?.worktree_id === target?.worktree_id && previous?.directory === target?.directory
    && previous?.worktree_label === target?.worktree_label && previous?.repository_state === target?.repository_state && previous?.git_available === target?.git_available && (previous === null) === (target === null)
  return same ? state : applyLaunch(state, kernelId, { target })
}

export function applyLaunchDefaults(state: LaunchState, kernelId: KernelId, defaults: LaunchDefaults): LaunchState {
  const previous = launchOf(state, kernelId).defaults
  const same = previous?.provider === defaults.provider && previous.model === defaults.model && previous.effort === defaults.effort
  return same ? state : applyLaunch(state, kernelId, { defaults })
}

/** The Projects a Room list names; the same list again keeps the state as it was. */
export function applyLaunchProjects(state: LaunchState, kernelId: KernelId, projects: readonly ProjectSource[]): LaunchState {
  const previous = launchOf(state, kernelId).projects
  const same = previous !== null && previous.length === projects.length && previous.every((project, index) => JSON.stringify(project) === JSON.stringify(projects[index]))
  return same ? state : applyLaunch(state, kernelId, { projects })
}

export function getUserConfigRequest() {
  return { GetUserConfig: null }
}

const text = (value: unknown): string | null => typeof value === "string" && value.trim() ? value.trim() : null

/** The configured defaults in a `GetUserConfig` reply, or none configured when the reply has no `providers.default`. */
export function readLaunchDefaults(response: unknown): LaunchDefaults {
  const config = (response as { UserConfig?: { config?: { providers?: Record<string, unknown> } } } | null)?.UserConfig?.config
  const providers = config && typeof config.providers === "object" && config.providers !== null ? config.providers : {}
  const provider = text(providers.default)
  return provider ? { provider, model: text(providers.model), effort: text(providers.effort) } : { provider: null, model: null, effort: null }
}
