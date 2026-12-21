// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
type SliceAuthSummaryLike = {
  readonly provider: string
  readonly state?: string | null
  readonly auth_type?: string | null
  readonly account_id?: string | null
  readonly email?: string | null
  readonly organization_id?: string | null
  readonly organization_name?: string | null
  readonly subscription_type?: string | null
  readonly alias?: string | null
}

type SliceRecordLike = {
  readonly id?: string | null
  readonly name?: string | null
  readonly status?: string | null
  readonly last_error?: string | null
  readonly last_operation_status?: string | null
  readonly display_mode?: string | null
  readonly worktree_id?: string | null
  readonly workspace_mount?: string | null
  readonly workspace_id?: string | null
  readonly agent_ids?: readonly string[] | null
  readonly providers?: readonly string[] | null
  readonly provider_auth?: readonly SliceAuthSummaryLike[] | null
  readonly relay_endpoint?: {
    readonly url?: string | null
    readonly private?: boolean | null
  } | null
}

type SliceProviderAuthCoverage = {
  readonly providers: readonly string[]
  readonly authProviders: readonly string[]
  readonly missingProviders: readonly string[]
  readonly staleProviders: readonly string[]
  readonly hasHealthyCoverage: boolean
  readonly needsAttention: boolean
}

export function formatSliceScope(slice: SliceRecordLike, emptyLabel = "no worktree"): string {
  return slice.worktree_id || slice.workspace_mount || slice.workspace_id || emptyLabel
}

export function formatSliceAgentOccupancy(
  agentIds: readonly string[] | null | undefined,
  options: { readonly emptyLabel?: string | null } = {},
): string | null {
  if (!agentIds) {
    return null
  }
  const agents = agentIds.map((agent) => agent.trim()).filter(Boolean)
  if (agents.length === 0) {
    return options.emptyLabel === null ? null : options.emptyLabel ?? "0 agents"
  }
  const shown = agents.slice(0, 3).join(", ")
  const more = agents.length > 3 ? ` +${agents.length - 3} more` : ""
  return `${agents.length} agent${agents.length === 1 ? "" : "s"}: ${shown}${more}`
}

export function formatSliceRelayLabel(
  slice: SliceRecordLike,
  options: { readonly includeUrl?: boolean } = {},
): string | null {
  const endpoint = slice.relay_endpoint
  if (!endpoint?.url) {
    return null
  }
  const label = endpoint.private === true
    ? "private"
    : endpoint.private === false
      ? "shared"
      : "unknown"
  return options.includeUrl ? `${label}:${endpoint.url}` : label
}

function formatSliceAuthIdentity(auth: SliceAuthSummaryLike): string {
  const identity = auth.email
    || auth.account_id
    || auth.auth_type
    || fallbackSliceAuthIdentity(auth.state || "unknown")
  if (auth.alias && auth.alias !== identity) {
    return `${auth.alias} (${identity})`
  }
  return identity
}

export function formatSliceBackendProviderAccount(
  slice: SliceRecordLike,
  provider: string,
): string | null {
  return formatProviderAccountForBackend(slice.provider_auth ?? [], provider, slice.providers ?? [])
}

export function sliceProviderHasReadyAccount(
  slice: SliceRecordLike,
  provider: string,
): boolean {
  const providerId = provider.trim()
  if (!providerId) {
    return false
  }
  const account = (slice.provider_auth ?? []).find((auth) => providerMatches(auth.provider, providerId))
  return Boolean(account && !sliceAuthNeedsAttention(account.state || "unknown"))
}

function formatProviderAccountForBackend(
  accounts: readonly SliceAuthSummaryLike[] | null | undefined,
  provider: string,
  advertisedProviders: readonly string[] | null | undefined = undefined,
): string | null {
  const providerId = provider.trim()
  if (!providerId) {
    return null
  }
  const account = (accounts ?? []).find((auth) => providerMatches(auth.provider, providerId))
  if (account) {
    return account.alias?.trim()
      || account.email?.trim()
      || shortAccountId(account.account_id)
      || fallbackSliceAuthIdentity(account.state || "unknown")
  }
  const targeted = uniqueProviders(advertisedProviders ?? []).some((target) => providerMatches(target, providerId))
  return targeted ? "auth missing" : null
}

export function formatSliceProviderAuth(
  auth: SliceAuthSummaryLike,
  options: {
    readonly includeProvider?: boolean
    readonly separator?: ":" | " " | "="
    readonly includeOrgPlan?: boolean
  } = {},
): string {
  const state = auth.state || "unknown"
  const stateDetail = sliceAuthNeedsAttention(state) ? `state ${state}` : ""
  const details = options.includeOrgPlan === false
    ? [stateDetail].filter(Boolean)
    : [
        stateDetail,
        auth.organization_name || auth.organization_id ? `org ${auth.organization_name || auth.organization_id}` : "",
        auth.subscription_type ? `plan ${auth.subscription_type}` : "",
      ].filter(Boolean)
  const identity = formatSliceAuthIdentity(auth)
  return [
    options.includeProvider === false
      ? identity
      : `${auth.provider}${options.separator ?? ":"}${identity}`,
    ...details,
  ].join(" · ")
}

