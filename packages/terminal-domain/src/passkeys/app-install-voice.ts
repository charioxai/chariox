// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded voice capability query, filtering, and per-installation binding for voice-capable Apps (P3 Duplex).
// Exported via `@chariox/terminal-domain/passkeys/app-install-voice` with zero static imports from
// `app-install.ts` so cold initial bundles keep zero voice-provider code and no extra shared chunk splits.
import type { KernelLink } from "../platform/kernel-link.js"
import type { AppInstallPrompt } from "./app-install.js"

export type VoiceCapability = "listen" | "speak" | "duplex"

export interface VoiceCapabilityProvider {
  readonly id: string
  readonly displayName: string
  readonly capabilities: readonly VoiceCapability[]
  /** Whether this provider is configured/ready on the kernel. */
  readonly configured: boolean
}

const voiceCapabilityLabels: Readonly<Record<VoiceCapability, string>> = {
  listen: "Listen to speech",
  speak: "Speak answers aloud",
  duplex: "Use real-time duplex voice",
}

const record = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value)
const text = (value: unknown): value is string => typeof value === "string" && value.length > 0
const EMPTY_CAPABILITIES: readonly VoiceCapability[] = []
const isVoiceCapability = (value: unknown): value is VoiceCapability =>
  value === "listen" || value === "speak" || value === "duplex"

/** Voice capabilities declared by the App manifest (`listen`, `speak`, `duplex`). */
export function appInstallVoiceCapabilities(install: AppInstallPrompt): readonly VoiceCapability[] {
  const capabilities = record(install.review["capabilities"]) ? install.review["capabilities"] : null
  const rawVoice = capabilities ? capabilities["voice"] : null
  if (!Array.isArray(rawVoice) || rawVoice.length === 0) return EMPTY_CAPABILITIES
  const seen = new Set<VoiceCapability>()
  const result: VoiceCapability[] = []
  for (let i = 0; i < rawVoice.length; i++) {
    const raw = rawVoice[i]
    if (isVoiceCapability(raw) && !seen.has(raw)) {
      seen.add(raw)
      result.push(raw)
    }
  }
  return result
}

/** Merges any declared voice capability descriptions into an App install card's access lines. */
export function appInstallVoiceAccess(install: AppInstallPrompt, baseAccess: readonly string[]): readonly string[] {
  const capabilities = appInstallVoiceCapabilities(install)
  if (capabilities.length === 0) return baseAccess
  const merged: string[] = []
  for (let i = 0; i < baseAccess.length; i++) {
    const line = baseAccess[i]!
    if (line !== "No access beyond its own data") merged.push(line)
  }
  for (let i = 0; i < capabilities.length; i++) {
    merged.push(voiceCapabilityLabels[capabilities[i]!])
  }
  return merged
}

/** Parses `{ Voice: { result: { event: "capabilities", providers: [...] } } }` returned by the kernel. */
export function parseVoiceCapabilitiesFromWire(reply: unknown): readonly VoiceCapabilityProvider[] {
  if (!record(reply) || !record(reply["Voice"]) || !record(reply["Voice"]["result"])) return []
  const result = reply["Voice"]["result"]
  if (result["event"] !== "capabilities" || !Array.isArray(result["providers"])) return []
  const rawProviders = result["providers"]
  const providers: VoiceCapabilityProvider[] = []
  for (let i = 0; i < rawProviders.length; i++) {
    const item = rawProviders[i]
    if (!record(item) || !text(item["id"])) continue
    const displayName = text(item["display_name"]) ? item["display_name"] : text(item["displayName"]) ? item["displayName"] : item["id"]
    const rawCaps = item["capabilities"]
    const capabilities: VoiceCapability[] = []
    if (Array.isArray(rawCaps)) {
      for (let j = 0; j < rawCaps.length; j++) {
        const cap = rawCaps[j]
        if (isVoiceCapability(cap)) capabilities.push(cap)
      }
    }
    providers.push({
      id: item["id"],
      displayName,
      capabilities,
      configured: item["configured"] === true,
    })
  }
  return providers
}

/** Filters configured kernel voice providers to those tagged with every voice capability the App requires. */
export function filterVoiceProvidersForApp<T extends VoiceCapabilityProvider>(
  install: AppInstallPrompt,
  providers: readonly T[],
): readonly T[] {
  const required = appInstallVoiceCapabilities(install)
  if (required.length === 0) return []
  const matched: T[] = []
  for (let i = 0; i < providers.length; i++) {
    const provider = providers[i]!
    if (provider.configured !== true) continue
    let hasAll = true
    for (let j = 0; j < required.length; j++) {
      if (!provider.capabilities.includes(required[j]!)) { hasAll = false; break }
    }
    if (hasAll) matched.push(provider)
  }
  return matched
}

export const bindAppVoiceProviderRequest = (installationId: string, providerId: string) => ({
  Voice: { command: { op: "bind_app_provider", installation_id: installationId, provider_id: providerId } },
})

/** Whether the kernel confirmed binding `providerId` to `installationId`. */
export function appVoiceProviderBound(response: unknown, installationId: string, providerId: string): boolean {
  if (!record(response) || !record(response["Voice"]) || !record(response["Voice"]["result"])) return false
  const result = response["Voice"]["result"]
  return result["event"] === "app_provider_bound"
    && result["installation_id"] === installationId
    && result["provider_id"] === providerId
}

/** Why the chosen voice provider was not bound after an App install, in a sentence the owner can act on. */
export const appVoiceProviderFailureReason = (providerId: string): string =>
  `The App is installed, but the voice provider "${providerId}" could not be bound on this machine. Check Settings → Voice and try again.`

/** Queries authoritative configured voice capability providers from the kernel (`Voice.capabilities`). */
export async function queryKernelVoiceProviders(link: KernelLink): Promise<readonly VoiceCapabilityProvider[]> {
  try {
    const reply = await link.send({ Voice: { command: { op: "capabilities" } } } as never)
    return parseVoiceCapabilitiesFromWire(reply)
  } catch {
    return []
  }
}

/** Binds the owner's chosen voice provider to `installationId`, returning a failure notice if refused. */
export async function bindInstalledAppVoiceProvider(
  link: KernelLink,
  installationId: string,
  providerId: string,
): Promise<{ readonly keySuffix: string; readonly reason: string } | null> {
  try {
    const answer = await link.send(bindAppVoiceProviderRequest(installationId, providerId) as never)
    return appVoiceProviderBound(answer, installationId, providerId)
      ? null
      : { keySuffix: `voice:${providerId}`, reason: appVoiceProviderFailureReason(providerId) }
  } catch {
    return { keySuffix: `voice:${providerId}`, reason: appVoiceProviderFailureReason(providerId) }
  }
}
