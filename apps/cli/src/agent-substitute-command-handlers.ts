import { withCompactedReceiptAgent } from "@chariox/kernel-client/runtime-session-normalization"
import type {
  AgentInstance,
  ProviderAccountProfile,
  RuntimeSession,
} from "./cli-types.js"
import {
  formatAgentSubstituteSummary as formatSharedAgentSubstituteSummary,
  type AgentInstance as SharedAgentInstance,
  type SubstituteAccountLabelResolver,
} from "@chariox/kernel-client"
import { providerAccountsForProvider } from "./room-list-provider-accounts.js"
import type { ResolvedAgentReference } from "@chariox/kernel-client/session-agent-resolver"

type FooterTone = "info" | "error"

type AgentConfigUpdatePayload = {
  agent: AgentInstance
  session: RuntimeSession
}

export type AgentSubstituteCommandHandlerDeps = {
  sessionState: () => RuntimeSession
  focusedAgentId: () => string | null
  flashFooter: (message: string, tone: FooterTone) => void
  updateAgentSubstitutes?: (
    sessionId: string,
    agentId: string,
    action: Record<string, unknown>,
  ) => Promise<AgentConfigUpdatePayload>
  applySessionState: (session: RuntimeSession) => void
  refreshAgentPanes: (session: RuntimeSession) => Promise<void>
  resolveSessionAgent: (reference?: string | null) => ResolvedAgentReference
  formatAgentLabel: (agent: AgentInstance | null | undefined) => string
  listProviderAccountProfiles?: (
    provider?: string | null,
  ) => Promise<ProviderAccountProfile[]>
}

export async function handleAgentSubstituteCommand(
  deps: AgentSubstituteCommandHandlerDeps,
  args: string[],
): Promise<void> {
  if (!deps.updateAgentSubstitutes) {
    deps.flashFooter("agent substitute updates are unavailable in this build", "error")
    return
  }
  const subcommand = args[1] ?? "list"
  const subArgs = args.slice(2)
  let agentRefFromFlag: string | undefined
  const filteredArgs: string[] = []
  for (let i = 0; i < subArgs.length; i += 1) {
    if (subArgs[i] === "--agent") {
      const value = subArgs[i + 1]
      if (agentRefFromFlag !== undefined || !value?.trim() || value.startsWith("--")) {
        deps.flashFooter("usage: /agent substitute list|add|remove|move|clear|timeout [--agent a]", "error")
        return
      }
      agentRefFromFlag = value
      i += 1
      continue
    }
    filteredArgs.push(subArgs[i]!)
  }
  const resolved = deps.resolveSessionAgent(agentRefFromFlag ?? deps.focusedAgentId() ?? undefined)
  if (!resolved.agent) {
    deps.flashFooter(resolved.error ?? "no focused agent", "error")
    return
  }
  const agent = resolved.agent
  if (subcommand === "list" || subcommand === "ls") {
    if (filteredArgs.length > 0) {
      deps.flashFooter("usage: /agent substitute list [--agent a]", "error")
      return
    }
    deps.flashFooter(await formatSubstituteSummaryWithAccountLabels(deps, agent), "info")
    return
  }
  const applyUpdate = async (action: Record<string, unknown>) => {
    const payload = await deps.updateAgentSubstitutes!(
      deps.sessionState().id,
      agent.id,
      action,
    )
    deps.applySessionState(withCompactedReceiptAgent(payload.session, payload.agent))
    await deps.refreshAgentPanes(deps.sessionState())
    return payload
  }
  if (subcommand === "add") {
    const addUsage = "usage: /agent substitute add <provider> <model> [--variant v] [--account alias] [--kernel k] [--worktree dir] [--agent a]"
    const provider = filteredArgs[0]
    const model = filteredArgs[1]
    if (!provider?.trim() || provider.startsWith("--") || !model?.trim() || model.startsWith("--")) {
      deps.flashFooter(addUsage, "error")
      return
    }
    let variant: string | undefined
    let accountAlias: string | undefined
    let kernelId: string | undefined
    let worktreeId: string | undefined
    for (let i = 2; i < filteredArgs.length; i += 1) {
      const flag = filteredArgs[i]
      const value = filteredArgs[i + 1]
      if (flag === "--variant" && variant === undefined && value?.trim() && !value.startsWith("--")) {
        variant = value
        i += 1
      } else if (flag === "--account" && accountAlias === undefined && value?.trim() && !value.startsWith("--")) {
        accountAlias = value
        i += 1
      } else if (flag === "--kernel" && kernelId === undefined && value?.trim() && !value.startsWith("--")) {
        kernelId = value
        i += 1
      } else if (flag === "--worktree" && worktreeId === undefined && value?.trim() && !value.startsWith("--")) {
        worktreeId = value
        i += 1
      } else {
        deps.flashFooter(addUsage, "error")
        return
      }
    }
    let accountProfileId: string | null = null
    let accountLabel: string | null = null
    if (accountAlias != null) {
      const resolved = await resolveProviderAccountAlias(deps, provider, accountAlias)
      if (!resolved) {
        return
      }
      accountProfileId = resolved.profile_id
      accountLabel = resolved.label
    }
    const payload = await applyUpdate({
      Add: {
        provider,
        model,
        variant: variant ?? null,
        account_profile: accountProfileId,
        kernel_id: kernelId ?? null,
        worktree_id: worktreeId ?? null,
      },
    })
    const accountSuffix = accountLabel ? ` · account ${accountLabel}` : ""
    deps.flashFooter(`${deps.formatAgentLabel(payload.agent)} substitute added: ${provider}/${model}${variant ? `/${variant}` : ""}${accountSuffix}`, "info")
    return
  }
  if (subcommand === "remove" || subcommand === "rm") {
    const rawIndex = filteredArgs[0] ?? ""
    const index = /^\d+$/.test(rawIndex) ? Number.parseInt(rawIndex, 10) : Number.NaN
    if (filteredArgs.length !== 1 || !Number.isSafeInteger(index)) {
      deps.flashFooter("usage: /agent substitute remove <index> [--agent a]", "error")
      return
    }
    const payload = await applyUpdate({ Remove: { index } })
    deps.flashFooter(`${deps.formatAgentLabel(payload.agent)} substitute ${index} removed`, "info")
    return
  }
  if (subcommand === "move") {
    const rawFrom = filteredArgs[0] ?? ""
    const rawTo = filteredArgs[1] ?? ""
    const fromIndex = /^\d+$/.test(rawFrom) ? Number.parseInt(rawFrom, 10) : Number.NaN
    const toIndex = /^\d+$/.test(rawTo) ? Number.parseInt(rawTo, 10) : Number.NaN
    if (filteredArgs.length !== 2 || !Number.isSafeInteger(fromIndex) || !Number.isSafeInteger(toIndex)) {
      deps.flashFooter("usage: /agent substitute move <from-index> <to-index> [--agent a]", "error")
      return
    }
    const payload = await applyUpdate({ Move: { from_index: fromIndex, to_index: toIndex } })
    deps.flashFooter(`${deps.formatAgentLabel(payload.agent)} substitute moved from ${fromIndex} to ${toIndex}`, "info")
    return
  }
  if (subcommand === "clear") {
    if (filteredArgs.length > 0) {
      deps.flashFooter("usage: /agent substitute clear [--agent a]", "error")
      return
    }
    const payload = await applyUpdate({ Clear: {} })
    deps.flashFooter(`${deps.formatAgentLabel(payload.agent)} substitutes cleared`, "info")
    return
  }
  if (subcommand === "timeout") {
    if (filteredArgs.length !== 1) {
      deps.flashFooter("usage: /agent substitute timeout <ms|Ns|inherit> [--agent a]", "error")
      return
    }
    const timeoutMs = parseSubstitutionTimeoutMs(filteredArgs[0])
    if (timeoutMs === undefined && filteredArgs[0] !== "inherit" && filteredArgs[0] !== "default") {
      deps.flashFooter("usage: /agent substitute timeout <ms|Ns|inherit> [--agent a]", "error")
      return
    }
    const payload = await applyUpdate({ SetTimeout: { timeout_ms: timeoutMs ?? null } })
    deps.flashFooter(`${deps.formatAgentLabel(payload.agent)} substitute timeout: ${timeoutMs == null ? "default" : `${timeoutMs}ms`}`, "info")
    return
  }
  deps.flashFooter("usage: /agent substitute list|add|remove|move|clear|timeout", "error")
}

