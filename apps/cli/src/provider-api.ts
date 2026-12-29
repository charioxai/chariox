// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { listProviderAccountCopyOffersRequest, copyProviderAccountFromKernelRequest, type ProviderAccountCopyOffer, type ProviderAccountCopyReceipt, type ProviderAccountCopyWait, type ProviderAccountCopyProgress } from "@chariox/kernel-client"
import {
  normalizeRuntimeSession,
  type ProviderAuthStatus,
  type ProviderAccountProfile,
  type ProviderLoginStart,
  type ProviderLoginStatus,
  type ProviderLogoutResult,
  type ProviderLogoutOutcome,
  type ProviderProcessInfo,
  type RuntimeProviderRun,
  type RuntimeSession,
  type SessionConfigState,
} from "./cli-types.js"
import type { LocalIpcClient } from "./ipc.js"
import type { CharioxLogger } from "./logging.js"
import {
  getProviderAuthStatusRequest,
  getProviderAccountProfileRequest,
  getProviderLoginStatusRequest,
  sendProviderLoginInputRequest,
  setProviderAccountCredentialRequest,
  type ProviderAccountCredentialRequestContext,
  cancelProviderLoginRequest,
  listProviderAccountProfilesRequest,
  createProviderAccountProfileRequest,
  linkProviderAccountProfileRequest,
  importNativeProviderAccountProfileRequest,
  renameProviderAccountProfileRequest,
  setDefaultProviderAccountProfileRequest,
  refreshProviderAccountProfileRequest,
  removeProviderAccountProfileRequest,
  deleteProviderAccountProfileDataRequest,
  getProviderCatalogRequest,
  getProviderCommandCatalogsRequest,
  getProviderRunRequest,
  launchProviderRunRequest,
  launchProviderRunsRequest,
  listProviderProcessesRequest,
  logoutProviderRequest,
  startProviderLoginRequest,
  teardownProviderProcessesRequest,
  updateSessionConfigRequest,
} from "./ipc-requests.js"
import { expectVariant } from "./ipc-response.js"
import {
  unavailableProviderCatalog,
  type ProviderCatalog,
} from "./provider-catalog.js"
import {
  registerProviderCommandCatalogs,
  unavailableProviderCommandCatalogs,
  type ProviderCommandCatalogs,
} from "./provider-command-catalog.js"
import { describeCliError } from "./runtime.js"
import { sendWithProtocolMinimum } from "./protocol-minimum-diagnostic.js"

export async function getProviderCatalog(
  client: LocalIpcClient,
  logger?: CharioxLogger | null,
  options: Parameters<typeof getProviderCatalogRequest>[0] = {},
  fallbackOnError = true,
): Promise<ProviderCatalog> {
  try {
    const response = await client.send<Record<string, unknown>>(getProviderCatalogRequest(options))
    const payload = expectVariant<{ catalog: ProviderCatalog }>(response, "ProviderCatalog")
    logger?.info("Received provider catalog from daemon", {
      provider_count: payload.catalog.all.length,
      providers: payload.catalog.all.map((p) => ({ id: p.id, model_count: Object.keys(p.models).length })),
      connected: payload.catalog.connected,
    })
    return { ...payload.catalog, source: "daemon" }
  } catch (error) {
    if (!fallbackOnError) throw error
    const message = describeCliError(error)
    logger?.warn("provider catalog lookup failed; using fallback catalog", {
      error: message,
    })
    return unavailableProviderCatalog({ source: "local_fallback", unavailableReason: message })
  }
}

export async function getProviderCommandCatalogs(
  client: LocalIpcClient,
  logger?: CharioxLogger | null,
  fallbackOnError = true,
): Promise<ProviderCommandCatalogs> {
  try {
    const response = await client.send<Record<string, unknown>>(getProviderCommandCatalogsRequest())
    const payload = expectVariant<{ catalogs: ProviderCommandCatalogs }>(response, "ProviderCommandCatalogs")
    logger?.info("Received provider command catalogs from daemon", {
      providers: Object.values(payload.catalogs).map((catalog) => ({
        provider: catalog.provider,
        command_count: catalog.commands.length,
        source: catalog.source,
        discovery: catalog.discovery,
      })),
    })
    return registerProviderCommandCatalogs(Object.fromEntries(
      Object.entries(payload.catalogs).map(([provider, catalog]) => [
        provider,
        { ...catalog, catalog_source: "daemon" as const },
      ]),
    ) as ProviderCommandCatalogs)
  } catch (error) {
    if (!fallbackOnError) throw error
    const message = describeCliError(error)
    logger?.warn("provider command catalog lookup failed; using fallback command catalogs", {
      error: message,
    })
    return unavailableProviderCommandCatalogs({ catalogSource: "local_fallback", unavailableReason: message })
  }
}

