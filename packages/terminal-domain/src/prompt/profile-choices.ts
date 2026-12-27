// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { providerCatalogBackendOptions, providerFamilyId, providerFamilyName, isAlternateBackendProvider, formatBackendProviderLabel, formatModelServiceGroupLabel, modelOptionServiceLabel, normalizeBackendProviderId, catalogModelOptions, catalogModelDisplayLabel, modelIdForBackend, modelDisplayName, modelServiceTiers, providerHostsThirdPartyModels, type BackendProviderId, type ProviderModelServiceTier } from "../launch/provider-catalog.js"
import { providerAccountOptionLabel, providerAccountProfilesForProvider } from "../launch/account-options.js"
import { launchCatalogScopeKey } from "../launch/launch-data.js"
import { createWorktreeValue } from "../launch/new-room-form.js"
import type { KernelLaunch } from "../navigator/launch-store.js"
import type { PromptAgentConfiguration } from "./prompt-service.js"

export type ProfileField = "provider" | "account" | "model" | "effort" | "mode" | "permissions" | "worktree"
export interface ProfileChoice { readonly value: string; readonly label: string }
export interface ProfileSelection { readonly provider?: string; readonly accountProfile?: string; readonly model?: string; readonly effort?: string; readonly serviceTier?: string }
export interface ProviderModelChoice {
  readonly key: string
  readonly provider: BackendProviderId
  readonly providerLabel: string
  /** Upstream service id when a backend hosts multiple services (e.g. `openai`, `opencode`, `opencode-go`). */
  readonly serviceId?: string
  /** Human-readable upstream service label (e.g. `OpenAI`, `OpenCode Zen`, `OpenCode Go`). */
  readonly serviceLabel?: string
  /** Stable grouping key for the model picker (`provider` or `provider:serviceId`). */
  readonly groupKey: string
  /** Section heading shown for this choice's group (e.g. `Codex`, `OpenCode Zen`, `OpenCode · OpenAI`). */
  readonly groupLabel: string
  /** Value submitted to the kernel for this provider (e.g. `gpt-0.2-example` for codex, `opencode-go/...` for opencode). */
  readonly model: string
  /** Full catalog model id (`provider/model`). */
  readonly catalogId: string
  readonly label: string
  readonly searchText: string
}

/** The catalog of the agent's account on its execution kernel; the kernel's default catalog until that account's own is read. */
function accountCatalog(launch: KernelLaunch, agent: PromptAgentConfiguration) {
  const scope = launchCatalogScopeKey({ provider: agent.provider, account: agent.accountProfile, ...(agent.workerKernelId ? { workerKernelId: agent.workerKernelId } : {}) })
  return launch.accountCatalogs?.[scope] ?? (agent.workerKernelId ? null : launch.catalog)
}

/** Whether the model catalog for this provider/account scope has finished loading (as opposed to still pending). */
export function hasLoadedProfileCatalog(
  launch: KernelLaunch,
  agent: Pick<PromptAgentConfiguration, "provider" | "accountProfile" | "workerKernelId">,
): boolean {
  const worker = agent.workerKernelId ? { workerKernelId: agent.workerKernelId } : {}
  const exactKey = launchCatalogScopeKey({ provider: agent.provider, account: agent.accountProfile, ...worker })
  if (launch.accountCatalogs?.[exactKey] || launch.accountCatalogProblems?.[exactKey]) return true
  const normalized = normalizeBackendProviderId(agent.provider)
  if (normalized !== agent.provider) {
    const normalizedKey = launchCatalogScopeKey({ provider: normalized, account: agent.accountProfile, ...worker })
    if (launch.accountCatalogs?.[normalizedKey] || launch.accountCatalogProblems?.[normalizedKey]) return true
  }
  if (agent.workerKernelId) return false
  if (agent.accountProfile && agent.accountProfile !== "default") return false
  return launch.catalog !== null
}

