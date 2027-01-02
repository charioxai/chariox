// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ProviderCatalog, ProviderInfo, ProviderModel, ProviderModelServiceTier } from "@chariox/kernel-transport/provider-types"
export type { ProviderCatalog, ProviderInfo, ProviderModel, ProviderModelServiceTier } from "@chariox/kernel-transport/provider-types"
import { setLaunchModelNormalizer } from "@chariox/kernel-transport/provider-requests"
// The provider catalog a kernel reports and the rules for what a launch offers from it: which
// providers are connected, which models each offers, and which model and variant stand when a
// choice is no longer in the catalog. Classic and the new UI read these rules from here.

export type CatalogModelOption = {
  readonly id: string
  readonly providerId: string
  readonly providerName: string
  readonly label: string
  readonly variants: readonly string[]
  readonly serviceTiers?: readonly ProviderModelServiceTier[]
  readonly defaultServiceTier?: string | null
}

/**
 * `""` means no provider has been selected yet: no configured `config.toml`
 * default and no explicit user pick. Callers must treat `""` as
 * "a session cannot be started" rather than silently substituting a provider.
 */
export type BackendProviderId = string

/** One sign-in method advertised by the kernel's provider table (`provider_commands`). */
export type ProviderLoginMethodEntry = {
  readonly value: string
  readonly label: string
  readonly vault_origin?: string
  readonly only_when_preferred?: boolean
}

/** One provider as the kernel lists it (its `provider_commands` entry); the web names no provider itself. */
export type ProviderRegistryEntry = {
  readonly id: string
  readonly display_name: string
  readonly backends: readonly { readonly id: string; readonly label: string }[]
  readonly hosts_third_party_models: boolean
  readonly login_methods?: readonly ProviderLoginMethodEntry[]
  readonly reports_usage_meters?: boolean
  /**
   * Absent for authoritative wire metadata from `provider_commands`. Set when derived from a
   * pre-registry kernel snapshot: `"catalog"` matched entries in `provider_catalog.all`, while
   * `"fallback"` had no catalog match yet and must never downgrade a richer entry.
   */
  readonly derived?: "catalog" | "fallback"
}

let providerRegistry: readonly ProviderRegistryEntry[] = []
let registryVersion = 0
const registryListeners = new Set<() => void>()

let defaultBackendById = new Map<string, string>()
let entryByIdOrBackend = new Map<string, ProviderRegistryEntry>()
let entryByBackend = new Map<string, ProviderRegistryEntry>()
let backendLabelById = new Map<string, string>()
let rankById = new Map<string, number>()
let thirdPartyIds = new Set<string>()
let thirdPartyBackends = new Set<string>()

function rebuildProviderIndex(): void {
  const nextDefaultBackend = new Map<string, string>()
  const nextByIdOrBackend = new Map<string, ProviderRegistryEntry>()
  const nextByBackend = new Map<string, ProviderRegistryEntry>()
  const nextBackendLabel = new Map<string, string>()
  const nextRank = new Map<string, number>()
  const nextThirdPartyIds = new Set<string>()
  const nextThirdParty = new Set<string>()
  for (let index = 0; index < providerRegistry.length; index += 1) {
    const entry = providerRegistry[index]!
    nextRank.set(entry.id, index)
    if (!nextByIdOrBackend.has(entry.id)) nextByIdOrBackend.set(entry.id, entry)
    if (entry.hosts_third_party_models) nextThirdPartyIds.add(entry.id)
    for (let b = 0; b < entry.backends.length; b += 1) {
      const backend = entry.backends[b]!
      const backendId = backend.id
      if (b === 0) nextDefaultBackend.set(entry.id, backendId)
      if (!nextByIdOrBackend.has(backendId)) nextByIdOrBackend.set(backendId, entry)
      if (!nextByBackend.has(backendId)) nextByBackend.set(backendId, entry)
      if (!nextBackendLabel.has(backendId)) nextBackendLabel.set(backendId, backend.label)
      if (entry.hosts_third_party_models) nextThirdParty.add(backendId)
    }
  }
  defaultBackendById = nextDefaultBackend
  entryByIdOrBackend = nextByIdOrBackend
  entryByBackend = nextByBackend
  backendLabelById = nextBackendLabel
  rankById = nextRank
  thirdPartyIds = nextThirdPartyIds
  thirdPartyBackends = nextThirdParty
}

function sameLoginMethods(
  left: readonly ProviderLoginMethodEntry[] | undefined,
  right: readonly ProviderLoginMethodEntry[] | undefined,
): boolean {
  const a = left ?? []
  const b = right ?? []
  if (a.length !== b.length) return false
  return a.every((item, index) =>
    item.value === b[index]!.value
    && item.label === b[index]!.label
    && item.vault_origin === b[index]!.vault_origin
    && Boolean(item.only_when_preferred) === Boolean(b[index]!.only_when_preferred),
  )
}

