// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The prototype's agent settings and their choosers, shared by the pane and Prompt bar; their menu rows load with the menus (agent-setting-rows.tsx).
import { memo, useEffect, useRef, useState, useSyncExternalStore } from "react"
import { accessModeChoices, accessModeConfig, accessModeLabel, accessModeOf, AgentLeftRoom, createWorktreeValue, formatBackendProviderLabel, formatServiceTierLabel, isKernelAwayMessage, kernelEntrySupportsServiceTier, launchCatalogScopeKey, launchOf, modelDisplayName, modelIdForBackend, normalizeBackendProviderId, profileChoices, providerAccountOptionLabel, providerAccountProfilesForProvider, recognizedBackendProviderId, selectConfiguredModel, serviceTierChoices, type AccessMode, type AgentRef, type BackendProviderId, type KernelLaunch, type Navigator, type ProfileField, type PromptAgentConfiguration, type PendingSettingField } from "@chariox/terminal-domain"
import { ModelChooser, OptionChooser, SettingRefusalNotice, VariantChooser } from "./lazy-surfaces.js"
import type { SettingRefusalEntry } from "./setting-refusal.js"
import { pointerAim } from "./submenu-aim.js"
import { submenuParents } from "./use-choice-menu.js"
import { Icon } from "./icon.js"
import { reportBackgroundReadError, reportUiError } from "./ui-error.js"
import { pollDone, pollWhileVisible } from "./visible-poll.js"
import { useProviderRegistry } from "./use-provider-registry.js"

export const promptProfileFields = ["model", "account", "effort", "access"] as const
const promptDefaultProfileFields = ["model", "access"] as const
export const accessModeIcon = (access: AccessMode): string => access === "yolo" ? "unlock" : access === "plan" ? "plan" : "lock"
export const renderAccessChoice = (choice: { readonly value: string; readonly label: string }) => <><Icon name={accessModeIcon(choice.value as AccessMode)} />{choice.label}</>
export type AgentMenuField = ProfileField | "access"
export const settingLabels: Record<AgentMenuField, string> = { provider: "Provider", account: "Account", model: "Model", effort: "Variant", mode: "Mode", permissions: "Permissions", access: "Mode", worktree: "Worktree" }
export type SettingField = "provider" | "model" | "effort" | "mode" | "permissions"
export type ShownSettings = Pick<PromptAgentConfiguration, "provider" | "model" | "effort" | "serviceTier" | "mode" | "permission">
/** What the kernel reported of a sub-agent: provider and model always, the rest only when known. */
export type ReportedSettings = Pick<ShownSettings, "provider" | "model"> & Partial<Pick<ShownSettings, "effort" | "serviceTier" | "mode" | "permission">>
export const hasNamedProvider = (provider: string): boolean => recognizedBackendProviderId(provider) !== null
const baseCatalogOf = (launch: KernelLaunch, workerKernelId?: string) =>
  workerKernelId
    ? launch.accountCatalogs?.[launchCatalogScopeKey({ provider: "", account: "", workerKernelId })] ?? null
    : launch.catalog
const effortCatalogOf = (launch: KernelLaunch, config: PromptAgentConfiguration) =>
  launch.accountCatalogs?.[launchCatalogScopeKey({ provider: config.provider, account: config.accountProfile, ...(config.workerKernelId ? { workerKernelId: config.workerKernelId } : {}) })]
  ?? (config.workerKernelId ? null : launch.catalog)