function baseCatalog(launch: KernelLaunch, workerKernelId?: string) {
  return workerKernelId
    ? launch.accountCatalogs?.[launchCatalogScopeKey({ provider: "", account: "", workerKernelId })] ?? null
    : launch.catalog
}

function scopedAccountCatalog(
  launch: KernelLaunch,
  current: { readonly provider: string; readonly accountProfile?: string; readonly workerKernelId?: string },
) {
  if (!current.accountProfile) return null
  const worker = current.workerKernelId ? { workerKernelId: current.workerKernelId } : {}
  const exact = launch.accountCatalogs?.[launchCatalogScopeKey({ provider: current.provider, account: current.accountProfile, ...worker })]
  if (exact) return exact
  const normalized = normalizeBackendProviderId(current.provider)
  if (normalized !== current.provider) {
    return launch.accountCatalogs?.[launchCatalogScopeKey({ provider: normalized, account: current.accountProfile, ...worker })] ?? null
  }
  return null
}

function providerChoiceLabel(providerId: string): string {
  const family = providerFamilyName(providerId)
  return family !== providerId ? family : formatBackendProviderLabel(providerId)
}

function parseModelOrderKey(label: string): { readonly family: string; readonly version: readonly number[]; readonly suffix: string } | null {
  const match = /^([^\d]*?)(\d+(?:\.\d+)*)(.*)$/.exec(label.trim())
  if (!match) return null
  const family = match[1]!.replace(/[-_\s]+$/g, "").trim().toLowerCase()
  const version = match[2]!.split(".").map(Number)
  const suffix = match[3]!.replace(/^[-_\s]+/g, "").trim().toLowerCase()
  return { family, version, suffix }
}

/** Order models alphabetically by family, newest version first within each family (e.g. Fable 5.1 before Fable 5). */
function compareModelLabelsNewestFirst(left: string, right: string): number {
  const a = parseModelOrderKey(left)
  const b = parseModelOrderKey(right)
  if (a && b) {
    const familyDiff = a.family.localeCompare(b.family)
    if (familyDiff !== 0) return familyDiff
    const len = Math.max(a.version.length, b.version.length)
    for (let i = 0; i < len; i += 1) {
      const diff = (b.version[i] ?? 0) - (a.version[i] ?? 0)
      if (diff !== 0) return diff
    }
    const suffixDiff = a.suffix.localeCompare(b.suffix)
    if (suffixDiff !== 0) return suffixDiff
  }
  return left.localeCompare(right)
}

