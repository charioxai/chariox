// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  defaultFreeformProvider,
  freeformModes,
  freeformPermissions,
  freeformVariants,
} from "./freeform-agent-defaults.js"
import {
  modelIdForBackend,
  providerCatalogItemBelongsToBackend,
  providerCatalogModelOptions,
} from "@chariox/terminal-domain"
import { modelDisplayName } from "../ui/model-display.js"
import type { ProviderAccountProfile, ProviderCatalog, ProviderCatalogStatus } from "@chariox/kernel-transport/runtime-types"
import {
  type ProviderModelMemory,
} from "../ui/provider-model-memory.js"
import {
  providerAccountAdmissionBlocked,
  providerAccountProfileSupportsModel,
  providerAccountProfilesForModel,
  providerAccountProfilesForProvider,
} from "@chariox/terminal-domain"
import { providerAccountStateIsReady } from "../ui/provider-account-readiness.js"
import { spawnAccountBlockedMessage } from "./freeform-account-state.js"




export { providerCatalogItemBelongsToBackend } from "@chariox/terminal-domain"

const freeformFooterFields = ["provider", "account", "model", "variant", "mode", "permission"] as const

type FreeformFooterField = typeof freeformFooterFields[number]


type LiveModelChoice = {
  readonly value: string
  readonly label: string
}




export type FreeformConfigProjectionContext = {
  readonly kernelConnected?: boolean
  readonly live: boolean
  readonly providerCatalog: ProviderCatalog | null
  readonly providerAccounts?: readonly ProviderAccountProfile[]
  readonly providerCatalogStatus?: ProviderCatalogStatus
  readonly providerModelMemory?: Pick<ProviderModelMemory, "modelForProvider"> | null
}

type FreeformConfig = {
  readonly provider: string
  readonly account?: string
  readonly model: string
  readonly variant: string
  readonly mode: typeof freeformModes[number]
  readonly permission: typeof freeformPermissions[number]
}


export type FreeformConfigValues = Partial<Record<FreeformFooterField, string>>








export function freeformConfigFromValues(
  values: FreeformConfigValues,
  options: { readonly live: boolean },
): FreeformConfig {
  const provider = values.provider?.trim() ?? ""
  const normalizedProvider = options.live
    ? provider || "null"
    : provider || defaultFreeformProvider
  const model = values.model?.trim() ?? ""
  const account = values.account?.trim() || ""
  const mode = values.mode?.trim() ?? ""
  const permission = values.permission?.trim() ?? ""
  return {
    provider: normalizedProvider,
    account,
    model: options.live
      ? model || "null"
      : model,
    variant: normalizeFreeformVariant(values.variant ?? "", options),
    mode: freeformModes.includes(mode as typeof freeformModes[number])
      ? mode as typeof freeformModes[number]
      : "build",
    permission: freeformPermissions.includes(permission as typeof freeformPermissions[number])
      ? permission as typeof freeformPermissions[number]
      : "yolo",
  }
}




function normalizeFreeformVariant(value: string, options: { readonly live: boolean }): string {
  const normalized = value.trim()
  if (!options.live) {
    return freeformVariants.includes(normalized as typeof freeformVariants[number])
      ? normalized
      : "default"
  }
  return normalized || "null"
}



function modelLabelsForProvider(
  provider: string,
  catalog: ProviderCatalog | null,
): ReadonlyMap<string, string> {
  return new Map(liveModelChoicesForProvider(provider, catalog).map((option) => [option.value, option.label]))
}

/** One display name for a model everywhere: the catalog's, or the id while no catalog lists it. */
export function liveModelLabel(provider: string, model: string, catalog: ProviderCatalog | null): string {
  return modelLabelsForProvider(provider, catalog).get(model) ?? modelDisplayName(model)
}

function liveModelChoicesForProvider(
  provider: string,
  catalog: ProviderCatalog | null,
): readonly LiveModelChoice[] {
  if (!catalog) {
    return []
  }
  const choices = providerCatalogModelOptions(catalog, provider).map((option) => ({
    value: modelIdForBackend(option.id, provider),
    label: provider === "opencode" ? `${option.label} · ${option.providerName}` : option.label,
  }))
  return [...new Map(choices.map((option) => [option.value, option])).values()]
}


export function freeformModelDisplayValue(
  provider: string,
  model: string,
  catalog: ProviderCatalog | null,
): string {
  const normalized = model.trim()
  if (!normalized) {
    return "null"
  }
  const directBackendModel = modelIdForBackend(normalized, provider)
  if (directBackendModel !== normalized) {
    return directBackendModel || "null"
  }
  if (provider === "opencode" && normalized.includes("/")) {
    return normalized
  }
  if (!catalog || !normalized.includes("/")) {
    return normalized
  }
  const connected = new Set(catalog.connected)
  for (const item of catalog.all) {
    if (!connected.has(item.id) || !providerCatalogItemBelongsToBackend(item.id, provider)) {
      continue
    }
    const prefix = `${item.id}/`
    if (normalized.startsWith(prefix)) {
      return normalized.slice(prefix.length) || "null"
    }
  }
  return normalized
}


/**
 * Shared mutation gate for existing-agent config surfaces: null when the
 * selected binding is a ready profile, otherwise an actionable message.
 * Undefined inventory means it has not arrived yet; an empty list means the
 * kernel genuinely has no accounts for this provider.
 */
export function freeformAccountMutationBlocked(
  provider: string,
  accountId: string | null | undefined,
  profiles: readonly ProviderAccountProfile[] | undefined,
  model?: string | null,
): string | null {
  if (profiles === undefined) {
    return spawnAccountBlockedMessage({ kind: "loading" }, provider)
  }
  const providerOwned = providerAccountProfilesForProvider(provider, profiles)
  if (!providerOwned.length) {
    return spawnAccountBlockedMessage({ kind: "empty" }, provider)
  }
  const selectedId = accountId?.trim() ?? ""
  const selectedProviderProfile = selectedId && selectedId !== "default"
    ? providerOwned.find((candidate) => candidate.profile_id === selectedId) ?? null
    : null
  if (selectedProviderProfile && !providerAccountProfileSupportsModel(selectedProviderProfile, model)) {
    return `The ${provider} account "${selectedProviderProfile.label}" has no credentials for ${model ?? "the selected model"}; choose an account for that service.`
  }
  const owned = providerAccountProfilesForModel(provider, providerOwned, model)
  if (!owned.length) {
    return `No ${provider} account has credentials for ${model ?? "the selected model"}; add or import the matching service, then retry.`
  }
  const id = selectedId
  const profile = id && id !== "default"
    ? owned.find((candidate) => candidate.profile_id === id) ?? null
    : null
  if (!providerAccountStateIsReady(profile?.auth_state)
    || (profile && providerAccountAdmissionBlocked(profile, Date.now(), model))) {
    return spawnAccountBlockedMessage({ kind: "ready", profiles: owned }, provider, profile, model)
  }
  return null
}