export function formatSliceProviderAccounts(
  slice: SliceRecordLike,
  options: {
    readonly emptyLabel?: string | null
    readonly separator?: ":" | " " | "="
    readonly includeOrgPlan?: boolean
    readonly limit?: number
    readonly joiner?: string
    readonly overflow?: "compact" | "more"
  } = {},
): string | null {
  const accounts = slice.provider_auth ?? []
  if (accounts.length === 0) {
    return options.emptyLabel === null ? null : options.emptyLabel ?? "none"
  }
  const limit = options.limit && options.limit > 0 ? options.limit : accounts.length
  const visible = accounts.slice(0, limit).map((auth) => formatSliceProviderAuth(auth, {
    separator: options.separator ?? "=",
    includeOrgPlan: options.includeOrgPlan,
  }))
  const remaining = accounts.length - visible.length
  const suffix = remaining <= 0
    ? ""
    : options.overflow === "compact"
      ? `,+${remaining}`
      : `, +${remaining} more`
  return `${visible.join(options.joiner ?? ", ")}${suffix}`
}

export function formatSliceProviderAuthStatus(slice: SliceRecordLike): string {
  const coverage = sliceProviderAuthCoverage(slice)
  const parts = [
    coverage.missingProviders.length > 0 ? `missing ${formatProviderList(coverage.missingProviders)}` : null,
    coverage.staleProviders.length > 0 ? `refresh ${formatProviderList(coverage.staleProviders)}` : null,
  ].filter((part): part is string => Boolean(part))
  if (parts.length > 0) {
    return parts.join("; ")
  }
  if (coverage.providers.length > 0) {
    return `ready ${formatProviderList(coverage.providers)}`
  }
  return "no provider targets"
}

export function formatSliceNextAction(slice: SliceRecordLike): string | null {
  const storageRecovery = sliceStorageRecoveryAction(slice)
  if (storageRecovery) {
    return storageRecovery
  }
  const coverage = sliceProviderAuthCoverage(slice)
  const providers = coverage.providers
  if (slice.status === "unhealthy") {
    return "inspect logs and audit, then start or delete/recreate the slice"
  }
  if (slice.status === "running" && !slice.relay_endpoint?.url) {
    return "check relay connectivity or restart the slice"
  }
  if (slice.display_mode === "headed" && !slice.relay_endpoint?.url) {
    return "start the slice, then open screen once the relay endpoint appears"
  }
  if (slice.last_operation_status === "failed") {
    return "open logs and audit, then retry the failed operation after fixing the error"
  }
  if (providers.length === 0) {
    return `open ${formatSliceScreenCommand(slice)} to configure provider CLIs before spawning agents there`
  }
  const actions = [
    coverage.missingProviders.length > 0
      ? `import or login provider accounts${formatProviderActionTarget(coverage.missingProviders)} ${formatProviderRecoverySuffix(formatSliceAuthRecoveryCommands(slice, coverage.missingProviders))}`
      : null,
    coverage.staleProviders.length > 0
      ? `refresh provider login${formatProviderActionTarget(coverage.staleProviders)} ${formatProviderRecoverySuffix(formatSliceAuthLoginRecoveryCommands(slice, coverage.staleProviders))}`
      : null,
  ].filter((action): action is string => Boolean(action))
  if (actions.length > 0) {
    return actions.join("; ")
  }
  return null
}

function sliceStorageRecoveryAction(slice: SliceRecordLike): string | null {
  if (!slice.last_error) {
    return null
  }
  const normalized = slice.last_error.toLowerCase()
  const storageFailure = normalized.includes("no space left on device")
    || normalized.includes("slice storage preflight failed")
    || normalized.includes("needs more free space")
  return storageFailure
    ? `free Docker/Colima disk or delete unused slice containers/volumes; then restart slice ${formatSliceCommandRef(slice)} or recreate it if startup still fails`
    : null
}

function addAuthMatchKeys(target: Set<string>, authProvider: string): void {
  const normalized = normalizeProviderAuthFamily(authProvider)
  target.add(normalized)
  for (let idx = normalized.indexOf(":"); idx > 0; idx = normalized.indexOf(":", idx + 1)) {
    target.add(normalized.slice(0, idx))
  }
}

function authMatchesAdvertised(authProvider: string, advertised: ReadonlySet<string>): boolean {
  const normalized = normalizeProviderAuthFamily(authProvider)
  if (advertised.has(normalized)) return true
  for (let idx = normalized.indexOf(":"); idx > 0; idx = normalized.indexOf(":", idx + 1)) {
    if (advertised.has(normalized.slice(0, idx))) return true
  }
  return false
}