function sameProviderEntry(left: ProviderRegistryEntry, right: ProviderRegistryEntry): boolean {
  return left.id === right.id
    && left.display_name === right.display_name
    && left.hosts_third_party_models === right.hosts_third_party_models
    && left.reports_usage_meters === right.reports_usage_meters
    && left.derived === right.derived
    && sameLoginMethods(left.login_methods, right.login_methods)
    && left.backends.length === right.backends.length
    && left.backends.every((backend, backendIndex) => backend.id === right.backends[backendIndex]!.id && backend.label === right.backends[backendIndex]!.label)
}

function sameProviderRegistry(left: readonly ProviderRegistryEntry[], right: readonly ProviderRegistryEntry[]): boolean {
  if (left.length !== right.length) return false
  return left.every((entry, index) => sameProviderEntry(entry, right[index]!))
}

function shouldKeepExistingEntry(existing: ProviderRegistryEntry, incoming: ProviderRegistryEntry): boolean {
  if (existing.derived === undefined && incoming.derived !== undefined) return true
  if (existing.derived === "catalog" && incoming.derived === "fallback") return true
  return false
}

function notifyProviderRegistry(): void {
  registryVersion += 1
  if (registryListeners.size === 0) return
  if (registryListeners.size === 1) {
    for (const listener of registryListeners) { listener(); break }
    return
  }
  for (const listener of [...registryListeners]) listener()
}

/** Subscribe to changes in the kernel-advertised provider registry. */
export function subscribeProviderRegistry(listener: () => void): () => void {
  registryListeners.add(listener)
  return () => { registryListeners.delete(listener) }
}

/** Monotonic revision of the provider registry for reactive views. */
export function providerRegistryVersion(): number {
  return registryVersion
}

/** A kernel's list joins the one the web holds (a web session may read several kernels); the kernel's own order is kept. */
export function setProviderRegistry(entries: readonly ProviderRegistryEntry[]): void {
  const byId = new Map(providerRegistry.map((entry) => [entry.id, entry] as const))
  for (const entry of entries) {
    const existing = byId.get(entry.id)
    if (existing && shouldKeepExistingEntry(existing, entry)) continue
    if (existing && existing.derived === undefined && entry.derived === undefined) {
      byId.set(entry.id, {
        ...entry,
        ...(entry.login_methods !== undefined ? {} : existing.login_methods !== undefined ? { login_methods: existing.login_methods } : {}),
        ...(entry.reports_usage_meters !== undefined ? {} : existing.reports_usage_meters !== undefined ? { reports_usage_meters: existing.reports_usage_meters } : {}),
      })
      continue
    }
    byId.set(entry.id, entry)
  }
  const next = [...byId.values()].sort((left, right) => left.id.localeCompare(right.id))
  if (sameProviderRegistry(providerRegistry, next)) return
  providerRegistry = next
  rebuildProviderIndex()
  notifyProviderRegistry()
}

/** For tests: forget every provider the web has read. */
export function clearProviderRegistry(): void {
  if (providerRegistry.length === 0) return
  providerRegistry = []
  rebuildProviderIndex()
  notifyProviderRegistry()
}

/** The provider an id belongs to, naming it directly or through one of its backends, or null for an id no provider claims. */
export function providerFamilyId(providerId: string): string | null {
  const id = providerId.trim().toLowerCase()
  const canonical = canonicalCatalogBackendProviderId(id)
  return entryByIdOrBackend.get(canonical)?.id ?? entryByIdOrBackend.get(id)?.id ?? null
}

function fallbackProviderLabel(id: string): string {
  return id === "opencode" ? "OpenCode" : `${id.charAt(0).toUpperCase()}${id.slice(1)}`
}

function deriveProviderEntry(id: string, catalog: ProviderCatalog | null): ProviderRegistryEntry {
  const hostsThirdParty = id === "opencode"
  const catalogItems = catalog?.all ?? []
  const exact = catalogItems.find((item) => item.id === id)
  const displayName = hostsThirdParty ? "OpenCode" : exact?.name.trim() || fallbackProviderLabel(id)
  if (hostsThirdParty) {
    return { id, display_name: displayName, backends: [{ id, label: displayName }], hosts_third_party_models: true, derived: "catalog" }
  }
  if (exact) {
    return { id, display_name: displayName, backends: [{ id: exact.id, label: exact.name.trim() || displayName }], hosts_third_party_models: false, derived: "catalog" }
  }
  const prefixed = catalogItems
    .filter((item) => item.id.startsWith(`${id}-`))
    .sort((left, right) => left.id.length - right.id.length || left.id.localeCompare(right.id))
  if (prefixed.length > 0) {
    return {
      id,
      display_name: displayName,
      backends: prefixed.map((item) => ({ id: item.id, label: item.name.trim() || item.id })),
      hosts_third_party_models: false,
      derived: "catalog",
    }
  }
  return { id, display_name: displayName, backends: [{ id, label: displayName }], hosts_third_party_models: false, derived: "fallback" }
}

