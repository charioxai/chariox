// How long an unlocked Vault stays open: the owner chooses on every unlock, the kernel preselects one.
export type VaultUnlockDuration =
  | { readonly kind: "once" }
  | { readonly kind: "minutes"; readonly minutes: number }
  | { readonly kind: "until_kernel_stops" }
  | { readonly kind: "unlock_at_kernel_start" }

/** Where the owner typed the passphrase; the kernel answers the agents' open unlock cards with it. */
export type VaultUnlockSurface = "vault_window" | "settings" | "sidebar" | "terminal"

export const vaultUnlockDurationUsage = "Use once, kernel, start, or a length such as 30m or 2h."

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function ownProperty(record: Record<string, unknown>, key: string): unknown {
  return Object.hasOwn(record, key) ? record[key] : undefined
}

/** `once`, `kernel`, `start`/`boot`, `45` or `45m` (minutes), `2h` (hours); null for anything else. */
export function parseVaultUnlockDurationArgument(token: string): VaultUnlockDuration | null {
  if (typeof token !== "string") return null
  const value = token.trim().toLowerCase()
  if (value === "once") return { kind: "once" }
  if (value === "kernel") return { kind: "until_kernel_stops" }
  if (value === "start" || value === "boot" || value === "unlock_at_kernel_start") return { kind: "unlock_at_kernel_start" }
  const match = /^(\d{1,5})([mh]?)$/.exec(value)
  if (!match) return null
  const minutes = Number(match[1]) * (match[2] === "h" ? 60 : 1)
  return minutes > 0 ? { kind: "minutes", minutes } : null
}

/** The duration the kernel preselects, from its `CredentialVaultStatus` answer. */
export function vaultUnlockDefaultFromStatus(response: unknown): VaultUnlockDuration {
  const status = isPlainRecord(response) ? ownProperty(response, "CredentialVaultStatus") : undefined
  const unlock = isPlainRecord(status) ? ownProperty(status, "unlock") : undefined
  const preselected = isPlainRecord(unlock) ? ownProperty(unlock, "default") : undefined
  const parsed = isPlainRecord(preselected) ? parseWire(preselected) : null
  if (!parsed) throw new Error("The kernel did not say how long the Vault stays unlocked.")
  return parsed
}

function parseWire(value: Record<string, unknown>): VaultUnlockDuration | null {
  const kind = ownProperty(value, "kind")
  if (kind === "once") return { kind: "once" }
  if (kind === "until_kernel_stops") return { kind: "until_kernel_stops" }
  if (kind === "unlock_at_kernel_start") return { kind: "unlock_at_kernel_start" }
  const minutes = ownProperty(value, "minutes")
  return kind === "minutes" && typeof minutes === "number" && Number.isSafeInteger(minutes) && minutes > 0
    ? { kind: "minutes", minutes }
    : null
}