function hasOwnVariant(response: unknown, variant: string): boolean {
  return typeof response === "object"
    && response !== null
    && !Array.isArray(response)
    && Object.prototype.hasOwnProperty.call(response, variant)
}

function requireArrayField<T>(value: unknown, label: string): T[] {
  if (!Array.isArray(value)) {
    throw new Error(`kernel returned a malformed ${label} list`)
  }
  return value as T[]
}

export async function listProviderProcesses(
  client: LocalIpcClient,
  provider?: string | null,
): Promise<ProviderProcessInfo[]> {
  const response = await client.send<Record<string, unknown>>(
    listProviderProcessesRequest(provider),
  )
  return requireArrayField<ProviderProcessInfo>(
    expectVariant<{ processes: ProviderProcessInfo[] }>(response, "ProviderProcessesListed").processes,
    "provider processes",
  )
}

export async function teardownProviderProcesses(
  client: LocalIpcClient,
  provider?: string | null,
): Promise<ProviderProcessInfo[]> {
  const response = await client.send<Record<string, unknown>>(
    teardownProviderProcessesRequest(provider),
  )
  return requireArrayField<ProviderProcessInfo>(
    expectVariant<{ processes: ProviderProcessInfo[] }>(response, "ProviderProcessesTornDown").processes,
    "provider processes",
  )
}

export async function getProviderRun(client: LocalIpcClient, providerRunId: string): Promise<RuntimeProviderRun> {
  const response = await client.send<Record<string, unknown>>(getProviderRunRequest(providerRunId))
  const payload = expectVariant<{ provider_run: RuntimeProviderRun }>(response, "ProviderRun")
  return payload.provider_run
}

export async function tryGetProviderRun(
  client: LocalIpcClient,
  providerRunId: string,
  logger?: CharioxLogger | null,
): Promise<RuntimeProviderRun | null> {
  try {
    return await getProviderRun(client, providerRunId)
  } catch (error) {
    const message = describeCliError(error)
    if (!/unknown variant `GetProviderRun`/i.test(message)) {
      throw error
    }
    logger?.warn("daemon does not support provider run lookup", {
      provider_run_id: providerRunId,
    })
    return null
  }
}

export async function updateSessionConfig(
  client: LocalIpcClient,
  sessionId: string,
  attachmentId: string,
  values: Record<string, string>,
  requiresIdle: boolean,
): Promise<{ session: RuntimeSession, config: SessionConfigState }> {
  const response = await client.send<Record<string, unknown>>(
    updateSessionConfigRequest(sessionId, attachmentId, values, requiresIdle),
  )
  const payload = expectVariant<{ session: RuntimeSession, config: SessionConfigState }>(response, "SessionConfigUpdated")
  return {
    ...payload,
    session: normalizeRuntimeSession(payload.session),
  }
}

export async function launchProviderRun(
  client: LocalIpcClient,
  sessionId: string,
  provider: string,
  accountProfile: string,
  model: string,
  effort: string,
  agentId?: string | null,
): Promise<RuntimeProviderRun> {
  const response = await client.send<Record<string, unknown>>(launchProviderRunRequest(sessionId, provider, accountProfile, model, effort, agentId))
  const payload = hasOwnVariant(response, "ProviderRunLaunched")
    ? expectVariant<{ provider_run: RuntimeProviderRun }>(response, "ProviderRunLaunched")
    : expectVariant<{ provider_run: RuntimeProviderRun }>(response, "ProviderRunLaunchAccepted")
  return payload.provider_run
}

export async function launchProviderRuns(
  client: LocalIpcClient,
  launches: Array<{
    sessionId: string
    provider: string
    accountProfile: string
    model: string
    effort: string
    agentId?: string | null
  }>,
  maxConcurrency?: number | null,
): Promise<{
  providerRuns: RuntimeProviderRun[]
  failures: Array<{ index: number; agent_id?: string | null; message: string }>
}> {
  const response = await client.send<Record<string, unknown>>(launchProviderRunsRequest(launches, maxConcurrency))
  const payload = expectVariant<{
    provider_runs?: Array<{ provider_run: RuntimeProviderRun }>
    failures?: Array<{ index: number; agent_id?: string | null; message: string }>
  }>(response, "ProviderRunsLaunchAccepted")
  const rawRuns = payload.provider_runs === undefined ? [] : requireArrayField<{ provider_run: RuntimeProviderRun }>(payload.provider_runs, "provider runs")
  const rawFailures = payload.failures === undefined ? [] : requireArrayField<{ index: number; agent_id?: string | null; message: string }>(payload.failures, "provider run failures")
  return {
    providerRuns: rawRuns.map((result) => result.provider_run),
    failures: rawFailures,
  }
}