function readLoginMethods(raw: unknown): ProviderLoginMethodEntry[] | undefined {
  if (!Array.isArray(raw)) return undefined
  const parsed: ProviderLoginMethodEntry[] = []
  for (const item of raw) {
    if (!item || typeof item !== "object") continue
    const entry = item as { value?: unknown; label?: unknown; vault_origin?: unknown; only_when_preferred?: unknown }
    if (typeof entry.value !== "string" || !entry.value || typeof entry.label !== "string" || !entry.label) continue
    parsed.push({
      value: entry.value,
      label: entry.label,
      ...(typeof entry.vault_origin === "string" && entry.vault_origin ? { vault_origin: entry.vault_origin } : {}),
      ...(entry.only_when_preferred === true ? { only_when_preferred: true } : {}),
    })
  }
  return parsed.length > 0 ? parsed : undefined
}

/**
 * The providers in a snapshot's `provider_commands` section, or null when it names none readably.
 * Kernels before the provider-registry wire fields send `{ provider }` entries without `display_name`
 * or `backends`; those are derived from the same snapshot's `provider_catalog`.
 */
export function readProviderRegistry(section: unknown, catalog?: ProviderCatalog | null): ProviderRegistryEntry[] | null {
  if (typeof section !== "object" || section === null || Array.isArray(section)) return null
  const values = Object.values(section as Record<string, unknown>)
  const entries: ProviderRegistryEntry[] = []
  let hasRichMetadata = true
  for (const value of values) {
    const entry = value as {
      provider?: unknown
      display_name?: unknown
      backends?: unknown
      hosts_third_party_models?: unknown
      login_methods?: unknown
      reports_usage_meters?: unknown
    } | null
    if (!entry || typeof entry.provider !== "string" || typeof entry.display_name !== "string" || !Array.isArray(entry.backends)) {
      hasRichMetadata = false
      break
    }
    const backends = entry.backends.map((backend) => backend as { id?: unknown; label?: unknown })
    if (!backends.every((backend) => typeof backend.id === "string" && typeof backend.label === "string")) return null
    const loginMethods = readLoginMethods(entry.login_methods)
    entries.push({
      id: entry.provider,
      display_name: entry.display_name,
      backends: backends as { id: string; label: string }[],
      hosts_third_party_models: entry.hosts_third_party_models === true,
      ...(loginMethods ? { login_methods: loginMethods } : {}),
      ...(typeof entry.reports_usage_meters === "boolean" ? { reports_usage_meters: entry.reports_usage_meters } : {}),
    })
  }
  if (hasRichMetadata) return entries

  const derived: ProviderRegistryEntry[] = []
  for (const value of values) {
    const entry = value as { provider?: unknown; display_name?: unknown; backends?: unknown } | null
    if (!entry || typeof entry !== "object" || typeof entry.provider !== "string" || !entry.provider.trim()) return null
    if (entry.display_name !== undefined || entry.backends !== undefined) return null
    derived.push(deriveProviderEntry(entry.provider.trim(), catalog ?? null))
  }
  return derived
}

/** Refines earlier pre-registry derived entries when a later catalog delta brings prefixed or exact backend matches; never mutates authoritative wire entries. */
export function refineDerivedProviderRegistry(entries: readonly ProviderRegistryEntry[], catalog: ProviderCatalog): readonly ProviderRegistryEntry[] {
  let changed = false
  const next = entries.map((entry) => {
    if (entry.derived === undefined || entry.hosts_third_party_models) return entry
    const derived = deriveProviderEntry(entry.id, catalog)
    if (shouldKeepExistingEntry(entry, derived) || sameProviderEntry(entry, derived)) return entry
    changed = true
    return derived
  })
  return changed ? next : entries
}

/** The providers persisted alongside a cached launch catalog, or null when missing or unreadable. */
export function readStoredProviderRegistry(value: unknown): ProviderRegistryEntry[] | null {
  if (!Array.isArray(value)) return null
  const entries: ProviderRegistryEntry[] = []
  for (const item of value) {
    const entry = item as {
      id?: unknown
      display_name?: unknown
      backends?: unknown
      hosts_third_party_models?: unknown
      login_methods?: unknown
      reports_usage_meters?: unknown
      derived?: unknown
    } | null
    if (!entry || typeof entry !== "object" || typeof entry.id !== "string" || typeof entry.display_name !== "string" || !Array.isArray(entry.backends)) return null
    const backends = entry.backends.map((backend) => backend as { id?: unknown; label?: unknown } | null)
    if (!backends.every((backend) => backend && typeof backend === "object" && typeof backend.id === "string" && typeof backend.label === "string")) return null
    const derived = entry.derived === "catalog" || entry.derived === "fallback" ? entry.derived : undefined
    const loginMethods = readLoginMethods(entry.login_methods)
    entries.push({
      id: entry.id,
      display_name: entry.display_name,
      backends: backends.map((backend) => ({ id: backend!.id as string, label: backend!.label as string })),
      hosts_third_party_models: entry.hosts_third_party_models === true,
      ...(loginMethods ? { login_methods: loginMethods } : {}),
      ...(typeof entry.reports_usage_meters === "boolean" ? { reports_usage_meters: entry.reports_usage_meters } : {}),
      ...(derived ? { derived } : {}),
    })
  }
  return entries
}

