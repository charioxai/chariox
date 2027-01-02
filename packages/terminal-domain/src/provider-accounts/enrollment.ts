// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  createProviderAccountProfileRequest,
} from "@chariox/kernel-transport/provider-account-requests"

import { providerLoginMethods } from "../launch/provider-catalog.js"
import type { VaultEntry } from "../vault/entries.js"
import type { ProviderAccountPort, ProviderLoginStart } from "./types.js"
import { requireProviderAccountScope, signInProviderAccount } from "./accounts.js"
export type EnrolledProviderLogin = ProviderLoginStart

export type ProviderLoginMethodOption = {
  readonly value: string
  readonly label: string
}

// Empty value lets startProviderLoginRequest omit `method` so an older kernel picks its own default.
const DEFAULT_LOGIN_METHOD: ProviderLoginMethodOption = { value: "", label: "Provider sign-in" }

/** Sign-in methods offered per provider from the kernel's provider table; the first option is the default. `preferred` is the method the machine names to be offered first. */
export function providerLoginMethodOptions(provider: string, preferred: string | null = null): readonly ProviderLoginMethodOption[] {
  const methods = providerLoginMethods(provider)
  if (methods.length === 0) return [DEFAULT_LOGIN_METHOD]
  if (preferred) {
    const chosen = methods.find(method => method.value === preferred)
    if (chosen) {
      return [
        { value: chosen.value, label: chosen.label },
        ...methods.filter(method => method.value !== preferred).map(({ value, label }) => ({ value, label })),
      ]
    }
  }
  const visible = methods.filter(method => !method.only_when_preferred)
  const offered = visible.length > 0 ? visible : methods
  return offered.map(({ value, label }) => ({ value, label }))
}

/**
 * The one site a Vault entry must be bound to for a provider's API-key sign-in, read from the
 * kernel's provider table (`provider_enrollment_vault_origin`).
 */
export function providerLoginVaultOrigin(provider: string, method: string | null): string | null {
  if (!method) return null
  return providerLoginMethods(provider).find(entry => entry.value === method)?.vault_origin ?? null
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
  const created = await dependencies.send(createProviderAccountProfileRequest(request.provider, request.label))
  const profile = responseField<{ provider: string; profile_id: string; label?: string }>(created, "ProviderAccountProfile", "profile")
  requireProviderAccountScope(dependencies)
  if (profile.provider !== request.provider || typeof profile.profile_id !== "string" || !profile.profile_id) throw Error("Machine returned an invalid provider account profile.")
  const resolvedLabel = typeof profile.label === "string" && profile.label.trim() ? profile.label.trim() : request.label
  const login = await signInProviderAccount(dependencies, { provider: profile.provider, profile_id: profile.profile_id, label: resolvedLabel }, request.method)
  return { login, kernelRef: dependencies.kernelRef }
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
