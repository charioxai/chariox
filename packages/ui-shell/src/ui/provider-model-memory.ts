// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  providerCatalogModelLeaf,
} from "@chariox/terminal-domain"

export type ProviderModelMemory = {
  readonly remember: (provider: string, model: string) => void
  readonly modelForProvider: (provider: string) => string | null
  readonly clear: () => void
}

function createProviderModelMemory(): ProviderModelMemory {
  const modelsByProvider = new Map<string, string>()
  return {
    remember(provider, model) {
      const normalizedProvider = provider.trim()
      const normalizedModel = model.trim()
      if (!normalizedProvider || !normalizedModel || normalizedModel === "null") {
        return
      }
      modelsByProvider.set(normalizedProvider, normalizedModel)
    },
    modelForProvider(provider) {
      return modelsByProvider.get(provider.trim()) ?? null
    },
    clear() {
      modelsByProvider.clear()
    },
  }
}

export function rememberedProviderModel(
  memory: Pick<ProviderModelMemory, "modelForProvider"> | null | undefined,
  provider: string,
  options: readonly string[],
): string | null {
  const remembered = memory?.modelForProvider(provider)?.trim()
  if (!remembered) {
    return null
  }
  const exact = options.find((option) => option.trim() === remembered)
  if (exact !== undefined) {
    return exact
  }
  const rememberedLeaf = providerCatalogModelLeaf(remembered)
  return options.find((option) => providerCatalogModelLeaf(option) === rememberedLeaf) ?? null
}

export const browserProviderModelMemory = createProviderModelMemory()