/** A provider's own name (Claude for claude, claude-p and claude-headless alike), as the kernel names it. */
export function providerFamilyName(providerId: string): string {
  const canonical = canonicalCatalogBackendProviderId(providerId)
  return entryByIdOrBackend.get(canonical)?.display_name ?? entryByIdOrBackend.get(providerId)?.display_name ?? providerId
}

/** Sign-in methods advertised by the kernel for `providerId`, or empty when the kernel omitted them. */
export function providerLoginMethods(providerId: string): readonly ProviderLoginMethodEntry[] {
  const normalized = providerId.trim().toLowerCase()
  const canonical = canonicalCatalogBackendProviderId(normalized)
  return entryByIdOrBackend.get(canonical)?.login_methods ?? entryByIdOrBackend.get(normalized)?.login_methods ?? []
}

/** Whether the kernel's provider entry reports plan/quota usage meters (defaults to `true` when omitted by an older kernel). */
export function providerReportsUsageMeters(providerId: string): boolean {
  const normalized = providerId.trim().toLowerCase()
  const canonical = canonicalCatalogBackendProviderId(normalized)
  return entryByIdOrBackend.get(canonical)?.reports_usage_meters ?? entryByIdOrBackend.get(normalized)?.reports_usage_meters ?? true
}

/** Where a provider stands in the kernel's list; one the web has not read comes last. */
export function providerRank(providerId: string): number {
  const id = providerFamilyId(providerId)
  return id !== null ? (rankById.get(id) ?? Number.MAX_SAFE_INTEGER) : Number.MAX_SAFE_INTEGER
}

/** The registered providers in the kernel's order: the one list every provider menu and legend follows. */
export function registeredProviders(): readonly ProviderRegistryEntry[] {
  return providerRegistry
}

/** True when a backend hosts models from multiple upstream services (e.g. OpenCode hosting OpenAI, OpenCode Zen, OpenCode Go). */
export function providerHostsThirdPartyModels(backendProviderId: string): boolean {
  return thirdPartyIds.has(backendProviderId) || thirdPartyBackends.has(canonicalCatalogBackendProviderId(backendProviderId))
}

/** Human-readable section header for a model's service inside a multi-service backend. */
export function formatModelServiceGroupLabel(providerLabel: string, serviceLabel: string): string {
  const service = serviceLabel.trim()
  if (!service || service.toLowerCase() === providerLabel.toLowerCase()) return providerLabel
  if (service.toLowerCase().startsWith(providerLabel.toLowerCase())) return service
  return `${providerLabel} · ${service}`
}

/** Upstream service label for a catalog model option when its backend hosts third-party services; undefined for first-party backends. */
export function modelOptionServiceLabel(
  option: Pick<CatalogModelOption, "providerId" | "providerName">,
  backendProviderId: string,
): string | undefined {
  if (!providerHostsThirdPartyModels(backendProviderId)) return undefined
  const label = option.providerName.trim() || option.providerId.trim()
  return label || undefined
}

export function modelIdForBackend(modelId: string, backendProviderId: string): string {
  if (!modelId.includes("/")) {
    return modelId
  }
  const canonicalBackend = canonicalCatalogBackendProviderId(backendProviderId)
  // OpenCode provider prefixes select distinct credential/catalog lanes (for
  // example Zen versus Go), so they are part of the runtime model identity.
  if (providerHostsThirdPartyModels(backendProviderId)) {
    return modelId
  }
  const slash = modelId.indexOf("/")
  if (slash > 0 && canonicalCatalogBackendProviderId(modelId.slice(0, slash)) === canonicalBackend) {
    return modelId.slice(slash + 1)
  }
  return modelId
}
setLaunchModelNormalizer(modelIdForBackend)

export function providerCatalogBackendOptions(catalog: ProviderCatalog | null): BackendProviderId[] {
  if (!catalog) {
    return []
  }
  const connected = new Set(catalog.connected)
  const providers: BackendProviderId[] = []
  for (const entry of providerRegistry) {
    for (const [index, backend] of entry.backends.entries()) {
      // The catalog names a provider by its own id; that id stands for the provider's default backend.
      const offered = entry.hosts_third_party_models
        ? catalog.all.some((provider) => providerCatalogItemBelongsToBackend(provider.id, backend.id) && connected.has(provider.id))
        : connected.has(backend.id) || (index === 0 && connected.has(entry.id))
      if (offered) providers.push(backend.id)
    }
  }
  return providers
}

