import type {
  AgentInstance,
  RuntimeProviderRun,
} from "./cli-types.js"
import type { ProviderCatalog } from "./provider-catalog.js"
import type {
  PromptMetaPart,
  PromptUsageMeta,
  PromptMetaStateOptions,
} from "@chariox/kernel-client/prompt-meta"
import {
  derivePromptMetaState,
  derivePromptUsageState,
} from "@chariox/kernel-client/prompt-meta"
import {
  derivePromptProviderSelection,
} from "@chariox/kernel-client/prompt-provider-selection"
import type { RoomListState } from "./room-list-types.js"

export type ProviderPromptProjectionDefaults = {
  provider?: string
  accountProfile?: string
  model: string
  effort: string
}

export type ProviderPromptProjectionControllerDeps = {
  getProviderRun: () => RuntimeProviderRun | null
  getFocusedAgent: () => AgentInstance | null
  getRoomListState: () => RoomListState
  getDefaults: () => ProviderPromptProjectionDefaults
  getProviderCatalog: () => ProviderCatalog
}

export function createProviderPromptProjectionController(
  deps: ProviderPromptProjectionControllerDeps,
) {
  const providerSelectionOptions = (): PromptMetaStateOptions => {
    const defaults = deps.getDefaults()
    const options = {
      providerRun: deps.getProviderRun(),
      focusedAgent: deps.getFocusedAgent(),
      startState: deps.getRoomListState(),
      defaultModel: defaults.model,
      defaultEffort: defaults.effort,
    }
    return defaults.provider
      ? { ...options, defaultProvider: defaults.provider }
      : options
  }

  const currentProviderSelection = (): {
    provider: string
    accountProfile: string
    model: string
    effort: string
  } => {
    const selection = derivePromptProviderSelection(providerSelectionOptions())
    const defaults = deps.getDefaults()
    return {
      provider: selection.provider ?? defaults.provider ?? "",
      accountProfile: deps.getProviderRun()?.account_profile
        ?? deps.getFocusedAgent()?.account_profile
        ?? deps.getRoomListState().accountProfileId
        ?? defaults.accountProfile
        ?? "default",
      model: selection.model ?? defaults.model,
      effort: selection.effort ?? defaults.effort,
    }
  }

  return {
    currentProviderSelection,

    promptMetaParts(): PromptMetaPart[] {
      return derivePromptMetaState(providerSelectionOptions())
    },

    promptUsageMeta(): PromptUsageMeta | null {
      return derivePromptUsageState({
        providerRun: deps.getProviderRun(),
        focusedAgent: deps.getFocusedAgent(),
        catalog: deps.getProviderCatalog(),
      })
    },

    currentModelId(): string {
      return currentProviderSelection().model
    },

    currentVariantId(): string {
      return currentProviderSelection().effort
    },
  }
}
