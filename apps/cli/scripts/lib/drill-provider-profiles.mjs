import { PROVIDER_BACKEND_IDS, PROVIDER_IDS } from "../../../../scripts/lib/provider-registry.mjs"
import { looksLikeDrillSecretValue } from "./drill-secrets.mjs"

const EXTRA_DRILL_PROVIDER_IDS = Object.freeze(["dev-stub", "opencode-zen"])

export const DRILL_PROVIDER_IDS = Object.freeze(
  [...new Set([...PROVIDER_IDS, ...PROVIDER_BACKEND_IDS, ...EXTRA_DRILL_PROVIDER_IDS])].sort(),
)

export function isKnownDrillProvider(provider) {
  return DRILL_PROVIDER_IDS.includes(provider)
}

export function parseProviderList(value) {
  const providers = String(value ?? "")
    .split(",")
    .map((provider) => provider.trim())
    .filter(Boolean)
  if (providers.length === 0) throw new Error("provider list must contain at least one provider")
  validateDrillProviders(providers, "provider list")
  return providers
}

export function parseProviderAccountAlias(value) {
  const [provider, alias] = String(value ?? "").split("=", 2).map((part) => part.trim())
  if (!provider || !alias) throw new Error("--provider-account must use provider=alias")
  validateProviderAccountAlias(alias)
  return { provider, alias }
}

export function applyProviderAccountAlias(providerAccounts, value) {
  const { provider, alias } = parseProviderAccountAlias(value)
  providerAccounts[provider] = alias
  return providerAccounts
}

export function parseProviderModelOverride(value) {
  const [provider, model] = String(value ?? "").split("=", 2).map((part) => part.trim())
  if (!provider || !model) throw new Error("--provider-model must use provider=model")
  return { provider, model }
}

export function applyProviderModelOverride(providerModels, value) {
  const { provider, model } = parseProviderModelOverride(value)
  providerModels[provider] = model
  return providerModels
}

export function resolveProviderModel(provider, {
  defaultModel,
  providerModels = {},
} = {}) {
  const explicit = providerModels[provider]
  if (explicit) return explicit
  if (provider === "opencode" && !String(defaultModel).includes("/")) return `opencode/${defaultModel}`
  if (provider === "codex" && !String(defaultModel).includes("/")) return codexCliModel(defaultModel)
  return defaultModel
}

export function codexCliModel(model) {
  if (String(model).endsWith("-codex")) return model
  if (/^gpt-5\.[23]$/.test(String(model))) return `${model}-codex`
  return model
}

export function providerProfileMetadata({
  providers,
  skippedProviders = [],
  defaultModel,
  providerModels = {},
  providerAccounts = {},
}) {
  const normalizedProviders = [...new Set((providers ?? []).filter(Boolean))].sort()
  const normalizedSkipped = [...new Set((skippedProviders ?? []).filter(Boolean))].sort()
  validateDrillProviders(normalizedProviders, "provider profile providers")
  validateDrillProviders(normalizedSkipped, "provider profile skipped providers")
  const providerSet = new Set(normalizedProviders)
  const skippedSet = new Set(normalizedSkipped)
  const accountProviders = Object.keys(providerAccounts).sort()
  const activeAccountProviders = []
  for (const provider of accountProviders) {
    validateDrillProvider(provider, "provider account alias provider")
    validateProviderAccountAlias(providerAccounts[provider])
    if (providerSet.has(provider)) {
      activeAccountProviders.push(provider)
    } else if (!skippedSet.has(provider)) {
      throw new Error(`provider account alias references unselected provider: ${provider}`)
    }
  }
  const activeModelProviders = []
  for (const provider of Object.keys(providerModels).sort()) {
    validateDrillProvider(provider, "provider model override provider")
    if (providerSet.has(provider)) {
      activeModelProviders.push(provider)
    } else if (!skippedSet.has(provider)) {
      throw new Error(`provider model override references unselected provider: ${provider}`)
    }
  }
  return {
    providerCount: normalizedProviders.length,
    providers: normalizedProviders.join(","),
    defaultModel,
    providerModelOverrides: activeModelProviders.join(","),
    providerAccountAliases: activeAccountProviders.map((provider) => `${provider}=${providerAccounts[provider]}`).join(","),
  }
}

export function validateDrillProviders(providers, source) {
  if (!Array.isArray(providers) || !providers.every((provider) => typeof provider === "string" && provider.length > 0)) {
    throw new Error(`${source} has invalid providers`)
  }
  for (const [index, provider] of providers.entries()) {
    validateDrillProvider(provider, `${source}[${index}]`)
  }
}

export function validateDrillProvider(provider, source, { label = "provider", message } = {}) {
  if (!isKnownDrillProvider(provider)) {
    if (message !== undefined) {
      throw new Error(typeof message === "function" ? message(provider) : message)
    }
    throw new Error(`${source} has unknown ${label} ${JSON.stringify(provider)}`)
  }
}

function validateProviderAccountAlias(alias) {
  if (typeof alias !== "string" || !/^[a-zA-Z0-9._-]{1,64}$/.test(alias) || looksLikeDrillSecretValue(alias)) {
    throw new Error("provider account alias must be a non-secret label using letters, numbers, dots, dashes, or underscores")
  }
}
