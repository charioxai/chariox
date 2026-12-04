import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

export const PROVIDER_REGISTRY_PATH = fileURLToPath(new URL('../../fixtures/provider-registry.json', import.meta.url))

function escapeRegex(value) {
  return String(value).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

export function loadProviderRegistry(registryPath = PROVIDER_REGISTRY_PATH) {
  const parsed = JSON.parse(readFileSync(registryPath, 'utf8'))
  if (!parsed || !Array.isArray(parsed.providers) || parsed.providers.length === 0) {
    throw new Error(`invalid provider registry at ${registryPath}`)
  }
  const providers = Object.freeze(parsed.providers.map((entry) => Object.freeze({
    id: entry.id,
    display_name: entry.display_name,
    backends: Object.freeze((entry.backends ?? []).map((backend) => Object.freeze({
      id: backend.id,
      label: backend.label,
    }))),
    hosts_third_party_models: Boolean(entry.hosts_third_party_models),
  })))
  return Object.freeze({ providers })
}

const REGISTRY = loadProviderRegistry()

export const PROVIDERS = REGISTRY.providers
export const PROVIDER_IDS = Object.freeze(PROVIDERS.map((provider) => provider.id))
export const SORTED_PROVIDER_IDS = Object.freeze([...PROVIDER_IDS].sort())
export const PROVIDER_BACKEND_IDS = Object.freeze(
  PROVIDERS.flatMap((provider) => provider.backends.map((backend) => backend.id)),
)
export const PROVIDER_DISPLAY_NAMES = Object.freeze(PROVIDERS.map((provider) => provider.display_name))

const PROVIDER_MAP = new Map(PROVIDERS.map((provider) => [provider.id, provider]))
const FAMILY_BY_LAUNCH_ID = new Map()
for (const provider of PROVIDERS) {
  FAMILY_BY_LAUNCH_ID.set(provider.id, provider.id)
  for (const backend of provider.backends) {
    FAMILY_BY_LAUNCH_ID.set(backend.id, provider.id)
  }
}

export function providerDescriptor(id) {
  return PROVIDER_MAP.get(id) ?? null
}

export function providerFamilyForLaunchId(id) {
  if (typeof id !== 'string') return null
  return FAMILY_BY_LAUNCH_ID.get(id.trim().toLowerCase()) ?? null
}

export function isRegisteredProvider(id) {
  return PROVIDER_MAP.has(id)
}

export function isRegisteredProviderOrBackend(id) {
  return typeof id === 'string' && FAMILY_BY_LAUNCH_ID.has(id)
}

export function providerEnvPrefixes(providers = PROVIDERS) {
  return Object.freeze(
    providers.map((provider) => `${provider.id.toUpperCase().replace(/[^A-Z0-9]+/g, '_')}_`),
  )
}

export function isProviderEnvKey(key, extraPrefixes = []) {
  const prefixes = [...providerEnvPrefixes(), ...extraPrefixes]
  return prefixes.some((prefix) => key.startsWith(prefix))
}

export function providerErrorPattern(providers = PROVIDERS) {
  const names = providers.map((provider) => `${escapeRegex(provider.display_name)} error`)
  return new RegExp(`provider_error|${names.join('|')}`, 'i')
}

export function providerEndpointUnhealthyPattern(providers = PROVIDERS) {
  const ids = providers.map((provider) => escapeRegex(provider.id))
  return new RegExp(`(?:${ids.join('|')})_endpoint_unhealthy`, 'i')
}

export function providerUnknownErrorPattern(providers = PROVIDERS) {
  const names = providers.map((provider) => escapeRegex(provider.display_name))
  return new RegExp(`(?:${names.join('|')}) reported an unknown (?:session|assistant) error`, 'i')
}

export function formatProviderChoices(extra = [], providers = PROVIDERS) {
  return [...extra, ...providers.map((provider) => provider.id)].join('|')
}

export function formatBackendChoices(extra = [], providers = PROVIDERS) {
  return [...extra, ...providers.flatMap((provider) => provider.backends.map((backend) => backend.id))].join('|')
}

export function partitionDrillProviders(requestedProviders, supportedProviders, {
  reason = (provider) => `${provider}: no drill implemented`,
  registryProviders = PROVIDERS,
} = {}) {
  const supported = new Set(supportedProviders)
  const known = new Set(supportedProviders)
  for (const provider of registryProviders) {
    known.add(provider.id)
    for (const backend of provider.backends) known.add(backend.id)
  }
  const runnable = []
  const skipped = []
  const seen = new Set()
  for (const raw of requestedProviders) {
    const provider = String(raw).trim()
    if (!provider || seen.has(provider)) continue
    seen.add(provider)
    if (!known.has(provider)) {
      throw new Error(`unknown provider ${JSON.stringify(provider)}`)
    }
    if (supported.has(provider)) {
      runnable.push(provider)
    } else {
      skipped.push({
        provider,
        status: 'skipped',
        reason: typeof reason === 'function' ? reason(provider) : String(reason),
      })
    }
  }
  return { runnable, skipped }
}
