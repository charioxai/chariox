// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Giving a kernel its Vault from the owner's client: with a passphrase typed for it, or with the key another machine's open Vault sealed for it.
import { variantPayload } from "../platform/kernel-response.js"
import type { ProviderAccountRequestPort } from "./types.js"

/** The key another kernel sealed for this one; the web carries it from one kernel to the other and never opens it. */
export type VaultSeed = unknown

export const sealCredentialVaultKeyRequest = (targetKernelId: string, targetPublicKey: string) => ({ SealCredentialVaultKey: { targetKernelId, targetPublicKey } }) as const

export const createCredentialVaultRequest = (origin: { readonly kind: "passphrase"; readonly passphrase: string } | { readonly kind: "seed"; readonly seed: VaultSeed }) => ({ CreateCredentialVault: { origin } }) as const

/** A kernel that refuses (an existing Vault, a locked source) rejects; an answer is the created Vault. */
export async function createCredentialVault(port: ProviderAccountRequestPort, origin: { readonly kind: "passphrase"; readonly passphrase: string } | { readonly kind: "seed"; readonly seed: VaultSeed }): Promise<void> {
  await port.send(createCredentialVaultRequest(origin))
}

export async function sealCredentialVaultKey(port: ProviderAccountRequestPort, targetKernelId: string, targetPublicKey: string): Promise<VaultSeed> {
  const sealed = variantPayload<{ readonly seed?: unknown }>(await port.send(sealCredentialVaultKeyRequest(targetKernelId, targetPublicKey)) as Record<string, unknown>, "CredentialVaultKeySealed")
  if (!sealed?.seed) throw Error("The machine did not seal its Vault key.")
  return sealed.seed
}