export function applicablePromptFields(config: PromptAgentConfiguration, launch: KernelLaunch, supportsServiceTier: boolean): readonly AgentMenuField[] {
  if (!hasNamedProvider(config.provider)) return ["model", "access"]
  const catalogLoaded = Boolean(effortCatalogOf(launch, config))
  const hasEffort = Boolean(config.effort)
    || Boolean(config.serviceTier && config.serviceTier !== "standard")
    || !catalogLoaded
    || profileChoices(launch, config, "effort").length > 0
    || (supportsServiceTier && serviceTierChoices(launch, config).length > 0)
  return hasEffort ? promptProfileFields : ["model", "account", "access"]
}
export function substitutesApplicable(config: PromptAgentConfiguration, launch: KernelLaunch): boolean {
  if (!hasNamedProvider(config.provider)) return false
  if (config.substitutes?.length) return true
  const catalog = baseCatalogOf(launch, config.workerKernelId)
  return !catalog || catalog.catalog.connected.length > 0
}
/** What a row shows for a setting; the model is its display name. */
export const settingValue = (config: ShownSettings, field: SettingField): string => field === "model" ? (hasNamedProvider(config.provider) && config.model ? modelDisplayName(config.model) : formatBackendProviderLabel(config.provider)) : field === "permissions" ? config.permission === "yolo" ? "Full access" : "Ask first" : field === "effort" ? config.effort || "Default" : config[field]
export const profileValue = (config: PromptAgentConfiguration, field: AgentMenuField): string => field === "account" ? config.accountProfile : field === "worktree" ? config.worktree : field === "access" ? accessModeLabel(accessModeOf(config.mode, config.permission)) : settingValue(config, field)

/** A setting written the way the menu writes it: it shows at once and the kernel's answer settles it (UI-OPTIMISTIC-01). */
function applyAgentSetting(navigator: Navigator, agent: AgentRef, field: ProfileField, value: string): Promise<void> {
  if (field === "worktree") return navigator.prompts.setWorktree(agent, value === createWorktreeValue ? { kind: "create" } : { kind: "existing", path: value })
  if (field === "mode" || field === "permissions") return navigator.prompts.setConfiguration(agent, field === "mode" ? value as "build" | "plan" : undefined, field === "permissions" ? value as "required" | "yolo" : undefined)
  return navigator.prompts.updateProfile(agent, field === "provider" ? { provider: value } : field === "account" ? { accountProfile: value } : field === "model" ? { model: value } : { effort: value })
}

const pendingField = (field: Exclude<ProfileField, "worktree">): PendingSettingField => field === "account" ? "accountProfile" : field === "permissions" ? "permission" : field