export function isBackendProviderId(value: string): value is BackendProviderId {
  return entryByBackend.has(value)
}

/** The backend a provider id a kernel stores names, or null for an id that is no backend; `claude` is the catalog's `claude-p`. */
export function recognizedBackendProviderId(value: string): BackendProviderId | null {
  const id = canonicalCatalogBackendProviderId(value)
  return isBackendProviderId(id) ? id : null
}

/** The backend a stored provider id names; an id the kernel's list does not name stays as it is, never another provider. */
export function normalizeBackendProviderId(value: string): BackendProviderId {
  return recognizedBackendProviderId(value) ?? value
}

export function providerCatalogModelOptions(
  catalog: ProviderCatalog | null,
  backendProviderId: string,
): CatalogModelOption[] {
  if (!catalog) {
    return []
  }
  const normalizedBackendProviderId = canonicalCatalogBackendProviderId(backendProviderId)
  if (!isBackendProviderId(normalizedBackendProviderId)) {
    return []
  }
  const connectedProviderIds = new Set(catalog.connected)
  return catalog.all
    .filter((provider) => connectedProviderIds.has(provider.id) && providerCatalogItemBelongsToBackend(provider.id, normalizedBackendProviderId))
    .flatMap((provider) =>
      Object.values(provider.models)
        .filter((model) => model.status !== "deprecated")
        .map((model) => {
          const serviceTiers = parseModelServiceTiers(model.service_tiers)
          const defaultServiceTier = typeof model.default_service_tier === "string" && serviceTiers.some((tier) => tier.id === model.default_service_tier)
            ? model.default_service_tier
            : null
          return {
            id: `${provider.id}/${model.id}`,
            providerId: provider.id,
            providerName: providerDisplayName(provider),
            label: model.name || model.id,
            variants: orderedModelVariants(Object.keys(model.variants ?? {})),
            ...(serviceTiers.length > 0 ? { serviceTiers } : {}),
            ...(defaultServiceTier ? { defaultServiceTier } : {}),
          }
        }),
    )
    .sort((left, right) => {
      if (left.providerId === right.providerId) {
        return left.label.localeCompare(right.label)
      }
      return left.providerName.localeCompare(right.providerName)
    })
}

export function providerCatalogItemBelongsToBackend(providerId: string, backendProviderId: string): boolean {
  const normalizedProviderId = canonicalCatalogBackendProviderId(providerId)
  const normalizedBackendProviderId = canonicalCatalogBackendProviderId(backendProviderId)
  const owner = entryByBackend.get(normalizedBackendProviderId)
  if (!owner) {
    return normalizedProviderId === normalizedBackendProviderId
  }
  if (normalizedProviderId === normalizedBackendProviderId) {
    return true
  }
  if (normalizedProviderId === owner.id) {
    return defaultBackendById.get(owner.id) === normalizedBackendProviderId
  }
  // Ids no provider claims are other vendors' models, listed by the provider that hosts them.
  // The kernel's development stand-in adapter is no vendor and is never offered.
  return owner.hosts_third_party_models && providerId !== "dev-stub" && !entryByIdOrBackend.has(normalizedProviderId)
}

export function providerCatalogModelLeaf(modelId: string): string {
  const normalized = modelId.trim()
  const slash = normalized.indexOf("/")
  return slash >= 0 ? normalized.slice(slash + 1) : normalized
}

/** A provider's own id stands for its default backend; retired `-headless` ids map to their family's default backend. */
function canonicalCatalogBackendProviderId(value: string): string {
  const mapped = defaultBackendById.get(value)
  if (mapped !== undefined) return mapped
  if (entryByBackend.has(value)) return value
  const lower = value.trim().toLowerCase()
  if (lower.endsWith("-headless")) {
    const family = lower.slice(0, -"-headless".length)
    const fallback = defaultBackendById.get(family)
    if (fallback !== undefined) return fallback
  }
  return value
}

export function formatBackendProviderLabel(providerId: string): string {
  const backendId = canonicalCatalogBackendProviderId(providerId)
  // An id the kernel does not list (the placeholder `default`, or none) is no provider the web can name.
  const label = backendLabelById.get(backendId)
  return label ? label.replace(/\s+-p$/i, "") : "No provider selected"
}

export interface ProviderExecutionModeOption {
  readonly id: BackendProviderId
  readonly label: string
  readonly caption: string
  readonly isDefault: boolean
}

/** True when a provider backend is a non-default execution mode of a multi-backend provider family. */
export function isAlternateBackendProvider(providerId: string): boolean {
  const backendId = canonicalCatalogBackendProviderId(providerId).trim()
  if (!backendId) return false
  const entry = entryByBackend.get(backendId)
  if (entry && entry.backends.length > 1) return entry.backends[0]?.id !== backendId
  return false
}

function capitalizeModeLabel(value: string): string {
  const trimmed = value.trim()
  if (!trimmed) return ""
  return `${trimmed.charAt(0).toUpperCase()}${trimmed.slice(1)}`
}

