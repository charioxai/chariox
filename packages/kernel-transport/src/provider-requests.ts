// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { kernelSupportsProviderAccounts } from "./provider-account-requests.js"

const defaultNormalizeModelForBackend = (model: string, provider: string): string =>
  model.startsWith(`${provider}/`) ? model.slice(provider.length + 1) : model

let normalizeModelForBackend: (model: string, provider: string) => string = defaultNormalizeModelForBackend

export function setLaunchModelNormalizer(
  normalizer: ((model: string, provider: string) => string) | null,
): void {
  normalizeModelForBackend = normalizer ?? defaultNormalizeModelForBackend
}
export {
  providerAccountsMinimumProtocolVersion,
  providerLoginMethodMinimumProtocolVersion,
  nativeProviderAccountImportMinimumProtocolVersion,
  kernelSupportsProviderAccounts,
  kernelSupportsProviderLoginMethod,
  kernelSupportsNativeProviderAccountImport,
  listProviderAccountProfilesRequest,
  createProviderAccountProfileRequest,
  linkProviderAccountProfileRequest,
  importNativeProviderAccountProfileRequest,
  renameProviderAccountProfileRequest,
  setProviderAccountClaudeModeRequest,
  setDefaultProviderAccountProfileRequest,
  refreshProviderAccountProfileRequest,
  removeProviderAccountProfileRequest,
  deleteProviderAccountProfileDataRequest,
  startProviderLoginRequest,
  getProviderLoginStatusRequest,
  sendProviderLoginInputRequest,
  cancelProviderLoginRequest,
  logoutProviderRequest,
} from "./provider-account-requests.js"

export function launchProviderRunRequest(
  sessionId: string,
  provider: string,
  accountProfile: string,
  model: string,
  effort: string,
  agentId?: string | null,
  native?: {
    readonly structuredEndpoint?: string | null
    readonly providerSessionId?: string | null
    readonly nativeTui?: boolean | null
  } | null,
) {
  const normalizedModel = normalizeModelForBackend(model, provider)
  const request: Record<string, unknown> = {
    session_id: sessionId,
    agent_id: agentId ?? null,
    adapter_key: provider,
    provider,
    account_profile: accountProfile,
    model: normalizedModel,
    variant: effort.trim() || null,
  }
  if (native) {
    request.structured_endpoint = native.structuredEndpoint ?? null
    request.provider_session_id = native.providerSessionId ?? null
    request.native_tui = native.nativeTui ?? false
  }
  return {
    LaunchProviderRun: {
      ...request,
    },
  }
}

export type LaunchProviderRunsRequestItem = {
  readonly sessionId: string
  readonly provider: string
  readonly accountProfile: string
  readonly model: string
  readonly effort: string
  readonly agentId?: string | null
  readonly native?: {
    readonly structuredEndpoint?: string | null
    readonly providerSessionId?: string | null
    readonly nativeTui?: boolean | null
  } | null
}

export function launchProviderRunsRequest(
  launches: readonly LaunchProviderRunsRequestItem[],
  maxConcurrency?: number | null,
) {
  validateProviderRunBatch(launches)
  return {
    LaunchProviderRuns: {
      max_concurrency: maxConcurrency ?? null,
      launches: launches.map((launch) => launchProviderRunRequest(
        launch.sessionId,
        launch.provider,
        launch.accountProfile,
        launch.model,
        launch.effort,
        launch.agentId,
        launch.native,
      ).LaunchProviderRun),
    },
  }
}

function validateProviderRunBatch(launches: readonly LaunchProviderRunsRequestItem[]): void {
  const firstSessionId = launches[0]?.sessionId
  if (firstSessionId && launches.some((launch) => launch.sessionId !== firstSessionId)) {
    throw new Error("provider batch launch cannot span multiple sessions yet")
  }
  const seenTargets = new Set<string>()
  for (const launch of launches) {
    const target = launch.agentId ?? "__focused_agent__"
    if (seenTargets.has(target)) {
      throw new Error("provider batch launch contains duplicate target agents")
    }
    seenTargets.add(target)
  }
}

export type ProviderCatalogExecutionLocation =
  | { kind: "local" }
  | { kind: "worker"; kernel_ref: string }
  | { kind: "slice"; slice_ref: string }


export function getProviderCatalogRequest(protocolVersion: number | null | undefined, options: {
  provider?: string | null
  accountProfile?: string | null
  executionLocation?: ProviderCatalogExecutionLocation
} = {}) {
  if (protocolVersion != null && !kernelSupportsProviderAccounts(protocolVersion)) {
    return { GetProviderCatalog: null }
  }
  if (protocolVersion == null) return { GetProviderCatalog: {} }
  return {
    GetProviderCatalog: {
      provider: options.provider ?? null,
      account_profiles: options.provider && options.accountProfile
        ? { [options.provider]: options.accountProfile }
        : {},
      execution_location: options.executionLocation ?? { kind: "local" },
    },
  }
}

export function listProviderProcessesRequest(provider?: string | null) {
  return {
    ListProviderProcesses: {
      provider: provider ?? null,
    },
  }
}

export function teardownProviderProcessesRequest(provider?: string | null, force = false) {
  return {
    TeardownProviderProcesses: {
      provider: provider ?? null,
      force,
    },
  }
}

// same owner-kernel Vault request as the TUI; no browser token capture.
export const providerSetupTokenMinimumProtocolVersion = 411
export function runClaudeSetupTokenRequest(accountProfile: string, replace: boolean, protocolVersion?: number | null, sessionId?: string | null) {
  if ((protocolVersion ?? 0) < providerSetupTokenMinimumProtocolVersion) {
    throw new Error(`Claude setup token capture requires kernel protocol ${providerSetupTokenMinimumProtocolVersion} or newer`)
  }
  return { SetProviderAccountCredential: {
    provider: "claude", account_profile: accountProfile, value: "", run: true, overwrite: replace,
    ...(sessionId ? { session_id: sessionId } : {}),
  } }
}
