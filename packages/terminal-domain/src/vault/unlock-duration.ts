// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// How long an unlocked Vault stays open. The kernel offers the durations and preselects one; the person picks on every unlock.
export type VaultUnlockDuration =
  | { readonly kind: "once" }
  | { readonly kind: "minutes"; readonly minutes: number }
  | { readonly kind: "until_kernel_stops" }
  | { readonly kind: "unlock_at_kernel_start" }

export interface VaultUnlockOptions {
  readonly durations: readonly VaultUnlockDuration[]
  readonly default: VaultUnlockDuration
}

/** Where the owner typed the passphrase; the kernel answers the agents' open unlock cards with it. A card is answered in the card itself. */
export type VaultUnlockSurface = "vault_window" | "settings" | "sidebar" | "terminal"

const record = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object"

export function parseVaultUnlockDuration(value: unknown): VaultUnlockDuration | null {
  if (!record(value)) return null
  if (value["kind"] === "once") return { kind: "once" }
  if (value["kind"] === "until_kernel_stops") return { kind: "until_kernel_stops" }
  if (value["kind"] === "unlock_at_kernel_start") return { kind: "unlock_at_kernel_start" }
  const minutes = value["minutes"]
  return value["kind"] === "minutes" && typeof minutes === "number" && Number.isInteger(minutes) && minutes > 0 ? { kind: "minutes", minutes } : null
}

export function parseVaultUnlockOptions(value: unknown): VaultUnlockOptions | null {
  if (!record(value) || !Array.isArray(value["durations"])) return null
  const durations = value["durations"].map(parseVaultUnlockDuration)
  const preselected = parseVaultUnlockDuration(value["default"])
  if (durations.length === 0 || durations.some(duration => duration === null) || preselected === null) return null
  return { durations: durations as VaultUnlockDuration[], default: preselected }
}

/** One key per duration: the value of the choice in the form. */
export const vaultUnlockDurationKey = (duration: VaultUnlockDuration): string => duration.kind === "minutes" ? `minutes:${duration.minutes}` : duration.kind

export const sameVaultUnlockDuration = (a: VaultUnlockDuration, b: VaultUnlockDuration): boolean => vaultUnlockDurationKey(a) === vaultUnlockDurationKey(b)

export function vaultUnlockDurationLabel(duration: VaultUnlockDuration): string {
  if (duration.kind === "once") return "Just this once"
  if (duration.kind === "until_kernel_stops") return "Until the machine stops"
  if (duration.kind === "unlock_at_kernel_start") return "Unlock at machine start"
  const { minutes } = duration
  if (minutes === 1) return "1 minute"
  if (minutes === 60) return "1 hour"
  return minutes % 60 === 0 ? `${minutes / 60} hours` : `${minutes} minutes`
}

/** What is left of an unlock: the kernel reports an expiry only for a timed one, so none means it stays open until the kernel stops (or unlocks at kernel start); it marks a single-use unlock itself. */
export function vaultLeaseLabel(expiresAt: number | null, now: number, singleUse = false, unlockAtStart = false): string {
  if (singleUse) return vaultUnlockDurationLabel({ kind: "once" })
  if (expiresAt === null) return unlockAtStart ? "Unlocks at machine start" : vaultUnlockDurationLabel({ kind: "until_kernel_stops" })
  const minutes = Math.max(1, Math.ceil((expiresAt - now) / 60_000))
  return `${minutes} ${minutes === 1 ? "minute" : "minutes"} left`
}
