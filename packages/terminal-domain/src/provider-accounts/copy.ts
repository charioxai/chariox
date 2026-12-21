// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Copying a provider login from another of the person's kernels, and unlocking this kernel's Vault first when the copy needs it.
import { getCredentialVaultStatusRequest } from "@chariox/kernel-transport/extension-requests"
import { parseVaultUnlockOptions, type VaultUnlockDuration, type VaultUnlockOptions, type VaultUnlockSurface } from "../vault/unlock-duration.js"
import type { ProviderAccountRequestPort } from "./types.js"

/** Metadata only; a remote offer never enters this kernel's account list. */
export type ProviderAccountCopyOffer = {
  readonly source_kernel_id: string
  readonly source_machine_id: string
  readonly source_label: string
  readonly source_key_thumbprint: string
  readonly target_kernel_id: string
  readonly provider: string
  readonly account_profile: string
  readonly label: string
}

export const providerAccountCopyMinimumProtocolVersion = 1018
/** `UnlockCredentialVault`: the owner's own client unlocks the kernel's Vault with no session. */
export const credentialVaultUnlockMinimumProtocolVersion = 984

export const offerKey = (offer: ProviderAccountCopyOffer) => JSON.stringify([offer.source_kernel_id, offer.source_key_thumbprint, offer.provider, offer.account_profile])

export const listProviderAccountCopyOffersRequest = () => ({ ListProviderAccountCopyOffers: {} })
export const copyProviderAccountFromKernelRequest = (offer: ProviderAccountCopyOffer, operationId: string) => ({ CopyProviderAccountFromKernel: {
  provider: offer.provider, account_profile: offer.account_profile, source_kernel_id: offer.source_kernel_id,
  source_key_thumbprint: offer.source_key_thumbprint, operation_id: operationId, replace: false,
} })
export const unlockCredentialVaultRequest = (passphrase: string, duration: VaultUnlockDuration, surface: VaultUnlockSurface) => ({ UnlockCredentialVault: { passphrase, duration, surface } })
export const setCredentialVaultUnlockAtStartRequest = (enabled: boolean) => ({ SetCredentialVaultUnlockAtStart: { enabled } })

const record = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object"

export async function listProviderAccountCopyOffers(port: ProviderAccountRequestPort): Promise<readonly ProviderAccountCopyOffer[]> {
  const offers = (await port.send(listProviderAccountCopyOffersRequest()))["ProviderAccountCopyOffers"]
  const list = record(offers) ? offers["offers"] : null
  if (!Array.isArray(list) || list.some(offer => !record(offer) || offer["target_kernel_id"] !== list[0]["target_kernel_id"])) throw Error("Account offers did not match this machine")
  // The kernel also offers same-kernel links. They are valid, but this list shows other machines.
  return (list as ProviderAccountCopyOffer[]).filter(offer => offer.source_kernel_id !== offer.target_kernel_id)
}

/** The Vault as the kernel reports it: locked or not, and the durations an unlock offers. */
export interface CopyUnlockRequest { readonly interactionId: string; readonly expiresAt: number }
export function readCopyUnlockRequests(value: unknown): CopyUnlockRequest[] {
  return Array.isArray(value) ? value.flatMap((item): CopyUnlockRequest[] => {
    if (!record(item)) return []
    const interactionId = item.interaction_id ?? item.interactionId
    const expiresAt = item.expires_at_ms ?? item.expiresAt
    if (typeof interactionId !== "string" || typeof expiresAt !== "number" || !Number.isFinite(expiresAt) || expiresAt <= Date.now()) return []
    return [{ interactionId, expiresAt }]
  }) : []
}
export interface CredentialVaultUnlockState { readonly copyUnlockRequests?: readonly CopyUnlockRequest[]; readonly locked: boolean; readonly options: VaultUnlockOptions; readonly expiresAt: number | null; readonly singleUse: boolean; /** The kernel has no Vault yet; its owner creates it from any client. */ readonly awaitingPassphrase: boolean; /** False for an in-memory worker Vault that has no on-disk file and cannot be locked. */ readonly lockable?: boolean; /** The kernel uses a volatile in-memory Vault (`process_memory`, reported with an empty path) that has no passphrase and cannot be sealed. */ readonly volatile?: boolean; /** The Vault key is sealed to this kernel so a cold kernel start unlocks it automatically. */ readonly unlockAtStart?: boolean }

/** The expiry of an open unlock as the kernel reports it; none while locked and none for an unlock that lasts until the kernel stops. */
function unlockExpiry(status: unknown): number | null {
  const expires = record(status) ? status["expires_at_ms"] : null
  return record(status) && status["unlocked"] === true && typeof expires === "number" && Number.isFinite(expires) ? expires : null
}

/** The kernel marks an open unlock that ends with its next use. */
const unlockSingleUse = (status: unknown): boolean => record(status) && status["unlocked"] === true && status["single_use"] === true

/** Whether the Vault key is sealed to this kernel for automatic unlock at cold start. */
const unlockAtStartOf = (status: unknown): boolean => record(status) && status["unlock_at_start"] === true

