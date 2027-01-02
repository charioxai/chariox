export type ProviderCatalog = {
  all: ProviderInfo[]
  default: Record<string, string>
  connected: string[]
  source?: "daemon" | "local_fallback"
  unavailable_reason?: string
}

export type ProviderInfo = {
  id: string
  name: string
  remote_machine_aliases?: string[]
  models: Record<string, ProviderModel>
}

export type ProviderModel = {
  id: string
  name: string
  status: string
  limit?: {
    context: number
    input?: number
    output?: number
  }
  variants?: Record<string, unknown>
}

export type CatalogModelOption = {
  id: string
  providerId: string
  providerName: string
  label: string
  variants: string[]
}

// The kernel's own list of providers (the `provider_commands` catalog entries). Nothing else in the CLI
// names a provider: a provider the kernel adds shows up here with no CLI change.
export type ProviderBackend = { id: string; label: string }
export type ProviderRegistryEntry = {
  id: string
  display_name: string
  backends: ProviderBackend[]
  hosts_third_party_models: boolean
}

let providerRegistry: readonly ProviderRegistryEntry[] = []

export function setProviderRegistry(entries: readonly ProviderRegistryEntry[]) {
  providerRegistry = [...entries]
}

export function hasProviderRegistry(): boolean {
  return providerRegistry.length > 0
}

export type BackendProviderId = string

export function backendProviderIds(): BackendProviderId[] {
  return providerRegistry.flatMap((entry) => entry.backends.map((backend) => backend.id))
}

export function defaultBackendProviderId(): BackendProviderId {
  return backendProviderIds()[0] ?? ""
}

export function isBackendProviderId(value: string): value is BackendProviderId {
  return backendProviderIds().includes(value)
}

// A provider id the kernel names maps to that provider's default backend; retired `-headless` ids map to their family's default backend.
export function normalizeBackendProviderId(value: string): BackendProviderId {
  const direct = providerRegistry.find((entry) => entry.id === value)?.backends[0]?.id
  if (direct) return direct
  if (providerRegistry.some((entry) => entry.backends.some((backend) => backend.id === value))) {
    return value
  }
  const lower = value.trim().toLowerCase()
  if (lower.endsWith("-headless")) {
    const family = lower.slice(0, -"-headless".length)
    const fallback = providerRegistry.find((entry) => entry.id === family)?.backends[0]?.id
    if (fallback) return fallback
  }
  return value
}

// A provider's own name (Claude for claude, claude-p and claude-headless alike), as the kernel names it.
export function providerFamilyName(providerId: string) {
  const canonical = normalizeBackendProviderId(providerId)
  const entry = providerRegistry.find(
    (candidate) =>
      candidate.id === providerId
      || candidate.backends.some((backend) => backend.id === providerId || backend.id === canonical),
  )
  return entry?.display_name ?? providerId
}

export function backendProviderLabel(providerId: BackendProviderId) {
  const canonical = normalizeBackendProviderId(providerId)
  for (const entry of providerRegistry) {
    const backend = entry.backends.find((candidate) => candidate.id === providerId || candidate.id === canonical)
    if (backend) return backend.label
  }
  return providerId
}

// What the CLI shows before any kernel has answered: no providers, and why. The kernel owns the list.
export function unavailableProviderCatalog(options: {
  source?: "local_fallback"
  unavailableReason?: string
} = {}): ProviderCatalog {
  return {
    all: [],
    default: {},
    connected: [],
    ...(options.source ? { source: options.source } : {}),
    ...(options.unavailableReason ? { unavailable_reason: options.unavailableReason } : {}),
  }
}

