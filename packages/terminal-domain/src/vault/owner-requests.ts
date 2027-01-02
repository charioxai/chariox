// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-10 / MP-11: values stay on the owner request path, never in a public store.
import type { VaultUseBinding } from "./use-binding.js"
export type VaultKindUse = { readonly kind: string; readonly usage: string; readonly variable?: string }
export type NewVaultSecret = { readonly name: string } & VaultKindUse & ({ readonly generate: true } | { readonly generate: false; readonly value: string })
export type VaultActivity = { readonly at: number; readonly event: string }
export type OwnerVaultRequest =
  | ({ readonly action: "create"; readonly value: string } & Pick<NewVaultSecret, "name" | "kind"> & { readonly use_binding: VaultUseBinding })
  | ({ readonly action: "generate" } & Pick<NewVaultSecret, "name" | "kind"> & { readonly use_binding: VaultUseBinding })
  | ({ readonly action: "replace_unreadable"; readonly id: string; readonly value?: string } & Pick<NewVaultSecret, "name" | "kind"> & { readonly use_binding: VaultUseBinding })
  | { readonly action: "activity" | "reveal" | "delete"; readonly id: string }
  | { readonly action: "replace"; readonly id: string; readonly value: string }
  | { readonly action: "update"; readonly id: string; readonly kind: string; readonly use_binding: VaultUseBinding }
export const ownerVaultRequest = (request: OwnerVaultRequest) => ({ OwnerVault: request })
export function ownerVaultResult(response: Record<string, unknown>, action: string): Record<string, unknown> {
  const result = (response.OwnerVault as { result?: Record<string, unknown> } | undefined)?.result
  if (!result || result.action !== action) throw Error("The machine did not confirm the Vault request.")
  return result
}
