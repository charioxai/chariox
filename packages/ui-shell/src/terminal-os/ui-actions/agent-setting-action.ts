// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The catalogue's `agent.setting` handler: loaded lazily with the UI surface chunk, never in the first load.
import {
  agentMoveChoices,
  cancelMoveChoice,
  createWorktreeValue,
  launchOf,
  profileChoices,
  retryMoveChoice,
  type AgentRef,
  type KernelId,
  type Navigator,
  type PendingSettingField,
  type ProfileField,
} from "@chariox/terminal-domain"

export type AgentSettingField = ProfileField | "machine"
export type AgentSettingResult =
  | { readonly set: true; readonly label: string; readonly afterTurn: boolean }
  | { readonly set: false; readonly choices: readonly string[] }

const pendingField = (field: Exclude<ProfileField, "worktree">): PendingSettingField =>
  field === "account" ? "accountProfile" : field === "permissions" ? "permission" : field

function applyAgentSetting(navigator: Navigator, agent: AgentRef, field: ProfileField, value: string): Promise<void> {
  if (field === "worktree") return navigator.prompts.setWorktree(agent, value === createWorktreeValue ? { kind: "create" } : { kind: "existing", path: value })
  if (field === "mode" || field === "permissions") return navigator.prompts.setConfiguration(agent, field === "mode" ? value as "build" | "plan" : undefined, field === "permissions" ? value as "required" | "yolo" : undefined)
  return navigator.prompts.updateProfile(agent, field === "provider" ? { provider: value } : field === "account" ? { accountProfile: value } : field === "model" ? { model: value } : { effort: value })
}

function launchCatalogRead(navigator: Navigator, kernelId: AgentRef["kernelId"]): Promise<void> {
  if (launchOf(navigator.launch.get(), kernelId).catalog) return Promise.resolve()
  return new Promise(resolve => {
    const done = () => { clearTimeout(timer); stop(); resolve() }
    const stop = navigator.launch.subscribe(() => { if (launchOf(navigator.launch.get(), kernelId).catalog) done() })
    const timer = setTimeout(done, 10_000)
  })
}

/** The catalogue's `agent.setting`: a choice the menu offers (by value or label, from the catalog the menu reads), written as the menu writes it. */
export async function setAgentSetting(navigator: Navigator, agent: AgentRef, field: AgentSettingField, wanted: string): Promise<AgentSettingResult> {
  const config = navigator.prompts.withPendingSettings(agent, await navigator.prompts.configuration(agent))
  const wantedName = wanted.trim().toLowerCase()
  if (field === "machine") {
    const kernels = navigator.kernels.get()
    const homeName = kernels.byId[agent.kernelId]?.name ?? agent.kernelId
    const move = config.move ?? null
    const kernelChoices = agentMoveChoices({ kernels, homeKernelId: agent.kernelId, homeName, executesOn: config.workerKernelId ?? null, provider: config.provider ?? null, move })
    const choice = kernelChoices.choices.find(each => each.value === wanted) ?? kernelChoices.choices.find(each => each.label.trim().toLowerCase() === wantedName)
    if (!choice) return { set: false, choices: kernelChoices.choices.map(each => each.label === each.value ? each.value : `${each.value} (${each.label})`) }
    if (choice.value === cancelMoveChoice) await navigator.prompts.cancelMove(agent)
    else if (choice.value !== kernelChoices.selected) {
      const destination = choice.value === retryMoveChoice ? move?.destination ?? null : choice.value === agent.kernelId ? null : choice.value as KernelId
      await navigator.prompts.moveAgent(agent, destination)
    }
    return { set: true, label: choice.label, afterTurn: false }
  }
  navigator.warmLaunch(agent.kernelId, { provider: config.provider === "default" ? "" : config.provider, account: config.accountProfile, ...(config.workerKernelId ? { workerKernelId: config.workerKernelId } : {}) }, config.workspaceId)
  if (field !== "mode" && field !== "permissions") await launchCatalogRead(navigator, agent.kernelId)
  const choices = profileChoices(launchOf(navigator.launch.get(), agent.kernelId), config, field)
  const choice = choices.find(each => each.value === wanted) ?? choices.find(each => each.label.trim().toLowerCase() === wantedName)
  if (!choice) return { set: false, choices: choices.map(each => each.label === each.value ? each.value : `${each.value} (${each.label})`) }
  await applyAgentSetting(navigator, agent, field, choice.value)
  return { set: true, label: choice.label, afterTurn: field === "worktree" ? false : navigator.prompts.appliesAfterTurn(agent, pendingField(field)) }
}
