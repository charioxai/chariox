import {
  backendProviderLabel,
  setProviderRegistry,
  type BackendProviderId,
  type ProviderBackend,
} from "./provider-catalog.js"
import {
  parseProviderNamespaceCommand as parseSharedProviderNamespaceCommand,
  providerNamespace,
  providerSupportsNamespaceCommands,
  type ParsedProviderNamespaceCommand as SharedParsedProviderNamespaceCommand,
} from "@chariox/kernel-client/provider-namespace-command"

export type ProviderCommandDescriptor = {
  id: string
  name: string
  description: string
  value: string
}

export type ProviderCommandCatalog = {
  provider: BackendProviderId
  display_name: string
  backends: ProviderBackend[]
  hosts_third_party_models: boolean
  login_methods?: readonly {
    value: string
    label: string
    vault_origin?: string
    only_when_preferred?: boolean
  }[]
  reports_usage_meters?: boolean
  source: "shipped" | "discovered" | "merged"
  discovery: "none" | "provider_api" | "custom_files" | "driver"
  catalog_source?: "daemon" | "local_fallback"
  unavailable_reason?: string
  commands: ProviderCommandDescriptor[]
}

export type ProviderCommandCatalogs = Record<string, ProviderCommandCatalog>
type ProviderCommandCatalogFallbackOptions = {
  catalogSource?: "local_fallback"
  unavailableReason?: string
}

export {
  providerNamespace,
  providerSupportsNamespaceCommands,
}

// No kernel answered: no providers, and no hand-made list standing in for the kernel's.
export function unavailableProviderCommandCatalogs(_options: ProviderCommandCatalogFallbackOptions = {}): ProviderCommandCatalogs {
  return {}
}

// The kernel's catalogs are its list of providers; the rest of the CLI reads providers from this.
export function registerProviderCommandCatalogs(catalogs: ProviderCommandCatalogs): ProviderCommandCatalogs {
  const seenBackends = new Set<string>()
  const entries = []
  for (const catalog of Object.values(catalogs)) {
    if (!catalog || typeof catalog !== "object") continue
    const rawBackends = Array.isArray(catalog.backends) ? catalog.backends : []
    const uniqueBackends: ProviderBackend[] = []
    for (const backend of rawBackends) {
      if (!backend || typeof backend.id !== "string" || seenBackends.has(backend.id)) continue
      seenBackends.add(backend.id)
      uniqueBackends.push(backend)
    }
    if (rawBackends.length > 0 && uniqueBackends.length === 0) continue
    entries.push({
      id: catalog.provider,
      display_name: catalog.display_name,
      backends: uniqueBackends,
      hosts_third_party_models: catalog.hosts_third_party_models,
    })
  }
  setProviderRegistry(entries)
  return catalogs
}

export function providerCommandCatalogIsLocalFallback(catalog: ProviderCommandCatalog) {
  return catalog.catalog_source === "local_fallback"
}

export function providerNamespaceDescription(
  provider: BackendProviderId,
  commandCount: number,
  options: { localFallback?: boolean } = {},
) {
  const providerLabel = backendProviderLabel(provider)
  const suffix = options.localFallback ? "; local command list" : ""
  if (commandCount > 0) {
    return `Forward ${providerLabel} native commands to the focused agent (${commandCount})${suffix}`
  }
  return `Forward ${providerLabel} native commands to the focused agent${suffix}`
}

export type ParsedProviderNamespaceCommand = SharedParsedProviderNamespaceCommand & {
  provider: BackendProviderId
}

export function parseProviderNamespaceCommand(
  input: string,
  _focusedProvider: BackendProviderId | null | undefined,
): ParsedProviderNamespaceCommand | null {
  return parseSharedProviderNamespaceCommand(input)
}