/** Combined list of models across connected provider families (one active backend per family so alternate execution modes never mix into the model picker). */
export function providerModelChoices(
  launch: KernelLaunch,
  current: { readonly provider: string; readonly accountProfile?: string; readonly model?: string; readonly workerKernelId?: string },
): readonly ProviderModelChoice[] {
  const base = baseCatalog(launch, current.workerKernelId)
  const allProviders = base ? providerCatalogBackendOptions(base.catalog) : []
  const currentBackend = normalizeBackendProviderId(current.provider)
  const currentFamily = providerFamilyId(currentBackend)
  // Pick at most one backend per provider family: preserve the agent's active backend for its own family
  // and offer only the default (non-alternate) backend for every other family. Switching execution mode
  // (e.g. Standard vs Headless) lives in its own explicit control, never as a silent model-picker flip.
  const providers: BackendProviderId[] = []
  const seenFamilies = new Set<string>()
  const offeredSet = new Set(allProviders)
  for (const provider of allProviders) {
    const family = providerFamilyId(provider) ?? provider
    if (seenFamilies.has(family)) continue
    seenFamilies.add(family)
    if (currentFamily && family === currentFamily) {
      if (offeredSet.has(currentBackend)) {
        providers.push(currentBackend)
      } else if (!isAlternateBackendProvider(currentBackend) && !isAlternateBackendProvider(provider)) {
        providers.push(provider)
      }
    } else if (!isAlternateBackendProvider(provider)) {
      providers.push(provider)
    }
  }
  const activeScope = scopedAccountCatalog(launch, current)
  const out: ProviderModelChoice[] = []
  for (const provider of providers) {
    const providerCatalog = (provider === currentBackend && activeScope ? activeScope.catalog : base?.catalog) ?? null
    const providerLabel = providerChoiceLabel(provider)
    const providerOut: ProviderModelChoice[] = []
    for (const option of catalogModelOptions(providerCatalog, provider)) {
      const model = modelIdForBackend(option.id, provider)
      const label = catalogModelDisplayLabel(option.label, model, provider)
      const serviceLabel = modelOptionServiceLabel(option, provider)
      const serviceId = serviceLabel ? option.providerId : undefined
      const groupKey = serviceId ? `${provider}:${serviceId}` : provider
      const groupLabel = serviceLabel ? formatModelServiceGroupLabel(providerLabel, serviceLabel) : providerLabel
      providerOut.push({
        key: `${provider}:${model}`,
        provider,
        providerLabel,
        ...(serviceId ? { serviceId, serviceLabel } : {}),
        groupKey,
        groupLabel,
        model,
        catalogId: option.id,
        label,
        searchText: `${providerLabel} ${provider} ${groupLabel} ${serviceLabel ?? ""} ${serviceId ?? ""} ${label} ${option.label} ${model} ${option.id}`.toLowerCase(),
      })
    }
    providerOut.sort((left, right) => left.groupLabel.localeCompare(right.groupLabel) || compareModelLabelsNewestFirst(left.label, right.label))
    out.push(...providerOut)
  }
  if (!out.length && current.provider && current.model && current.provider !== "default") {
    const provider = normalizeBackendProviderId(current.provider)
    const providerLabel = providerChoiceLabel(current.provider)
    const label = modelDisplayName(current.model)
    const slash = providerHostsThirdPartyModels(provider) ? current.model.indexOf("/") : -1
    const serviceId = slash > 0 ? current.model.slice(0, slash) : undefined
    const serviceLabel = serviceId
    const groupKey = serviceId ? `${provider}:${serviceId}` : provider
    const groupLabel = serviceLabel ? formatModelServiceGroupLabel(providerLabel, serviceLabel) : providerLabel
    out.push({
      key: `${provider}:${current.model}`,
      provider,
      providerLabel,
      ...(serviceId ? { serviceId, serviceLabel } : {}),
      groupKey,
      groupLabel,
      model: current.model,
      catalogId: current.model,
      label,
      searchText: `${providerLabel} ${current.provider} ${groupLabel} ${serviceLabel ?? ""} ${label} ${current.model}`.toLowerCase(),
    })
  }
  return out
}

const emptyChoices: readonly ProfileChoice[] = []
const modeChoices: readonly ProfileChoice[] = [
  { value: "build", label: "build" },
  { value: "plan", label: "plan" },
]
const permissionChoices: readonly ProfileChoice[] = [
  { value: "required", label: "Ask first" },
  { value: "yolo", label: "Full access" },
]

/** Speed / service tiers advertised by the catalog for the agent's current provider and model. */
export function serviceTierChoices(
  launch: KernelLaunch,
  current: { readonly provider: string; readonly accountProfile?: string; readonly model: string; readonly workerKernelId?: string },
): readonly ProviderModelServiceTier[] {
  const scope = scopedAccountCatalog(launch, current)
  const catalog = scope ?? baseCatalog(launch, current.workerKernelId)
  const models = catalogModelOptions(catalog?.catalog ?? null, normalizeBackendProviderId(current.provider))
  let model: (typeof models)[number] | undefined
  for (let i = 0; i < models.length; i += 1) {
    const item = models[i]!
    if (item.id === current.model || modelIdForBackend(item.id, current.provider) === current.model) {
      model = item
      break
    }
  }
  return modelServiceTiers(model)
}