/** `process_memory_vault_status` reports an empty path, while encrypted Chariox Vaults report their file path. */
const vaultVolatile = (status: unknown): boolean => record(status) && status["path"] === ""

export async function credentialVaultUnlockState(port: ProviderAccountRequestPort): Promise<CredentialVaultUnlockState> {
  const status = (await port.send(getCredentialVaultStatusRequest()))["CredentialVaultStatus"]
  const unlocked = record(status) && record(status["status"]) ? status["status"]["unlocked"] : null
  const options = record(status) ? parseVaultUnlockOptions(status["unlock"]) : null
  if (typeof unlocked !== "boolean" || options === null) throw Error("Machine returned an invalid Vault status.")
  const vault = record(status) ? status["status"] : null
  const volatile = vaultVolatile(vault)
  const lockable = !volatile
  const unlockAtStart = !volatile && unlockAtStartOf(vault)
  return { copyUnlockRequests: record(status) ? readCopyUnlockRequests(status.copy_unlock_requests) : [], locked: volatile ? false : !unlocked, options, expiresAt: unlockExpiry(vault), singleUse: unlockSingleUse(vault), awaitingPassphrase: !volatile && record(vault) && vault["awaiting_passphrase"] === true, ...(lockable ? {} : { lockable: false }), volatile, ...(unlockAtStart ? { unlockAtStart: true } : {}) }
}

/** Resolves to the lease of the new unlock: its expiry (null when it lasts until the kernel stops) and whether it is single-use. */
export async function unlockCredentialVault(port: ProviderAccountRequestPort, passphrase: string, duration: VaultUnlockDuration, surface: VaultUnlockSurface): Promise<{ readonly expiresAt: number | null; readonly singleUse: boolean; readonly unlockAtStart: boolean }> {
  const unlocked = (await port.send(unlockCredentialVaultRequest(passphrase, duration, surface)))["CredentialVaultUnlocked"]
  if (!record(unlocked)) throw Error("Machine returned an invalid Vault unlock answer.")
  return { expiresAt: unlockExpiry(unlocked["status"]), singleUse: unlockSingleUse(unlocked["status"]), unlockAtStart: unlockAtStartOf(unlocked["status"]) }
}

/** Enables or disables machine-sealed unlock-at-kernel-start for the owner's Vault. */
export async function setCredentialVaultUnlockAtStart(port: ProviderAccountRequestPort, enabled: boolean): Promise<{ readonly unlocked: boolean; readonly unlockAtStart: boolean }> {
  const updated = (await port.send(setCredentialVaultUnlockAtStartRequest(enabled)))["CredentialVaultUnlockAtStartUpdated"]
  if (!record(updated) || !record(updated["status"]) || typeof updated["status"]["unlocked"] !== "boolean") {
    throw Error("Machine returned an invalid Vault unlock-at-start answer.")
  }
  return { unlocked: updated["status"]["unlocked"], unlockAtStart: unlockAtStartOf(updated["status"]) }
}

export interface CopyWait {
  readonly operationId: string
  readonly sourceKernelId: string
  readonly targetKernelId: string
  readonly expiresAt: number
}
export type CopyProgress =
  | { readonly kind: "copied"; readonly operationId: string; readonly targetKernelId: string; readonly sourceProfileId: string }
  | { readonly kind: "failed"; readonly operationId: string; readonly code: string }

export function readCopyProgress(value: unknown): CopyProgress[] | undefined {
  if (!Array.isArray(value)) return undefined
  return value.flatMap((row): CopyProgress[] => {
    if (!record(row)) return []
    if (row.status === "failed" && typeof row.operation_id === "string" && typeof row.code === "string") return [{ kind: "failed", operationId: row.operation_id, code: row.code }]
    const receipt = row.receipt
    if (row.status === "installed" && record(receipt) && typeof receipt.operation_id === "string" && typeof receipt.target_kernel_id === "string" && typeof receipt.source_profile_id === "string") {
      return [{ kind: "copied", operationId: receipt.operation_id, targetKernelId: receipt.target_kernel_id, sourceProfileId: receipt.source_profile_id }]
    }
    return []
  })
}

export async function copyProviderAccount(port: ProviderAccountRequestPort, offer: ProviderAccountCopyOffer, operationId: string): Promise<CopyWait | null> {
  const response = await port.send(copyProviderAccountFromKernelRequest(offer, operationId))
  const pending = response["ProviderAccountCopyWaiting"]
  const wait = record(pending) ? pending.wait : null
  if (record(wait) && wait.operation_id === operationId && wait.target_kernel_id === offer.target_kernel_id && wait.source_kernel_id === offer.source_kernel_id && typeof wait.expires_at_ms === "number" && Number.isFinite(wait.expires_at_ms)) {
    return { operationId, sourceKernelId: offer.source_kernel_id, targetKernelId: offer.target_kernel_id, expiresAt: wait.expires_at_ms }
  }
  const copied = response["ProviderAccountCopied"]
  const receipt = record(copied) ? copied.receipt : null
  if (!record(receipt) || receipt.operation_id !== operationId || receipt.target_kernel_id !== offer.target_kernel_id || receipt.source_profile_id !== offer.account_profile) throw Error("The machine did not confirm this login copy")
  return null
}