/** Short human-readable mode badge for a non-default execution backend (e.g. `Interactive`), or null for the default mode. */
export function backendExecutionModeLabel(providerId: string): string | null {
  const backendId = canonicalCatalogBackendProviderId(providerId).trim()
  if (!backendId) return null
  const entry = entryByBackend.get(backendId)
  if (entry && entry.backends.length > 1) {
    if (entry.backends[0]?.id === backendId) return null
    const formatted = formatBackendProviderLabel(backendId)
    const familyPrefix = entry.display_name.trim()
    if (familyPrefix && formatted.toLowerCase().startsWith(familyPrefix.toLowerCase())) {
      const suffix = formatted.slice(familyPrefix.length).replace(/^[\s·:-]+/, "").trim()
      if (suffix) return capitalizeModeLabel(suffix)
    }
    const idPrefix = `${entry.id}-`
    if (backendId.startsWith(idPrefix)) {
      const suffix = backendId.slice(idPrefix.length).replace(/[-_]+/g, " ").trim()
      if (suffix) return capitalizeModeLabel(suffix)
    }
    return formatted || backendId
  }
  return null
}

/** Preferred default backend from a catalog when no explicit provider is configured: never silently picks an alternate execution mode while a default backend is offered. */
export function defaultCatalogBackendProvider(catalog: ProviderCatalog | null): BackendProviderId | null {
  if (!catalog) return null
  const offered = providerCatalogBackendOptions(catalog)
  const standardOffered = offered.find((id) => !isAlternateBackendProvider(id))
  if (standardOffered) return standardOffered
  if (offered[0]) return offered[0]
  const standardConnected = catalog.connected.find((id) => !isAlternateBackendProvider(id))
  return standardConnected ?? catalog.connected[0] ?? null
}

/** Execution modes offered for a provider family when the catalog exposes more than one backend for it. */
export function providerExecutionModeOptions(
  catalog: ProviderCatalog | null,
  providerId: string,
): readonly ProviderExecutionModeOption[] {
  if (!catalog) return []
  const backendId = canonicalCatalogBackendProviderId(providerId)
  const entry = entryByBackend.get(backendId) ?? entryByIdOrBackend.get(providerId.trim().toLowerCase())
  if (!entry || entry.backends.length <= 1) return []
  const offered = new Set(providerCatalogBackendOptions(catalog))
  const modes: ProviderExecutionModeOption[] = []
  for (let index = 0; index < entry.backends.length; index += 1) {
    const backend = entry.backends[index]!
    if (!offered.has(backend.id)) continue
    const isDefault = index === 0
    modes.push({
      id: backend.id,
      label: isDefault ? "Standard" : (backendExecutionModeLabel(backend.id) ?? formatBackendProviderLabel(backend.id)),
      caption: isDefault ? "Fast direct mode (recommended)" : "Interactive terminal mode (slower)",
      isDefault,
    })
  }
  return modes.length > 1 ? modes : []
}

export function providerDisplayName(provider: ProviderInfo): string {
  const remoteAliases = (provider.remote_machine_aliases ?? [])
    .map((alias) => alias.trim())
    .filter(Boolean)
  return remoteAliases.length ? `${provider.name} (${remoteAliases.join(", ")})` : provider.name
}

export function catalogModelOptions(
  catalog: ProviderCatalog | null,
  backendProviderId: BackendProviderId,
): CatalogModelOption[] {
  if (!catalog) {
    return []
  }
  return providerCatalogModelOptions(catalog, backendProviderId)
}

export function selectConfiguredModel(
  catalog: ProviderCatalog | null,
  configured: string,
  backendProviderId: BackendProviderId,
): CatalogModelOption | null {
  const options = catalogModelOptions(catalog, backendProviderId)
  if (options.length === 0) {
    return null
  }
  const exact = modelNamedBy(options, configured)
  if (exact) {
    return exact
  }
  if (catalog) {
    for (const provider of catalog.all) {
      if (!providerCatalogItemBelongsToBackend(provider.id, backendProviderId)) {
        continue
      }
      const modelId = catalog.default[provider.id]
      const match = modelId ? options.find((option) => option.id === `${provider.id}/${modelId}`) : null
      if (match) {
        return match
      }
    }
  }
  return options[0] ?? null
}

/** The catalog model a saved name stands for, or null when the catalog names none. */
export function catalogModelNamedBy(catalog: ProviderCatalog | null, configured: string, backendProviderId: BackendProviderId): CatalogModelOption | null {
  return modelNamedBy(catalogModelOptions(catalog, backendProviderId), configured)
}

function modelNamedBy(options: CatalogModelOption[], configured: string): CatalogModelOption | null {
  // A saved model may name the model alone (`gpt-0-demo`) where the catalog names it with its provider (`codex/gpt-0-demo`).
  return options.find((option) => option.id === configured)
    ?? (configured.includes("/") ? undefined : options.find((option) => providerCatalogModelLeaf(option.id) === configured))
    ?? claudeAliasOption(options, configured)
}