/** `given` is a configuration the caller already holds (a sub-agent's, from the kernel's tree): it is shown as it is and nothing is read. */
export function useAgentSettings(navigator: Navigator, agent: AgentRef, enabled = true, given?: PromptAgentConfiguration) {
  useProviderRegistry()
  const [readFailed, setReadFailed] = useState(false)
  const [resolved, setResolved] = useState<{ readonly key: string; readonly config: PromptAgentConfiguration } | null>(null)
  const key = JSON.stringify([agent.kernelId, agent.sessionId, agent.agentId])
  const launch = useSyncExternalStore(
    navigator.launch.subscribe,
    () => launchOf(navigator.launch.get(), agent.kernelId),
  )
  const supportsServiceTier = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => kernelEntrySupportsServiceTier(navigator.kernels.get().byId[agent.kernelId]),
  )
  const agentKey = JSON.stringify([agent.sessionId, agent.agentId])
  const reported = given ?? (enabled ? navigator.prompts.configurationSnapshot(agent) ?? launch.agentConfigurations?.[agentKey] ?? (resolved?.key === key ? resolved.config : null) : null)
  // A setting the person chose shows at once, here and in every other view of this agent, until the kernel's answer settles it (UI-OPTIMISTIC-01).
  useSyncExternalStore(navigator.prompts.pendingSettings.subscribe, () => navigator.prompts.pendingSettings.get().get?.(key))
  useSyncExternalStore(navigator.prompts.afterTurn.subscribe, () => navigator.prompts.afterTurn.get().get?.(key))
  const config = reported && !given ? navigator.prompts.withPendingSettings(agent, reported) : reported
  const revision = useSyncExternalStore(
    navigator.prompts.configurationChanges.subscribe,
    () => {
      const current = navigator.prompts.configurationChanges.get()
      return current?.kernelId === agent.kernelId && current.sessionId === agent.sessionId && (!current.agentId || current.agentId === agent.agentId) ? current : null
    },
  )
  useEffect(() => { if (enabled) navigator.warmLaunch(agent.kernelId) }, [navigator, agent.kernelId, enabled])
  const [open, setOpen] = useState<{ readonly field: AgentMenuField; readonly anchor: HTMLElement; readonly focus: boolean; readonly unifiedModel?: boolean } | null>(null)
  const reads = useRef(0)
  const leaving = useRef<ReturnType<typeof setTimeout> | null>(null)
  const cancelClose = () => { if (leaving.current !== null) { clearTimeout(leaving.current); leaving.current = null } }
  // While choices are open, a pointer on its way into them may cross other rows: what those rows would do waits until it stops aiming.
  const aim = useRef<ReturnType<typeof pointerAim> | null>(null)
  const afterAim = (anchor: HTMLElement, work: () => void) => {
    cancelClose()
    if (!aim.current?.aiming(anchor.ownerDocument.querySelector(".agent-option-submenu"))) { work(); return }
    leaving.current = setTimeout(() => { leaving.current = null; afterAim(anchor, work) }, 100)
  }
  useEffect(() => {
    setOpen(null); setReadFailed(false)
    return () => { cancelClose() }
  }, [navigator, agent.kernelId, agent.sessionId, agent.agentId])
  useEffect(() => {
    if (!enabled) return
    const request = ++reads.current
    let attempts = 0
    // A failed background read leaves the last known configuration visible and is read again with growing pauses, only while the tab is shown.
    const stop = pollWhileVisible(async () => {
      const force = revision !== null || attempts++ > 0
      try {
        const value = await navigator.prompts.configuration(agent, force)
        if (request === reads.current) { setResolved({ key, config: value }); setReadFailed(false) }
        return pollDone
      } catch (error) {
        if (request !== reads.current) return pollDone
        setReadFailed(true)
        if (error instanceof AgentLeftRoom) return pollDone
        if (!isKernelAwayMessage(error instanceof Error ? error.message : String(error))) reportBackgroundReadError("agent-settings.read", error)
        throw error
      }
    }, { intervalMs: 5000 })
    return () => { reads.current++; stop() }
  }, [navigator, agent.kernelId, agent.sessionId, agent.agentId, revision, enabled])
  useEffect(() => {
    if (!enabled || !config) return
    if (config.workerKernelId) navigator.warmLaunch(agent.kernelId, { provider: "", account: "", workerKernelId: config.workerKernelId })
    navigator.warmLaunch(agent.kernelId, { provider: hasNamedProvider(config.provider) ? config.provider : "", account: config.accountProfile, ...(config.workerKernelId ? { workerKernelId: config.workerKernelId } : {}) }, config.workspaceId)
    navigator.rememberAgentConfiguration(agent, config)
  }, [navigator, agent.kernelId, agentKey, config, enabled])
  const aimDocument = open?.anchor.ownerDocument ?? null
  useEffect(() => {
    if (!aimDocument) return
    aim.current = pointerAim(aimDocument)
    return () => { aim.current?.stop(); aim.current = null }
  }, [aimDocument])
  const choices = config && open ? (open.field === "access" ? accessModeChoices : profileChoices(launch, config, open.field)) : []
  const chooseField = async (field: AgentMenuField, value: string) => {
    if (!config) return
    try {
      if (field === "access") {
        const next = accessModeConfig(value as AccessMode)
        await navigator.prompts.setConfiguration(agent, next.mode, next.permission)
      } else {
        await applyAgentSetting(navigator, agent, field, value)
      }
    } catch (error) { reportUiError("agent-settings.write", error) }
  }
  const choose = async (value: string) => {
    if (!open || !config) return
    const field = open.field
    // The choice shows at once and the choices close; the kernel's answer settles it, and a refusal is said in the agent's pane.
    setOpen(null)
    await chooseField(field, value)
  }
  const chooseModel = async (choice: { readonly provider: BackendProviderId; readonly model: string; readonly catalogId: string }) => {
    if (!config) return
    setOpen(null)
    const sameProvider = normalizeBackendProviderId(choice.provider) === normalizeBackendProviderId(config.provider)
    if (sameProvider && (choice.model === config.model || choice.catalogId === config.model)) return
    try {
      await navigator.prompts.updateProfile(agent, sameProvider ? { model: choice.model } : { provider: choice.provider, model: choice.model })
    } catch (error) { reportUiError("agent-settings.write", error) }
  }
  const chooseExecutionMode = async (provider: BackendProviderId) => {
    if (!config) return
    setOpen(null)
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
  const chooseServiceTier = async (tierId: string) => {
    if (!config) return
    setOpen(null)
    try {
      await navigator.prompts.updateProfile(agent, { serviceTier: tierId })
    } catch (error) { reportUiError("agent-settings.write", error) }
  }
  const label = (field: AgentMenuField): string | null => {
    if (!config) return null
    if (field === "model") return hasNamedProvider(config.provider) && config.model ? modelDisplayName(config.model) : formatBackendProviderLabel(config.provider)
    if (field === "effort") {
      const base = config.effort || ""
      const tier = config.serviceTier && config.serviceTier !== "standard" ? formatServiceTierLabel([], config.serviceTier) : ""
      if (base && tier) return `${base} · ${tier}`
      return base || tier || "Default"
    }
    if (field !== "account") return profileValue(config, field)
    const catalog = launch.catalog
    const profiles = providerAccountProfilesForProvider(config.provider, catalog?.accounts ?? undefined)
    const profile = profiles.find(profile => profile.profile_id === config.accountProfile) ?? (config.accountProfile === "default" ? profiles.find(profile => profile.is_default) : undefined)
    return (profile ? providerAccountOptionLabel(profile, Date.now(), config.model) : "") || (config.accountProfile === "default" ? "Default" : config.accountProfile)
  }
  const warm = (field: AgentMenuField) => {
    if (field === "worktree" && config?.workspaceId) {
      navigator.warmLaunch(agent.kernelId, undefined, config.workspaceId)
    } else if (field === "model" || field === "account" || field === "provider") {
      const workerKernelId = config?.workerKernelId
      const scope = field !== "provider" && config && hasNamedProvider(config.provider)
        ? { provider: config.provider, account: config.accountProfile, ...(workerKernelId ? { workerKernelId } : {}) }
        : workerKernelId ? { provider: "", account: "", workerKernelId } : undefined
      navigator.warmLaunch(agent.kernelId, scope, undefined, { refresh: true })
    }
  }
  // A setting taken while the agent's turn runs shows its new value and says it applies after this turn.
  const afterTurn = (field: AgentMenuField) => {
    if (given || field === "worktree") return false
    if (field === "access") return navigator.prompts.appliesAfterTurn(agent, "mode") || navigator.prompts.appliesAfterTurn(agent, "permission")
    if (field === "effort") return navigator.prompts.appliesAfterTurn(agent, "effort") || navigator.prompts.appliesAfterTurn(agent, "serviceTier")
    return navigator.prompts.appliesAfterTurn(agent, pendingField(field))
  }
  return { config, launch, supportsServiceTier, readFailed, label, afterTurn, open, choices, choose, chooseField, chooseModel, chooseExecutionMode, chooseServiceTier, warm, cancelClose,
    close: () => { cancelClose(); setOpen(null) },
    // The prototype's hover and click both open a row's choices; a second one on the open row leaves them open.
    show: (field: AgentMenuField, anchor: HTMLElement, focus: boolean, unifiedModel = false) => {
      const apply = () => {
        cancelClose()
        setOpen(previous => previous?.field === field && previous.anchor === anchor && previous.focus === focus ? previous : { field, anchor, focus: focus || (previous?.field === field && previous.anchor === anchor && previous.focus), ...(unifiedModel ? { unifiedModel: true } : {}) })
        if (open?.field !== field || open.anchor !== anchor) warm(field)
      }
      if (focus) apply()
      else afterAim(anchor, apply)
    },
    /** A hovered row without choices closes the open ones, unless the pointer is on its way into them. */
    closeOnHover: (row: HTMLElement) => afterAim(row, () => setOpen(null)),
    // Leaving the choices for anywhere but their own menu closes them after a beat, so crossing the gap keeps them.
    leave: (to: EventTarget | null, owner: Element | null) => {
      if (to instanceof Node && owner?.contains(to)) return
      cancelClose()
      leaving.current = setTimeout(() => { leaving.current = null; setOpen(null) }, 120)
    },
    toggle: (field: AgentMenuField, anchor: HTMLElement, unifiedModel = false) => {
      const opening = !(open?.field === field && open.anchor === anchor)
      setOpen(previous => previous?.field === field && previous.anchor === anchor ? null : { field, anchor, focus: true, ...(unifiedModel ? { unifiedModel: true } : {}) })
      if (opening) warm(field)
    } }
}
export type AgentSettings = ReturnType<typeof useAgentSettings>

