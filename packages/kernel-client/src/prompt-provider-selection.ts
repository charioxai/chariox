import type { AgentInstance, RuntimeProviderRun, RuntimeSession } from "./kernel-types.js"

export type PromptProviderSelectionStartState = {
  readonly providerId?: string | null
  readonly modelId?: string | null
  readonly effort?: string | null
}

export type PromptProviderSelectionOptions = {
  readonly providerRun: RuntimeProviderRun | null
  readonly focusedAgent?: AgentInstance | null
  readonly startState: PromptProviderSelectionStartState
  readonly defaultProvider?: string | null
  readonly defaultModel?: string | null
  readonly defaultEffort?: string | null
}

/**
 * `null` means nothing is selected yet: no configured `config.toml` default,
 * no selection made before the session starts, and no active provider run/agent to inherit
 * from. Callers must treat a `null` field as "a session cannot be started."
 */
export type PromptProviderSelection = {
  readonly provider: string | null
  readonly model: string | null
  readonly effort: string | null
}

export type ProviderModelContextCatalog = {
  readonly all: readonly ProviderModelContextProvider[]
}

export type ProviderModelContextProvider = {
  readonly id: string
  readonly models: Record<string, ProviderModelContextModel | undefined>
}

export type ProviderModelContextModel = {
  readonly limit?: {
    readonly context?: number | null
  } | null
}

export function derivePromptProviderSelection(
  options: PromptProviderSelectionOptions,
): PromptProviderSelection {
  const providerRun = providerRunForPromptSelection(options.providerRun, options.focusedAgent)
  return {
    provider: providerRun?.provider
      ?? normalizePromptProvider(options.focusedAgent?.provider)
      ?? normalizePromptProvider(options.startState.providerId)
      ?? normalizePromptProvider(options.defaultProvider)
      ?? null,
    model: providerRun?.model
      ?? options.focusedAgent?.model
      ?? options.startState.modelId
      ?? options.defaultModel
      ?? null,
    effort: providerRun?.variant
      ?? options.focusedAgent?.effort
      ?? options.startState.effort
      ?? options.defaultEffort
      ?? null,
  }
}

export function providerRunForPromptSelection(
  providerRun: RuntimeProviderRun | null,
  focusedAgent: AgentInstance | null | undefined,
): RuntimeProviderRun | null {
  if (!providerRun || !focusedAgent) {
    return providerRun
  }
  return providerRun.agent_instance_id === focusedAgent.id && runDescribesAgent(providerRun, focusedAgent)
    ? providerRun
    : null
}

export function applyProviderRunProfileToSession(
  session: RuntimeSession,
  providerRun: RuntimeProviderRun | null,
): RuntimeSession {
  const agentId = providerRun?.agent_instance_id
  // A cached run is observational state. Only the kernel-selected current run
  // may refine an agent profile; a replaced or cleared run cannot undo a switch.
  if (!agentId || providerRun.id !== session.active_provider_run_id) {
    return session
  }

  let changed = false
  const agents = session.agents.map((agent) => {
    if (agent.id !== agentId || !runDescribesAgent(providerRun, agent)) {
      return agent
    }
    if (
      agent.model === providerRun.model
      && agent.effort === providerRun.variant
    ) {
      return agent
    }
    changed = true
    return {
      ...agent,
      provider: providerRun.provider,
      model: providerRun.model,
      effort: providerRun.variant,
    }
  })

  return changed ? { ...session, agents } : session
}

export function resolveProviderModelContextLimit(
  catalog: ProviderModelContextCatalog,
  providerId: string,
  modelRef: string,
): number | null {
  if (!catalog || !Array.isArray(catalog.all) || typeof modelRef !== "string") {
    return null
  }
  const normalizedModelRef = modelRef.trim()
  const parsed = normalizedModelRef.includes("/")
    ? splitProviderModelRef(normalizedModelRef)
    : { providerId, modelId: normalizedModelRef }
  if (!parsed) {
    return null
  }

  const provider = catalog.all.find((item) => item?.id === parsed.providerId)
  const models = provider?.models
  if (!models || typeof models !== "object" || !Object.hasOwn(models, parsed.modelId)) {
    return null
  }
  const context = models[parsed.modelId]?.limit?.context
  return typeof context === "number" && Number.isFinite(context) && context > 0 ? context : null
}

export function splitProviderModelRef(modelRef: string): { providerId: string; modelId: string } | null {
  const parts = modelRef.split("/").filter(Boolean)
  if (parts.length < 2) {
    return null
  }
  return {
    providerId: parts.at(-2)!,
    modelId: parts.at(-1)!,
  }
}

export function normalizePromptProvider(provider?: string | null): string | null {
  const trimmed = provider?.trim()
  if (!trimmed || trimmed === "default") {
    return null
  }
  return trimmed
}

// Only the kernel commits a provider switch: a run describes its agent when it
// runs the agent's provider or one of its turn substitutes, so a lagging run of
// the previous provider cannot revert the switch.
function runDescribesAgent(run: RuntimeProviderRun, agent: AgentInstance): boolean {
  return runMatchesProvider(run, agent.provider)
    || (agent.substitutes ?? []).some((substitute) =>
      runMatchesProvider(run, substitute.provider)
      && substitute.model === run.model
      && (!substitute.account_profile || substitute.account_profile === run.account_profile))
}

function normalizeHarnessId(id: string): string {
  return id === "claude" ? "claude-p" : id
}

function runMatchesProvider(run: RuntimeProviderRun, targetProvider: string): boolean {
  const runProvider = normalizeHarnessId(run.provider)
  const target = normalizeHarnessId(targetProvider)
  if (runProvider === target) return true
  if (target !== "opencode") return false
  // OpenCode runs report their upstream backend provider (e.g. "openai") while
  // adapter_key stays "opencode" (or a test stub carrying an opencode/ model ref).
  const adapter = normalizeHarnessId(run.adapter_key)
  return adapter === "opencode" || (adapter !== runProvider && run.model.startsWith("opencode/"))
}