export async function getProviderAuthStatus(
  client: LocalIpcClient,
  provider: string,
  accountProfile = "default",
): Promise<ProviderAuthStatus> {
  const response = await client.send<Record<string, unknown>>(getProviderAuthStatusRequest(provider, accountProfile))
  const payload = expectVariant<{ status: ProviderAuthStatus }>(response, "ProviderAuthStatus")
  return payload.status
}

export async function startProviderLogin(
  client: LocalIpcClient,
  provider: string,
  accountProfile = "default",
  method?: string,
): Promise<ProviderLoginStart> {
  const response = await client.send<Record<string, unknown>>(
    startProviderLoginRequest(provider, accountProfile, method),
  )
  const payload = expectVariant<{ login: ProviderLoginStart }>(response, "ProviderLoginStarted")
  return payload.login
}

export async function getProviderLoginStatus(
  client: LocalIpcClient,
  loginId: string,
): Promise<ProviderLoginStatus> {
  const response = await client.send<Record<string, unknown>>(getProviderLoginStatusRequest(loginId))
  return expectVariant<{ login: ProviderLoginStatus }>(response, "ProviderLoginStatus").login
}

// MP-08/MP-11: the run field first appears in the combined G2 protocol.
export async function runProviderSetupToken(
  client: LocalIpcClient,
  accountProfile: string,
  replace: boolean,
  context: ProviderAccountCredentialRequestContext = {},
): Promise<ProviderLoginStart> {
  const response = await sendWithProtocolMinimum<Record<string, unknown>>(
    request => client.send(request),
    setProviderAccountCredentialRequest("claude", accountProfile, "", replace, context, true),
    { capability: "Claude setup token capture", requestVariant: "SetProviderAccountCredential", unknownField: "run", minimumProtocolVersion: 411 },
  )
  return expectVariant<{ login: ProviderLoginStart }>(response, "ProviderLoginStarted").login
}

export async function storeProviderSetupToken(
  client: LocalIpcClient,
  accountProfile: string,
  value: string,
  replace: boolean,
  context: ProviderAccountCredentialRequestContext = {},
): Promise<{ replaced: boolean }> {
  const response = await client.send<Record<string, unknown>>(
    setProviderAccountCredentialRequest("claude", accountProfile, value, replace, context),
  )
  return expectVariant<{ replaced: boolean }>(response, "ProviderAccountCredentialStored")
}

export async function sendProviderLoginInput(
  client: LocalIpcClient,
  loginId: string,
  dataBase64: string,
): Promise<{ login_id: string; byte_count: number }> {
  const response = await client.send<Record<string, unknown>>(sendProviderLoginInputRequest(loginId, dataBase64))
  return expectVariant<{ login_id: string; byte_count: number }>(response, "ProviderLoginInputSent")
}

export async function cancelProviderLogin(
  client: LocalIpcClient,
  loginId: string,
): Promise<ProviderLoginStatus> {
  const response = await client.send<Record<string, unknown>>(cancelProviderLoginRequest(loginId))
  return expectVariant<{ login: ProviderLoginStatus }>(response, "ProviderLoginCancelled").login
}

export async function logoutProvider(
  client: LocalIpcClient,
  provider: string,
  accountProfile = "default",
  endEverywhere = false,
): Promise<ProviderLogoutOutcome> {
  const response = await client.send<Record<string, unknown>>(logoutProviderRequest(provider, accountProfile, endEverywhere))
  if (hasOwnVariant(response, "ProviderLoggedOut")) {
    return { kind: "logged_out", result: expectVariant<ProviderLogoutResult>(response, "ProviderLoggedOut") }
  }
  return {
    kind: "interaction_required",
    workflow: expectVariant<{ logout: ProviderLoginStart }>(response, "ProviderLogoutStarted").logout,
  }
}

export async function listProviderAccountProfiles(client: LocalIpcClient, provider?: string | null): Promise<ProviderAccountProfile[]> {
  const response = await client.send<Record<string, unknown>>(listProviderAccountProfilesRequest(provider))
  return requireArrayField<ProviderAccountProfile>(
    expectVariant<{ profiles: ProviderAccountProfile[] }>(response, "ProviderAccountProfilesListed").profiles,
    "provider account profiles",
  )
}

