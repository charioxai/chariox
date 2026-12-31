// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Deferred agent-setting write handlers: only loaded when the person picks a setting from a menu.
import {
  accessModeConfig,
  createWorktreeValue,
  launchCatalogScopeKey,
  modelIdForBackend,
  normalizeBackendProviderId,
  selectConfiguredModel,
  type AccessMode,
  type AgentRef,
  type BackendProviderId,
  type KernelLaunch,
  type Navigator,
  type ProfileField,
  type PromptAgentConfiguration,
} from "@chariox/terminal-domain"
import { reportUiError } from "./ui-error.js"
import type { AgentMenuField } from "./agent-settings.js"

const baseCatalogOf = (launch: KernelLaunch, workerKernelId?: string) =>
  workerKernelId
    ? launch.accountCatalogs?.[launchCatalogScopeKey({ provider: "", account: "", workerKernelId })] ?? null
    : launch.catalog

/** A setting written the way the menu writes it: it shows at once and the kernel's answer settles it (UI-OPTIMISTIC-01). */
function applyAgentSetting(navigator: Navigator, agent: AgentRef, field: ProfileField, value: string): Promise<void> {
  if (field === "worktree") return navigator.prompts.setWorktree(agent, value === createWorktreeValue ? { kind: "create" } : { kind: "existing", path: value })
  if (field === "mode" || field === "permissions") return navigator.prompts.setConfiguration(agent, field === "mode" ? value as "build" | "plan" : undefined, field === "permissions" ? value as "required" | "yolo" : undefined)
  return navigator.prompts.updateProfile(agent, field === "provider" ? { provider: value } : field === "account" ? { accountProfile: value } : field === "model" ? { model: value } : { effort: value })
}

export async function writeAgentField(navigator: Navigator, agent: AgentRef, field: AgentMenuField, value: string): Promise<void> {
  try {
    if (field === "access") {
      const next = accessModeConfig(value as AccessMode)
      await navigator.prompts.setConfiguration(agent, next.mode, next.permission)
    } else {
      await applyAgentSetting(navigator, agent, field, value)
    }
  } catch (error) { reportUiError("agent-settings.write", error) }
}

export async function writeAgentModel(
  navigator: Navigator,
  agent: AgentRef,
  config: PromptAgentConfiguration,
  choice: { readonly provider: BackendProviderId; readonly model: string; readonly catalogId: string },
): Promise<void> {
  const sameProvider = normalizeBackendProviderId(choice.provider) === normalizeBackendProviderId(config.provider)
  if (sameProvider && (choice.model === config.model || choice.catalogId === config.model)) return
  try {
    await navigator.prompts.updateProfile(agent, sameProvider ? { model: choice.model } : { provider: choice.provider, model: choice.model })
  } catch (error) { reportUiError("agent-settings.write", error) }
}

export async function writeAgentExecutionMode(
  navigator: Navigator,
  agent: AgentRef,
  launch: KernelLaunch,
  config: PromptAgentConfiguration,
  provider: BackendProviderId,
): Promise<void> {
  if (normalizeBackendProviderId(provider) === normalizeBackendProviderId(config.provider)) return
  const scoped = config.accountProfile
    ? launch.accountCatalogs?.[launchCatalogScopeKey({ provider, account: config.accountProfile, workerKernelId: config.workerKernelId })]?.catalog ?? null
    : null
  const targetCatalog = scoped ?? baseCatalogOf(launch, config.workerKernelId)?.catalog ?? null
  const matched = config.model ? selectConfiguredModel(targetCatalog, modelIdForBackend(config.model, config.provider), provider) : null
  const nextModel = matched ? modelIdForBackend(matched.id, provider) : (!targetCatalog ? config.model : undefined)
  try {
    await navigator.prompts.updateProfile(agent, { provider, ...(nextModel ? { model: nextModel } : {}) })
  } catch (error) { reportUiError("agent-settings.write", error) }
}

export async function writeAgentServiceTier(navigator: Navigator, agent: AgentRef, tierId: string): Promise<void> {
  try {
    await navigator.prompts.updateProfile(agent, { serviceTier: tierId })
  } catch (error) { reportUiError("agent-settings.write", error) }
}