function parseSubstitutionTimeoutMs(value: string | null | undefined): number | undefined {
  if (!value || value === "inherit" || value === "default") return undefined
  const normalized = value.trim().toLowerCase()
  const match = normalized.match(/^(\d+)(ms|s|m)?$/)
  if (!match) return undefined
  const amount = Number.parseInt(match[1] ?? "", 10)
  const unit = match[2] ?? "ms"
  if (!Number.isSafeInteger(amount)) return undefined
  const result = unit === "m" ? amount * 60_000 : unit === "s" ? amount * 1_000 : amount
  return Number.isSafeInteger(result) ? result : undefined
}

export function formatAgentSubstituteSummary(agent: AgentInstance): string {
  return formatSharedAgentSubstituteSummary(agent as SharedAgentInstance)
}

async function resolveProviderAccountAlias(
  deps: AgentSubstituteCommandHandlerDeps,
  provider: string,
  alias: string,
): Promise<Pick<ProviderAccountProfile, "profile_id" | "label"> | null> {
  if (!deps.listProviderAccountProfiles) {
    deps.flashFooter("provider account inventory is unavailable", "error")
    return null
  }
  const profiles = providerAccountsForProvider(
    await deps.listProviderAccountProfiles(provider),
    provider,
  )
  const profile = profiles.find((entry) =>
    entry.label.localeCompare(alias, undefined, { sensitivity: "accent" }) === 0
  )
  if (profile) {
    return { profile_id: profile.profile_id, label: profile.label }
  }
  deps.flashFooter(`provider account alias ${alias} was not found for ${provider}`, "error")
  return null
}

async function substituteAccountLabelResolver(
  deps: AgentSubstituteCommandHandlerDeps,
): Promise<SubstituteAccountLabelResolver> {
  if (!deps.listProviderAccountProfiles) return () => null
  const profiles = await deps.listProviderAccountProfiles(null).catch(() => [])
  const byId = new Map(profiles.map((profile) => [profile.profile_id, profile]))
  return (provider, accountProfile) =>
    providerAccountsForProvider([...byId.values()], provider)
      .find((profile) => profile.profile_id === accountProfile)?.label ?? null
}

async function formatSubstituteSummaryWithAccountLabels(
  deps: AgentSubstituteCommandHandlerDeps,
  agent: AgentInstance,
): Promise<string> {
  return formatSharedAgentSubstituteSummary(
    agent as SharedAgentInstance,
    await substituteAccountLabelResolver(deps),
  )
}