/** MP-08 / MP-10 / MP-11: saved observations resolve the launch namespace without token verification. */
export async function getProviderAccountProfile(client: LocalIpcClient, provider: string, accountProfile: string): Promise<ProviderAccountProfile> {
  const response = await client.send<Record<string, unknown>>(getProviderAccountProfileRequest(provider, accountProfile))
  return expectVariant<{ profile: ProviderAccountProfile }>(response, "ProviderAccountProfile").profile
}

export async function createProviderAccountProfile(client: LocalIpcClient, provider: string, label: string): Promise<ProviderAccountProfile> {
  const response = await client.send<Record<string, unknown>>(createProviderAccountProfileRequest(provider, label))
  return expectVariant<{ profile: ProviderAccountProfile }>(response, "ProviderAccountProfile").profile
}

export async function linkProviderAccountProfile(client: LocalIpcClient, provider: string, label: string, path: string): Promise<ProviderAccountProfile> {
  const response = await client.send<Record<string, unknown>>(linkProviderAccountProfileRequest(provider, label, path))
  return expectVariant<{ profile: ProviderAccountProfile }>(response, "ProviderAccountProfile").profile
}

export async function importNativeProviderAccountProfile(client: LocalIpcClient, provider: string): Promise<ProviderAccountProfile> {
  const response = await client.send<Record<string, unknown>>(importNativeProviderAccountProfileRequest(provider))
  return expectVariant<{ profile: ProviderAccountProfile }>(response, "ProviderAccountProfile").profile
}

export async function renameProviderAccountProfile(client: LocalIpcClient, provider: string, profile: string, label: string): Promise<ProviderAccountProfile> {
  const response = await client.send<Record<string, unknown>>(renameProviderAccountProfileRequest(provider, profile, label))
  return expectVariant<{ profile: ProviderAccountProfile }>(response, "ProviderAccountProfile").profile
}

export async function setDefaultProviderAccountProfile(client: LocalIpcClient, provider: string, profile: string): Promise<ProviderAccountProfile> {
  const response = await client.send<Record<string, unknown>>(setDefaultProviderAccountProfileRequest(provider, profile))
  return expectVariant<{ profile: ProviderAccountProfile }>(response, "ProviderAccountProfile").profile
}

export async function refreshProviderAccountProfile(client: LocalIpcClient, provider: string, profile: string): Promise<ProviderAccountProfile> {
  const response = await client.send<Record<string, unknown>>(refreshProviderAccountProfileRequest(provider, profile))
  return expectVariant<{ profile: ProviderAccountProfile }>(response, "ProviderAccountProfile").profile
}

export async function removeProviderAccountProfile(client: LocalIpcClient, provider: string, profile: string): Promise<ProviderAccountProfile> {
  const response = await client.send<Record<string, unknown>>(removeProviderAccountProfileRequest(provider, profile))
  return expectVariant<{ profile: ProviderAccountProfile }>(response, "ProviderAccountProfileRemoved").profile
}

export async function deleteProviderAccountProfileData(client: LocalIpcClient, provider: string, profile: string): Promise<ProviderAccountProfile> {
  const response = await client.send<Record<string, unknown>>(deleteProviderAccountProfileDataRequest(provider, profile, profile))
  return expectVariant<{ profile: ProviderAccountProfile }>(response, "ProviderAccountProfileDataDeleted").profile
}

export { sameProviderRun } from "@chariox/kernel-client/session-runtime-lookup"

export function providerRunUsesNativeTui(run: RuntimeProviderRun | null | undefined): boolean {
  return run?.client_interface === "native_tui"
}

