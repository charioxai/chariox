// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Deferred agent-setting write handlers: only loaded when the person picks a setting from a menu.
import {
  accessModeConfig,
  createWorktreeValue,
  normalizeBackendProviderId,
  type AccessMode,
  type AgentRef,
  type BackendProviderId,
  type Navigator,
  type ProfileField,
  type PromptAgentConfiguration,
} from "@chariox/terminal-domain"
import { reportUiError } from "./ui-error.js"
import type { AgentMenuField } from "./agent-settings.js"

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

export async function writeAgentServiceTier(navigator: Navigator, agent: AgentRef, tierId: string): Promise<void> {
  try {
    await navigator.prompts.updateProfile(agent, { serviceTier: tierId })
  } catch (error) { reportUiError("agent-settings.write", error) }
}