/** All choosers project the shared catalog; opening a menu never reads the kernel. */
export function profileChoices(launch: KernelLaunch, agent: PromptAgentConfiguration, field: ProfileField): readonly ProfileChoice[] {
  if (field === "mode") return modeChoices
  if (field === "permissions") return permissionChoices
  if (field === "worktree") {
    const worktrees = launch.workspaceWorktrees?.[agent.workspaceId ?? ""] ?? (launch.worktrees?.workspaceId === agent.workspaceId ? launch.worktrees : null)
    // As in New Room: a repository's worktrees, then a new one.
    if (worktrees) {
      if (worktrees.list.length === 0) return emptyChoices
      const out = new Array<ProfileChoice>(worktrees.list.length + 1)
      for (let i = 0; i < worktrees.list.length; i += 1) {
        const worktree = worktrees.list[i]!
        out[i] = { value: worktree.path, label: worktree.label || worktree.branch || worktree.path }
      }
      out[worktrees.list.length] = { value: createWorktreeValue, label: "Create new worktree" }
      return out
    }
    return agent.worktree ? [{ value: agent.worktree, label: agent.worktree }] : emptyChoices
  }
  const catalog = accountCatalog(launch, agent)
  if (field === "provider") {
    const providers = agent.workerKernelId ? launch.accountCatalogs?.[launchCatalogScopeKey({ provider: "", account: "", workerKernelId: agent.workerKernelId })] : launch.catalog
    if (!providers) return [{ value: agent.provider, label: formatBackendProviderLabel(agent.provider) }]
    const options = providerCatalogBackendOptions(providers.catalog)
    const out = new Array<ProfileChoice>(options.length)
    for (let i = 0; i < options.length; i += 1) {
      const value = options[i]!
      out[i] = { value, label: formatBackendProviderLabel(value) }
    }
    return out
  }
  if (field === "account") {
    const accounts = providerAccountProfilesForProvider(agent.provider, catalog?.accounts ?? undefined)
    if (accounts.length === 0) return [{ value: agent.accountProfile, label: agent.accountProfile }]
    const nowMs = Date.now()
    const out = new Array<ProfileChoice>(accounts.length)
    for (let i = 0; i < accounts.length; i += 1) {
      const profile = accounts[i]!
      out[i] = { value: profile.profile_id, label: providerAccountOptionLabel(profile, nowMs, agent.model) || profile.profile_id }
    }
    return out
  }
  const models = catalogModelOptions(catalog?.catalog ?? null, normalizeBackendProviderId(agent.provider))
  if (field === "model") {
    if (models.length === 0) return [{ value: agent.model, label: agent.model ? modelDisplayName(agent.model) : agent.model }]
    let multiService = false
    if (providerHostsThirdPartyModels(agent.provider) && models.length > 1) {
      const firstProviderId = models[0]!.providerId
      for (let i = 1; i < models.length; i += 1) {
        if (models[i]!.providerId !== firstProviderId) {
          multiService = true
          break
        }
      }
    }
    const out = new Array<ProfileChoice>(models.length)
    for (let i = 0; i < models.length; i += 1) {
      const model = models[i]!
      const id = modelIdForBackend(model.id, agent.provider)
      const display = catalogModelDisplayLabel(model.label, id, agent.provider)
      const service = multiService ? modelOptionServiceLabel(model, agent.provider) : undefined
      out[i] = { value: id, label: service ? `${display} · ${service}` : display }
    }
    return out
  }
  let matched: (typeof models)[number] | undefined
  for (let i = 0; i < models.length; i += 1) {
    const item = models[i]!
    if (modelIdForBackend(item.id, agent.provider) === agent.model) {
      matched = item
      break
    }
  }
  const variants = matched?.variants
  if (variants) {
    if (variants.length === 0) return emptyChoices
    const out = new Array<ProfileChoice>(variants.length)
    for (let i = 0; i < variants.length; i += 1) {
      const value = variants[i]!
      out[i] = { value, label: value }
    }
    return out
  }
  return agent.effort ? [{ value: agent.effort, label: agent.effort }] : emptyChoices
}
