// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { registeredProviders } from "../launch/provider-catalog.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { PendingProviderAccountRemoval, ProviderAccountIdentity, ProviderAccountProfile, ProviderAccountRequestPort, ProviderAccountPort, ProviderAccountsGroup, ProviderLoginStart, ProviderLoginStatus } from "./types.js"
import { listProviderAccountProfilesRequest, removeProviderAccountProfileRequest, renameProviderAccountProfileRequest, setDefaultProviderAccountProfileRequest, startProviderLoginRequest, getProviderLoginStatusRequest, sendProviderLoginInputRequest, sendProviderLoginVaultEntryRequest, cancelProviderLoginRequest, undoRemoveProviderAccountProfileRequest } from "@chariox/kernel-transport/provider-account-requests"

/** Providers the existing account editor can add or sign in to: the ones the kernel lists. */
export function providerAccountProviders(): readonly { readonly id: string; readonly label: string }[] {
  return registeredProviders().map((entry) => ({ id: entry.id, label: entry.display_name }))
}

export function providerAccountOrder(left: ProviderAccountProfile, right: ProviderAccountProfile): number {
  return left.provider.localeCompare(right.provider) || Number(right.is_default) - Number(left.is_default) || left.label.localeCompare(right.label)
}

export function providerAccountGroups(kernelId: KernelId, profiles: readonly ProviderAccountProfile[]): readonly ProviderAccountsGroup[] {
  const groups = new Map<string, ProviderAccountsGroup["accounts"][number][]>()
  for (const profile of [...profiles].sort(providerAccountOrder)) {
    const accounts = groups.get(profile.provider) ?? []
    accounts.push({
      key: JSON.stringify([kernelId, profile.provider, profile.profile_id]),
      identity: { provider: profile.provider, profile_id: profile.profile_id, label: profile.label },
      chosen: profile.is_default,
      authState: profile.auth_state,
      identitySummary: profile.identity_summary ?? null,
      plan: providerAccountPlan(profile),
      managementUrl: openCodeManagementUrl(profile),
      preferredLoginMethod: profile.preferred_login_method ?? null,
    })
    groups.set(profile.provider, accounts)
  }
  return [...groups].map(([provider, accounts]) => ({ provider, accounts }))
}

/** The sign-in method the machine wants offered first for a new account of this provider: the one its listed accounts name. */
export function providerPreferredLoginMethod(groups: readonly ProviderAccountsGroup[], provider: string): string | null {
  return groups.find(group => group.provider === provider)?.accounts.find(account => account.preferredLoginMethod)?.preferredLoginMethod ?? null
}

function providerAccountPlan(profile: ProviderAccountProfile): string | null {
  const reported = profile.plan?.trim()
  if (reported) return reported
  if (profile.provider !== "opencode" || !Array.isArray(profile.services)) return null
  const authenticated = profile.services.filter(service => service?.auth_state === "authenticated")
  if (!authenticated.length) return null
  const labels: string[] = []
  const labelFor = (serviceId: string, fallback: string) => {
    const match = authenticated.find(service => service.service_id === serviceId)
    return match ? (match.label?.trim() || fallback) : null
  }
  const go = labelFor("opencode-go", "OpenCode Go")
  if (go) labels.push(go)
  const zen = labelFor("opencode", "OpenCode Zen")
  if (zen) labels.push(zen)
  const others = [...new Set(
    authenticated
      .filter(service => service.service_id !== "opencode-go" && service.service_id !== "opencode")
      .map(service => service.label?.trim() || service.service_id)
      .filter(Boolean),
  )].sort((left, right) => left.localeCompare(right))
  labels.push(...others)
  return labels.length ? labels.join(", ") : null
}

function openCodeManagementUrl(profile: ProviderAccountProfile): string | null {
  if (profile.provider !== "opencode" || !Array.isArray(profile.services)) return null
  const url = profile.usage?.management_url
  if (profile.services.some(service => service?.service_id === "opencode-go")) {
    return url === "https://opencode.ai/console/go" ? url : null
  }
  const hasZen = profile.services.some(service => service?.service_id === "opencode")
  return hasZen && (url === "https://opencode.ai/console" || url === "https://opencode.ai/zen") ? url : null
}

export async function listProviderAccountSnapshot(port: ProviderAccountRequestPort): Promise<{
  readonly profiles: readonly ProviderAccountProfile[]
  readonly pendingRemovals: readonly PendingProviderAccountRemoval[]
}> {
  const response = await port.send(listProviderAccountProfilesRequest())
  const profiles = field(response, "ProviderAccountProfilesListed", "profiles")
  if (!Array.isArray(profiles) || !profiles.every(isProfile)) throw Error("Machine returned an invalid provider account profile list.")
  const rawRemovals = field(response, "ProviderAccountProfilesListed", "pending_removals")
  const pendingRemovals = Array.isArray(rawRemovals) ? rawRemovals.filter(isPendingAccountRemoval) : []
  return { profiles, pendingRemovals }
}

export async function listProviderAccounts(port: ProviderAccountRequestPort): Promise<readonly ProviderAccountProfile[]> {
  return (await listProviderAccountSnapshot(port)).profiles
}

export async function chooseProviderAccount(port: ProviderAccountRequestPort, account: ProviderAccountIdentity): Promise<void> {
  const response = await port.send(setDefaultProviderAccountProfileRequest(account.provider, account.profile_id))
  accountResponse(response, "ProviderAccountProfile", account)
}