export async function listProviderAccountCopyOffers(client: LocalIpcClient): Promise<ProviderAccountCopyOffer[]> {
  const response = await client.send<Record<string, unknown>>(listProviderAccountCopyOffersRequest())
  return requireArrayField<ProviderAccountCopyOffer>(
    expectVariant<{ offers: ProviderAccountCopyOffer[] }>(response, "ProviderAccountCopyOffers").offers,
    "provider account copy offers",
  )
}
export async function copyProviderAccountFromKernel(client: LocalIpcClient, offer: ProviderAccountCopyOffer, operationId: string): Promise<ProviderAccountCopyReceipt | ProviderAccountCopyWait> {
  const status = expectVariant<{status: {daemon_id: string}}>(await client.send<Record<string, unknown>>({RelayStatus: null}), "RelayStatus").status
  if (status.daemon_id !== offer.target_kernel_id) throw new Error("This login copy belongs to the previous machine. Open Account again.")
  const response = await client.send<Record<string, unknown>>(copyProviderAccountFromKernelRequest(offer, operationId))
  if (hasOwnVariant(response, "ProviderAccountCopyWaiting")) {
    const wait = expectVariant<{ wait: ProviderAccountCopyWait }>(response, "ProviderAccountCopyWaiting").wait
    if (!wait || typeof wait !== "object" || Array.isArray(wait)
      || !Object.keys(wait).every(key => ["operation_id", "source_kernel_id", "target_kernel_id", "target_label", "expires_at_ms"].includes(key))
      || wait.operation_id !== operationId || wait.target_kernel_id !== offer.target_kernel_id || wait.source_kernel_id !== offer.source_kernel_id
      || typeof wait.target_label !== "string" || typeof wait.expires_at_ms !== "number" || !Number.isFinite(wait.expires_at_ms)) throw new Error("The kernel did not confirm this login copy")
    return wait
  }
  const receipt = expectVariant<{ receipt: ProviderAccountCopyReceipt }>(response, "ProviderAccountCopied").receipt
  return confirmedAccountCopyReceipt(offer, operationId, receipt)
}

function confirmedAccountCopyReceipt(offer: ProviderAccountCopyOffer, operationId: string, receipt: ProviderAccountCopyReceipt): ProviderAccountCopyReceipt {
  if (!receipt || typeof receipt !== "object" || receipt.operation_id !== operationId || receipt.provider !== offer.provider || receipt.target_kernel_id !== offer.target_kernel_id || receipt.source_profile_id !== offer.account_profile || typeof receipt.account_profile !== "string") throw new Error("The kernel did not confirm this login copy")
  return receipt
}

/** Local clients read the same owner-scoped progress as the relay resource feed. */
export async function followProviderAccountCopy(client: LocalIpcClient, offer: ProviderAccountCopyOffer, wait: ProviderAccountCopyWait, current: () => boolean): Promise<ProviderAccountCopyReceipt> {
  if (wait.source_kernel_id !== offer.source_kernel_id || wait.target_kernel_id !== offer.target_kernel_id || !Number.isFinite(wait.expires_at_ms)) throw new Error("The kernel did not confirm the login copy progress")
  while (current()) {
    const { copies } = expectVariant<{ copies: ProviderAccountCopyProgress[] }>(
      await client.send<Record<string, unknown>>({ ListProviderAccountProfiles: {} }), "ProviderAccountProfilesListed")
    if (!Array.isArray(copies)) throw new Error("The kernel did not confirm the login copy progress")
    const progress = copies.find(copy => copy && typeof copy === "object" && (
      copy.status === "installed" ? copy.receipt?.operation_id : copy.status === "waiting_for_unlock" ? copy.wait?.operation_id : copy.status === "failed" ? copy.operation_id : undefined
    ) === wait.operation_id)
    if (!progress) throw new Error("The kernel no longer reports this login copy. Check the receiving account before copying it again.")
    if (progress.status === "installed") return confirmedAccountCopyReceipt(offer, wait.operation_id, progress.receipt)
    if (progress.status === "failed") {
      const message = progress.code === "provider_account_copy_cancelled"
        ? "The login copy was cancelled. Copy the login again if you still need it."
        : progress.code === "provider_account_copy_cli_missing"
          ? "Install the provider’s command-line tool on the receiving machine, then retry the login copy."
          : progress.code === "provider_account_copy_nested_confinement"
            ? "The receiving machine is already inside Bubblewrap (nested confinement) and cannot run the provider check. Start the receiving kernel outside Bubblewrap, then retry the login copy."
            : progress.code === "provider_account_copy_confinement_unavailable"
              ? "Provider confinement could not start on the receiving machine, so the copied login could not be checked. Check Bubblewrap and user-namespace permissions there, then retry the login copy."
              : "The login copy could not finish. Check both machines and the receiving Vault, then retry the copy."
      throw Object.assign(new Error(message), { code: progress.code })
    }
    if (progress.wait.source_kernel_id !== offer.source_kernel_id || progress.wait.target_kernel_id !== offer.target_kernel_id || progress.wait.expires_at_ms !== wait.expires_at_ms) throw new Error("The kernel did not confirm the login copy progress")
    await new Promise<void>(resolve => setTimeout(resolve, 1_000))
  }
  // Ending this client continuation never cancels the kernel-owned operation.
  throw new Error("The kernel connection changed while following the login copy")
}
