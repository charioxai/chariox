// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  createProviderAccountProfileRequest,
  deleteProviderAccountProfileDataRequest,
  removeProviderAccountProfileRequest,
} from "@chariox/kernel-transport/provider-account-requests"

import type { VaultEntry } from "../vault/entries.js"
import type { ProviderAccountPort, ProviderLoginStart } from "./types.js"
import { listProviderAccounts, requireProviderAccountScope, signInProviderAccount } from "./accounts.js"
export type EnrolledProviderLogin = ProviderLoginStart

export type ProviderLoginMethodOption = {
  readonly value: string
  readonly label: string
}

/** Sign-in methods offered per provider; the first option is the default. */
export function providerLoginMethodOptions(provider: string): readonly ProviderLoginMethodOption[] {
  switch (provider) {
    case "codex":
      return [{ value: "device_code", label: "ChatGPT subscription" }]
    case "claude":
      // One sign-in: the account's own Claude login runs all of its agents.
      return [{ value: "terminal", label: "Claude subscription" }]
    case "antigravity":
      return [{ value: "terminal", label: "Google Antigravity sign-in" }]
    case "opencode":
      return [
        { value: "opencode_go_api_key", label: "OpenCode Go" },
        { value: "opencode_zen_api_key", label: "OpenCode Zen" },
        { value: "terminal", label: "Other OpenCode provider" },
      ]
    default:
      return [{ value: "terminal", label: "Provider sign-in" }]
  }
}

/**
 * The one site a Vault entry must be bound to for a provider's API-key sign-in; the kernel enforces the same map
 * (`provider_enrollment_vault_origin`), this one only decides which entries to offer.
 */
export function providerLoginVaultOrigin(provider: string, method: string | null): string | null {
  return provider === "opencode" && (method === "opencode_go_api_key" || method === "opencode_zen_api_key") ? "https://opencode.ai" : null
}

/** The owner's secrets bound to exactly that site: the entries the kernel will accept for the sign-in. */
export function providerLoginVaultEntries(entries: readonly VaultEntry[], origin: string): readonly VaultEntry[] {
  return entries.filter(entry => entry.ownerCreated && ["API key", "Password"].includes(entry.kind) && entry.usage === origin)
}

// Ink positions words with cursor-forward and column moves instead of spaces.
const TERMINAL_HORIZONTAL_MOVE = /\x1b\[\d*[CG]/g
const TERMINAL_ESCAPE_SEQUENCE = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[()*+][0-9A-Za-z]|[0-9=>@-Z\\-_])/g

/** Provider CLI output without terminal control sequences, for display. */
export function providerLoginTerminalText(output: string): string {
  return output.replace(TERMINAL_HORIZONTAL_MOVE, " ").replace(TERMINAL_ESCAPE_SEQUENCE, "")
}

/** Human-only Provider Accounts instructions. Never persist or include in traces. */
export function providerLoginOutputText(encoded: string): string {
  try {
    const bytes = Uint8Array.from(atob(encoded), character => character.charCodeAt(0))
    return providerLoginTerminalText(new TextDecoder().decode(bytes)).replace(/[\x00-\x08\x0b-\x1f\x7f]/g, "").trimEnd()
  } catch { return "" }
}

/** Only the current OpenCode menu labels are useful; terminal transcripts and diagnostic lines are not instructions. */
export function providerLoginMenuText(text: string): string {
  const lines = text.split(/\r?\n/).map(line => line.replace(/^[│┌└\s]+/u, "").trim())
  let lastPrompt = -1
  lines.forEach((line, index) => { if (/^◆\s*(Select provider|Login method|Enter your API key)$/.test(line)) lastPrompt = index })
  if (lastPrompt < 0) return ""
  return lines.slice(lastPrompt).filter(line => /^◆\s*(Select provider|Login method|Enter your API key)$/.test(line) || /^[●○]\s+/.test(line)).map(line => line.replace(/^◆\s*/, "")).join("\n")
}

/** The first authorization URL a terminal provider login printed. */
export function providerLoginAuthorizationUrl(text: string): string | null {
  return text.match(/https:\/\/[^\s"'<>]+/)?.[0] ?? null
}

type EnrollmentDependencies = ProviderAccountPort

export type EnrollmentRequest = {
  readonly provider: string
  readonly label: string
  readonly method: string | null
}

export async function enrollProviderAccount(
  dependencies: EnrollmentDependencies,
  request: EnrollmentRequest,
): Promise<{ readonly login: EnrolledProviderLogin; readonly kernelRef: string }> {
  requireProviderAccountScope(dependencies)
  // The machine answers with an account that is already there when its name matches and nobody is signed in on it.
  const before = await listProviderAccounts(dependencies).catch(() => null)
  requireProviderAccountScope(dependencies)
  const created = await dependencies.send(createProviderAccountProfileRequest(request.provider, request.label))
  const profile = responseField<{ provider: string; profile_id: string }>(created, "ProviderAccountProfile", "profile")
  requireProviderAccountScope(dependencies)
  if (profile.provider !== request.provider || typeof profile.profile_id !== "string" || !profile.profile_id) throw Error("Machine returned an invalid provider account profile.")
  try {
    const login = await signInProviderAccount(dependencies, { ...profile, label: request.label }, request.method)
    return { login, kernelRef: dependencies.kernelRef }
  } catch (failure) {
    // Only an account this call made goes away again; one that may have been there before stays.
    const isNew = before !== null && !before.some(account => account.provider === profile.provider && account.profile_id === profile.profile_id)
    if (isNew && dependencies.currentKernelRef() === dependencies.kernelRef) {
      await dependencies
        .send(deleteProviderAccountProfileDataRequest(profile.provider, profile.profile_id))
        .catch(() => dependencies.send(removeProviderAccountProfileRequest(profile.provider, profile.profile_id)))
        .catch(() => undefined)
    }
    throw failure
  }
}

function responseField<T>(response: Record<string, unknown>, variant: string, field: string): T {
  const payload = response[variant]
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) {
    throw new Error(`Machine returned an invalid ${variant} response.`)
  }
  const value = (payload as Record<string, unknown>)[field]
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(`Machine returned an invalid ${variant} response.`)
  }
  return value as T
}