export const AgentChoices = memo(function AgentChoices({ settings, hover = false }: { readonly settings: AgentSettings; readonly hover?: boolean }) {
  const open = settings.open
  if (!open || !settings.config) return null
  const owner = open.anchor.closest(submenuParents)
  const pointer = hover ? { onPointerEnter: settings.cancelClose, onPointerLeave: (to: EventTarget | null) => settings.leave(to, owner) } : {}
  if (open.field === "model" && open.unifiedModel) {
    return <ModelChooser {...pointer} takeFocus={open.focus} anchor={open.anchor} label="Choose model" launch={settings.launch} selectedProvider={settings.config.provider} selectedAccount={settings.config.accountProfile} selectedModel={settings.config.model} workerKernelId={settings.config.workerKernelId} onClose={settings.close} onChoose={choice => { void settings.chooseModel(choice) }} onChooseExecutionMode={provider => { void settings.chooseExecutionMode(provider) }} />
  }
  if (open.field === "effort") {
    return <VariantChooser {...pointer} takeFocus={open.focus} anchor={open.anchor} label="Choose variant" launch={settings.launch} provider={settings.config.provider} accountProfile={settings.config.accountProfile} model={settings.config.model} workerKernelId={settings.config.workerKernelId} variants={settings.choices} selectedVariant={settings.config.effort} selectedServiceTier={settings.config.serviceTier ?? ""} supportsServiceTier={settings.supportsServiceTier} onClose={settings.close} onChooseVariant={value => { void settings.choose(value) }} onChooseServiceTier={tierId => { void settings.chooseServiceTier(tierId) }} />
  }
  if (open.field === "access") {
    const selected = accessModeOf(settings.config.mode, settings.config.permission)
    return <OptionChooser {...pointer} takeFocus={open.focus} anchor={open.anchor} label="Choose mode" choices={accessModeChoices} selected={selected} renderLabel={renderAccessChoice} onClose={settings.close} onChoose={value => { void settings.choose(value) }} />
  }
  return <OptionChooser {...pointer} takeFocus={open.focus} anchor={open.anchor} label={`Choose ${settingLabels[open.field].toLowerCase()}`} choices={settings.choices} selected={settings.label(open.field) ?? ""} onClose={settings.close} onChoose={value => { void settings.choose(value) }} />
})

/** A setting the kernel did not take, said in the agent's pane in product words: the field is back on what the agent has. The kernel's sentence is in the log.
 * The words' code loads with the agent's first refusal. */
export const SettingRefusal = memo(function SettingRefusal({ navigator, agent }: { readonly navigator: Navigator; readonly agent: AgentRef }) {
  const refusal = useSyncExternalStore(
    navigator.prompts.settingRefusals.subscribe,
    () => {
      const refusals = navigator.prompts.settingRefusals.get()
      for (let i = 0; i < refusals.length; i++) {
        const row = refusals[i]!
        if (row.agent.kernelId === agent.kernelId && row.agent.sessionId === agent.sessionId && row.agent.agentId === agent.agentId) return row
      }
      return undefined
    },
  )
  if (!refusal) return null
  return <SettingRefusalNotice navigator={navigator} agent={agent} refusal={refusal} />
})