export async function renameProviderAccount(port: ProviderAccountRequestPort, account: ProviderAccountIdentity, label: string): Promise<void> {
  const response = await port.send(renameProviderAccountProfileRequest(account.provider, account.profile_id, label))
  accountResponse(response, "ProviderAccountProfile", account)
}

export async function removeProviderAccount(port: ProviderAccountRequestPort, account: ProviderAccountIdentity): Promise<PendingProviderAccountRemoval | null> {
  const response = await port.send(removeProviderAccountProfileRequest(account.provider, account.profile_id))
  accountResponse(response, "ProviderAccountProfileRemoved", account)
  const pending = field(response, "ProviderAccountProfileRemoved", "pending_removal")
  return isPendingAccountRemoval(pending) ? pending : null
}

export async function undoRemoveProviderAccount(port: ProviderAccountRequestPort, removalId: string): Promise<{
  readonly profile: ProviderAccountProfile
  readonly alreadyUndone: boolean
}> {
  const response = await port.send(undoRemoveProviderAccountProfileRequest(removalId))
  const profile = field(response, "ProviderAccountProfileRemovalUndone", "profile")
  if (!isProfile(profile)) throw Error("Machine returned an invalid provider account undo response.")
  const alreadyUndone = field(response, "ProviderAccountProfileRemovalUndone", "already_undone") === true
  return { profile, alreadyUndone }
}

export async function signInProviderAccount(port: ProviderAccountPort, account: ProviderAccountIdentity, method: string | null): Promise<ProviderLoginStart> {
  requireProviderAccountScope(port)
  const response = await port.send(startProviderLoginRequest(account.provider, account.profile_id, method, port.protocolVersion))
  requireProviderAccountScope(port)
  const login = field(response, "ProviderLoginStarted", "login")
  if (!record(login) || login.provider !== account.provider || login.account_profile !== account.profile_id || typeof login.login_kind !== "string") throw Error("Machine returned an invalid provider login response.")
  return login as ProviderLoginStart
}

export function requireProviderAccountScope(port: ProviderAccountPort): void {
  if (port.currentKernelRef() !== port.kernelRef) throw Error("The connected machine changed. Reopen Provider Accounts to continue.")
}

/** Login instructions are ephemeral owner-facing data; callers must never log them. */
export async function readProviderAccountLogin(port: ProviderAccountRequestPort, loginId: string): Promise<ProviderLoginStatus> {
  const response = await port.send(getProviderLoginStatusRequest(loginId))
  return loginStatus(response, "ProviderLoginStatus", loginId)
}

export async function sendProviderAccountLoginInput(port: ProviderAccountRequestPort, loginId: string, dataBase64: string): Promise<void> {
  const response = await port.send(sendProviderLoginInputRequest(loginId, dataBase64))
  const sent = response.ProviderLoginInputSent
  if (!record(sent) || sent.login_id !== loginId) throw Error("Machine returned an invalid provider login input response.")
}

/** The kernel types the Vault value into the sign-in itself; it never comes back here. */
export async function sendProviderAccountLoginVaultEntry(port: ProviderAccountRequestPort, loginId: string, credentialId: string): Promise<void> {
  const response = await port.send(sendProviderLoginVaultEntryRequest(loginId, credentialId))
  const sent = response.ProviderLoginVaultEntrySent
  if (!record(sent) || sent.login_id !== loginId) throw Error("Machine returned an invalid provider login Vault entry response.")
}

export async function cancelProviderAccountLogin(port: ProviderAccountRequestPort, loginId: string): Promise<ProviderLoginStatus> {
  const response = await port.send(cancelProviderLoginRequest(loginId))
  return loginStatus(response, "ProviderLoginCancelled", loginId)
}

function loginStatus(response: Record<string, unknown>, variant: string, loginId: string): ProviderLoginStatus {
  const login = field(response, variant, "login")
  if (!record(login) || login.login_id !== loginId || typeof login.provider !== "string" || typeof login.account_profile !== "string"
    || !["running", "succeeded", "failed", "cancelled"].includes(String(login.state)) || typeof login.terminal_output_base64 !== "string"
    || (login.message != null && typeof login.message !== "string")) throw Error("Machine returned an invalid provider login status.")
  return login as ProviderLoginStatus
}

function accountResponse(response: Record<string, unknown>, variant: string, account: ProviderAccountIdentity): void {
  const profile = field(response, variant, "profile")
  if (!isProfile(profile) || profile.provider !== account.provider || profile.profile_id !== account.profile_id) throw Error("Machine returned a different provider account profile.")
}
function field(response: Record<string, unknown>, variant: string, name: string): unknown {
  const payload = response[variant]
  return record(payload) ? payload[name] : undefined
}
function record(value: unknown): value is Record<string, unknown> { return value !== null && typeof value === "object" && !Array.isArray(value) }
export function isProfile(value: unknown): value is ProviderAccountProfile {
  return record(value) && ["owner_user_id", "provider", "profile_id", "label"].every(key => typeof value[key] === "string")
    && typeof value.is_default === "boolean" && ["default", "chariox_created", "linked"].includes(String(value.origin))
    && ["unknown", "not_configured", "authenticated", "expired", "error"].includes(String(value.auth_state))
}

export function isPendingAccountRemoval(value: unknown): value is PendingProviderAccountRemoval {
  return record(value)
    && ["removal_id", "provider", "profile_id", "label"].every(key => typeof value[key] === "string" && value[key] !== "")
    && ["removed_at_ms", "undo_display_ms", "undo_display_until_ms", "finalize_at_ms"].every(
      key => typeof value[key] === "number" && Number.isFinite(value[key]),
    )
}