// Saved rolling Claude aliases (haiku, claude-p/sonnet, ...) resolve like Claude Code: newest native id of that family.
function claudeAliasOption(options: CatalogModelOption[], configured: string): CatalogModelOption | null {
  const alias = configured.replace(/^(claude|claude-p|claude-headless)\//, "")
  if (!/^(haiku|sonnet|opus|fable)$/.test(alias)) return null
  const version = (id: string) => id.slice(`claude-${alias}`.length).split("-").filter(Boolean).map(Number)
  const newer = (left: number[], right: number[]) => {
    for (let index = 0; index < Math.max(left.length, right.length); index++) {
      const difference = (left[index] ?? 0) - (right[index] ?? 0)
      if (difference) return difference > 0
    }
    return false
  }
  const prefixPattern = new RegExp(`^claude-${alias}(-|$)`)
  let best: { option: CatalogModelOption; version: number[] } | null = null
  for (const option of options) {
    const modelId = option.id.slice(option.providerId.length + 1)
    if (!option.providerId.startsWith("claude") || !prefixPattern.test(modelId)) continue
    const candidate = { option, version: version(modelId) }
    if (!best || newer(candidate.version, best.version)) best = candidate
  }
  return best?.option ?? null
}

export function selectConfiguredVariant(option: CatalogModelOption | null, configured: string): string {
  const variants = modelVariants(option)
  if (configured && variants.includes(configured)) {
    return configured
  }
  return variants.includes("high") ? "high" : variants[0] ?? ""
}

export function modelVariants(option: CatalogModelOption | null): readonly string[] {
  if (!option || option.variants.length === 0) {
    return [""]
  }
  return option.variants
}

function parseModelServiceTiers(value: unknown): readonly ProviderModelServiceTier[] {
  if (!Array.isArray(value)) return []
  const tiers: ProviderModelServiceTier[] = []
  for (const item of value) {
    if (!item || typeof item !== "object" || Array.isArray(item)) continue
    const record = item as Record<string, unknown>
    const id = typeof record.id === "string" ? record.id.trim() : ""
    const name = typeof record.name === "string" ? record.name.trim() : ""
    const description = typeof record.description === "string" ? record.description.trim() : ""
    if (!id || !name || tiers.some((tier) => tier.id === id)) continue
    tiers.push({ id, name, ...(description ? { description } : {}) })
  }
  return tiers
}

export function modelServiceTiers(option: CatalogModelOption | null | undefined): readonly ProviderModelServiceTier[] {
  return option?.serviceTiers ?? []
}

export function formatServiceTierLabel(tiers: readonly ProviderModelServiceTier[], tierId: string): string {
  const trimmed = tierId.trim()
  if (!trimmed) return "Standard"
  const match = tiers.find((tier) => tier.id === trimmed)
  if (match) return match.name
  if (trimmed === "priority" || trimmed === "fast") return "Fast"
  if (trimmed === "ultrafast") return "Ultrafast"
  return trimmed.charAt(0).toUpperCase() + trimmed.slice(1)
}

export type AccessMode = "plan" | "ask" | "yolo"

export const accessModeChoices: readonly { readonly value: AccessMode; readonly label: string }[] = [
  { value: "plan", label: "Plan" },
  { value: "ask", label: "Ask" },
  { value: "yolo", label: "Full" },
]

export function accessModeOf(mode: "build" | "plan", permission: "required" | "yolo"): AccessMode {
  if (mode === "plan") return "plan"
  return permission === "yolo" ? "yolo" : "ask"
}

export function accessModeConfig(access: AccessMode): { readonly mode: "build" | "plan"; readonly permission: "required" | "yolo" } {
  if (access === "plan") return { mode: "plan", permission: "required" }
  if (access === "yolo") return { mode: "build", permission: "yolo" }
  return { mode: "build", permission: "required" }
}

export function accessModeLabel(access: AccessMode): string {
  return access === "plan" ? "Plan" : access === "yolo" ? "Full" : "Ask"
}

const effortRank = new Map<string, number>([
  ["none", 0], ["minimal", 1], ["low", 2], ["medium", 3], ["high", 4], ["xhigh", 5], ["max", 6], ["ultra", 7],
])

/** Reasoning levels have a numeric order; provider-specific variants keep catalog order. */
export function orderedModelVariants(variants: string[]): string[] {
  return variants.every((variant) => effortRank.has(variant))
    ? variants.sort((left, right) => effortRank.get(left)! - effortRank.get(right)!)
    : variants
}

const modelWords: Readonly<Record<string, string>> = { gpt: "GPT", glm: "GLM", deepseek: "DeepSeek", qwen: "Qwen", kimi: "Kimi", mimo: "MiMo", claude: "Claude", gemini: "Gemini" }

function formatModelWord(word: string): string {
  const lower = word.toLowerCase()
  return modelWords[lower] ?? (/^v?\d/i.test(word) ? word.toUpperCase() : `${word[0]!.toUpperCase()}${word.slice(1)}`)
}

/** A model id in the words a person uses: claude-haiku-5-5 is "Haiku 5.5", claude-fable-5 is "Fable 5", gpt-0-demo is "GPT-0 Demo", opencode-go/deepseek-v4.1-flash is "DeepSeek V4.1 Flash". */
export function modelDisplayName(modelId: string): string {
  const leaf = modelId.trim().split("/").at(-1) ?? ""
  const contextMatch = /^(.+?)\[([a-z0-9]+)\]$/i.exec(leaf)
  const baseLeaf = contextMatch ? contextMatch[1]! : leaf
  const contextSuffix = contextMatch ? ` (${contextMatch[2]!.toUpperCase()})` : ""
  const claude = /^claude-([a-z]+)-(\d{1,3})(?:[.-](\d{1,3}))?(?:-\d{8})?(?:-([a-z][a-z0-9-]*))?$/i.exec(baseLeaf)
  if (claude) {
    const family = `${claude[1]![0]!.toUpperCase()}${claude[1]!.slice(1).toLowerCase()}`
    const version = claude[3] ? `${claude[2]}.${claude[3]}` : claude[2]!
    const suffix = claude[4] ? ` ${claude[4].split("-").filter(Boolean).map(formatModelWord).join(" ")}` : ""
    return `${family} ${version}${suffix}${contextSuffix}`
  }
  const legacyClaude = /^claude-(\d{1,3})(?:[.-](\d{1,3}))?-([a-z]+)(?:-\d{8})?(?:-([a-z][a-z0-9-]*))?$/i.exec(baseLeaf)
  if (legacyClaude) {
    const family = `${legacyClaude[3]![0]!.toUpperCase()}${legacyClaude[3]!.slice(1).toLowerCase()}`
    const version = legacyClaude[2] ? `${legacyClaude[1]}.${legacyClaude[2]}` : legacyClaude[1]!
    const suffix = legacyClaude[4] ? ` ${legacyClaude[4].split("-").filter(Boolean).map(formatModelWord).join(" ")}` : ""
    return `${family} ${version}${suffix}${contextSuffix}`
  }
  const words = baseLeaf.split("-").filter(Boolean)
  if (!words.length) return modelId
  const formatted = words.map(formatModelWord)
    .reduce((text, word, index) => index === 0 ? word : /^\d/.test(word) && /^[A-Z]+$/.test(text.split(" ").at(-1)!) ? `${text}-${word}` : `${text} ${word}`, "")
  return `${formatted}${contextSuffix}`
}

function isRawModelSlug(value: string): boolean {
  return value.includes("/") || (/^[a-z0-9][a-z0-9.\-_[\]]*$/.test(value) && value.includes("-"))
}

/** Prefer the kernel catalog's model name when clean, normalizing away stray vendor prefixes or raw slugs. */
export function catalogModelDisplayLabel(catalogLabel: string | undefined, modelId: string, providerId?: string): string {
  const raw = catalogLabel?.trim() ?? ""
  const isClaudeProvider = providerId !== undefined && (providerFamilyId(providerId) === "claude" || providerId.trim().toLowerCase().startsWith("claude"))
  const normalized = isClaudeProvider ? raw.replace(/^claude\s+/i, "").trim() : raw
  if (!normalized || isRawModelSlug(normalized)) return modelDisplayName(modelId)
  // Older native Claude picker rows sometimes report a bare family name ("Fable") for a concrete versioned id ("claude-fable-5-1").
  if (isClaudeProvider && !/\d/.test(normalized) && /\d/.test(modelId)) return modelDisplayName(modelId)
  return normalized
}

/** Resolve a model's clean display name from the kernel catalog (preserving exact casing), falling back to modelDisplayName. */
export function catalogModelDisplayName(
  catalog: ProviderCatalog | null | undefined,
  modelId: string,
  provider?: string,
): string {
  const trimmed = modelId.trim()
  if (!trimmed) return modelId
  if (catalog) {
    if (provider && recognizedBackendProviderId(provider) !== null) {
      const named = catalogModelNamedBy(catalog, trimmed, normalizeBackendProviderId(provider))
      if (named) return catalogModelDisplayLabel(named.label, named.id, named.providerId)
    }
    const slash = trimmed.indexOf("/")
    const prefix = slash > 0 ? trimmed.slice(0, slash) : ""
    const leaf = slash > 0 ? trimmed.slice(slash + 1) : trimmed
    for (const entry of catalog.all) {
      if (prefix && entry.id !== prefix) continue
      const model = entry.models[leaf] ?? entry.models[trimmed]
      if (model) return catalogModelDisplayLabel(model.name, trimmed, entry.id)
    }
  }
  return modelDisplayName(trimmed)
}