export function providerCatalogIsLocalFallback(catalog: ProviderCatalog) {
  return catalog.source === "local_fallback"
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

export function catalogModelOptions(catalog: ProviderCatalog, backendProviderId?: BackendProviderId) {
  const connectedProviderIds = new Set(Array.isArray(catalog.connected) ? catalog.connected : [])
  const allProviders = Array.isArray(catalog.all) ? catalog.all : []
  return allProviders
    .filter((provider) => (
      isPlainObject(provider)
      && typeof provider.id === "string"
      && connectedProviderIds.has(provider.id)
      && providerBelongsToBackend(provider.id, backendProviderId)
    ))
    .flatMap((provider) =>
      (isPlainObject(provider.models) ? Object.values(provider.models) : [])
        .filter((model) => isPlainObject(model) && typeof model.id === "string" && model.status !== "deprecated")
        .map((model) => ({
          id: `${provider.id}/${model.id}`,
          providerId: provider.id,
          providerName: providerDisplayName(provider),
          label: model.name || model.id,
          variants: isPlainObject(model.variants) ? Object.keys(model.variants) : [],
        })),
    )
    .sort((left, right) => {
      if (left.providerId === right.providerId) {
        return left.label.localeCompare(right.label)
      }
      return left.providerName.localeCompare(right.providerName)
    })
}

export function providerDisplayName(provider: ProviderInfo) {
  const remoteAliases = (Array.isArray(provider.remote_machine_aliases) ? provider.remote_machine_aliases : [])
    .filter((alias): alias is string => typeof alias === "string")
    .map((alias) => alias.trim())
    .filter(Boolean)
  if (remoteAliases.length === 0) {
    return provider.name
  }
  return `${provider.name} (${remoteAliases.join(", ")})`
}

export function selectConfiguredModel(
  catalog: ProviderCatalog,
  configured?: string | null,
  backendProviderId?: BackendProviderId,
) {
  const options = catalogModelOptions(catalog, backendProviderId)
  if (options.length === 0) {
    return null
  }
  const exact = configured ? options.find((option) => option.id === configured) : null
  if (exact) {
    return exact
  }
  const unqualified = configured
    ? options.find((option) => option.id.endsWith(`/${configured}`))
    : null
  if (unqualified) {
    return unqualified
  }
  const aliased = configured ? claudeAliasOption(options, configured) : null
  if (aliased) {
    return aliased
  }
  const defaults = isPlainObject(catalog.default) ? catalog.default : {}
  for (const provider of Array.isArray(catalog.all) ? catalog.all : []) {
    if (!isPlainObject(provider) || typeof provider.id !== "string" || !providerBelongsToBackend(provider.id, backendProviderId)) {
      continue
    }
    if (!Object.prototype.hasOwnProperty.call(defaults, provider.id)) {
      continue
    }
    const modelId = defaults[provider.id]
    if (typeof modelId !== "string" || !modelId) {
      continue
    }
    const match = options.find((option) => option.id === `${provider.id}/${modelId}`)
    if (match) {
      return match
    }
  }
  return options[0] ?? null
}

// Saved rolling Claude aliases (haiku, claude-p/sonnet, ...) resolve like Claude Code: newest native id of that family.
function claudeAliasOption(options: ReturnType<typeof catalogModelOptions>, configured: string) {
  const alias = configured.replace(/^(claude|claude-p|claude-headless)\//, "")
  if (!/^(haiku|sonnet|opus|fable)$/.test(alias)) return null
  const version = (id: string) => id
    .slice(`claude-${alias}`.length)
    .split("-")
    .filter((part) => /^\d+$/.test(part))
    .map(Number)
  const newer = (left: number[], right: number[]) => {
    for (let index = 0; index < Math.max(left.length, right.length); index++) {
      const difference = (left[index] ?? 0) - (right[index] ?? 0)
      if (difference) return difference > 0
    }
    return false
  }
  let best: { option: (typeof options)[number]; version: number[] } | null = null
  for (const option of options) {
    const modelId = option.id.slice(option.providerId.length + 1)
    if (!option.providerId.startsWith("claude") || !new RegExp(`^claude-${alias}(-|$)`).test(modelId)) continue
    const candidate = { option, version: version(modelId) }
    if (!best || newer(candidate.version, best.version)) best = candidate
  }
  return best?.option ?? null
}

export function selectConfiguredVariant(option: CatalogModelOption | null, configured?: string | null) {
  if (!option || option.variants.length === 0) {
    return ""
  }
  if (configured && option.variants.includes(configured)) {
    return configured
  }
  return option.variants.includes("high") ? "high" : option.variants[0]!
}

function providerBelongsToBackend(
  providerId: string,
  backendProviderId?: BackendProviderId,
) {
  if (backendProviderId === undefined) {
    return true
  }
  if (!backendProviderId.trim()) {
    return false
  }
  const normalizedBackend = normalizeBackendProviderId(backendProviderId)
  const owner = providerRegistry.find((entry) => entry.backends.some((backend) => backend.id === normalizedBackend))
  if (!owner) {
    return providerId === normalizedBackend
  }
  if (providerId === normalizedBackend) {
    return true
  }
  // The catalog names a provider by its own id; that id belongs to its default backend.
  if (providerId === owner.id) {
    return owner.backends[0]?.id === backendProviderId
  }
  // Ids no provider claims are other vendors' models, listed by the provider that hosts them.
  // The kernel's development stand-in adapter is no vendor and is never offered.
  return owner.hosts_third_party_models && providerId !== "dev-stub" && !claimedByProvider(providerId)
}

function claimedByProvider(providerId: string) {
  return providerRegistry.some((entry) => entry.id === providerId || entry.backends.some((backend) => backend.id === providerId))
}