export function sliceProviderAuthCoverage(slice: SliceRecordLike): SliceProviderAuthCoverage {
  const providers = sliceProviders(slice)
  const authProviders = uniqueProviders((slice.provider_auth ?? []).map((entry) => entry.provider))
  const coveredAdvertised = new Set<string>()
  for (const authProvider of authProviders) addAuthMatchKeys(coveredAdvertised, authProvider)
  const missingProviders = providers.filter((provider) => !coveredAdvertised.has(normalizeProviderAuthFamily(provider)))
  const advertisedFamilies = new Set(providers.map((provider) => normalizeProviderAuthFamily(provider)))
  const staleProviders = uniqueProviders((slice.provider_auth ?? [])
    .filter((entry) => sliceAuthNeedsAttention(entry.state || "unknown"))
    .map((entry) => entry.provider)
    .filter((authProvider) => authMatchesAdvertised(authProvider, advertisedFamilies)))
  return {
    providers,
    authProviders,
    missingProviders,
    staleProviders,
    hasHealthyCoverage: providers.length > 0 && missingProviders.length === 0 && staleProviders.length === 0,
    needsAttention: providers.length === 0 || missingProviders.length > 0 || staleProviders.length > 0,
  }
}

function sliceAuthNeedsAttention(state: string): boolean {
  return state !== "configured" && state !== "authenticated"
}

function sliceProviders(slice: SliceRecordLike): readonly string[] {
  const providers = uniqueProviders(slice.providers ?? [])
  if (providers.length > 0) {
    return providers
  }
  return uniqueProviders((slice.provider_auth ?? []).map((auth) => auth.provider))
}

function formatProviderActionTarget(providers: readonly string[]): string {
  const unique = uniqueProviders(providers)
  return unique.length > 0 ? ` for ${unique.join(", ")}` : " for this slice"
}

function formatProviderList(providers: readonly string[], limit = 3): string {
  const unique = uniqueProviders(providers)
  const visible = unique.slice(0, limit).join(", ")
  const suffix = unique.length > limit ? `, +${unique.length - limit} more` : ""
  return `${visible}${suffix}`
}

function formatProviderRecoverySuffix(instruction: string): string {
  return instruction.startsWith("/") ? `with ${instruction}` : `by ${instruction}`
}

function uniqueProviders(providers: readonly string[]): string[] {
  return [...new Set(providers.map((provider) => provider.trim()).filter(Boolean))]
}

function providerMatches(authProvider: string, advertisedProvider: string): boolean {
  const auth = normalizeProviderAuthFamily(authProvider)
  const advertised = normalizeProviderAuthFamily(advertisedProvider)
  return auth === advertised || auth.startsWith(`${advertised}:`)
}

function normalizeProviderAuthFamily(provider: string): string {
  return provider === "claude-headless" || provider === "claude-p" ? "claude" : provider
}

function shortAccountId(accountId?: string | null): string {
  const id = accountId?.trim() ?? ""
  if (id.length <= 16) {
    return id
  }
  return `${id.slice(0, 8)}...${id.slice(-4)}`
}

function fallbackSliceAuthIdentity(state: string): string {
  return sliceAuthNeedsAttention(state) ? "auth missing" : "account unknown"
}

function formatSliceAuthRecoveryCommands(slice: SliceRecordLike, providers: readonly string[]): string {
  const sliceRef = formatSliceCommandRef(slice)
  if (!sliceRef) {
    return `selecting this slice, then importing or logging in ${formatProviderList(providers)}`
  }
  return formatProviderRecoveryCommands(providers, (provider) =>
    `${formatSliceAuthImportCommand(sliceRef, provider)} or ${formatSliceAuthLoginCommand(sliceRef, provider)}`)
}

function formatSliceAuthLoginRecoveryCommands(slice: SliceRecordLike, providers: readonly string[]): string {
  const sliceRef = formatSliceCommandRef(slice)
  if (!sliceRef) {
    return `selecting this slice, then refreshing ${formatProviderList(providers)}`
  }
  return formatProviderRecoveryCommands(providers, (provider) => formatSliceAuthLoginCommand(sliceRef, provider))
}

function formatProviderRecoveryCommands(providers: readonly string[], commandForProvider: (provider: string) => string): string {
  const unique = uniqueProviders(providers)
  if (unique.length === 0) {
    return "the matching /slice auth import or /slice auth login command shown after provider discovery"
  }
  return unique
    .map((provider, index) => index === 0 ? commandForProvider(provider) : `for ${provider} use ${commandForProvider(provider)}`)
    .join("; ")
}

function formatSliceAuthImportCommand(sliceRef: string, provider: string): string {
  return `/slice auth import ${sliceRef} ${provider}`
}

function formatSliceAuthLoginCommand(sliceRef: string, provider: string): string {
  return `/slice auth login ${sliceRef} ${provider}`
}

function formatSliceScreenCommand(slice: SliceRecordLike): string {
  const sliceRef = formatSliceCommandRef(slice)
  return sliceRef ? `/slice screen ${sliceRef}` : "this slice's screen"
}

function formatSliceCommandRef(slice: SliceRecordLike): string | null {
  return slice.name?.trim() || slice.id?.trim() || null
}
